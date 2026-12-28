//! 설정 화면 컨트롤러 — 화면 상태(JSON)와 화면에서 오는 모든 명령을 플랫폼과 상관없이 한 곳에서 처리.
//!
//! Windows·macOS 앱은 같은 Slint 화면을 띄우고:
//! 1. 화면에서 온 명령을 [`Controller::handle_ipc`]에 넘기고
//! 2. 돌려받은 [`Effect`]만 실행해요 (주소 열기, 알림, 시작 시 실행, 위젯·메뉴 막대 다시 그리기, 업데이트 받기·적용).
//! 3. 화면에 보낼 상태는 [`Controller::settings_state`]가 만들어요. 플랫폼은 몇 가지 값([`HostInfo`])만 채워요.
//!
//! 계정 추가·삭제, 로그인 진행, 알림 기준, 그래프별 설정, 업데이트 흐름이 모두 여기 있어서
//! 플랫폼마다 동작이 달라지지 않아요.

use crate::accounts::{self, Account, Link};
use crate::api_keys;
use crate::config::{self, Config, State};
use crate::connection::{Connection, Destination};
use crate::engine::{self, Engine, Notices, Snapshot};
use crate::login::{self, LoginSession};
use crate::pace::Paces;
use crate::update::{self, Release};
use crate::widget_graphs::Target;
use crate::widget_look::{self, Show};
use crate::{texts, time, ui};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// 공식 사용량 페이지 (정해진 주소만 엶)
pub const USAGE_URL_CLAUDE: &str = "https://claude.ai/settings/usage";
pub const USAGE_URL_CODEX: &str = "https://chatgpt.com/codex/settings/usage";


const LOGIN_POLL_SECS: f64 = 0.4;
const CONNECTION_POLL_SECS: f64 = 0.2;
const PROFILE_DELETE_POLL_SECS: f64 = 1.0;
/// 로그인이 끝난 뒤 CLI가 상태를 쓰는 데 잠깐 걸릴 수 있어 몇 번 더 확인
const LOGIN_RECHECKS: u32 = 4;
const LOGIN_RECHECK_SECS: f64 = 3.0;
/// 성공한 로그인 결과를 보여 주는 시간 (실패는 사용자가 닫을 때까지)
const LOGIN_DONE_SHOW_SECS: f64 = 6.0;
/// 자동 업데이트 확인: 시작 1분 뒤, 그다음 6시간마다
const UPDATE_FIRST_SECS: f64 = 60.0;
const UPDATE_EVERY_SECS: f64 = 6.0 * 60.0 * 60.0;
/// 같은 버전의 받기·검증이 실패한 뒤 다음 자동 받기까지 기다리는 시간 (실패 횟수 순, 마지막 값에서 멈춤).
/// 첫 실패는 평소 확인 주기와 같아 잠깐의 네트워크 오류로는 늦어지지 않고, 서명·체크섬이 맞지 않는 릴리스처럼
/// 계속 실패하는 버전은 6시간마다 다시 받지 않아요. 직접 확인·설치를 누르면 바로 다시 시도.
const UPDATE_RETRY_SECS: [f64; 4] = [UPDATE_EVERY_SECS, 24.0 * 3600.0, 3.0 * 24.0 * 3600.0, 7.0 * 24.0 * 3600.0];
/// state.json에 남기는 마지막 업데이트 실패 ({version, failures, retryAt, error}). 앱을 다시 켜도 이어짐
const UPDATE_FAILURE_KEY: &str = "updateFailure";

/// 플랫폼 앱이 실행할 일
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// 설정 화면에 상태를 다시 보냄
    Push,
    /// 위젯·메뉴 막대 다시 그리기 (표시 설정·계정이 바뀜)
    Redraw,
    /// 슬라이더를 끄는 중: 저장 전 값([`Controller::widget_state`])으로 위젯과 설정 창의 미리 보기만 다시 그림
    Preview,
    /// 플랫폼 전용 표시 설정이 바뀜 (값은 이미 저장됨): "widget", "side", "monitor", "urgent"
    PlatformPref(String),
    /// https 주소나 폴더를 기본 앱으로 열기
    Open(String),
    /// 텍스트 파일을 편집기로 열기
    OpenText(PathBuf),
    /// 시스템 알림 설정 열기
    OpenNotifySettings,
    /// 설치된 Antigravity 앱 열기 (웹 사용량 페이지가 없음). 앱이 없으면 플랫폼이 내려받기 페이지를 엶
    OpenAntigravity,
    /// 알림 (제목, 내용)
    Notify(String, String),
    /// 시작(로그인) 시 실행 켜기/끄기. 실패하면 플랫폼이 [`Controller::set_error`]
    SetAutostart(bool),
    /// 내려받기·임시 폴더에서 실행 중인 exe를 설치 위치([`HostInfo::install_dir`])로 복사하고 그 사본으로 다시 시작.
    /// 성공하면 앱 종료, 실패하면 플랫폼이 [`Controller::set_error`]
    InstallCopy,
    /// 설정 창 닫기 → 닫은 뒤 [`Controller::settings_closed`]
    CloseSettings,
    /// 앱 종료
    Quit,
    /// 업데이트 확인 (백그라운드) → 끝나면 [`Controller::update_checked`]. beta: 베타(미리보기) 릴리스도 받음
    CheckUpdate { manual: bool, beta: bool },
    /// 새 버전 받기 (백그라운드) → 끝나면 [`Controller::update_downloaded`]
    DownloadUpdate { release: Release, install: bool },
    /// 받아 둔 새 버전으로 바꾸고 다시 시작. 성공하면 앱 종료, 실패하면 [`Controller::update_apply_failed`]
    ApplyUpdate(PathBuf),
}

/// 플랫폼 고정 정보 (시작할 때 한 번)
#[derive(Clone, Debug)]
pub struct Platform {
    /// "windows" | "mac" | "linux" — 화면이 플랫폼 전용 항목을 보이거나 숨김
    pub name: &'static str,
    /// 업데이트 저장소 ("owner/name")
    pub repo: &'static str,
    /// 패키지 관리자(Homebrew 등)가 버전을 관리해 스스로 바꾸지 않음 → 이 업데이트 명령을 안내
    pub managed_update: Option<&'static str>,
}

/// 설정 화면 상태를 만들 때 플랫폼이 채우는 값 (매번 시스템에서 읽음)
#[derive(Clone, Debug, Default)]
pub struct HostInfo {
    /// 시작(로그인) 시 실행이 켜져 있는지
    pub autostart: bool,
    /// 방해 금지 중에도 보이는 알림을 지원 (Windows 중요 알림)
    pub urgent_supported: bool,
    /// 시스템이 그 알림을 허용했는지 (모르면 None)
    pub urgent_allowed: Option<bool>,
    /// 위젯을 놓을 모니터 목록 [{id, label}] (없으면 비움)
    pub monitors: Vec<Value>,
    /// 위젯 막대 길이 범위 (논리 px): 최소, 기본(예전 고정 길이), 최대. 위젯이 없으면 None
    pub bar_range: Option<(f64, f64, f64)>,
    /// 작업 표시줄이 밝은지 (Windows 모드). 설정 창의 작업 표시줄 아이콘 색을 고름. 모르면 None
    pub taskbar_light: Option<bool>,
    /// 위젯 미리 보기 (Windows가 지금 설정대로 그린 그림: {w, h, scale, light, rgba}). 바뀌지 않았으면 {keep: true}, 보일 게 없으면 None.
    /// squeeze: 실제 위젯이 작업 표시줄 자리가 모자라 줄어든 정도 (0 그대로, 1 막대 없음, 2 짧은 라벨, 3 숨김), squeezeSome: 일부 모니터만
    pub widget_preview: Option<Value>,
    /// 내려받기·임시 폴더에서 실행 중일 때 옮길 설치 위치 (Windows 설치형: %LOCALAPPDATA%\Programs\usAgI). 옮길 수 없으면 None
    pub install_dir: Option<String>,
}

#[derive(Default)]
struct UpdateState {
    busy: Option<&'static str>,
    latest: Option<Release>,
    /// 받아 두고 검증한 새 버전. `latest`와 같은 버전일 때만 둠 ([`Controller::drop_stale_staged`])
    staged: Option<Staged>,
    manual_install: bool,
    checked_at: Option<f64>,
    error: Option<String>,
    /// 지금 오류가 받기·설치 실패인지 (확인 실패와 구분: 화면이 다시 시도 단추를 띄움)
    install_failed: bool,
    /// 진행 중인 확인의 베타 포함 여부 (그동안 설정이 바뀌면 결과를 버리고 다시 확인)
    checking_beta: Option<bool>,
    /// 받기·설치 중에 베타 포함을 켬: 끝나면 바로 확인만 다시
    recheck_after_busy: bool,
    /// 골라 설치할 수 있는 버전 (지난 확인의 릴리스 목록, 새 버전부터, 지금 버전 제외)
    choices: Vec<Release>,
}

/// 받아 두고 검증한 새 버전 파일과 그 버전 (화면의 버전·변경 내용과 맞는지 확인용)
struct Staged {
    path: PathBuf,
    version: String,
    prerelease: bool,
}

struct ApiKeyLogin {
    id: String,
    provider: String,
    message: String,
    failed: bool,
    key_busy: bool,
    generation: u64,
}

enum ApiKeySource { Secret(crate::secret_store::Sensitive), Env }

struct ApiKeyResult {
    id: String,
    provider: String,
    generation: u64,
    source: ApiKeySource,
    usage: Result<crate::provider_quota::Usage, api_keys::Error>,
}

pub struct Controller {
    pub engine: Engine,
    pub notices: Notices,
    pub snap: Option<Snapshot>,
    pub platform: Platform,
    last_error: Option<String>,
    install_help: Option<String>,
    /// 콘솔 없이 돌고 있는 공식 로그인 (한 번에 하나)
    login: Option<LoginSession>,
    api_key_login: Option<ApiKeyLogin>,
    api_key_result: Option<Receiver<ApiKeyResult>>,
    api_key_generation: u64,
    connecting: Option<Connection>,
    /// Antigravity 로그인이 바뀌어 바로 다시 확인한 계정 (카드 id → 바뀐 이메일). 같은 변경에 한 번만
    followed_logins: std::collections::HashMap<String, String>,
    login_finished_at: Option<f64>,
    last_login_poll: f64,
    login_rechecks: u32,
    next_recheck: f64,
    /// "추가"로 만들어 공식 로그인 중인, 아직 등록 전인 프로필
    pending_new: Option<Account>,
    inactive_profiles: Vec<PathBuf>,
    deleted_profiles: Vec<(PathBuf, std::sync::mpsc::Receiver<std::io::Result<()>>)>,
    update: UpdateState,
    /// Mock 앱은 업데이트 UI만 연습하고 확인·받기·설치를 실행하지 않음.
    mock_updates: bool,
    next_update_check: f64,
    next_rule_check: Option<f64>,
    settings_open: bool,
    /// 설정 창이 미리 보기를 보여 주는 위젯
    preview_target: Option<Target>,
    /// 미리 보기에서 테두리로 표시할 계정("계정")이나 그래프("계정:라벨"). 하나씩 볼 때는 그 계정을 보여 줌
    preview_focus: String,
    paces: Paces,
    /// 설정 창에서 슬라이더를 끄는 동안의 설정 (저장하지 않음)
    draft: Option<State>,
    /// 사용량 기록 (설정에서 켰을 때만 저장)
    history: crate::history::Recorder,
}

impl Controller {
    pub fn new(engine: Engine, platform: Platform) -> Self {
        let mut notices = Notices::load();
        crate::i18n::set(crate::i18n::resolve(&notices.state.pref_str("locale", "system")));
        if notices.state.0.remove("tiers").is_some() {
            notices.state.save(); // 예전 수동 요금제 단계 (이제 자동만)
        }
        widget_look::adopt_old_inks(&mut notices.state);
        Controller {
            engine,
            notices,
            snap: None,
            platform,
            last_error: None,
            install_help: None,
            login: None,
            api_key_login: None,
            api_key_result: None,
            api_key_generation: 0,
            connecting: None,
            followed_logins: Default::default(),
            login_finished_at: None,
            last_login_poll: 0.0,
            login_rechecks: 0,
            next_recheck: 0.0,
            pending_new: None,
            inactive_profiles: Vec::new(),
            deleted_profiles: Vec::new(),
            update: UpdateState::default(),
            mock_updates: cfg!(feature = "mock"),
            next_update_check: time::now() + UPDATE_FIRST_SECS,
            next_rule_check: None,
            settings_open: false,
            preview_target: None,
            preview_focus: String::new(),
            paces: Paces::default(),
            draft: None,
            history: crate::history::Recorder::new(crate::history::path()),
        }
    }

    pub fn state(&self) -> &State {
        &self.notices.state
    }

    /// 설정 화면에 보이는 오류 (진단 기록용)
    pub fn error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn set_error(&mut self, e: impl Into<String>) {
        self.last_error = Some(e.into());
    }

    fn save_settings(&mut self, previous: State) -> bool {
        match self.notices.state.try_save() {
            Ok(()) => true,
            Err(error) => {
                self.notices.state = previous;
                self.set_error(storage_error(&error));
                false
            }
        }
    }

    pub fn effective_config(&self) -> Config {
        let mut c = self.engine.config();
        config::apply_prefs(&mut c, &self.notices.state);
        c
    }

    /// 위젯을 그릴 때 쓰는 설정: 설정 창에서 슬라이더를 끄는 동안은 저장 전 값
    pub fn widget_state(&self) -> &State {
        self.draft.as_ref().unwrap_or(&self.notices.state)
    }

    pub fn auto_update(&self) -> bool {
        self.platform.managed_update.is_none() && self.notices.state.pref_bool("autoUpdate", true)
    }

    /// 베타(미리보기) 릴리스도 업데이트로 받는지. 정하지 않았으면 베타 빌드만 켬 ([`update::beta_updates`])
    pub fn beta_updates(&self) -> bool {
        update::beta_updates(&self.notices.state)
    }

    // -------------------------------------------------------------- 생명 주기

    /// 앱이 뜬 직후: 설정 파일 오류, 방금 업데이트했으면 알림
    pub fn startup(&mut self) -> Vec<Effect> {
        let mut fx = Vec::new();
        self.ensure_links(None);
        if accounts::has_unread_accounts(&self.notices.state) {
            self.set_error(crate::tr!(
                "일부 계정 정보 읽기 실패 · 기존 데이터 보관",
                "Some account entries could not be read · Existing data preserved"
            ));
        }
        if let Err(error) = accounts::protect_profiles() {
            let message = storage_error(&error);
            self.set_error(message.clone());
            fx.push(Effect::Notify(crate::tr!("프로필 권한 설정 실패", "Could not protect profile folders").into(), message));
        }
        if let Some(err) = self.engine.config().error {
            fx.push(Effect::Notify(crate::tr!("usAgI 설정 오류", "usAgI config error").into(), err));
        }
        if let Some((ignored, why)) = config::ignored_portable() {
            let (dir, fallback) = (ignored.display(), config::config_dir().display().to_string());
            let (ko, en) = match why {
                config::PortableRefusal::Untrusted => (
                    "링크이거나 다른 사용자가 만들었거나 바꿀 수 있는 폴더",
                    "is a link, or another user created it or can change it",
                ),
                config::PortableRefusal::Downloaded => ("인터넷에서 받은 파일이 든 폴더", "holds files downloaded from the internet"),
                config::PortableRefusal::Transient(crate::location::Transient::Downloads) => {
                    ("내려받기 폴더 안의 폴더", "is in the Downloads folder")
                }
                config::PortableRefusal::Transient(crate::location::Transient::Temp) => ("임시 폴더 안의 폴더", "is in a temporary folder"),
            };
            fx.push(Effect::Notify(
                crate::tr!("포터블 data 폴더 사용 안 함", "Portable data folder not used").into(),
                crate::tr!(format!("{dir}: {ko}. 대신 {fallback} 사용"), format!("{dir} {en}. Using {fallback} instead")),
            ));
        }
        let last = self.notices.state.get_str("last_version").map(str::to_string);
        if last.as_deref() != Some(crate::VERSION) {
            if last.is_some() {
                fx.push(Effect::Notify(
                    crate::tr!("usAgI 업데이트 완료", "usAgI updated").into(),
                    crate::tr!(format!("v{}로 업데이트 완료.", crate::VERSION), format!("Updated to v{}.", crate::VERSION)),
                ));
            }
            self.notices.state.set_str("last_version", crate::VERSION);
            self.notices.state.save();
        }
        fx
    }

    /// 엔진이 새 사용량을 보냄 → 알림 판단
    pub fn apply_snapshot(&mut self, mut snap: Snapshot) -> Vec<Effect> {
        let mut accounts = accounts::load(&self.notices.state);
        snap.retain_current(&accounts);
        let mut changed = false;
        // Antigravity 카드는 이 PC에 로그인된 계정을 따라가므로 계정을 묶지 않음
        for account in accounts.iter_mut().filter(|account| account.identity.is_none() && (account.is_claude() || account.provider == "codex")) {
            let from_status = || snap.logins.get(&account.id).filter(|status| status.logged_in == Some(true))
                .and_then(login::Identity::from_status);
            account.identity = if account.is_claude() {
                from_status()
            } else {
                crate::codex::load(&account.usage_key()).as_ref().and_then(login::Identity::from_codex).or_else(from_status)
            };
            changed |= account.identity.is_some();
        }
        // Antigravity 로그인이 다른 계정으로 바뀜 → 다음 확인을 기다리지 않고 새 계정 값을 받아 옴 (바뀔 때 한 번)
        for account in accounts.iter().filter(|account| account.is_antigravity()) {
            let signed_in = snap.logins.get(&account.id).filter(|s| s.logged_in == Some(true)).and_then(|s| s.email.clone());
            let shown = snap.providers.iter().find(|p| p.account_id == account.id).and_then(|p| p.email.as_deref());
            match (signed_in, shown) {
                (Some(now), Some(old)) if !now.eq_ignore_ascii_case(old) => {
                    if self.followed_logins.insert(account.id.clone(), now.clone()).as_deref() != Some(now.as_str()) {
                        self.engine.probe_now(Some(account.id.clone()));
                    }
                }
                _ => {
                    self.followed_logins.remove(&account.id);
                }
            }
        }
        if changed {
            self.store_accounts(&accounts);
        }
        let cfg = self.effective_config();
        let mut fx: Vec<Effect> = self.notices.check(&snap, &cfg).into_iter().map(|(t, m)| Effect::Notify(t, m)).collect();
        self.next_rule_check = if self.compound_alerts_on() { crate::alert_rules::next_check(self.state(), &snap, snap.now) } else { None };
        self.paces.note(&snap);
        if crate::history::enabled(&self.notices.state) {
            #[cfg(feature = "mock")]
            self.history.seed_mock_with(&snap, history_retention(&self.notices.state));
            self.history.record_with(&snap, history_retention(&self.notices.state));
        } else {
            // 꺼져 있어도 켰다가 끈 뒤 남은 파일은 30일 보관 기간대로 정리 (6시간마다 한 번, 파일이 없으면 아무것도 하지 않음)
            self.history.prune_if_due_with(history_retention(&self.notices.state), snap.now);
        }
        self.snap = Some(snap);
        fx.push(Effect::Redraw);
        fx.push(Effect::Push);
        fx
    }

    /// 사용량 기록을 켜고 끔: 켜면 지금 값부터 바로 적고, 끄면 메모리에 둔 값을 비움
    /// (파일은 남기되, 정리할 때가 됐으면 보관 기간 지난 값을 지움)
    fn history_switched(&mut self) {
        if !crate::history::enabled(&self.notices.state) {
            self.history.unload();
            self.history.prune_if_due_with(history_retention(&self.notices.state), time::now());
            return;
        }
        if let Some(snap) = self.snap.as_ref() {
            #[cfg(feature = "mock")]
            self.history.seed_mock_with(snap, history_retention(&self.notices.state));
            self.history.record_with(snap, history_retention(&self.notices.state));
        }
    }

    /// 기록 페이지 상태. 꺼져 있으면 저장된 기록이 있는지만
    fn history_json(&self, st: &State, now: f64) -> Value {
        let stored = self.history.stored();
        let retention = history_retention(st);
        let enabled = crate::history::enabled(st);
        let oldest = if enabled && retention == crate::history::Retention::Unlimited && st.pref_str("historyRange", "") == "custom" {
            self.history.oldest_stored_point(retention, now)
        } else {
            None
        };
        let storage = self.history.storage_quick(retention, now);
        if !enabled {
            return json!({ "enabled": false, "stored": stored, "retention": retention.key(), "storage": storage, "frameStart": now, "frameEnd": now, "alertLines": [], "hasAlerts": false });
        }
        let opts = history_options(st, now, oldest);
        let mut view = self.history.view_with(&accounts::load(st), &opts, retention, now);
        view["storage"] = storage;
        // 알림 기준선: 선택한 그래프(들)의 사용량 알림 기준 (알림을 끈 그래프는 없음)
        let selected: Vec<String> = view["selectedMeters"].as_array().into_iter().flatten()
            .filter_map(|v| v.as_str().map(str::to_owned)).collect();
        let account = view["account"].as_str().unwrap_or("");
        if selected.len() >= 2 {
            let mut lines = Vec::new();
            let mut has_alerts = false;
            for (idx, meter) in selected.iter().enumerate() {
                let key = crate::engine::alert_key(account, meter);
                let alerts = crate::engine::alert_set(st, &key);
                if !alerts.on { continue; }
                has_alerts |= crate::history::has_alert_lines(&alerts.at);
                let label = crate::texts::meter_label(meter);
                for mut line in crate::history::alert_lines(&alerts.at, opts.marks.alerts, opts.left) {
                    line["label"] = json!(format!("{label} {:.0}%", line["at"].as_f64().unwrap_or_default()));
                    line["meter"] = json!(label);
                    line["colorIndex"] = json!(idx as i32);
                    lines.push(line);
                }
            }
            view["hasAlerts"] = json!(has_alerts);
            view["alertLines"] = json!(lines);
        } else {
            let key = crate::engine::alert_key(account, view["meter"].as_str().unwrap_or(""));
            let alerts = crate::engine::alert_set(st, &key);
            let at = if alerts.on { alerts.at } else { Vec::new() };
            let mut lines = crate::history::alert_lines(&at, opts.marks.alerts, opts.left);
            for line in &mut lines { line["meter"] = json!(""); line["colorIndex"] = json!(-1); }
            view["hasAlerts"] = json!(crate::history::has_alert_lines(&at));
            view["alertLines"] = json!(lines);
        }
        view["enabled"] = json!(true);
        view["stored"] = json!(stored);
        view
    }

    /// 복합 알림을 확인할지: 전체 알림과 사용량 알림이 모두 켜져 있을 때
    fn compound_alerts_on(&self) -> bool {
        self.effective_config().notify && self.state().pref_bool("usageNotify", true)
    }

    /// 자주 불러 주세요 (0.2초 안팎). 로그인 진행 확인, 로그인 후 재확인, 업데이트 확인 시각을 스스로 셈.
    pub fn tick(&mut self) -> Vec<Effect> {
        let now = time::now();
        let mut fx = Vec::new();
        if self.next_rule_check.is_some_and(|at| now >= at) {
            self.next_rule_check = None;
            if let Some(snap) = self.snap.as_ref().filter(|_| self.compound_alerts_on()) {
                let notices = self.notices.compound_usage(snap, now);
                if !notices.is_empty() { self.notices.state.save(); }
                fx.extend(notices.into_iter().map(|(title, body)| Effect::Notify(title, body)));
                self.next_rule_check = crate::alert_rules::next_check(self.state(), snap, now);
            }
        }
        self.poll_connection(&mut fx);
        if self.poll_api_key() { fx.extend([Effect::Redraw, Effect::Push]); }
        if self.poll_profile_deletions() {
            fx.push(Effect::Push);
        }
        if self.login.is_some() && now - self.last_login_poll >= LOGIN_POLL_SECS {
            self.last_login_poll = now;
            if self.poll_login(now) {
                fx.push(Effect::Push);
            }
        }
        if self.login_rechecks > 0 && now >= self.next_recheck {
            self.engine.check_logins();
            self.login_rechecks -= 1;
            self.next_recheck = now + LOGIN_RECHECK_SECS;
            if self.login_rechecks == 0 {
                fx.push(Effect::Push);
            }
        }
        if now >= self.next_update_check {
            self.next_update_check = now + UPDATE_EVERY_SECS;
            if self.notices.state.pref_bool("updateCheck", true) {
                fx.extend(self.check_update(false));
            }
        }
        if let Some(effect) = self.apply_staged_when_ready(false) {
            fx.push(effect);
        }
        fx
    }

    /// 로그인 진행을 보고 있어 tick을 자주(0.2초쯤) 불러야 하는지. 아니면 1초에 한 번이면 충분해요.
    pub fn busy(&self) -> bool {
        self.login.is_some() || self.connecting.is_some() || self.api_key_login.as_ref().is_some_and(|login| login.key_busy)
    }

    /// Earliest deadline for hosts that can sleep until the next controller task.
    pub fn next_tick_delay(&self, now: f64) -> Option<std::time::Duration> {
        [
            self.busy().then_some(now + CONNECTION_POLL_SECS),
            (!self.deleted_profiles.is_empty()).then_some(now + PROFILE_DELETE_POLL_SECS),
            (self.login_rechecks > 0).then_some(self.next_recheck),
            self.state().pref_bool("updateCheck", true).then_some(self.next_update_check),
            self.next_rule_check,
            (self.update.staged.is_some() && self.can_apply_update(false)).then_some(now),
        ]
        .into_iter()
        .flatten()
        .min_by(f64::total_cmp)
        .map(|at| time::duration_secs(at - now))
    }

    pub fn settings_opened(&mut self) {
        self.settings_open = true;
        self.reload_inactive_profiles();
        self.engine.check_logins();
    }

    /// 설정 창이 미리 보기를 보여 주는 위젯
    pub fn preview_target(&self) -> Option<Target> {
        self.preview_target
    }

    pub fn preview_focus(&self) -> &str {
        &self.preview_focus
    }

    /// 슬라이더를 끄는 중인 값. `set`은 놓았을 때 저장할 명령과 같은 모양, null이면 저장된 값으로 되돌림
    fn set_draft(&mut self, set: &Value) -> Vec<Effect> {
        let saved = self.notices.state.clone();
        match (set["cmd"].as_str(), set["key"].as_str()) {
            (Some("pref"), Some(key @ ("barPx" | "screenWidgetBarPx" | "screenWidgetSize" | "screenWidgetOpacity"))) => {
                self.set_pref_inner(key, set["value"].clone());
            }
            (Some("accountLook"), _) => widget_look::apply(&mut self.notices.state, set),
            _ => {}
        }
        let draft = std::mem::replace(&mut self.notices.state, saved);
        if draft.0 == self.widget_state().0 {
            return Vec::new();
        }
        self.draft = (draft.0 != self.notices.state.0).then_some(draft);
        vec![Effect::Preview]
    }

    /// 설정 창을 닫음 → 받아 둔 업데이트가 있으면 이제 적용
    pub fn settings_closed(&mut self) -> Vec<Effect> {
        self.settings_open = false;
        self.preview_target = None;
        let mut effects = self.set_draft(&Value::Null);
        effects.extend(self.apply_staged_when_ready(false));
        effects
    }

    /// 모든 계정 다시 확인 (메뉴의 "지금 새로고침")
    pub fn refresh_all(&self) {
        self.engine.probe_now(None);
        self.engine.refresh();
        self.engine.check_logins();
    }

    /// 퍼센트 ↔ 남은 시간 (작업 표시줄 위젯·메뉴 막대 항목 우클릭, 메뉴). 둘 다 보는 중이면 둘의 순서를 바꿈
    pub fn toggle_mode(&mut self, target: Target) -> Vec<Effect> {
        let previous = self.notices.state.clone();
        self.draft = None;
        widget_look::flip(&mut self.notices.state, target);
        self.save_settings(previous);
        vec![Effect::Redraw, Effect::Push]
    }

    /// [`Self::toggle_mode`] 메뉴 항목의 글자
    pub fn toggle_mode_label(&self, target: Target) -> &'static str {
        match widget_look::widget(self.state(), target).show {
            Show::Both { time_first: true } => crate::tr!("퍼센트를 앞에 보기", "Show percent first"),
            Show::Both { time_first: false } => crate::tr!("남은 시간을 앞에 보기", "Show remaining time first"),
            Show::Time => crate::tr!("퍼센트로 보기", "Show percent"),
            Show::Percent => crate::tr!("남은 시간으로 보기", "Show remaining time"),
        }
    }

    // -------------------------------------------------------------- 설정 화면 상태

    pub fn settings_state(&self, host: &HostInfo) -> Value {
        let st = &self.notices.state;
        let cfg = self.effective_config();
        let now = time::now();
        let mut state = json!({
            "platform": self.platform.name,
            // 지금 쓰는 언어 (설정 창이 같은 언어로 그림)
            "lang": crate::i18n::lang().code(),
            "version": crate::VERSION,
            "update": self.update_json(),
            "portable": config::is_portable(),
            "dataDir": config::config_dir().to_string_lossy(),
            // 내려받기·임시 폴더에서 실행 중이면 시작 시 실행·바로 가기·실시간 연결을 등록하지 않음 (화면에 이유와 옮기기 단추)
            "location": crate::location::current().map(|kind| json!({
                "transient": kind.key(),
                "installDir": host.install_dir,
            })),
            "prefs": {
                "widget": st.pref_bool("widget", true),
                "side": st.pref_str("side", "right"),
                "monitor": crate::monitors::pref(st),
                // 위젯마다 따로 두는 모양 (키는 widget_graphs::Keys)
                "bar": self.look_json(Target::Bar),
                "screen": self.look_json(Target::Screen),
                "theme": st.pref_str("theme", "system"),
                "logo": st.pref_str("logo", "auto"),
                "locale": st.pref_str("locale", "system"),
                // 막대 길이(px, 남은 시간 표시일 때). 설정이 없으면 기본(예전 고정 길이)
                "barPx": st.pref_f64("barPx"),
                "barMin": host.bar_range.map(|r| r.0),
                "barDefault": host.bar_range.map(|r| r.1),
                "barMax": host.bar_range.map(|r| r.2),
                // 다른 창 위에 떠 있는 화면 위젯
                "screenWidget": crate::screen_widget::enabled(st),
                "screenWidgetLock": crate::screen_widget::locked(st),
                "screenWidgetSize": crate::screen_widget::size_percent(st),
                "screenWidgetOpacity": crate::screen_widget::opacity(st),
                "screenWidgetBack": crate::screen_widget::back(st),
                "screenWidgetBarPx": st.pref_f64("screenWidgetBarPx"),
                // 작업 표시줄 위젯·메뉴 막대와 화면 위젯의 줄 수
                "menubarRows": crate::widget_graphs::lines(st, Target::Bar),
                "screenWidgetRows": crate::widget_graphs::lines(st, Target::Screen),
                "menubarRowsMax": crate::widget_graphs::MAX_LINES,
                "basis": st.pref_str("basis", "used"),
                "refresh": engine::refresh_minutes(st),
                "rabbit": st.pref_bool("rabbit", true),
                "notify": cfg.notify,
                // 그래프별 알림(사용량·리셋 전·복합) 전체, 만료 알림(로그인·리필권·쿠폰·구독 기간) 전체
                "usageNotify": st.pref_bool("usageNotify", true),
                "expiryNotify": crate::expiry::enabled(st),
                "urgent": st.pref_bool("urgent", true),
                "urgentSupported": host.urgent_supported,
                "urgentAllowed": host.urgent_allowed,
                "autoUpdate": st.pref_bool("autoUpdate", true),
                "tired": cfg.tired_percent,
                "autostart": host.autostart,
            },
            "monitors": host.monitors,
            "taskbarLight": host.taskbar_light,
            "widgetPreview": host.widget_preview,
            "accounts": ui::accounts_json(st, self.snap.as_ref(), &self.paces, self.login_rechecks > 0, now),
            "inactiveProfiles": self.inactive_profiles.iter()
                .filter(|path| !self.is_fallback_profile(path))
                .filter_map(|path| path.file_name()?.to_str())
                .collect::<Vec<_>>(),
            "error": self.last_error,
            "installHelp": self.install_help,
            "loginSession": self.api_key_login.as_ref().map(|login| {
                let env_var = api_keys::env_var(&login.provider).unwrap_or_default();
                json!({
                    "id": login.id, "provider": login.provider, "message": login.message,
                    "canOpen": false, "acceptsCode": false, "done": null, "failed": login.failed,
                    "acceptsKey": true, "keyBusy": login.key_busy, "envVar": env_var,
                    "envDetected": api_keys::env_detected(&login.provider),
                    "keyStorageNote": crate::secret_store::storage_note(),
                })
            }).or_else(|| self.connecting.as_ref().map(|connection| json!({
                "id": connection.account_id.as_deref().unwrap_or(connection.provider),
                "message": connection.message(),
            }))).unwrap_or_else(|| ui::login_session_json(self.login.as_ref())),
        });
        // 사용량 기록 (기본 꺼짐)과 기록 페이지
        state["prefs"]["history"] = json!(crate::history::enabled(st));
        state["prefs"]["historyRetention"] = json!(history_retention(st).key());
        // 기록 그래프 보기: 사용량·남은 양, 마일스톤 (한도 리셋·리필권·쿠폰과 크레딧·알림 기준선, 기본 켜짐)
        state["prefs"]["historyBasis"] = json!(if st.pref_str("historyBasis", "used") == "left" { "left" } else { "used" });
        for key in ["historyMsReset", "historyMsRefill", "historyMsCoupon", "historyMsAlerts"] {
            state["prefs"][key] = json!(st.pref_bool(key, true));
        }
        // 베타(미리보기) 릴리스도 받기 (정하지 않았으면 베타 빌드만 켬)
        state["prefs"]["betaUpdates"] = json!(self.beta_updates());
        state["history"] = self.history_json(st, now);
        state
    }

    fn look_json(&self, target: Target) -> Value {
        let (st, keys) = (self.state(), target.keys());
        json!({
            "mode": st.pref_str(keys.mode, "percent"),
            "order": st.pref_str(keys.order, "percent"),
            "ink": st.pref_str(keys.ink, "plain"),
            "bars": st.pref_bool(keys.bars, true),
            "view": st.pref_str(keys.view, "all"),
        })
    }

    fn update_json(&self) -> Value {
        let u = &self.update;
        let status = match (u.busy, &u.staged, &u.latest, &u.error) {
            (Some(b), ..) => b,
            (None, Some(_), ..) => "ready",
            // 받기·적용이 실패하면 새 버전을 알고 있어도 오류를 보여 줌 (다시 시도 단추는 화면이 띄움)
            (None, None, _, Some(_)) => "error",
            // 골라 설치하려던 이전 버전은 새 버전이 아님
            (None, None, Some(r), None) if crate::version::is_newer(&r.version, crate::VERSION) => "available",
            _ if u.checked_at.is_some() => "latest",
            _ => "idle",
        };
        let (choices, hidden) = self.version_choices();
        let mut rows: Vec<Value> = choices.iter().map(|r| self.choice_json(r)).collect();
        // 지금 버전도 버전 순서 자리에 (현재)로 표시. 설치할 수 있는 줄은 아님 (`install_version`은 목록의 다른 버전만)
        if !self.update.choices.is_empty() {
            let at = choices.iter().position(|r| crate::version::is_newer(crate::VERSION, &r.version)).unwrap_or(rows.len());
            let label = version_label(crate::VERSION, crate::version::is_prerelease(crate::VERSION));
            rows.insert(at, json!({
                "version": crate::VERSION,
                "label": crate::tr!(format!("{label} (현재)"), format!("{label} (current)")),
                "current": true,
            }));
        }
        json!({
            "status": status,
            "current": crate::VERSION,
            "latest": u.latest.as_ref().map(|r| r.version.clone()),
            // 새 버전 안내 (릴리스 노트, 마크다운). 너무 길면 줄 단위로 자름
            "notes": u.latest.as_ref().map(|r| crate::changelog::clip(&r.notes, 6000)),
            "page": u.latest.as_ref().map(|r| r.page.clone()),
            "checkedAt": u.checked_at.map(|t| texts::fmt_clock(t, time::now())),
            "error": u.error,
            "retry": u.error.is_some() && u.install_failed,
            "repo": self.platform.repo,
            "brew": self.platform.managed_update.is_some(),
            "managedHint": self.managed_hint(),
            "choices": rows,
            "choicesNote": (hidden > 0).then(|| crate::tr!(
                format!("지금 계정을 불러오지 못하는 이전 버전 {hidden}개 제외"),
                if hidden == 1 { "1 older version that can't load your current accounts is hidden".to_string() }
                else { format!("{hidden} older versions that can't load your current accounts are hidden") }
            )),
        })
    }

    /// 골라 설치할 수 있는 버전과 뺀 개수: 지금 계정의 공급자를 모두 불러오는 버전만 ([`update::keeps_accounts`])
    fn version_choices(&self) -> (Vec<&Release>, usize) {
        let accounts = accounts::load(&self.notices.state);
        let providers: Vec<&str> = accounts.iter().map(|a| a.provider.as_str()).collect();
        let shown: Vec<&Release> = self.update.choices.iter()
            .filter(|r| update::keeps_accounts(&r.version, providers.iter().copied()))
            .collect();
        let hidden = self.update.choices.len() - shown.len();
        (shown, hidden)
    }

    /// 골라 설치하면 자동 업데이트를 끄는지: 알고 있는 가장 새 버전이 아니고 자동 업데이트가 켜져 있으면
    /// (켜 두면 다음 확인에서 가장 새 버전으로 다시 바뀜)
    fn choice_stops_auto_update(&self, version: &str) -> bool {
        let newest = self.update.choices.first().is_some_and(|r| r.version == version)
            && crate::version::is_newer(version, crate::VERSION);
        !newest && self.auto_update()
    }

    /// 버전 선택 상자의 한 줄과 설치 확인 창 글자
    fn choice_json(&self, r: &Release) -> Value {
        let v = &r.version;
        let label = version_label(v, r.prerelease);
        let mut detail = Vec::new();
        if crate::version::is_newer(crate::VERSION, v) {
            detail.push(crate::tr!(
                format!("지금 버전(v{})보다 이전 버전. 그 버전에 없는 기능과 설정은 쓸 수 없음.", crate::VERSION),
                format!("This is older than the current version (v{}). Features and settings it lacks won't be available.", crate::VERSION)
            ));
        }
        if self.choice_stops_auto_update(v) {
            detail.push(crate::tr!(
                "설치하면 자동 업데이트 끔. 다시 켜면 최신 버전으로 업데이트.",
                "Installing turns off automatic updates. Turn them back on to return to the latest version."
            ).to_string());
        }
        detail.push(crate::tr!("설치 후 usAgI 다시 시작.", "usAgI restarts after installing.").to_string());
        json!({
            "version": v,
            "label": label,
            "title": crate::tr!(format!("v{v} 설치 확인"), format!("Install v{v}?")),
            "detail": detail.join(" "),
        })
    }

    // -------------------------------------------------------------- 화면 명령

    /// 설정 화면에서 온 명령 처리
    pub fn handle_ipc(&mut self, raw: &str) -> Vec<Effect> {
        let Ok(msg) = serde_json::from_str::<Value>(raw) else { return Vec::new() };
        let cmd = msg.get("cmd").and_then(|c| c.as_str()).unwrap_or("").to_string();
        if cmd == "widgetPreview" {
            self.preview_target = msg["target"].as_str().and_then(Target::of);
            self.preview_focus = msg["focus"].as_str().unwrap_or_default().into();
            let mut effects = self.set_draft(&Value::Null);
            effects.push(Effect::Push);
            return effects;
        }
        if cmd == "draft" {
            return if self.preview_target.is_some() { self.set_draft(&msg["set"]) } else { Vec::new() };
        }
        let id = msg.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let provider = msg.get("provider").and_then(|p| p.as_str()).unwrap_or("").to_string();
        if cmd != "ready" && cmd != "openInstall" {
            self.last_error = None;
            self.install_help = None;
        }
        let previous = self.notices.state.clone();
        if ui::apply_meter_ipc(&mut self.notices.state, &cmd, &msg) {
            self.draft = None;
            let accounts_changed = self.notices.state.0.get("accounts") != previous.0.get("accounts");
            if self.notices.state.0 != previous.0 && !self.save_settings(previous) {
                return vec![Effect::Redraw, Effect::Push];
            }
            if accounts_changed {
                // 모든 위젯에서 뺐거나 다시 넣은 계정을 다음 확인까지 기다리지 않고 바로 반영
                let list = accounts::load(&self.notices.state);
                for view in self.snap.iter_mut().flat_map(|s| &mut s.providers) {
                    view.show = list.iter().find(|a| a.id == view.account_id).map_or(view.show, |a| a.show);
                }
                self.engine.refresh();
            }
            if matches!(cmd.as_str(), "alertRule" | "alert" | "threshold") && self.snap.is_some() {
                self.next_rule_check = Some(time::now());
            }
            return vec![Effect::Redraw, Effect::Push];
        }
        let mut fx = Vec::new();
        match cmd.as_str() {
            "ready" => {}
            "settingsError" => {
                let message = msg["error"].as_str().unwrap_or(crate::tr!("설정 창 열기 실패", "Failed to open the settings window")).to_string();
                fx.push(Effect::Notify(crate::tr!("usAgI 설정", "usAgI settings").into(), message));
            }
            "close" => return vec![Effect::CloseSettings],
            "quit" => return vec![Effect::Quit],
            // 계정 하나 바로 확인: 사용량과 함께 로그인 정보(구독 기간 등)도 다시 확인
            "probeNow" => {
                self.engine.probe_now(Some(id));
                self.engine.check_logins();
            }
            "refresh" => self.refresh_all(),
            "resetSettings" => return self.reset_settings(),
            // 사용량 기록 파일 삭제 (켜고 끈 설정은 그대로)
            "clearHistory" => {
                if let Err(e) = self.history.clear() {
                    self.set_error(crate::tr!(format!("기록 삭제 실패 ({e})"), format!("Could not delete the history ({e})")));
                }
            }
            "storagePreview" => {
                self.history.storage_summary(history_retention(&self.notices.state), time::now());
            }
            "compactHistory" => {
                let retention = history_retention(&self.notices.state);
                let now = time::now();
                if let Err(e) = self.history.compact_now(retention, now) {
                    self.set_error(crate::tr!(format!("기록 정리 실패 ({e})"), format!("Could not compact history ({e})")));
                } else {
                    self.history.storage_summary(retention, now);
                }
            }
            // 한 페이지(위젯·알림·일반)만 기본값으로
            "resetPrefs" => return self.reset_scope(msg.get("scope").and_then(|s| s.as_str()).unwrap_or("")),
            // 계정 만료 알림 한 종류: {"id", "kind": login|refill|coupon|subscription, "on", "days": 1~14}
            "expiry" => {
                let kind = msg["kind"].as_str().and_then(crate::expiry::Kind::of);
                let known = accounts::load(&self.notices.state).iter()
                    .find(|a| a.id == id)
                    .is_some_and(|a| kind.is_some_and(|k| crate::expiry::Kind::for_provider(&a.provider).contains(&k)));
                if let (true, Some(kind)) = (known, kind) {
                    let current = crate::expiry::rule(&self.notices.state, &id, kind);
                    let on = msg["on"].as_bool().unwrap_or(current.on);
                    let days = msg["days"].as_f64().unwrap_or(f64::from(current.days));
                    crate::expiry::set(&mut self.notices.state, &id, kind, on, days);
                    if !self.save_settings(previous) {
                        return vec![Effect::Push];
                    }
                }
            }
            "login" => self.login_account(&id),
            "submitApiKey" => self.submit_api_key(&id, &provider, msg.get("key").and_then(Value::as_str), false),
            "useEnvApiKey" => self.submit_api_key(&id, &provider, None, true),
            "addNew" => {
                let prefer_existing = msg["preferExisting"].as_bool().unwrap_or(false);
                match provider.as_str() {
                    "claude" => self.connect("claude", None, prefer_existing),
                    "codex" => self.connect("codex", None, prefer_existing),
                    crate::antigravity::PROVIDER => self.connect(crate::antigravity::PROVIDER, None, prefer_existing),
                    "copilot" => self.connect("copilot", None, prefer_existing),
                    "cursor" => self.connect("cursor", None, prefer_existing),
                    "grok" => self.connect("grok", None, prefer_existing),
                    "gemini" => self.connect("gemini", None, prefer_existing),
                    "windsurf" => self.connect("windsurf", None, prefer_existing),
                    "jetbrains" => self.connect("jetbrains", None, prefer_existing),
                    "kiro" => self.connect("kiro", None, prefer_existing),
                    "openrouter" | "deepseek" | "kimi" | "zai" => self.open_api_key_login(&provider, None),
                    _ => {}
                }
            }
            "openInstall" => {
                if let Some(url) = api_keys::settings_url(&provider) {
                    fx.push(Effect::Open(url.into()));
                } else {
                    let selected = if crate::engine::ProviderId::of(&provider).is_some() { provider.as_str() }
                        else { self.install_help.as_deref().unwrap_or("") };
                    match selected {
                    "claude" => fx.push(Effect::Open("https://code.claude.com/docs/en/setup#install-claude-code".into())),
                    "codex" => fx.push(Effect::Open("https://developers.openai.com/codex/cli".into())),
                    crate::antigravity::PROVIDER => fx.push(Effect::Open(crate::antigravity::DOWNLOAD_URL.into())),
                    "copilot" => fx.push(Effect::Open("https://cli.github.com/".into())),
                    "cursor" => fx.push(Effect::Open("https://cursor.com/downloads".into())),
                    "grok" => fx.push(Effect::Open("https://x.ai/grok/build".into())),
                    "gemini" => fx.push(Effect::Open("https://github.com/google-gemini/gemini-cli".into())),
                    "windsurf" => fx.push(Effect::Open("https://devin.ai/download".into())),
                    "jetbrains" => fx.push(Effect::Open("https://www.jetbrains.com/ai/".into())),
                    "kiro" => fx.push(Effect::Open("https://kiro.dev/cli/".into())),
                    _ => {}
                } }
            }
            "loginCode" => {
                let code = msg.get("code").and_then(|c| c.as_str()).unwrap_or("").to_string();
                if let Some(s) = self.login.as_mut() {
                    if let Err(e) = s.submit_code(&code) {
                        self.last_error = Some(e);
                    }
                }
            }
            "loginOpen" => {
                if let Some(url) = self.login.as_ref().and_then(|s| s.view().url.clone()).filter(|u| u.starts_with("https://")) {
                    fx.push(Effect::Open(url));
                }
            }
            "loginCancel" => {
                self.cancel_api_key_login();
                self.cancel_connection();
                self.drop_unfinished_new();
                fx.push(Effect::Redraw);
            }
            "pref" => {
                let key = msg.get("key").and_then(|k| k.as_str()).unwrap_or("").to_string();
                let value = msg.get("value").cloned().unwrap_or(Value::Null);
                fx.extend(self.set_pref(&key, value));
            }
            "account" => {
                let field = msg.get("field").and_then(|f| f.as_str()).unwrap_or("").to_string();
                let value = msg.get("value").cloned().unwrap_or(Value::Null);
                self.edit_accounts(|list| {
                    if let Some(a) = list.iter_mut().find(|a| a.id == id) {
                        match field.as_str() {
                            "label" => a.label = value.as_str().unwrap_or("").trim().chars().take(24).collect(),
                            _ => {}
                        }
                    }
                    Ok(())
                });
                fx.push(Effect::Redraw);
            }
            "remove" => {
                self.remove_account(&id, accounts::save);
                fx.push(Effect::Redraw);
            }
            "removeInactiveProfile" => self.remove_inactive_profile(&id),
            "restoreInactiveProfile" => self.restore_inactive_profile(&id),
            "reorder" => {
                // 끌어서 바꾼 계정 순서 (위젯·메뉴 막대·알림 화면도 이 순서)
                let ids: Vec<String> = msg
                    .get("ids")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                if !ids.is_empty()
                    && self.edit_accounts(|list| {
                        reorder(list, &ids);
                        Ok(())
                    })
                {
                    if let Some(snap) = self.snap.as_mut() {
                        engine::sort_by_order(&mut snap.providers, &ids);
                    }
                    fx.push(Effect::Redraw);
                }
            }
            "testNotify" => fx.push(Effect::Notify(
                crate::tr!("사용량 알림", "Usage alert").into(),
                crate::tr!(
                    "알림 미리 보기 · Claude 5시간 한도의 80% 사용. 이 속도면 오후 4시 20분에 한도 도달.",
                    "Preview · Claude 5-hour limit 80% used. At this pace, limit expected at 4:20 PM."
                )
                .into(),
            )),
            // Antigravity 계정 카드: 앱이 꺼져 있을 때 쓰는 agy CLI 설치 안내
            "openGuide" => if provider == crate::antigravity::PROVIDER {
                fx.push(Effect::Open(crate::antigravity::CLI_GUIDE_URL.into()));
            },
            "openUsage" => match provider.as_str() {
                "claude" => fx.push(Effect::Open(USAGE_URL_CLAUDE.into())),
                "codex" => fx.push(Effect::Open(USAGE_URL_CODEX.into())),
                crate::antigravity::PROVIDER => fx.push(Effect::OpenAntigravity),
                "copilot" => fx.push(Effect::Open("https://github.com/settings/copilot".into())),
                "cursor" => fx.push(Effect::Open("https://cursor.com/dashboard?tab=usage".into())),
                "grok" => fx.push(Effect::Open("https://console.x.ai/".into())),
                "gemini" => fx.push(Effect::Open("https://console.cloud.google.com/gemini".into())),
                "windsurf" => fx.push(Effect::Open("https://app.devin.ai/settings/plans".into())),
                "jetbrains" => fx.push(Effect::Open("https://account.jetbrains.com/".into())),
                "kiro" => fx.push(Effect::Open("https://app.kiro.dev/".into())),
                "openrouter" | "deepseek" | "kimi" | "zai" => fx.push(Effect::Open(api_keys::settings_url(&provider).expect("API key URL").into())),
                _ => {}
            },
            "installCopy" => {
                if crate::location::current().is_some() {
                    fx.push(Effect::InstallCopy);
                }
            }
            "openFolder" => {
                let dir = config::config_dir();
                let _ = std::fs::create_dir_all(&dir);
                fx.push(Effect::Open(dir.to_string_lossy().into_owned()));
            }
            "openConfig" => match config::ensure_file() {
                Ok(p) => fx.push(Effect::OpenText(p)),
                Err(e) => self.last_error = Some(crate::tr!(format!("설정 파일 만들기 실패: {e}"), format!("Failed to create the config file: {e}"))),
            },
            "openNotifySettings" => fx.push(Effect::OpenNotifySettings),
            // macOS 집중 모드 설정 (허용된 앱에 usAgI 추가)
            "openFocusSettings" if self.platform.name == "mac" => {
                fx.push(Effect::Open("x-apple.systempreferences:com.apple.Focus-Settings.extension".into()))
            }
            "checkUpdate" => fx.extend(self.check_update(true)),
            "installUpdate" => fx.extend(self.install_update()),
            // 고른 버전 설치 (설치 확인 창에서): 지난 확인의 버전 목록에 있는 버전만
            "installVersion" => return self.install_version(&id),
            "openRelease" => {
                let url = self
                    .update
                    .latest
                    .as_ref()
                    .map(|r| r.page.clone())
                    .filter(|p| p.starts_with("https://github.com/"))
                    .unwrap_or_else(|| update::releases_page(self.platform.repo));
                fx.push(Effect::Open(url));
            }
            _ => {}
        }
        fx.push(Effect::Push);
        fx
    }

    /// 화면 위젯을 끌어다 놓은 자리 저장
    pub fn move_screen_widget(&mut self, spot: &crate::screen_widget::Spot) {
        let previous = self.notices.state.clone();
        self.notices.state.set_pref("screenWidgetAt", spot.json());
        self.save_settings(previous);
    }

    /// 하나씩 보는 위젯을 다음 계정으로. `ids`는 이 위젯에 표시하는 계정. 넘길 계정이 없으면 빈 목록
    pub fn turn_account(&mut self, target: Target, ids: &[String]) -> Vec<Effect> {
        let previous = self.notices.state.clone();
        if !crate::widget_graphs::turn(&mut self.notices.state, target, ids) {
            return Vec::new();
        }
        self.save_settings(previous);
        vec![Effect::Redraw, Effect::Push]
    }

    /// 하나씩 보는 화면 위젯에서 누른 아이콘의 계정으로
    pub fn go_to_account(&mut self, target: Target, ids: &[String], to: usize) -> Vec<Effect> {
        let previous = self.notices.state.clone();
        if !crate::widget_graphs::go(&mut self.notices.state, target, ids, to) {
            return Vec::new();
        }
        self.save_settings(previous);
        vec![Effect::Redraw, Effect::Push]
    }

    /// 설정 하나 바꾸기 (값 확인 후 저장)
    pub fn set_pref(&mut self, key: &str, value: Value) -> Vec<Effect> {
        self.draft = None;
        let previous = self.notices.state.clone();
        let was_beta = self.beta_updates();
        let mut effects = self.set_pref_inner(key, value);
        if self.notices.state.0 != previous.0 {
            if !self.save_settings(previous) {
                return vec![Effect::Redraw, Effect::Push];
            }
            if matches!(key, "refresh" | "poll") {
                self.engine.refresh();
            }
            if key == "locale" {
                self.notices.state.apply_locale();
            }
            if key == "history" {
                self.history_switched();
            }
            if self.beta_updates() != was_beta {
                effects.extend(self.beta_switched());
            }
        }
        effects
    }

    fn set_pref_inner(&mut self, key: &str, value: Value) -> Vec<Effect> {
        let st = &mut self.notices.state;
        let one_of = |v: &Value, allowed: &[&str]| v.as_str().filter(|s| allowed.contains(s)).map(|s| json!(s));
        match key {
            "autostart" => return vec![Effect::SetAutostart(value.as_bool().unwrap_or(false)), Effect::Push],
            // 분 단위 정수 1~60 (설정 창: 1·3·5·10·15분 또는 직접 입력). 숫자가 아니면 무시
            "refresh" => {
                let Some(m) = value.as_f64().filter(|m| m.is_finite()) else { return vec![Effect::Push] };
                st.set_pref("refresh_minutes", json!(m.round().clamp(1.0, 60.0)));
            }
            "poll" => {
                st.set_pref("poll", json!(value.as_f64().unwrap_or(3.0).clamp(1.0, 60.0)));
            }
            // 위젯 막대 길이 (논리 px, 남은 시간 표시일 때의 길이). "default"·null이면 기본(예전 고정 길이)으로.
            // 0이면 길이는 두고 막대를 끔, 길이를 정하면 켬
            "barPx" | "screenWidgetBarPx" => {
                let bars = if key == "barPx" { Target::Bar } else { Target::Screen }.keys().bars;
                let off = value.as_f64() == Some(0.0);
                if off || (!value.is_null() && !st.pref_bool(bars, true)) {
                    st.set_pref(bars, json!(!off));
                }
                match widget_look::bar_pixels(&value) {
                    _ if off => {}
                    Some(v) => st.set_pref(key, json!(v)),
                    None => {
                        if let Some(p) = st.0.get_mut("prefs").and_then(|p| p.as_object_mut()) {
                            p.remove(key);
                        }
                    }
                }
            }
            // 언어: 시스템(기본) / 한국어 / 영어. 위젯·메뉴·알림 문구도 바뀌므로 다시 그림
            "locale" => {
                if let Some(v) = one_of(&value, &["system", "ko", "en"]) {
                    st.set_pref(key, v);
                    return vec![Effect::PlatformPref(key.into()), Effect::Redraw, Effect::Push];
                }
                return Vec::new();
            }
            // 로고 색: 자동(라이트·다크 모드를 따름) / 흰색 / 검은색. 작업 표시줄 단추·제목 표시줄·알림 아이콘
            "logo" => {
                if let Some(v) = one_of(&value, &["auto", "white", "ink"]) {
                    st.set_pref(key, v);
                    return vec![Effect::PlatformPref(key.into()), Effect::Push];
                }
                return Vec::new();
            }
            // 사용량 기록: 기본 꺼짐. 끄면 더 적지 않음 (지우기는 clearHistory)
            "history" => {
                if let Some(v) = value.as_bool() {
                    st.set_pref(key, json!(v));
                }
                return vec![Effect::Push];
            }
            "historyRetention" => {
                if let Some(v) = one_of(&value, &["30d", "90d", "1y", "all"]) { st.set_pref(key, v); }
                return vec![Effect::Push];
            }
            // 기록 페이지 보기: 기간, 계정(등록된 계정만, 바꾸면 그래프는 그 계정의 첫 그래프), 그래프 이름, 선·막대,
            // 사용량·남은 양
            "historyRange" | "historyBasis" => {
                let allowed: &[&str] = match key {
                    "historyRange" => &["cycle", "24h", "7d", "30d", "90d", "1y", "all", "custom"],
                    _ => &["used", "left"],
                };
                if let Some(v) = one_of(&value, allowed) {
                    // 직접 지정을 처음 고르면 지금 시간 칸까지 24시간부터
                    if v == "custom" {
                        let now = time::now();
                        let retention = history_retention(st);
                        let oldest = if retention == crate::history::Retention::Unlimited {
                            self.history.oldest_stored_point(retention, now)
                        } else {
                            None
                        };
                        if history_span_with_oldest(st, now, oldest).is_none() {
                            let (from, to) = crate::history::default_span(now);
                            st.set_pref("historyFrom", json!(from));
                            st.set_pref("historyTo", json!(to));
                        }
                    }
                    st.set_pref(key, v);
                }
                return vec![Effect::Push];
            }
            // 직접 지정 기간 ("<시작>:<끝>" 또는 "from|to:<며칠 전>:<시>"). 한 번에 확인해 저장하고 기간을 직접 지정으로
            "historySpan" => {
                let now = time::now();
                let retention = history_retention(st);
                let oldest = if retention == crate::history::Retention::Unlimited {
                    self.history.oldest_stored_point(retention, now)
                } else {
                    None
                };
                let current = history_span_with_oldest(st, now, oldest).unwrap_or_else(|| crate::history::default_span(now));
                if let Some((from, to)) = value.as_str().and_then(|text| crate::history::span_input_with_oldest(text, current, now, retention, oldest)) {
                    st.set_pref("historyFrom", json!(from));
                    st.set_pref("historyTo", json!(to));
                    st.set_pref("historyRange", json!("custom"));
                }
                return vec![Effect::Push];
            }
            // 그래프의 마일스톤 (한도 리셋, 리필권 사용, 쿠폰·크레딧 사용, 알림 기준선): 기본 켜짐
            "historyMsReset" | "historyMsRefill" | "historyMsCoupon" | "historyMsAlerts" => {
                if let Some(v) = value.as_bool() {
                    st.set_pref(key, json!(v));
                }
                return vec![Effect::Push];
            }
            "historyAccount" => {
                let id = value.as_str().unwrap_or("");
                if id.is_empty() || accounts::load(st).iter().any(|a| a.id == id) {
                    st.set_pref(key, json!(id));
                    if let Some(prefs) = st.0.get_mut("prefs").and_then(|p| p.as_object_mut()) {
                        prefs.remove("historyMeter");
                        prefs.remove("historyMeters");
                        prefs.remove("historyCycleMeter");
                    }
                }
                return vec![Effect::Push];
            }
            "historyMeter" => {
                if let Some(v) = value.as_str().filter(|v| v.chars().count() <= 64 && !v.chars().any(char::is_control)) {
                    st.set_pref(key, json!(v));
                    st.set_pref("historyMeters", json!([v]));
                }
                return vec![Effect::Push];
            }
            "historyMeterToggle" => {
                if let Some(key) = value.as_str().filter(|v| v.chars().count() <= 64 && !v.chars().any(char::is_control)) {
                    let opts = history_options(st, time::now(), None);
                    let page = self.history.view_with(&accounts::load(st), &opts, history_retention(st), time::now());
                    let available: Vec<String> = page["meters"].as_array().into_iter().flatten()
                        .filter_map(|m| m["key"].as_str().map(str::to_owned)).collect();
                    if available.iter().any(|m| m == key) {
                        let mut selected: Vec<String> = page["selectedMeters"].as_array().into_iter().flatten()
                            .filter_map(|m| m.as_str().map(str::to_owned)).collect();
                        if selected.contains(&key.to_owned()) {
                            if selected.len() > 1 { selected.retain(|m| m != key); }
                        } else {
                            selected.push(key.to_owned());
                        }
                        selected.sort_by_key(|m| available.iter().position(|v| v == m).unwrap_or(usize::MAX));
                        st.set_pref("historyMeter", json!(selected[0]));
                        st.set_pref("historyMeters", json!(selected));
                    }
                }
                return vec![Effect::Push];
            }
            // 그래프를 겹쳐 볼 때 이번 주기의 기준 그래프 (고른 그래프만). 기준을 고르면 기간도 이번 주기로
            "historyCycleMeter" => {
                if let Some(key) = value.as_str().filter(|v| v.chars().count() <= 64 && !v.chars().any(char::is_control)) {
                    let now = time::now();
                    let opts = history_options(st, now, None);
                    let page = self.history.view_with(&accounts::load(st), &opts, history_retention(st), now);
                    if page["selectedMeters"].as_array().is_some_and(|s| s.iter().any(|m| m.as_str() == Some(key))) {
                        st.set_pref("historyCycleMeter", json!(key));
                        st.set_pref("historyRange", json!("cycle"));
                    }
                }
                return vec![Effect::Push];
            }
            // 설정 창 테마: 기본은 시스템 설정을 따름
            "theme" => {
                if let Some(v) = one_of(&value, &["system", "light", "dark"]) {
                    st.set_pref(key, v);
                }
                return vec![Effect::Push];
            }
            "mode" | "screenWidgetMode" => {
                if let Some(v) = one_of(&value, &["percent", "time", "both"]) {
                    st.set_pref(key, v);
                }
            }
            "valueOrder" | "screenWidgetOrder" => {
                if let Some(v) = one_of(&value, &["percent", "time"]) {
                    st.set_pref(key, v);
                }
            }
            "menubarRows" | "screenWidgetRows" => {
                if let Some(v) = value.as_f64().filter(|v| (1.0..=crate::widget_graphs::MAX_LINES as f64).contains(v)) {
                    st.set_pref(key, json!(v.round()));
                }
            }
            // 위젯 글자 색: 기본 / AI 플랫폼 대표 색 / 직접 입력한 색
            "menubarInk" | "screenWidgetInk" => {
                if let Some(v) = value.as_str().and_then(ui::ink_value) {
                    st.set_pref(key, json!(v));
                }
            }
            "basis" => {
                // 전체 기준: "기본값"으로 둔 그래프에 모두 적용 (따로 고른 그래프는 그대로)
                if let Some(v) = one_of(&value, &["used", "left"]) {
                    st.set_pref(key, v);
                }
            }
            "tired" => {
                if let Some(v) = value.as_f64() {
                    st.set_pref(key, json!(v.clamp(1.0, 99.0)));
                }
            }
            "notify" | "autoUpdate" | "rabbit" | "usageNotify" | "expiryNotify" | "bars" | "screenWidgetBars" => {
                if let Some(v) = value.as_bool() {
                    st.set_pref(key, json!(v));
                }
            }
            // 베타(미리보기) 릴리스도 받기. 바뀐 뒤의 확인·정리는 beta_switched
            update::BETA_PREF => {
                if let Some(v) = value.as_bool() {
                    st.set_pref(key, json!(v));
                }
                return vec![Effect::Push];
            }
            // 플랫폼 전용 (Windows 위젯 위치·모니터, 중요 알림)
            "widget" | "urgent" | "screenWidget" => {
                if let Some(v) = value.as_bool() {
                    st.set_pref(key, json!(v));
                    return vec![Effect::PlatformPref(key.into()), Effect::Redraw, Effect::Push];
                }
            }
            "screenWidgetLock" => {
                if let Some(v) = value.as_bool() {
                    st.set_pref(key, json!(v));
                    return vec![Effect::PlatformPref("screenWidget".into()), Effect::Redraw, Effect::Push];
                }
            }
            // 화면 위젯을 처음 위치로 (옮긴 자리는 move_screen_widget이 저장)
            "screenWidgetAt" => {
                if let Some(prefs) = st.0.get_mut("prefs").and_then(|p| p.as_object_mut()) {
                    prefs.remove(key);
                }
                return vec![Effect::PlatformPref("screenWidget".into()), Effect::Redraw, Effect::Push];
            }
            // 화면 위젯은 모든 계정을 옆으로 놓을 수도 있음
            "widgetView" | "screenWidgetView" => {
                if let Some(v) = one_of(&value, if key == "widgetView" { &["all", "one"] } else { &["all", "across", "one"] }) {
                    st.set_pref(key, v);
                }
            }
            "screenWidgetSize" => {
                if let Some(v) = value.as_f64().filter(|v| v.is_finite()) {
                    st.set_pref(key, json!(crate::screen_widget::checked_size(v)));
                }
            }
            "screenWidgetBack" => {
                if let Some(v) = value.as_str().and_then(crate::screen_widget::back_value) {
                    st.set_pref(key, json!(v));
                }
            }
            "screenWidgetOpacity" => {
                if let Some(v) = value.as_f64().filter(|v| v.is_finite()) {
                    st.set_pref(key, json!(crate::screen_widget::opacity_percent(v)));
                }
            }
            "side" | "monitor" => {
                let v = if key == "side" { one_of(&value, &["left", "right"]) } else { crate::monitors::checked(&value) };
                if let Some(v) = v {
                    st.set_pref(key, v);
                    return vec![Effect::PlatformPref(key.into()), Effect::Redraw, Effect::Push];
                }
            }
            _ => return Vec::new(),
        }
        vec![Effect::Redraw, Effect::Push]
    }

    // -------------------------------------------------------------- 계정·로그인

    fn edit_accounts(&mut self, f: impl FnOnce(&mut Vec<Account>) -> Result<(), String>) -> bool {
        let mut list = accounts::load(&self.notices.state);
        if let Err(e) = f(&mut list) {
            self.last_error = Some(e);
            return false;
        }
        if !self.store_accounts(&list) {
            return false;
        }
        self.engine.refresh();
        true
    }

    fn store_accounts(&mut self, list: &[Account]) -> bool {
        match accounts::save(&mut self.notices.state, list) {
            Ok(()) => true,
            Err(e) => {
                self.set_error(account_save_error(&e));
                false
            }
        }
    }

    /// 가능한 Claude 계정을 연결하고, 앱이나 프로필이 바뀌면 브리지 명령을 갱신.
    /// 이 위치(내려받기·임시 폴더)로는 걸 수 없는데 브리지가 가리키는 exe가 없어졌으면 원래 상태 표시줄로 되돌림
    fn ensure_links(&mut self, target: Option<&str>) {
        let Ok(exe) = std::env::current_exe() else { return };
        let mut list = accounts::load(&self.notices.state);
        let mut updated = Vec::new();
        let mut unlinked = false;
        for (index, a) in list.iter_mut().enumerate() {
            if target.is_some_and(|id| a.id != id) {
                continue;
            }
            if !accounts::needs_link(a, &exe) {
                if accounts::bridge_missing(a) {
                    unlinked |= accounts::unlink(a).is_ok();
                }
                continue;
            }
            let before = (a.chain.clone(), a.statusline_original.clone());
            if accounts::link(a, &exe).is_ok() && (a.chain.as_ref(), a.statusline_original.as_ref()) != (before.0.as_ref(), before.1.as_ref()) {
                updated.push(index);
            }
        }
        if (unlinked || !updated.is_empty()) && !self.store_accounts(&list) {
            for index in updated {
                if let Err(error) = accounts::unlink(&mut list[index]) {
                    let prior = self.last_error.as_deref().unwrap_or_default();
                    self.set_error(format!("{prior} · {error}"));
                }
            }
        }
    }

    fn open_api_key_login(&mut self, provider: &str, id: Option<&str>) {
        if !api_keys::is_api_key(provider) { return; }
        self.cancel_connection();
        self.drop_unfinished_new();
        self.cancel_api_key_login();
        self.api_key_login = Some(ApiKeyLogin {
            id: id.map(str::to_owned).unwrap_or_else(|| format!("pending-{provider}")),
            provider: provider.into(),
            message: crate::tr!("API 키 입력", "API key entry").into(),
            failed: false,
            key_busy: false,
            generation: self.api_key_generation,
        });
    }

    fn cancel_api_key_login(&mut self) {
        self.api_key_generation = self.api_key_generation.wrapping_add(1);
        self.api_key_login = None;
        self.api_key_result = None;
    }

    fn submit_api_key(&mut self, id: &str, provider: &str, input: Option<&str>, env: bool) {
        let Some(login) = self.api_key_login.as_mut().filter(|login| login.id == id && login.provider == provider) else { return };
        let raw = if env {
            let name = api_keys::env_var(provider).expect("API key env var");
            match std::env::var(name) {
                Ok(value) => value,
                Err(_) => {
                    login.failed = true;
                    login.key_busy = false;
                    login.message = crate::tr!("환경 변수에 API 키 없음", "No API key in environment variable").into();
                    return;
                }
            }
        } else { input.unwrap_or_default().to_owned() };
        let raw = crate::secret_store::Sensitive(raw.into_bytes());
        let key = match crate::secret_store::validate_key(std::str::from_utf8(&raw.0).unwrap_or_default()) {
            Ok(key) => key,
            Err(message) => {
                login.failed = true;
                login.key_busy = false;
                login.message = message.into();
                return;
            }
        };
        self.api_key_generation = self.api_key_generation.wrapping_add(1);
        login.generation = self.api_key_generation;
        login.failed = false;
        login.key_busy = true;
        login.message = crate::tr!("키 유효성 확인 중…", "Verifying API key…").into();
        let (tx, rx) = mpsc::channel();
        let id = id.to_owned();
        let provider = provider.to_owned();
        let generation = self.api_key_generation;
        let validation_key = crate::secret_store::Sensitive(key.into_bytes());
        let source = if env { ApiKeySource::Env } else { ApiKeySource::Secret(crate::secret_store::Sensitive(validation_key.0.clone())) };
        match std::thread::Builder::new().name("usagi-api-key".into()).spawn(move || {
            let raw = std::str::from_utf8(&validation_key.0).unwrap_or_default();
            #[cfg(feature = "mock")]
            let usage = { let _ = raw; Ok(api_keys::mock_usage(&provider)) };
            #[cfg(not(feature = "mock"))]
            let usage = api_keys::fetch_usage(&provider, raw);
            let _ = tx.send(ApiKeyResult { id, provider, generation, source, usage });
        }) {
            Ok(_) => self.api_key_result = Some(rx),
            Err(_) => {
                login.failed = true;
                login.key_busy = false;
                login.message = crate::tr!("서버 연결 오류", "Server connection error").into();
            }
        }
    }

    fn poll_api_key(&mut self) -> bool {
        let result = match self.api_key_result.as_ref().map(Receiver::try_recv) {
            Some(Ok(result)) => result,
            Some(Err(TryRecvError::Disconnected)) => {
                self.api_key_result = None;
                if let Some(login) = self.api_key_login.as_mut() {
                    login.key_busy = false;
                    login.failed = true;
                    login.message = api_keys::Error::Connection.message().into();
                    return true;
                }
                return false;
            }
            _ => return false,
        };
        self.api_key_result = None;
        let Some(login) = self.api_key_login.as_mut().filter(|login| login.id == result.id && login.provider == result.provider && login.generation == result.generation) else { return false };
        let usage = match result.usage {
            Ok(usage) => usage,
            Err(error) => {
                login.key_busy = false;
                login.failed = true;
                login.message = error.message().into();
                return true;
            }
        };
        let mut list = accounts::load(&self.notices.state);
        let existing = list.iter().position(|account| account.id == result.id && account.provider == result.provider);
        if existing.is_none() && result.id != format!("pending-{}", result.provider) { return false; }
        let id = existing.map(|index| list[index].id.clone()).unwrap_or_else(|| accounts::new_id(&result.provider, &list));
        let old_mode = existing.and_then(|index| list[index].key_mode.clone());
        let previous_secret = if old_mode.as_deref() == Some("secret") && matches!(&result.source, ApiKeySource::Secret(_)) {
            match crate::secret_store::load(&id) {
                Ok(secret) => secret,
                Err(_) => {
                    login.key_busy = false;
                    login.failed = true;
                    login.message = crate::tr!("이전 암호화 키 읽기 실패", "Could not read previous encrypted key").into();
                    return true;
                }
            }
        } else { None };
        let (mode, hint) = match &result.source {
            ApiKeySource::Secret(key) => {
                let raw = std::str::from_utf8(&key.0).expect("validated API key");
                if crate::secret_store::save(&id, raw).is_err() {
                    login.key_busy = false;
                    login.failed = true;
                    login.message = crate::tr!("암호화 저장 실패", "Encrypted storage error").into();
                    return true;
                }
                ("secret", Some(crate::secret_store::mask_hint(raw)))
            }
            ApiKeySource::Env => ("env", None),
        };
        if let Some(index) = existing {
            list[index].key_mode = Some(mode.into());
            list[index].key_hint = hint;
            list[index].revision = accounts::new_revision();
        } else {
            list.push(Account {
                id: id.clone(), provider: result.provider, dir: "api-key".into(),
                label: String::new(), show: true, chain: None, revision: accounts::new_revision(),
                statusline_original: None, identity: None, key_mode: Some(mode.into()), key_hint: hint,
            });
        }
        if !self.store_accounts(&list) {
            let rollback = if mode != "secret" { Ok(()) }
                else if let Some(previous) = previous_secret { crate::secret_store::save(&id, &previous) }
                else { crate::secret_store::delete(&id) };
            if let Some(login) = self.api_key_login.as_mut() {
                login.key_busy = false;
                login.failed = true;
                login.message = if rollback.is_ok() { crate::tr!("계정 설정 저장 실패", "Could not save account settings").into() }
                    else { crate::tr!("계정 설정 저장 및 암호화 키 복원 실패", "Could not save account settings or restore the encrypted key").into() };
            }
            return true;
        }
        if mode == "env" && old_mode.as_deref() == Some("secret") && crate::secret_store::delete(&id).is_err() {
            self.set_error(crate::tr!("이전 암호화 키 삭제 실패", "Could not delete the previous encrypted key"));
        }
        api_keys::clear_invalid(&id);
        if crate::provider_quota::save(&list.iter().find(|account| account.id == id).expect("saved account").usage_key(), &usage).is_err() {
            self.set_error(crate::tr!("사용량 저장 실패", "Could not save usage"));
        }
        self.api_key_login = None;
        self.engine.refresh();
        self.engine.check_logins();
        self.engine.probe_now(Some(id));
        true
    }

    fn connect(&mut self, provider: &'static str, id: Option<String>, prefer_existing: bool) {
        self.cancel_connection();
        if self.pending_new.as_ref().is_some_and(|a| Some(a.id.as_str()) != id.as_deref()) {
            self.drop_unfinished_new();
        }
        match Connection::start(provider, id, &accounts::load(&self.notices.state), prefer_existing) {
            Ok(connection) => self.connecting = Some(connection),
            Err(e) => self.set_error(crate::tr!(format!("계정 연결 준비 실패: {e}"), format!("Failed to prepare the account connection: {e}"))),
        }
    }

    fn cancel_connection(&mut self) {
        self.connecting = None;
        // Signing in may have finished just before the user clicked cancel.
        // Process a successful exit before deciding which profile to discard.
        self.poll_login(time::now());
        if let Some(mut login) = self.login.take() {
            login.cancel();
        }
    }

    fn poll_connection(&mut self, effects: &mut Vec<Effect>) {
        let Some(connection) = self.connecting.as_ref() else { return };
        let Some(result) = connection.next() else { return };
        let attempt = self.connecting.take().expect("connection attempt");
        match result {
            Ok(destination) => self.finish_connection(attempt.provider, attempt.account_id.as_deref(), destination),
            Err(error) => self.set_error(error),
        }
        if self.login.is_none() {
            self.drop_unfinished_new();
        }
        effects.extend([Effect::Redraw, Effect::Push]);
    }

    fn finish_connection(&mut self, provider: &str, target: Option<&str>, destination: Destination) {
        // Antigravity 다시 로그인: 카드는 그대로 두고 로그인 상태와 사용량을 바로 다시 확인
        if let (crate::antigravity::PROVIDER | "copilot" | "cursor" | "grok" | "gemini" | "windsurf" | "jetbrains" | "kiro", Some(id), Destination::Existing { .. }) = (provider, target, &destination) {
            self.engine.check_logins();
            self.engine.probe_now(Some(id.to_owned()));
            return;
        }
        let mut list = accounts::load(&self.notices.state);
        let program = match destination {
            Destination::Existing { profile, program } => {
                if let Some(program) = program {
                    login::remember_program(provider, program);
                }
                if list.iter().any(|account| login::same_dir(&account.path(), Some(profile.clone()))) {
                    self.set_error(crate::tr!("이미 연결된 프로필", "Profile already connected"));
                    return;
                }
                let archived_id = profile.file_name().and_then(|name| name.to_str()).filter(|name| {
                    !list.iter().any(|account| account.id == *name)
                        && self.inactive_profiles.contains(&profile)
                        && accounts::validate_managed_profile(&profile).is_ok()
                });
                let identity = login::file_status(provider, &profile).as_ref().and_then(login::Identity::from_status);
                let acc = Account {
                    id: archived_id.map(str::to_owned).unwrap_or_else(|| accounts::new_id(provider, &list)),
                    provider: provider.into(),
                    dir: profile.to_string_lossy().into(),
                    label: String::new(),
                    show: true,
                    chain: None,
                    revision: accounts::new_revision(),
                    statusline_original: None,
                    identity,
                    key_mode: None,
                    key_hint: None,
                };
                let id = acc.id.clone();
                list.push(acc);
                if !self.store_accounts(&list) {
                    return;
                }
                if archived_id.is_some() {
                    accounts::unmark_profile(&profile);
                }
                self.ensure_links(Some(&id));
                self.reload_inactive_profiles();
                self.engine.check_logins();
                self.engine.refresh();
                self.engine.probe_now(Some(id));
                return;
            }
            Destination::SignIn(program) => program,
            Destination::NeedsCli => {
                let cli = login::cli_name(provider);
                self.set_error(crate::tr!(
                    format!("{cli} 설치 필요 · 설치 후 다시 연결"),
                    format!("{cli} required · Install it, then reconnect")
                ));
                self.install_help = Some(provider.to_owned());
                return;
            }
        };
        let fresh = target.is_none();
        let acc = if let Some(id) = target {
            let Some(acc) = list.iter().chain(&self.pending_new).find(|a| a.id == id).cloned() else { return };
            acc
        } else {
            match accounts::create_profile(provider, &list) {
                Ok(acc) => acc,
                Err(e) => {
                    self.set_error(crate::tr!(format!("새 계정 폴더 만들기 실패: {e}"), format!("Failed to create the new account folder: {e}")));
                    return;
                }
            }
        };
        if accounts::is_managed(&acc) {
            let protection = accounts::validate_managed_profile(&acc.path()).and_then(|()| accounts::protect_profiles());
            if let Err(error) = protection {
                self.set_error(crate::tr!(
                    format!("프로필 권한 설정 실패 ({error})"),
                    format!("Could not protect profile folder ({error})")
                ));
                if fresh { self.delete_profile_async(acc.path()); }
                return;
            }
        }
        match LoginSession::start_with(&acc, &program) {
            Ok(session) => {
                login::remember_program(provider, program);
                self.login = Some(session);
                self.login_finished_at = None;
                self.last_login_poll = 0.0;
                if fresh {
                    self.pending_new = Some(acc);
                }
            }
            Err(e) => {
                self.set_error(crate::tr!(format!("공식 로그인 시작 실패: {e}"), format!("Failed to start the official sign-in: {e}")));
                if fresh {
                    self.delete_profile_async(acc.path());
                }
            }
        }
    }

    /// 계정 id로 공식 로그인 시작 (메뉴 막대·설정 화면의 "로그인")
    pub fn login_account(&mut self, id: &str) {
        if let Some(acc) = accounts::load(&self.notices.state).into_iter().chain(self.pending_new.clone()).find(|a| a.id == id) {
            match acc.provider.as_str() {
                "claude" => self.connect("claude", Some(id.into()), false),
                "codex" => self.connect("codex", Some(id.into()), false),
                // 로그인 창(Antigravity 앱)을 열고 로그인하면 카드에 반영
                crate::antigravity::PROVIDER => self.connect(crate::antigravity::PROVIDER, Some(id.into()), false),
                "copilot" => self.connect("copilot", Some(id.into()), false),
                "cursor" => self.connect("cursor", Some(id.into()), false),
                "grok" => self.connect("grok", Some(id.into()), false),
                "gemini" => self.connect("gemini", Some(id.into()), false),
                "windsurf" => self.connect("windsurf", Some(id.into()), false),
                "jetbrains" => self.connect("jetbrains", Some(id.into()), false),
                "kiro" => self.connect("kiro", Some(id.into()), false),
                "openrouter" | "deepseek" | "kimi" | "zai" => self.open_api_key_login(&acc.provider, Some(id)),
                _ => {}
            }
        }
    }

    /// 로그인 진행 상황 확인. 화면이 바뀌었으면 true.
    fn poll_login(&mut self, now: f64) -> bool {
        let Some(s) = self.login.as_mut() else { return false };
        let before = s.view().clone();
        let view = s.poll().clone();
        let identity = s.verified_status.as_ref().and_then(login::Identity::from_status);
        let mut linked = false;
        if view.done.is_some() && self.login_finished_at.is_none() {
            self.login_finished_at = Some(now);
            if view.done == Some(true) {
                if let Some(mut account) = self.pending_new.take() {
                    account.identity = identity;
                    let path = account.path();
                    if !self.edit_accounts(|accounts| {
                        accounts.push(account);
                        Ok(())
                    }) {
                        self.login = None;
                        self.reload_inactive_profiles();
                        return true;
                    }
                    accounts::unmark_profile(&path);
                    self.reload_inactive_profiles();
                } else {
                    let _guard = accounts::lock_changes();
                    let mut previous = None;
                    if !self.edit_accounts(|list| {
                        if let Some(account) = list.iter_mut().find(|a| a.id == view.account_id) {
                            previous = Some(account.clone());
                            account.revision = accounts::new_revision();
                            account.identity = identity;
                        }
                        Ok(())
                    }) {
                        self.login = None;
                        return true;
                    }
                    if let Some(account) = &previous {
                        ui::clear_usage(account);
                    }
                    if let Some(snap) = self.snap.as_mut() {
                        snap.retain_current(&accounts::load(&self.notices.state));
                    }
                }
                // 로그인한 계정의 사용량을 바로 받아 옴
                self.engine.probe_now(Some(view.account_id.clone()));
                linked = true;
            } else {
                self.drop_unfinished_new();
            }
            self.engine.check_logins();
            self.login_rechecks = LOGIN_RECHECKS;
            self.next_recheck = now + LOGIN_RECHECK_SECS;
        }
        if linked {
            self.ensure_links(Some(&view.account_id)); // 로그인 과정에서 CLI가 settings.json을 새로 썼을 수 있음
        }
        if let Some(t) = self.login_finished_at {
            if view.done == Some(true) && now - t > LOGIN_DONE_SHOW_SECS {
                self.login = None;
                return true;
            }
        }
        view != before
    }

    /// 등록까지 가지 않은 신규 로그인 프로필만 정리.
    fn drop_unfinished_new(&mut self) {
        if let Some(a) = self.pending_new.take() {
            self.delete_profile_async(a.path());
        }
    }

    fn is_fallback_profile(&self, path: &std::path::Path) -> bool {
        self.snap.as_ref().is_some_and(|snap| snap.logins.values().any(|login| {
            login.fallback.as_ref().is_some_and(|dir| login::same_dir(path, Some(PathBuf::from(dir))))
        }))
    }

    fn reload_inactive_profiles(&mut self) {
        let registered = accounts::load(&self.notices.state);
        self.inactive_profiles = accounts::managed_profiles(&accounts::profiles_dir()).into_iter().filter(|dir| {
            !registered.iter().chain(self.pending_new.iter()).any(|a| login::same_dir(dir, Some(a.path())))
                && !self.deleted_profiles.iter().any(|(path, _)| path == dir)
        }).collect();
    }

    fn remove_inactive_profile(&mut self, name: &str) {
        if self.connecting.is_some() { return; }
        self.reload_inactive_profiles();
        let Some(path) = self.inactive_profiles.iter().find(|dir| dir.file_name().and_then(|name| name.to_str()) == Some(name)).cloned()
        else { return };
        if self.is_fallback_profile(&path) {
            self.set_error(crate::tr!("다른 계정에서 사용 중인 프로필", "Profile in use by another account"));
            return;
        }
        self.delete_profile_async(path);
    }

    fn restore_inactive_profile(&mut self, name: &str) {
        if self.busy() { return; }
        self.reload_inactive_profiles();
        let Some(path) = self.inactive_profiles.iter().find(|dir| dir.file_name().and_then(|n| n.to_str()) == Some(name)).cloned()
        else { return };
        let provider = if name.starts_with("claude-") { "claude" } else { "codex" };
        match Connection::restore(provider, path) {
            Ok(connection) => self.connecting = Some(connection),
            Err(error) => self.set_error(error.to_string()),
        }
    }

    fn delete_profile_async(&mut self, path: PathBuf) {
        if let Err(e) = accounts::mark_profile_inactive(&path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                self.set_profile_delete_error(&path, &e);
            }
            self.reload_inactive_profiles();
            return;
        }
        self.queue_profile_deletion(path);
    }

    fn queue_profile_deletion(&mut self, path: PathBuf) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.deleted_profiles.push((path.clone(), rx));
        self.reload_inactive_profiles();
        std::thread::spawn(move || {
            let delete = || accounts::delete_managed_profile(&path).or_else(|e| {
                if e.kind() == std::io::ErrorKind::NotFound && !path.exists() { Ok(()) } else { Err(e) }
            });
            let mut result = delete();
            for millis in [40, 160, 500] {
                if !cfg!(windows) || !result.as_ref().is_err_and(|e| matches!(e.raw_os_error(), Some(5 | 32 | 33 | 145))) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(millis));
                result = delete();
            }
            if result.is_err() {
                let _ = accounts::mark_profile_inactive(&path);
            }
            let _ = tx.send(result);
        });
    }

    fn poll_profile_deletions(&mut self) -> bool {
        use std::sync::mpsc::TryRecvError;
        let mut error = None;
        let before = self.deleted_profiles.len();
        self.deleted_profiles.retain(|(path, result)| match result.try_recv() {
            Ok(Ok(())) => false,
            Ok(Err(e)) => { error = Some((path.clone(), e)); false }
            Err(TryRecvError::Empty) => true,
            Err(TryRecvError::Disconnected) => false,
        });
        if let Some((path, e)) = error {
            self.set_profile_delete_error(&path, &e);
        }
        if self.deleted_profiles.len() != before {
            self.reload_inactive_profiles();
            return true;
        }
        false
    }

    fn set_profile_delete_error(&mut self, path: &std::path::Path, e: &std::io::Error) {
        let path = path.display();
        self.set_error(crate::tr!(
            format!("프로필·로컬 기록 삭제 실패 ({path}: {e})"),
            format!("Could not delete the profile and local history ({path}: {e})")
        ));
    }

    fn remove_account(&mut self, id: &str, persist: impl FnOnce(&mut State, &[Account]) -> std::io::Result<()>) {
        let mut list = accounts::load(&self.notices.state);
        let Some(index) = list.iter().position(|a| a.id == id) else { return };
        let mut a = list.remove(index);
        let profile = a.path();
        let delete_profile = if accounts::is_managed(&a) && !list.iter().any(|other| login::same_dir(&profile, Some(other.path()))) {
            match accounts::validate_managed_profile(&profile) {
                Ok(()) => true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(e) => {
                    self.set_error(crate::tr!(format!("프로필 삭제 경로 확인 실패 ({e})"), format!("Could not verify the profile deletion path ({e})")));
                    return;
                }
            }
        } else { false };
        if self.connecting.as_ref().is_some_and(|c| c.account_id.as_deref() == Some(id)) {
            self.connecting = None;
        }
        if self.login.as_ref().is_some_and(|s| s.view().account_id == id) {
            if let Some(mut s) = self.login.take() {
                s.cancel();
            }
        }
        let marked = if delete_profile {
            match accounts::mark_profile_inactive(&a.path()) {
                Ok(created) => created,
                Err(e) => {
                    self.set_profile_delete_error(&a.path(), &e);
                    return;
                }
            }
        } else {
            false
        };
        let backup = if a.is_claude() && accounts::link_state(&a) == Link::Linked {
            match accounts::unlink_with_backup(&mut a) {
                Ok(backup) => backup,
                Err(e) => {
                    if marked {
                        accounts::unmark_profile(&a.path());
                    }
                    self.set_error(crate::tr!(format!("Claude 상태 표시줄 복원 실패 ({e})"), format!("Could not restore the Claude status line ({e})")));
                    return;
                }
            }
        } else {
            None
        };
        let mut updated = self.notices.state.clone();
        ui::forget_account_settings(&mut updated, &a);
        let result = {
            let _guard = accounts::lock_changes();
            persist(&mut updated, &list).map(|()| {
                self.notices.state = updated;
                ui::clear_usage(&a);
            })
        };
        if let Err(e) = result {
            if marked {
                accounts::unmark_profile(&a.path());
            }
            let mut message = account_save_error(&e);
            if let Some(Err(e)) = backup.map(|backup| backup.rollback(&a)) {
                message.push_str(&crate::tr!(format!(" · Claude 상태 표시줄 재연결 실패 ({e})"), format!(" · Could not restore the live status line ({e})")));
            }
            self.set_error(message);
            return;
        }
        if api_keys::is_api_key(&a.provider) {
            if let Err(error) = crate::secret_store::delete(&a.id) {
                self.set_error(crate::tr!(format!("암호화 키 삭제 실패 ({error})"), format!("Could not delete encrypted key ({error})")));
            }
            api_keys::clear_invalid(&a.id);
            if self.api_key_login.as_ref().is_some_and(|login| login.id == a.id) { self.cancel_api_key_login(); }
        }
        if let Some(snap) = self.snap.as_mut() {
            snap.retain_current(&list);
        }
        // 지운 계정의 사용량 기록도 지움 (같은 번호로 새 계정을 만들어도 섞이지 않게)
        if let Err(e) = self.history.forget_account_with(&a.id, history_retention(&self.notices.state), time::now()) {
            self.set_error(crate::tr!(format!("지운 계정의 기록 삭제 실패 ({e})"), format!("Could not delete the removed account's history ({e})")));
        }
        self.engine.refresh();
        self.engine.check_logins();
        if delete_profile {
            self.queue_profile_deletion(a.path());
        } else {
            self.reload_inactive_profiles();
        }
    }

    // -------------------------------------------------------------- 업데이트

    /// 설정 초기화: 계정·로그인은 그대로, 나머지 설정과 그래프별 알림 기준을 기본값으로.
    /// 사용량 기록은 꺼짐(기본값)으로, 이미 적은 기록 파일과 보관 기간은 그대로 (지우기는 기록 페이지의 기록 삭제)
    pub fn reset_settings(&mut self) -> Vec<Effect> {
        let previous = self.notices.state.clone();
        let was_beta = self.beta_updates();
        let st = &mut self.notices.state;
        let retention = st.0.get("prefs").and_then(|prefs| prefs.get("historyRetention")).cloned();
        st.0.remove("prefs");
        if let Some(retention) = retention { st.set_pref("historyRetention", retention); }
        st.0.remove("alerts");
        st.0.remove("refill_rules");
        st.0.remove("expiry");
        for account in st.0.get_mut("accounts").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
            account.remove("show");
        }
        if !self.save_settings(previous) { return vec![Effect::Push]; }
        self.draft = None;
        self.history.unload();
        crate::i18n::set(crate::i18n::resolve("system"));
        self.engine.refresh();
        // 위젯(표시·위치·모니터·막대), 로고 색, 언어를 플랫폼이 다시 맞춤
        let mut fx = vec![
            Effect::PlatformPref("widget".into()),
            Effect::PlatformPref("logo".into()),
            Effect::PlatformPref("locale".into()),
            Effect::Redraw,
            Effect::Push,
        ];
        // 베타 포함도 기본값으로 (정식 빌드 끔, 베타 빌드 켬)
        if self.beta_updates() != was_beta {
            fx.extend(self.beta_switched());
        }
        fx
    }

    /// 한 페이지 설정만 기본값으로. 계정·로그인, 다른 페이지 설정, 시작 시 실행(시스템 등록)은 그대로
    /// - bar, screen: 그 위젯의 그래프·모양·위치. 켜고 끈 상태는 그대로
    /// - alerts: 알림 켜기·끄기, 사용량·만료 알림(계정별 만료 설정 포함), 그래프별 알림 기준
    /// - general: 화면 테마·언어·로고 색·갱신 주기, 사용량 기록 켜기(기본 꺼짐, 파일·보관 기간은 그대로)와 기록 페이지 보기
    pub fn reset_scope(&mut self, scope: &str) -> Vec<Effect> {
        let previous = self.notices.state.clone();
        let widget = Target::of(scope);
        let keys: &[&str] = match scope {
            "bar" => &["side", "monitor", "barPx"],
            "screen" => &["screenWidgetSize", "screenWidgetOpacity", "screenWidgetBack", "screenWidgetBarPx", "screenWidgetAt", "screenWidgetLock"],
            // 예전 한도·로그인·리필권 알림 설정도 함께 (만료 알림 기본값이 그 값을 따르지 않게)
            "alerts" => &["notify", "usageNotify", "expiryNotify", "napNotify", "loginNotify", "refillNotify", "refillLead", "urgent"],
            "general" => &[
                "theme", "locale", "logo", "refresh_minutes", "poll", "history", "historyRange", "historyAccount", "historyMeter", "historyMeters", "historyCycleMeter", "historyBasis",
                "historyFrom", "historyTo", "historyMsReset", "historyMsRefill", "historyMsCoupon", "historyMsAlerts",
            ],
            _ => return Vec::new(),
        };
        let st = &mut self.notices.state;
        if let Some(prefs) = st.0.get_mut("prefs").and_then(|p| p.as_object_mut()) {
            for key in keys {
                prefs.remove(*key);
            }
        }
        if let Some(target) = widget {
            crate::widget_graphs::reset(st, target);
        }
        if scope == "alerts" {
            st.0.remove("alerts");
            st.0.remove("refill_rules");
            st.0.remove("expiry");
        }
        if !self.save_settings(previous) { return vec![Effect::Push]; }
        let mut fx = match scope {
            _ if widget.is_some() => {
                self.draft = None;
                self.engine.refresh();
                vec![Effect::PlatformPref("widget".into())]
            }
            "alerts" => vec![Effect::PlatformPref("urgent".into())],
            _ => {
                self.history.unload();
                crate::i18n::set(crate::i18n::resolve("system"));
                self.engine.refresh();
                vec![Effect::PlatformPref("logo".into()), Effect::PlatformPref("locale".into())]
            }
        };
        fx.extend([Effect::Redraw, Effect::Push]);
        fx
    }

    /// 패키지 관리자 업데이트 안내 문장 (명령은 플랫폼이, 문장은 지금 언어로)
    fn managed_hint(&self) -> Option<String> {
        self.platform.managed_update.map(|cmd| crate::tr!(format!("{cmd} 로 업데이트."), format!("Update with {cmd}.")))
    }

    fn check_update(&mut self, manual: bool) -> Vec<Effect> {
        if self.mock_updates {
            self.update = UpdateState { checked_at: Some(time::now()), ..UpdateState::default() };
            return vec![Effect::Push];
        }
        if self.update.busy.is_some() {
            return Vec::new();
        }
        let beta = self.beta_updates();
        self.update.busy = Some("checking");
        self.update.error = None;
        self.update.install_failed = false;
        self.update.checking_beta = Some(beta);
        vec![Effect::CheckUpdate { manual, beta }, Effect::Push]
    }

    /// 베타 포함을 바꾼 뒤 (설정·모든 설정 초기화)
    /// - 끔: 알고 있던 베타 새 버전과 받아 둔 베타를 잊음 (설치하지 않음). 정식 새 버전은 그대로
    /// - 켬: 지난 결과를 지우고 바로 다시 확인. 확인만 하고 받지는 않음 (패키지 관리자 설치는 확인하지 않음)
    /// - 확인 중에 바꿈: 그 결과는 [`Controller::update_checked`]가 버리고 바뀐 설정으로 다시 확인
    fn beta_switched(&mut self) -> Vec<Effect> {
        let (on, managed) = (self.beta_updates(), self.platform.managed_update.is_some());
        let u = &mut self.update;
        // 지난 확인·받기 오류는 바뀐 설정의 결과가 아님 (새 버전을 몰라도 지움)
        u.error = None;
        u.install_failed = false;
        if !on {
            // 베타(태그나 GitHub 표시)인 새 버전과 받아 둔 파일만 잊음. 정식 새 버전은 그대로
            u.recheck_after_busy = false;
            u.choices.retain(|r| !r.prerelease);
            if u.staged.as_ref().is_some_and(|s| s.prerelease) {
                u.staged = None;
                u.manual_install = false;
            }
            if u.latest.as_ref().is_some_and(|r| r.prerelease) {
                u.latest = None;
            }
            return Vec::new();
        }
        if managed {
            return Vec::new();
        }
        if u.busy.is_some() {
            // 확인 중이면 update_checked가 바뀐 설정으로 다시 확인. 받기·설치 중이면 끝난 뒤 확인
            u.recheck_after_busy = u.busy != Some("checking");
            return Vec::new();
        }
        // 받아 둔 정식 버전은 새 결과와 다를 수 있음: 결과를 받은 뒤 다시 받음
        u.latest = None;
        u.staged = None;
        u.manual_install = false;
        self.check_update(true)
    }

    /// 받아 둔 파일이 지금 알고 있는 새 버전과 다르거나(확인 결과가 바뀜·모름) 끈 베타면 버림.
    /// 설치하는 파일이 화면의 버전·변경 내용과 언제나 같게
    fn drop_stale_staged(&mut self) {
        let beta = self.beta_updates();
        let u = &mut self.update;
        let stale = u.staged.as_ref().is_some_and(|s| {
            (s.prerelease && !beta) || u.latest.as_ref().is_none_or(|r| r.version != s.version || r.prerelease != s.prerelease)
        });
        if stale {
            u.staged = None;
        }
    }

    /// 받기·설치가 끝난 뒤: 그동안 베타 포함을 켰으면 확인만 다시
    fn recheck_if_asked(&mut self) -> Vec<Effect> {
        if self.update.busy.is_none() && std::mem::take(&mut self.update.recheck_after_busy) {
            return self.check_update(true);
        }
        Vec::new()
    }

    fn download_update(&mut self, install: bool) -> Vec<Effect> {
        if self.mock_updates {
            return Vec::new();
        }
        let Some(release) = self.update.latest.clone() else { return Vec::new() };
        if self.update.busy.is_some() || self.platform.managed_update.is_some() {
            return Vec::new();
        }
        self.update.busy = Some("downloading");
        self.update.error = None;
        self.update.install_failed = false;
        vec![Effect::DownloadUpdate { release, install }, Effect::Push]
    }

    fn install_update(&mut self) -> Vec<Effect> {
        if self.mock_updates {
            return Vec::new();
        }
        self.update.manual_install = true;
        self.drop_stale_staged();
        if self.update.staged.is_some() {
            return self.apply_staged_when_ready(true).into_iter().collect();
        }
        self.download_update(true)
    }

    /// 고른 버전 받아 바로 설치. 지난 확인의 목록에 있고 지금 계정을 모두 불러오는 버전만 (화면이 보낸 글자를 그대로 받지 않음).
    /// 가장 새 버전이 아니면 먼저 자동 업데이트를 끄고 저장 (확인 창이 알림). 저장하지 못하면 설치하지 않음
    fn install_version(&mut self, version: &str) -> Vec<Effect> {
        if self.mock_updates || self.update.busy.is_some() || self.platform.managed_update.is_some() {
            return vec![Effect::Push];
        }
        let Some(release) = self.version_choices().0.into_iter().find(|r| r.version == version).cloned() else {
            return vec![Effect::Push];
        };
        let mut fx = Vec::new();
        if self.choice_stops_auto_update(version) {
            fx.extend(self.set_pref("autoUpdate", json!(false)));
            if self.auto_update() {
                fx.push(Effect::Push);
                return fx;
            }
        }
        // 지금 업데이트와 같은 길: 받아 둔 파일이 고른 버전이면 바로 설치, 다른 버전이면 버리고 고른 버전을 받아 설치
        self.update.latest = Some(release);
        fx.extend(self.install_update());
        fx.push(Effect::Push);
        fx
    }

    fn apply_staged_when_ready(&mut self, from_button: bool) -> Option<Effect> {
        if self.mock_updates {
            return None;
        }
        if !self.can_apply_update(from_button) {
            return None;
        }
        self.drop_stale_staged();
        let staged = self.update.staged.take()?;
        self.update.manual_install = false;
        self.update.busy = Some("installing");
        Some(Effect::ApplyUpdate(staged.path))
    }

    fn can_apply_update(&self, from_button: bool) -> bool {
        self.update.busy.is_none() && self.platform.managed_update.is_none()
            && !self.busy() && (!self.settings_open || from_button)
            && (self.update.manual_install || self.auto_update())
    }

    /// 이 버전의 자동 받기를 미루는 중이면 다음 자동 시도 시각과 지난 오류
    fn update_backoff(&self, version: &str, now: f64) -> Option<(f64, String)> {
        let failure = self.notices.state.0.get(UPDATE_FAILURE_KEY)?;
        let retry_at = failure.get("retryAt").and_then(Value::as_f64)?;
        (failure.get("version").and_then(Value::as_str) == Some(version) && now < retry_at)
            .then(|| (retry_at, failure.get("error").and_then(Value::as_str).unwrap_or_default().to_string()))
    }

    /// 받기·검증 실패 기록. 같은 버전이 연달아 실패할수록 다음 자동 시도까지 오래 기다림
    fn record_update_failure(&mut self, version: &str, error: &str, now: f64) {
        let previous = self.notices.state.0.get(UPDATE_FAILURE_KEY)
            .filter(|failure| failure.get("version").and_then(Value::as_str) == Some(version))
            .and_then(|failure| failure.get("failures").and_then(Value::as_u64))
            .unwrap_or(0);
        let failures = previous.saturating_add(1);
        let wait = UPDATE_RETRY_SECS[(failures as usize - 1).min(UPDATE_RETRY_SECS.len() - 1)];
        self.notices.state.0.insert(
            UPDATE_FAILURE_KEY.into(),
            json!({"version": version, "failures": failures, "retryAt": now + wait, "error": error}),
        );
        self.notices.state.save();
    }

    fn clear_update_failure(&mut self) {
        if self.notices.state.0.remove(UPDATE_FAILURE_KEY).is_some() {
            self.notices.state.save();
        }
    }

    /// 업데이트 확인 결과 (manual = 사용자가 눌러서 확인).
    /// 직접 확인은 받지 않고 알리지도 않음: 설정 창이 새 버전과 지금 업데이트 단추를 보여 줌
    pub fn update_checked(&mut self, result: Result<update::Checked, String>, manual: bool) -> Vec<Effect> {
        let now = time::now();
        self.update.busy = None;
        // 확인하는 동안 베타 포함이 바뀜: 결과를 버리고 바뀐 설정으로 다시 확인 (받지 않고 확인만)
        if self.update.checking_beta.take().is_some_and(|beta| beta != self.beta_updates()) {
            return self.check_update(true);
        }
        self.update.checked_at = Some(now);
        self.update.install_failed = false;
        // 끈 베타(태그나 GitHub 표시)는 새 버전으로도, 골라 설치할 버전으로도 보지 않음. 목록을 받지 못했으면 지난 목록 유지
        let beta = self.beta_updates();
        let choices = &mut self.update.choices;
        let result = result.map(|checked| {
            if !checked.choices.is_empty() {
                *choices = checked.choices.into_iter().filter(|rel| beta || !rel.prerelease).collect();
            }
            checked.newest.filter(|rel| beta || !rel.prerelease)
        });
        let mut fx = Vec::new();
        match result {
            Ok(Some(rel)) => {
                let ver = rel.version.clone();
                let first = self.update.latest.as_ref().map(|x| &x.version) != Some(&ver);
                self.update.latest = Some(rel);
                // 받아 둔 파일이 다른 버전이면 버리고 이 버전을 다시 받음
                self.drop_stale_staged();
                let auto = !manual && self.auto_update() && self.update.staged.is_none();
                let backoff = if auto { self.update_backoff(&ver, now) } else { None };
                if let Some((retry_at, error)) = backoff {
                    // 지난번 받기·검증이 실패한 버전: 다음 시도 시각까지 다시 받지 않고 지난 오류를 보여 줌
                    let when = texts::fmt_clock(retry_at, now);
                    self.update.error = Some(crate::tr!(
                        format!("{error} (다음 자동 시도 {when})"),
                        format!("{error} (next automatic try {when})")
                    ));
                    self.update.install_failed = true;
                } else if auto {
                    fx.extend(self.download_update(true));
                } else if first && !manual {
                    let how = self.managed_hint().unwrap_or_else(|| crate::tr!("설정 → 정보에서 업데이트 가능.", "Update from Settings → About.").into());
                    fx.push(Effect::Notify(
                        crate::tr!("usAgI 새 버전", "usAgI update available").into(),
                        crate::tr!(format!("v{ver} 출시. {how}"), format!("v{ver} is available. {how}")),
                    ));
                }
            }
            Ok(None) => {
                // 새 버전이 없어짐 (릴리스를 내림 등): 받아 둔 파일도 설치하지 않음
                self.update.latest = None;
                self.update.staged = None;
                self.clear_update_failure();
            }
            Err(e) => self.update.error = Some(e),
        }
        fx.push(Effect::Push);
        fx
    }

    /// 새 버전 받은 결과
    pub fn update_downloaded(&mut self, release: Release, result: Result<PathBuf, String>, install: bool) -> Vec<Effect> {
        self.update.busy = None;
        // 받는 동안 베타 포함을 껐으면 받은 베타(태그나 GitHub 표시)는 두지도 설치하지도 않음
        if release.prerelease && !self.beta_updates() {
            self.update.manual_install = false;
            if self.update.latest.as_ref().is_some_and(|r| r.version == release.version) {
                self.update.latest = None;
            }
            let mut fx = self.recheck_if_asked();
            fx.push(Effect::Push);
            return fx;
        }
        let mut fx = Vec::new();
        match result {
            Ok(path) => {
                self.clear_update_failure();
                self.update.staged = Some(Staged { path, version: release.version.clone(), prerelease: release.prerelease });
                self.update.latest = Some(release);
                // 지금 업데이트 단추로 받았으면 바로 설치. 자동으로 받았으면 설정 창을 닫을 때까지 기다림
                if install {
                    let from_button = self.update.manual_install;
                    fx.extend(self.apply_staged_when_ready(from_button));
                }
            }
            Err(e) => {
                self.update.manual_install = false;
                self.record_update_failure(&release.version, &e, time::now());
                self.update.error = Some(e);
                self.update.install_failed = true;
            }
        }
        // 받는 동안 베타 포함을 켬: 바로 설치하지 않았으면 확인만 다시 (설치 중이면 실패했을 때)
        fx.extend(self.recheck_if_asked());
        fx.push(Effect::Push);
        fx
    }

    pub fn update_apply_failed(&mut self, e: String) -> Vec<Effect> {
        self.update.staged = None;
        self.update.busy = None;
        self.update.manual_install = false;
        self.update.error = Some(e);
        self.update.install_failed = true;
        let mut fx = self.recheck_if_asked();
        fx.push(Effect::Push);
        fx
    }
}

fn account_save_error(error: &std::io::Error) -> String {
    crate::tr!(format!("계정 설정 저장 실패 ({error})"), format!("Could not save account settings ({error})"))
}

fn storage_error(error: &std::io::Error) -> String {
    crate::tr!(format!("설정 저장 실패 ({error})"), format!("Could not save settings ({error})"))
}

/// 저장된 직접 지정 기간 (범위 밖은 잘라 냄, 쓸 수 없으면 None)
fn history_span_with_oldest(st: &State, now: f64, oldest: Option<f64>) -> Option<(f64, f64)> {
    crate::history::saved_span_with_oldest(st.pref_f64("historyFrom"), st.pref_f64("historyTo"), now, history_retention(st), oldest)
}

fn history_retention(st: &State) -> crate::history::Retention {
    crate::history::Retention::of(&st.pref_str("historyRetention", "30d")).unwrap_or_default()
}

/// 기록 페이지 보기 설정: 기간 (직접 지정은 저장된 기간, 없으면 지금 시간 칸까지 24시간), 계정, 그래프,
/// 사용량·남은 양, 마일스톤
/// 버전 선택 상자의 버전 글자: v0.9.0-beta.1 · 베타
fn version_label(version: &str, prerelease: bool) -> String {
    if prerelease { crate::tr!(format!("v{version} · 베타"), format!("v{version} · beta")) } else { format!("v{version}") }
}

fn history_options(st: &State, now: f64, oldest: Option<f64>) -> crate::history::Options {
    use crate::history::{Marks, Options, Range};
    let key = st.pref_str("historyRange", Range::DEFAULT);
    let range = if key == "custom" {
        let (from, to) = history_span_with_oldest(st, now, oldest).unwrap_or_else(|| crate::history::default_span(now));
        Range::Custom(from, to)
    } else {
        Range::of(&key).unwrap_or(Range::Day)
    };
    Options {
        range,
        account: st.pref_str("historyAccount", ""),
        meter: st.pref_str("historyMeter", ""),
        selected_meters: st.0.get("prefs").and_then(|p| p.get("historyMeters")).and_then(Value::as_array)
            .into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        cycle_meter: st.pref_str("historyCycleMeter", ""),
        left: st.pref_str("historyBasis", "used") == "left",
        marks: Marks {
            reset: st.pref_bool("historyMsReset", true),
            refill: st.pref_bool("historyMsRefill", true),
            coupon: st.pref_bool("historyMsCoupon", true),
            alerts: st.pref_bool("historyMsAlerts", true),
        },
    }
}

/// 계정 목록을 ids 순서대로 (ids에 없는 계정은 뒤에, 원래 순서 유지)
fn reorder(list: &mut [Account], ids: &[String]) {
    list.sort_by_key(|a| ids.iter().position(|i| *i == a.id).unwrap_or(usize::MAX));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctl(name: &'static str, managed: Option<&'static str>) -> Controller {
        let mut c = Controller::new(Engine::idle(), Platform { name, repo: "o/r", managed_update: managed });
        c.notices.state.0 = serde_json::Map::new(); // 다른 테스트가 저장한 상태와 섞이지 않게
        // 기존 업데이트 상태 기계 테스트는 mock 기능으로 빌드해도 실제 분기를 검증한다.
        c.mock_updates = false;
        c
    }

    #[test]
    fn api_key_panel_rejects_bad_input_and_has_exact_contract() {
        let mut c = ctl("test", None);
        for (provider, env) in [
            ("openrouter", "OPENROUTER_API_KEY"), ("deepseek", "DEEPSEEK_API_KEY"),
            ("kimi", "MOONSHOT_API_KEY"), ("zai", "ZAI_API_KEY"),
        ] {
            ipc(&mut c, json!({"cmd":"addNew","provider":provider}));
            let state = c.settings_state(&HostInfo::default());
            let login = &state["loginSession"];
            assert_eq!(login["id"], format!("pending-{provider}"));
            assert_eq!(login["provider"], provider);
            assert_eq!(login["acceptsKey"], true);
            assert_eq!(login["canOpen"], false);
            assert_eq!(login["acceptsCode"], false);
            assert!(login["done"].is_null());
            assert_eq!(login["failed"], false);
            assert_eq!(login["keyBusy"], false);
            assert_eq!(login["envVar"], env);
            assert_eq!(login["envDetected"], api_keys::env_detected(provider));
            assert_eq!(login["keyStorageNote"], crate::secret_store::storage_note());
            ipc(&mut c, json!({"cmd":"submitApiKey","id":format!("pending-{provider}"),"provider":provider,"key":"bad key\nvalue"}));
            let state = c.settings_state(&HostInfo::default());
            assert!(state["loginSession"]["done"].is_null());
            assert_eq!(state["loginSession"]["failed"], true);
            assert_eq!(state["loginSession"]["keyBusy"], false);
            assert!(accounts::load(c.state()).is_empty());
        }
    }

    #[test]
    fn api_key_account_keeps_only_hint_and_remove_deletes_secret() {
        let mut c = ctl("test", None);
        let raw = "fixture-secret-7e91";
        let id = "openrouter-test-secret";
        crate::secret_store::save(id, raw).unwrap();
        let account = Account {
            id: id.into(), provider: "openrouter".into(), dir: "api-key".into(),
            label: String::new(), show: true, chain: None, revision: 0,
            statusline_original: None, identity: None, key_mode: Some("secret".into()),
            key_hint: Some(crate::secret_store::mask_hint(raw)),
        };
        c.notices.state.0.insert("accounts".into(), json!([account]));
        let state = c.settings_state(&HostInfo::default());
        assert_eq!(state["accounts"][0]["authKind"], "apiKey");
        assert_eq!(state["accounts"][0]["keySource"], crate::tr!("암호화 저장 · …7e91", "Encrypted · …7e91"));
        assert!(!state.to_string().contains(raw));
        ipc(&mut c, json!({"cmd":"remove","id":id}));
        assert!(accounts::load(c.state()).is_empty());
        assert_eq!(crate::secret_store::load(id).unwrap(), None);
    }

    #[test]
    fn api_key_success_and_cancellation_ignore_stale_validation() {
        let mut c = ctl("test", None);
        ipc(&mut c, json!({"cmd":"addNew","provider":"deepseek"}));
        let generation = c.api_key_login.as_ref().unwrap().generation;
        let (tx, rx) = mpsc::channel();
        c.api_key_result = Some(rx);
        ipc(&mut c, json!({"cmd":"loginCancel"}));
        let _ = tx.send(ApiKeyResult {
            id: "pending-deepseek".into(), provider: "deepseek".into(), generation,
            source: ApiKeySource::Env,
            usage: Ok(crate::provider_quota::Usage { ts: time::now(), meters: Vec::new(), plan: None, balance: None }),
        });
        assert!(!c.poll_api_key());
        assert!(accounts::load(c.state()).is_empty());
        ipc(&mut c, json!({"cmd":"addNew","provider":"deepseek"}));
        let generation = c.api_key_login.as_ref().unwrap().generation;
        let (tx, rx) = mpsc::channel();
        c.api_key_result = Some(rx);
        assert!(tx.send(ApiKeyResult {
            id: "pending-deepseek".into(), provider: "deepseek".into(), generation,
            source: ApiKeySource::Secret(crate::secret_store::Sensitive(b"fixture-secret-292a".to_vec())),
            usage: Ok(crate::provider_quota::Usage { ts: time::now(), meters: Vec::new(), plan: None, balance: None }),
        }).is_ok());
        assert!(c.poll_api_key());
        let accounts = accounts::load(c.state());
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].key_mode.as_deref(), Some("secret"));
        assert_eq!(accounts[0].key_hint.as_deref(), Some("…292a"));
        assert!(c.settings_state(&HostInfo::default())["loginSession"].is_null());
        assert!(!Value::Object(c.state().0.clone()).to_string().contains("fixture-secret-292a"));
        let id = &accounts[0].id;
        assert_eq!(crate::secret_store::load(id).unwrap().as_deref(), Some("fixture-secret-292a"));
        ipc(&mut c, json!({"cmd":"remove","id":id}));
    }

    #[test]
    fn api_key_urls_are_fixed() {
        let mut c = ctl("test", None);
        for provider in api_keys::PROVIDERS {
            let url = api_keys::settings_url(provider).unwrap();
            assert!(ipc(&mut c, json!({"cmd":"openUsage","provider":provider})).contains(&Effect::Open(url.into())));
            assert!(ipc(&mut c, json!({"cmd":"openInstall","provider":provider})).contains(&Effect::Open(url.into())));
        }
    }

    #[test]
    fn failed_account_persistence_keeps_registered_api_secret() {
        let mut c = ctl("test", None);
        let account = Account {
            id: "deepseek-transaction".into(), provider: "deepseek".into(), dir: "api-key".into(),
            label: String::new(), show: true, chain: None, revision: 0,
            statusline_original: None, identity: None, key_mode: Some("secret".into()), key_hint: None,
        };
        c.notices.state.0.insert("accounts".into(), json!([account]));
        crate::secret_store::save("deepseek-transaction", "fixture-secret-1234").unwrap();
        c.remove_account("deepseek-transaction", |_, _| Err(std::io::ErrorKind::PermissionDenied.into()));
        assert_eq!(accounts::load(c.state()).len(), 1);
        assert_eq!(crate::secret_store::load("deepseek-transaction").unwrap().as_deref(), Some("fixture-secret-1234"));
        crate::secret_store::delete("deepseek-transaction").unwrap();
    }

    #[test]
    fn failed_key_rotation_restores_previous_secret() {
        let mut c = ctl("test", None);
        let id = "deepseek-rotate";
        let account = Account {
            id: id.into(), provider: "deepseek".into(), dir: "api-key".into(),
            label: String::new(), show: true, chain: None, revision: 0,
            statusline_original: None, identity: None, key_mode: Some("secret".into()), key_hint: None,
        };
        c.notices.state.0.insert("accounts".into(), json!([account]));
        crate::secret_store::save(id, "old-fixture-secret-1234").unwrap();
        c.open_api_key_login("deepseek", Some(id));
        let generation = c.api_key_login.as_ref().unwrap().generation;
        let (tx, rx) = mpsc::channel();
        c.api_key_result = Some(rx);
        tx.send(ApiKeyResult {
            id: id.into(), provider: "deepseek".into(), generation,
            source: ApiKeySource::Secret(crate::secret_store::Sensitive(b"new-fixture-secret-5678".to_vec())),
            usage: Ok(crate::provider_quota::Usage { ts: time::now(), meters: Vec::new(), plan: None, balance: None }),
        }).unwrap();
        let blocked = crate::config::State::path();
        std::fs::create_dir_all(&blocked).unwrap();
        assert!(c.poll_api_key());
        assert_eq!(crate::secret_store::load(id).unwrap().as_deref(), Some("old-fixture-secret-1234"));
        assert_eq!(accounts::load(c.state())[0].key_mode.as_deref(), Some("secret"));
        std::fs::remove_dir(&blocked).unwrap();
        crate::secret_store::delete(id).unwrap();
    }

    #[test]
    fn missing_previous_secret_allows_rotation_and_deletes_new_key_on_failed_save() {
        let mut c = ctl("test", None);
        let id = "deepseek-missing-secret";
        let account = Account {
            id: id.into(), provider: "deepseek".into(), dir: "api-key".into(),
            label: String::new(), show: true, chain: None, revision: 0,
            statusline_original: None, identity: None, key_mode: Some("secret".into()), key_hint: None,
        };
        c.notices.state.0.insert("accounts".into(), json!([account]));
        crate::secret_store::delete(id).unwrap();
        let rotate = |c: &mut Controller| {
            c.open_api_key_login("deepseek", Some(id));
            let generation = c.api_key_login.as_ref().unwrap().generation;
            let (tx, rx) = mpsc::channel();
            c.api_key_result = Some(rx);
            tx.send(ApiKeyResult {
                id: id.into(), provider: "deepseek".into(), generation,
                source: ApiKeySource::Secret(crate::secret_store::Sensitive(b"new-fixture-secret-5678".to_vec())),
                usage: Ok(crate::provider_quota::Usage { ts: time::now(), meters: Vec::new(), plan: None, balance: None }),
            }).unwrap();
            assert!(c.poll_api_key());
        };
        rotate(&mut c);
        assert_eq!(crate::secret_store::load(id).unwrap().as_deref(), Some("new-fixture-secret-5678"));
        assert_eq!(accounts::load(c.state())[0].key_hint.as_deref(), Some("…5678"));

        crate::secret_store::delete(id).unwrap();
        let blocked = crate::config::State::path();
        std::fs::remove_file(&blocked).unwrap();
        std::fs::create_dir_all(&blocked).unwrap();
        rotate(&mut c);
        assert_eq!(crate::secret_store::load(id).unwrap(), None);
        assert_eq!(accounts::load(c.state())[0].key_mode.as_deref(), Some("secret"));
        std::fs::remove_dir(&blocked).unwrap();
    }

    #[test]
    fn every_provider_opens_usage_and_install_destinations() {
        let mut c = ctl("test", None);
        use crate::engine::ProviderId as P;
        let destinations: [(P, Option<&str>, &str); 14] = [
            (P::Claude, Some("https://claude.ai/settings/usage"), "https://code.claude.com/docs/en/setup#install-claude-code"),
            (P::Codex, Some("https://chatgpt.com/codex/settings/usage"), "https://developers.openai.com/codex/cli"),
            (P::Antigravity, None, "https://antigravity.google/download"),
            (P::Copilot, Some("https://github.com/settings/copilot"), "https://cli.github.com/"),
            (P::Cursor, Some("https://cursor.com/dashboard?tab=usage"), "https://cursor.com/downloads"),
            (P::Grok, Some("https://console.x.ai/"), "https://x.ai/grok/build"),
            (P::Gemini, Some("https://console.cloud.google.com/gemini"), "https://github.com/google-gemini/gemini-cli"),
            (P::Windsurf, Some("https://app.devin.ai/settings/plans"), "https://devin.ai/download"),
            (P::JetBrains, Some("https://account.jetbrains.com/"), "https://www.jetbrains.com/ai/"),
            (P::Kiro, Some("https://app.kiro.dev/"), "https://kiro.dev/cli/"),
            (P::OpenRouter, Some("https://openrouter.ai/settings/keys"), "https://openrouter.ai/settings/keys"),
            (P::DeepSeek, Some("https://platform.deepseek.com/api_keys"), "https://platform.deepseek.com/api_keys"),
            (P::Kimi, Some("https://platform.moonshot.ai/console/api-keys"), "https://platform.moonshot.ai/console/api-keys"),
            (P::Zai, Some("https://z.ai/manage-apikey/apikey-list"), "https://z.ai/manage-apikey/apikey-list"),
        ];
        assert_eq!(crate::engine::ProviderId::ALL.len(), destinations.len(), "add every new provider to the destination table");
        for (id, expected) in crate::engine::ProviderId::ALL.into_iter().zip(destinations) {
            let (listed, usage_url, install_url) = expected;
            assert_eq!(id, listed, "provider table must follow ProviderId::ALL");
            let provider = id.key();
            let usage = ipc(&mut c, json!({"cmd":"openUsage","provider":provider}));
            let usage_destinations: Vec<_> = usage.into_iter().filter(|effect| matches!(effect, Effect::Open(_) | Effect::OpenAntigravity)).collect();
            assert_eq!(usage_destinations, vec![usage_url.map_or(Effect::OpenAntigravity, |url| Effect::Open(url.into()))], "usage: {provider}");
            let install = ipc(&mut c, json!({"cmd":"openInstall","provider":provider}));
            let install_destinations: Vec<_> = install.into_iter().filter(|effect| matches!(effect, Effect::Open(_) | Effect::OpenAntigravity)).collect();
            assert_eq!(install_destinations, vec![Effect::Open(install_url.into())], "install: {provider}");
        }
        for provider in ["file:///etc", "other"] {
            assert!(!ipc(&mut c, json!({"cmd":"openUsage","provider":provider})).iter()
                .any(|effect| matches!(effect, Effect::Open(_) | Effect::OpenAntigravity)));
        }
    }

    #[cfg(feature = "mock")]
    #[test]
    fn mock_api_key_command_validates_without_network() {
        let mut c = ctl("test", None);
        ipc(&mut c, json!({"cmd":"addNew","provider":"zai"}));
        ipc(&mut c, json!({"cmd":"submitApiKey","id":"pending-zai","provider":"zai","key":"fixture-mock-1234"}));
        assert_eq!(c.settings_state(&HostInfo::default())["loginSession"]["keyBusy"], true);
        for _ in 0..30 {
            c.tick();
            if c.api_key_login.is_none() { break; }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(c.api_key_login.is_none());
        let accounts = accounts::load(c.state());
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].provider, "zai");
        assert_eq!(accounts[0].key_hint.as_deref(), Some("…1234"));
        assert!(!c.settings_state(&HostInfo::default()).to_string().contains("fixture-mock-1234"));
        ipc(&mut c, json!({"cmd":"remove","id":accounts[0].id}));
    }

    #[test]
    fn local_providers_open_install_and_route_connections() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = ctl("test", None);
        for (provider, url) in [
            ("windsurf", "https://devin.ai/download"),
            ("jetbrains", "https://www.jetbrains.com/ai/"),
            ("kiro", "https://kiro.dev/cli/"),
        ] {
            c.install_help = Some(provider.into());
            let effects = ipc(&mut c, json!({"cmd": "openInstall"}));
            assert!(effects.contains(&Effect::Open(url.into())), "{provider}");

            ipc(&mut c, json!({"cmd": "addNew", "provider": provider, "preferExisting": true}));
            let attempt = c.connecting.take().expect("new connection");
            assert_eq!(attempt.provider, provider);
            assert_eq!(attempt.account_id, None);

            let id = format!("{provider}-test");
            let account = Account {
                id: id.clone(), provider: provider.into(), dir: dir.path().join(provider).to_string_lossy().into(),
                label: String::new(), show: true, chain: None, revision: 0,
                statusline_original: None, identity: None, key_mode: None, key_hint: None,
            };
            accounts::save(&mut c.notices.state, &[account]).unwrap();
            c.login_account(&id);
            let attempt = c.connecting.take().expect("account connection");
            assert_eq!(attempt.provider, provider);
            assert_eq!(attempt.account_id.as_deref(), Some(id.as_str()));

            c.finish_connection(provider, Some(&id), Destination::Existing {
                profile: dir.path().join(format!("{provider}-other")), program: None,
            });
            let cards = accounts::load(c.state());
            assert_eq!(cards.len(), 1, "{provider} reconnect must keep its card");
            assert_eq!(cards[0].id, id);
        }
    }

    #[test]
    fn antigravity_keeps_one_card() {
        let mut c = ctl("test", None);
        let dir = tempfile::tempdir().unwrap();
        for _ in 0..2 {
            c.finish_connection(crate::antigravity::PROVIDER, None, Destination::Existing { profile: dir.path().to_owned(), program: None });
        }
        let cards: Vec<Account> = accounts::load(c.state()).into_iter().filter(Account::is_antigravity).collect();
        assert_eq!(cards.len(), 1);
        assert!(cards[0].identity.is_none(), "카드는 로그인된 계정을 따라감");
        // 카드를 지우면 받아 둔 사용량도 지움
        let saved = crate::antigravity::AgySnapshot { ts: 1.0, groups: Vec::new(), email: None, plan: None, source: None };
        crate::antigravity::save(&cards[0].usage_key(), &saved).unwrap();
        assert!(crate::antigravity::saved_path(&cards[0].usage_key()).exists());
        c.remove_account(&cards[0].id, |_, _| Ok(()));
        assert!(!crate::antigravity::saved_path(&cards[0].usage_key()).exists());
    }

    /// 테스트용 계정 몇 개 (처음엔 계정이 없음)
    fn seed(c: &mut Controller, ids: &[&str]) {
        let list: Vec<Account> = ids
            .iter()
            .map(|id| Account { id: id.to_string(), provider: if id.starts_with("codex") { "codex" } else { "claude" }.into(), dir: format!("x/{id}"), label: String::new(), show: true, chain: None, revision: 0, statusline_original: None, identity: None, key_mode: None, key_hint: None })
            .collect();
        accounts::save(&mut c.notices.state, &list).unwrap();
    }

    #[test]
    fn threshold_edits_preserve_other_rules_and_ignore_stale_drag_targets() {
        let mut c = ctl("windows", None);
        let key = "claude-1:5시간";
        ipc(&mut c, json!({"cmd":"alert","key":key,"on":false,"at":[50,80]}));
        for (op, old, new) in [("replace",80,70), ("replace",80,60), ("add",0,80), ("delete",50,0)] {
            ipc(&mut c, json!({"cmd":"threshold","key":key,"op":op,"old":old,"new":new}));
        }
        assert_eq!(engine::alert_rule(c.state(), key), (true, vec![70.0, 80.0]));
    }

    #[test]
    fn threshold_edits_for_usage_and_reset_alerts() {
        let mut c = ctl("windows", None);
        let key = "claude-1:5시간";
        ipc(&mut c, json!({"cmd":"alert","key":key,"on":false}));
        let edits = [
            ("pct", "add", 0.0, 50.0),
            ("pct", "add", 0.0, 80.0),
            ("pct", "add", 0.0, 80.0),      // 이미 있음
            ("pct", "add", 0.0, 101.0),     // 범위 밖
            ("reset", "add", 0.0, 30.0),
            ("reset", "add", 0.0, 60.0),
            ("reset", "add", 0.0, 20000.0), // 7일 넘음
            ("reset", "replace", 60.0, 120.0),
            ("reset", "replace", 30.0, 120.0), // 이미 있는 값으로는 안 바꿈
            ("reset", "replace", 45.0, 15.0),  // 없는 값
            ("pct", "delete", 50.0, 0.0),
            ("bogus", "add", 0.0, 40.0),
        ];
        for (kind, op, old, new) in edits {
            ipc(&mut c, json!({"cmd":"threshold","key":key,"kind":kind,"op":op,"old":old,"new":new}));
        }
        let s = engine::alert_set(c.state(), key);
        assert!(s.on, "기준을 추가하면 그래프 알림 켬");
        assert_eq!((s.at, s.before), (vec![80.0], vec![30.0, 120.0]));
        // kind 없이 보내면 사용량 기준
        ipc(&mut c, json!({"cmd":"threshold","key":key,"op":"add","new":40}));
        assert_eq!(engine::alert_rule(c.state(), key), (true, vec![40.0, 80.0]));
        ipc(&mut c, json!({"cmd":"threshold","key":key,"kind":"reset","op":"delete","old":120}));
        assert_eq!(engine::alert_set(c.state(), key).before, vec![30.0]);
    }

    #[test]
    fn reset_alert_add_and_edit_respect_the_graph_window() {
        let mut c = ctl("windows", None);
        for (key, limit) in [
            ("claude-1:5시간", 300),
            ("claude-1:Fable 주간", 10080),
            ("codex-1:90분", 90),
            ("codex-1:3시간", 180),
            ("codex-1:2일", 2880),
        ] {
            ipc(&mut c, json!({"cmd":"threshold","key":key,"kind":"reset","op":"add","new":limit + 1}));
            assert!(c.state().0.get("alerts").and_then(|rules| rules.get(key)).is_none(), "{key}");
            ipc(&mut c, json!({"cmd":"threshold","key":key,"kind":"reset","op":"add","new":limit}));
            ipc(&mut c, json!({"cmd":"threshold","key":key,"kind":"reset","op":"replace","old":limit,"new":limit + 1}));
            assert_eq!(c.state().0["alerts"][key]["before"], json!([f64::from(limit)]), "{key}");
        }
    }

    #[test]
    fn alert_items_move_between_on_and_off_lists() {
        let mut c = ctl("windows", None);
        let key = "claude-1:주간";
        for (kind, new) in [("pct", 80), ("pct", 50), ("reset", 30), ("reset", 1440)] {
            ipc(&mut c, json!({"cmd":"threshold","key":key,"kind":kind,"op":"add","new":new}));
        }
        ipc(&mut c, json!({"cmd":"alertItem","key":key,"kind":"pct","value":80,"on":false}));
        ipc(&mut c, json!({"cmd":"alertItem","key":key,"kind":"reset","value":30.0,"on":false}));
        ipc(&mut c, json!({"cmd":"alertItem","key":key,"kind":"reset","value":999,"on":false})); // 없는 값
        let s = engine::alert_set(c.state(), key);
        assert_eq!((s.at.clone(), s.at_off.clone()), (vec![50.0], vec![80.0]));
        assert_eq!((s.before.clone(), s.before_off.clone()), (vec![1440.0], vec![30.0]));
        assert_eq!(c.state().0["alerts"][key]["at_off"], json!([80.0]));
        // 꺼 둔 값도 있는 값: 추가 안 함, 바꾸기·지우기는 됨
        ipc(&mut c, json!({"cmd":"threshold","key":key,"op":"add","new":80}));
        ipc(&mut c, json!({"cmd":"threshold","key":key,"op":"replace","old":80,"new":70}));
        ipc(&mut c, json!({"cmd":"threshold","key":key,"kind":"reset","op":"delete","old":30}));
        let s = engine::alert_set(c.state(), key);
        assert_eq!((s.at.clone(), s.at_off.clone()), (vec![50.0], vec![70.0]));
        assert!(s.before_off.is_empty());
        assert!(c.state().0["alerts"][key].get("before_off").is_none(), "빈 목록은 저장 안 함");
        // 다시 켜기
        ipc(&mut c, json!({"cmd":"alertItem","key":key,"kind":"pct","value":70,"on":true}));
        let s = engine::alert_set(c.state(), key);
        assert_eq!((s.at, s.at_off), (vec![50.0, 70.0], vec![]));
        // 계정 카드에 꺼 둔 항목과 리셋 임박 시점도 같이 보냄
        seed(&mut c, &["codex-1"]);
        let now = time::now();
        let snap = codex_snapshot(now);
        let mk = "codex-1:주간";
        ipc(&mut c, json!({"cmd":"threshold","key":mk,"op":"add","new":60}));
        ipc(&mut c, json!({"cmd":"threshold","key":mk,"op":"add","new":90}));
        ipc(&mut c, json!({"cmd":"threshold","key":mk,"kind":"reset","op":"add","new":30}));
        ipc(&mut c, json!({"cmd":"threshold","key":mk,"kind":"reset","op":"add","new":60}));
        ipc(&mut c, json!({"cmd":"alertItem","key":mk,"kind":"pct","value":90,"on":false}));
        ipc(&mut c, json!({"cmd":"alertItem","key":mk,"kind":"reset","value":60,"on":false}));
        let cards = ui::accounts_json(c.state(), Some(&snap), &c.paces, false, now);
        let m = &cards[0]["meters"][0];
        assert_eq!((&m["alertKey"], &m["alertOn"]), (&json!(mk), &json!(true)));
        assert_eq!((&m["alertAt"], &m["alertAtOff"]), (&json!([60.0]), &json!([90.0])));
        assert_eq!((&m["before"], &m["beforeOff"]), (&json!([30.0]), &json!([60.0])));
    }

    fn time_shown(c: &Controller) -> bool {
        widget_look::widget(c.state(), Target::Bar).show == Show::Time
    }

    /// codex-1의 주간 그래프 하나
    fn codex_snapshot(now: f64) -> Snapshot {
        Snapshot {
            now,
            claude: None,
            providers: vec![engine::ProviderView {
                id: engine::ProviderId::Codex,
                account_id: "codex-1".into(),
                name: "Codex".into(),
                meters: vec![engine::Meter { label: "주간".into(), ratio: 0.4, resets_at: Some(now + 3600.0), exact: true, missing: false }],
                updated_at: Some(now),
                note: None,
                forecast: None,
                show: true,
                email: None,
                workspace_id: None,
                plan: None,
                credits: None,
                refills: None,
                extra: None,
                coupons: Vec::new(),
                balance: None,
                trouble: None,
            }],
            logins: Default::default(),
            probes: Default::default(),
            revisions: Default::default(),
            claude_statuses: Default::default(),
        }
    }

    fn ipc(c: &mut Controller, v: Value) -> Vec<Effect> {
        c.handle_ipc(&v.to_string())
    }

    #[test]
    fn widget_preview_is_requested_only_while_page_is_open() {
        let mut c = ctl("windows", None);
        assert_eq!(c.preview_target(), None);
        for (sent, target) in [("bar", Some(Target::Bar)), ("screen", Some(Target::Screen)), ("", None), ("bar", Some(Target::Bar))] {
            ipc(&mut c, json!({"cmd":"widgetPreview","target":sent}));
            assert_eq!(c.preview_target(), target);
        }
        c.settings_closed();
        assert_eq!(c.preview_target(), None);
    }

    fn rel(v: &str) -> Release {
        Release {
            version: v.into(), page: format!("https://github.com/o/r/releases/tag/v{v}"), notes: String::new(), asset_url: "https://x/a".into(),
            verification: crate::update::Verification::Attachments { sha_url: "https://x/a.sha256".into(), sig_url: None },
            prerelease: crate::version::is_prerelease(v),
        }
    }

    /// 태그는 정식 모양이지만 GitHub에 미리보기로 표시된 릴리스
    fn flagged(v: &str) -> Release {
        Release { prerelease: true, ..rel(v) }
    }

    /// 확인 결과: 새 버전만 (버전 목록은 받지 못함)
    fn found(r: Release) -> update::Checked {
        update::Checked { newest: Some(r), choices: Vec::new() }
    }

    /// 직접 확인 결과: 새 버전 없이 골라 설치할 버전 목록만 (새 버전부터)
    fn listed(c: &mut Controller, versions: &[&str]) -> Vec<Effect> {
        let choices = versions.iter().map(|v| rel(v)).collect();
        c.update_checked(Ok(update::Checked { newest: None, choices }), true)
    }

    fn choice_rows(c: &Controller) -> Vec<(String, String, String, String)> {
        let state = c.settings_state(&HostInfo::default());
        state["update"]["choices"].as_array().unwrap().iter().filter(|row| row["current"] != true).map(|row| {
            let text = |k: &str| row[k].as_str().unwrap().to_string();
            (text("version"), text("label"), text("title"), text("detail"))
        }).collect()
    }

    fn staged(path: &str, release: &Release) -> Option<Staged> {
        Some(Staged { path: PathBuf::from(path), version: release.version.clone(), prerelease: release.prerelease })
    }

    #[test]
    fn starts_with_no_accounts_and_no_alerts() {
        let mut c = ctl("mac", None);
        let st = c.settings_state(&HostInfo::default());
        assert_eq!(st["prefs"]["usageNotify"], true, "사용량 알림 기본 켜짐");
        assert_eq!(st["prefs"]["expiryNotify"], true, "만료 알림 기본 켜짐");
        ipc(&mut c, json!({"cmd": "pref", "key": "usageNotify", "value": false}));
        ipc(&mut c, json!({"cmd": "pref", "key": "expiryNotify", "value": false}));
        let st = c.settings_state(&HostInfo::default());
        assert_eq!((st["prefs"]["usageNotify"].clone(), st["prefs"]["expiryNotify"].clone()), (json!(false), json!(false)));
        assert!(accounts::load(c.state()).is_empty(), "처음엔 연결된 계정이 없음");
        assert!(c.settings_state(&HostInfo::default())["accounts"].as_array().unwrap().is_empty());
        assert_eq!(crate::engine::alert_rule(c.state(), "claude-1:5시간"), (true, vec![]), "알림 기준도 없음");
    }

    #[test]
    fn claude_live_updates_connect_automatically_and_removal_preserves_the_profile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = json!({"model":"opus","statusLine":{"type":"command","command":"mine.sh","padding":7}});
        std::fs::write(&path, original.to_string()).unwrap();
        let local_history = dir.path().join("local-history");
        std::fs::write(&local_history, "keep").unwrap();
        let mut c = ctl("windows", None);
        seed(&mut c, &["claude-9", "codex-1"]);
        let mut list = accounts::load(c.state());
        list[0].dir = dir.path().to_string_lossy().into();
        accounts::save(&mut c.notices.state, &list).unwrap();
        c.startup();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("statusline --account claude-9"), "{text}");
        assert_eq!(accounts::load(c.state())[0].chain.as_deref(), Some("mine.sh"));
        c.startup();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        let read = || serde_json::from_str::<Value>(&std::fs::read_to_string(&path).unwrap()).unwrap();
        ipc(&mut c, json!({"cmd": "remove", "id": "claude-9"}));
        assert_eq!(read(), original);
        assert_eq!(std::fs::read_to_string(&local_history).unwrap(), "keep");
        assert!(!accounts::load(c.state()).iter().any(|a| a.id == "claude-9"));
    }

    fn wait_for_cleanup(c: &mut Controller) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !c.deleted_profiles.is_empty() && std::time::Instant::now() < end {
            c.poll_profile_deletions();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(c.deleted_profiles.is_empty());
    }

    #[test]
    fn cancel_removes_a_nonempty_pending_profile_and_saved_profiles_can_be_cleaned_up() {
        let mut c = ctl("windows", None);
        let saved = accounts::create_profile("codex", &[]).unwrap();
        let pending = accounts::create_profile("codex", std::slice::from_ref(&saved)).unwrap();
        accounts::unmark_profile(&saved.path());
        for acc in [&saved, &pending] {
            std::fs::write(acc.path().join("history.json"), "fixture").unwrap();
        }
        c.pending_new = Some(pending.clone());
        c.settings_opened();
        let listed = |c: &Controller, acc: &Account| c.settings_state(&HostInfo::default())["inactiveProfiles"]
            .as_array().unwrap().iter().any(|name| name.as_str() == Some(&acc.id));
        assert!(!listed(&c, &pending));
        assert!(listed(&c, &saved));
        assert!(accounts::profile_is_marked(&pending.path()));
        let primary = Account { dir: "fixture-primary".into(), ..saved.clone() };
        let candidates = crate::fallback::candidates(&primary, &[]);
        assert!(candidates.contains(&saved.path()));
        assert!(!candidates.contains(&pending.path()));
        ipc(&mut c, json!({"cmd":"removeInactiveProfile", "id":pending.id}));
        assert!(pending.path().exists());

        ipc(&mut c, json!({"cmd":"loginCancel"}));
        wait_for_cleanup(&mut c);
        assert!(!pending.path().exists());
        assert!(saved.path().join("history.json").exists());
        assert!(listed(&c, &saved));

        ipc(&mut c, json!({"cmd":"removeInactiveProfile", "id":saved.id}));
        wait_for_cleanup(&mut c);
        assert!(!saved.path().exists());
        assert!(!listed(&c, &saved));
    }

    #[test]
    fn profile_deletion_stops_and_restores_the_live_link_if_account_save_fails() {
        let mut c = ctl("windows", None);
        let mut a = accounts::create_profile("claude", &[]).unwrap();
        let dir = a.path();
        accounts::unmark_profile(&dir);
        std::fs::write(dir.join("history.json"), "keep").unwrap();
        let settings = dir.join("settings.json");
        std::fs::write(&settings, r#"{"statusLine":{"type":"command","command":"use-local","padding":9}}"#).unwrap();
        accounts::link(&mut a, &std::env::current_exe().unwrap()).unwrap();
        let linked = std::fs::read_to_string(&settings).unwrap();
        accounts::save(&mut c.notices.state, std::slice::from_ref(&a)).unwrap();

        c.remove_account(&a.id, |_, _| Err(std::io::ErrorKind::PermissionDenied.into()));
        assert!(c.error().is_some());
        assert!(c.deleted_profiles.is_empty());
        assert_eq!(accounts::load(c.state()), vec![a.clone()]);
        assert_eq!(std::fs::read_to_string(dir.join("history.json")).unwrap(), "keep");
        assert_eq!(std::fs::read_to_string(settings).unwrap(), linked);
        assert!(!accounts::profile_is_marked(&dir));
        ipc(&mut c, json!({"cmd": "remove", "id": a.id}));
        wait_for_cleanup(&mut c);
        assert!(accounts::load(c.state()).is_empty());
        assert!(!dir.exists());
    }

    #[test]
    fn close_and_quit_are_platform_effects() {
        let mut c = ctl("mac", None);
        assert_eq!(ipc(&mut c, json!({"cmd": "close"})), vec![Effect::CloseSettings]);
        assert_eq!(ipc(&mut c, json!({"cmd": "quit"})), vec![Effect::Quit]);
    }

    #[test]
    fn prefs_are_validated_and_saved() {
        let mut c = ctl("windows", None);
        let fx = ipc(&mut c, json!({"cmd": "pref", "key": "mode", "value": "time"}));
        assert!(fx.contains(&Effect::Redraw) && fx.contains(&Effect::Push));
        assert!(time_shown(&c));
        ipc(&mut c, json!({"cmd": "pref", "key": "mode", "value": "bogus"}));
        assert!(time_shown(&c), "잘못된 값은 무시");
        ipc(&mut c, json!({"cmd": "pref", "key": "refresh", "value": 2}));
        assert_eq!(c.state().pref_f64("refresh_minutes"), Some(2.0), "직접 입력한 분은 그대로");
        ipc(&mut c, json!({"cmd": "pref", "key": "refresh", "value": 7.4}));
        assert_eq!(c.state().pref_f64("refresh_minutes"), Some(7.0), "분 단위 정수");
        ipc(&mut c, json!({"cmd": "pref", "key": "refresh", "value": 90}));
        assert_eq!(c.state().pref_f64("refresh_minutes"), Some(60.0), "입력 칸 범위 1~60");
        ipc(&mut c, json!({"cmd": "pref", "key": "refresh", "value": "x"}));
        assert_eq!(c.state().pref_f64("refresh_minutes"), Some(60.0), "숫자가 아니면 무시");
        let fx = ipc(&mut c, json!({"cmd": "pref", "key": "side", "value": "left"}));
        assert!(fx.contains(&Effect::PlatformPref("side".into())));
        assert_eq!(c.state().pref_str("side", "right"), "left");
        let fx = ipc(&mut c, json!({"cmd": "pref", "key": "autostart", "value": true}));
        assert!(fx.contains(&Effect::SetAutostart(true)));
        assert!(ipc(&mut c, json!({"cmd": "pref", "key": "nope", "value": 1})) == vec![Effect::Push]);
    }

    /// 등록된 codex-1의 주간 40% (기록에 들어가는 스냅숏)
    fn recorded_snapshot(now: f64) -> Snapshot {
        let mut snap = codex_snapshot(now);
        snap.revisions.insert("codex-1".into(), 0);
        snap
    }

    #[test]
    fn history_meter_toggle_keeps_order_and_one_selection() {
        let mut c = ctl("windows", None);
        seed(&mut c, &["codex-1", "claude-1"]);
        let now = time::now();
        let points = ["5시간", "주간"].into_iter().map(|meter| crate::history::Point {
            ts: now - 60.0, account_id: "codex-1".into(), meter: meter.into(), ratio: 0.4,
            resets_at: Some(now + 3600.0),
        }).collect();
        assert_eq!(c.history.record_points(points, now), 2);
        let toggle = |c: &mut Controller, meter: &str| { ipc(c, json!({"cmd": "pref", "key": "historyMeterToggle", "value": meter})); };
        toggle(&mut c, "주간");
        assert_eq!(c.state().0["prefs"]["historyMeters"], json!(["5시간", "주간"]));
        assert_eq!(c.state().pref_str("historyMeter", ""), "5시간");
        ipc(&mut c, json!({"cmd": "pref", "key": "history", "value": true}));
        c.notices.state.0.insert("alerts".into(), json!({"codex-1:5시간": {"at": [90]}, "codex-1:주간": {"at": [50]}}));
        let page = c.settings_state(&HostInfo::default())["history"].clone();
        assert_eq!(page["selectedMeters"], json!(["5시간", "주간"]));
        let meter0 = page["alertLines"][0]["meter"].as_str().unwrap();
        assert!(matches!(meter0, "5시간" | "5-hour"), "unexpected meter label: {meter0}");
        assert_eq!(page["alertLines"][0]["label"], format!("{meter0} 90%"));
        assert_eq!(page["alertLines"][1]["colorIndex"], 1);
        assert_eq!(page["hasAlerts"], true);
        // 영어·한국어 로케일 양쪽에서 알림 기준선 라벨을 명시 검증
        ipc(&mut c, json!({"cmd": "pref", "key": "locale", "value": "en"}));
        assert_eq!(c.settings_state(&HostInfo::default())["history"]["alertLines"][0]["label"], "5-hour 90%");
        ipc(&mut c, json!({"cmd": "pref", "key": "locale", "value": "ko"}));
        assert_eq!(c.settings_state(&HostInfo::default())["history"]["alertLines"][0]["label"], "5시간 90%");
        toggle(&mut c, "5시간");
        assert_eq!(c.state().0["prefs"]["historyMeters"], json!(["주간"]));
        toggle(&mut c, "주간");
        assert_eq!(c.state().0["prefs"]["historyMeters"], json!(["주간"]));
        ipc(&mut c, json!({"cmd": "pref", "key": "historyMeter", "value": "5시간"}));
        assert_eq!(c.state().0["prefs"]["historyMeters"], json!(["5시간"]));
        ipc(&mut c, json!({"cmd": "pref", "key": "historyAccount", "value": "claude-1"}));
        assert!(c.state().0["prefs"].get("historyMeters").is_none());
    }

    /// 이번 주기의 기준 그래프: 겹쳐 보는 그래프만 받고, 고르면 기간도 이번 주기로. 계정을 바꾸거나 초기화하면 지움
    #[test]
    fn history_cycle_meter_takes_a_selected_meter_and_opens_the_cycle() {
        let mut c = ctl("windows", None);
        seed(&mut c, &["codex-1", "claude-1"]);
        let now = time::now();
        let week_end = now + 3.0 * 86_400.0;
        let points = [("5시간", now + 3600.0), ("주간", week_end)].into_iter().map(|(meter, reset)| crate::history::Point {
            ts: now - 60.0, account_id: "codex-1".into(), meter: meter.into(), ratio: 0.4, resets_at: Some(reset),
        }).collect();
        assert_eq!(c.history.record_points(points, now), 2);
        ipc(&mut c, json!({"cmd": "pref", "key": "history", "value": true}));
        ipc(&mut c, json!({"cmd": "pref", "key": "historyMeterToggle", "value": "주간"}));
        ipc(&mut c, json!({"cmd": "pref", "key": "historyRange", "value": "24h"}));
        let cycle_meter = |c: &mut Controller, key: &str| { ipc(c, json!({"cmd": "pref", "key": "historyCycleMeter", "value": key})); };
        let page = |c: &Controller| c.settings_state(&HostInfo::default())["history"].clone();
        // 고르지 않은 그래프·이상한 값은 무시
        cycle_meter(&mut c, "Fable 주간");
        cycle_meter(&mut c, "주\n간");
        assert!(c.state().0["prefs"].get("historyCycleMeter").is_none());
        assert_eq!(c.state().pref_str("historyRange", ""), "24h");
        // 고른 그래프면 저장하고 이번 주기로
        cycle_meter(&mut c, "주간");
        assert_eq!(c.state().pref_str("historyCycleMeter", ""), "주간");
        assert_eq!(c.state().pref_str("historyRange", ""), "cycle");
        ipc(&mut c, json!({"cmd": "pref", "key": "locale", "value": "ko"}));
        let ko = page(&c);
        assert_eq!((ko["range"].clone(), ko["cycleMeter"].clone(), ko["cycleLabel"].clone()), (json!("cycle"), json!("주간"), json!("주간 주기")));
        assert!((ko["frameEnd"].as_f64().unwrap() - week_end).abs() < 1.0, "주간 창이 틀");
        ipc(&mut c, json!({"cmd": "pref", "key": "locale", "value": "en"}));
        assert_eq!(page(&c)["cycleLabel"], "Weekly cycle");
        ipc(&mut c, json!({"cmd": "pref", "key": "locale", "value": "ko"}));
        cycle_meter(&mut c, "5시간");
        let five = page(&c);
        assert_eq!((five["cycleMeter"].clone(), five["cycleLabel"].clone()), (json!("5시간"), json!("5시간 주기")));
        assert!((five["frameEnd"].as_f64().unwrap() - (now + 3600.0)).abs() < 1.0, "5시간 창이 틀");
        // 기준 그래프를 겹쳐 보기에서 빼면 남은 첫 그래프 (하나만 보면 기준 이름 없음)
        cycle_meter(&mut c, "주간");
        ipc(&mut c, json!({"cmd": "pref", "key": "historyMeterToggle", "value": "주간"}));
        let single = page(&c);
        assert_eq!((single["cycleMeter"].clone(), single["cycleLabel"].clone()), (json!("5시간"), json!("")));
        // 계정을 바꾸거나 일반 설정을 초기화하면 지움
        ipc(&mut c, json!({"cmd": "pref", "key": "historyMeterToggle", "value": "주간"}));
        cycle_meter(&mut c, "주간");
        ipc(&mut c, json!({"cmd": "pref", "key": "historyAccount", "value": "claude-1"}));
        assert!(c.state().0["prefs"].get("historyCycleMeter").is_none());
        ipc(&mut c, json!({"cmd": "pref", "key": "historyAccount", "value": "codex-1"}));
        ipc(&mut c, json!({"cmd": "pref", "key": "historyMeterToggle", "value": "주간"}));
        cycle_meter(&mut c, "주간");
        assert_eq!(c.state().pref_str("historyCycleMeter", ""), "주간");
        c.reset_scope("general");
        assert!(c.state().0["prefs"].get("historyCycleMeter").is_none());
    }

    #[test]
    fn usage_history_is_opt_in_and_follows_snapshots() {
        let mut c = ctl("windows", None);
        seed(&mut c, &["codex-1"]);
        let host = HostInfo::default();
        let now = time::now();
        c.apply_snapshot(recorded_snapshot(now));
        assert!(!c.history.stored(), "꺼져 있으면 쓰지 않음");
        let state = c.settings_state(&host);
        assert_eq!(state["prefs"]["history"], false);
        assert!(state["prefs"].get("historyChart").is_none());
        assert_eq!((state["history"]["enabled"].clone(), state["history"]["stored"].clone()), (json!(false), json!(false)));
        // 켜면 지금 값부터 바로 기록
        let fx = ipc(&mut c, json!({"cmd": "pref", "key": "history", "value": true}));
        assert!(fx.contains(&Effect::Push) && !fx.contains(&Effect::Redraw), "위젯은 다시 그리지 않음");
        assert!(c.history.stored());
        let page = c.settings_state(&host)["history"].clone();
        assert_eq!((page["enabled"].clone(), page["stored"].clone(), page["hasData"].clone()), (json!(true), json!(true), json!(true)));
        assert_eq!((page["account"].clone(), page["meter"].clone(), page["range"].clone()), (json!("codex-1"), json!("주간"), json!("24h")));
        // 보기 설정: 잘못된 값은 무시
        ipc(&mut c, json!({"cmd": "pref", "key": "historyRange", "value": "cycle"}));
        ipc(&mut c, json!({"cmd": "pref", "key": "historyRange", "value": "bad"}));
        ipc(&mut c, json!({"cmd": "pref", "key": "historyChart", "value": "bar"}));
        ipc(&mut c, json!({"cmd": "pref", "key": "historyMeter", "value": "주간"}));
        ipc(&mut c, json!({"cmd": "pref", "key": "historyAccount", "value": "nobody"}));
        let state = c.settings_state(&host);
        assert_eq!(state["history"]["range"], "cycle");
        assert!(state["prefs"].get("historyChart").is_none());
        assert_eq!(c.state().pref_str("historyMeter", ""), "주간", "없는 계정은 무시");
        ipc(&mut c, json!({"cmd": "pref", "key": "historyAccount", "value": "codex-1"}));
        assert_eq!(c.state().pref_str("historyMeter", "-"), "-", "계정을 바꾸면 그래프는 처음부터");
        // 기록 삭제: 파일만 지우고 켜 둔 설정은 그대로
        ipc(&mut c, json!({"cmd": "clearHistory"}));
        assert!(!c.history.stored());
        assert!(crate::history::enabled(c.state()));
        // 끄면 더 적지 않음
        ipc(&mut c, json!({"cmd": "pref", "key": "history", "value": false}));
        c.apply_snapshot(recorded_snapshot(now + 600.0));
        assert!(!c.history.stored());
        assert_eq!((c.settings_state(&host)["history"]["enabled"].clone(), c.settings_state(&host)["history"]["stored"].clone()), (json!(false), json!(false)));
    }

    #[test]
    fn history_view_settings_are_validated_and_reset() {
        let mut c = ctl("windows", None);
        seed(&mut c, &["codex-1"]);
        let host = HostInfo::default();
        let now = time::now();
        ipc(&mut c, json!({"cmd": "pref", "key": "history", "value": true}));
        c.apply_snapshot(recorded_snapshot(now));
        let pref = |c: &mut Controller, key: &str, value: Value| {
            ipc(c, json!({"cmd": "pref", "key": key, "value": value}));
        };
        let state = c.settings_state(&host);
        assert_eq!(state["prefs"]["historyBasis"], "used");
        for key in ["historyMsReset", "historyMsRefill", "historyMsCoupon", "historyMsAlerts"] {
            assert_eq!(state["prefs"][key], true, "{key}: 기본 켜짐");
        }
        assert_eq!(state["history"]["left"], false);
        assert_eq!(state["history"]["alertLines"], json!([]));
        assert_eq!(state["history"]["hasAlerts"], false);
        // 사용량·남은 양: 그 둘만
        pref(&mut c, "historyBasis", json!("left"));
        pref(&mut c, "historyBasis", json!("sideways"));
        pref(&mut c, "historyMsReset", json!(false));
        pref(&mut c, "historyMsRefill", json!("no"));
        let state = c.settings_state(&host);
        assert_eq!((state["prefs"]["historyBasis"].clone(), state["history"]["left"].clone()), (json!("left"), json!(true)));
        assert_eq!((state["prefs"]["historyMsReset"].clone(), state["prefs"]["historyMsRefill"].clone()), (json!(false), json!(true)), "켜고 끄기만");
        assert_eq!(state["history"]["alertLines"], json!([]));
        assert_eq!(state["history"]["hasAlerts"], false);
        // 알림 기준선은 선택한 그래프의 사용량 알림 기준을 그대로 따름
        c.notices.state.0.insert("alerts".into(), json!({"codex-1:주간": {"at": [50, 90]}}));
        let lines = |c: &Controller| c.settings_state(&host)["history"]["alertLines"].as_array().unwrap().iter().map(|l| l["at"].as_f64().unwrap()).collect::<Vec<_>>();
        assert_eq!(lines(&c), [50.0, 10.0], "사용량 기준 50%·90% → 남은 양 50%·10%");
        assert_eq!(c.settings_state(&host)["history"]["hasAlerts"], true);
        pref(&mut c, "historyMsAlerts", json!(false));
        assert!(lines(&c).is_empty());
        assert_eq!(c.settings_state(&host)["history"]["hasAlerts"], true);
        pref(&mut c, "historyMsAlerts", json!(true));
        c.notices.state.0.insert("alerts".into(), json!({"codex-1:주간": {"on": false, "at": [50, 90]}}));
        assert!(lines(&c).is_empty());
        assert_eq!(c.settings_state(&host)["history"]["hasAlerts"], false);
        pref(&mut c, "historyMsAlerts", json!(false));
        assert!(lines(&c).is_empty());
        // 직접 지정: 처음 고르면 지금 시간 칸까지 24시간, 기간을 바꾸면 직접 지정으로
        pref(&mut c, "historyRange", json!("custom"));
        let (from, to) = (c.state().pref_f64("historyFrom").unwrap(), c.state().pref_f64("historyTo").unwrap());
        assert_eq!(to - from, 24.0 * 3600.0);
        assert!(to > now && to <= now + 3600.0 + 1.0);
        let page = c.settings_state(&host)["history"].clone();
        assert_eq!(page["range"], "custom");
        assert_eq!(page["custom"]["days"].as_array().unwrap().len(), 31);
        pref(&mut c, "historyRange", json!("24h"));
        pref(&mut c, "historySpan", json!(format!("{}:{}", to - 5.0 * 3600.0, to - 3600.0)));
        assert_eq!(c.state().pref_str("historyRange", ""), "custom", "기간을 바꾸면 직접 지정으로");
        assert_eq!((c.state().pref_f64("historyFrom"), c.state().pref_f64("historyTo")), (Some(to - 5.0 * 3600.0), Some(to - 3600.0)));
        pref(&mut c, "historyRange", json!("custom"));
        assert_eq!(c.state().pref_f64("historyFrom"), Some(to - 5.0 * 3600.0), "저장된 기간은 그대로");
        for bad in [json!("garbage"), json!("from:31:0"), json!(5), json!(format!("{}:{}", to, to - 3600.0))] {
            pref(&mut c, "historySpan", bad);
        }
        assert_eq!((c.state().pref_f64("historyFrom"), c.state().pref_f64("historyTo")), (Some(to - 5.0 * 3600.0), Some(to - 3600.0)), "잘못된 기간은 무시");
        pref(&mut c, "historySpan", json!("to:0:24"));
        let (end, after) = (c.state().pref_f64("historyTo").unwrap(), time::now());
        assert!(end >= to && end > after && end <= after + 3600.0, "지금 시간 칸까지");
        // 일반 초기화: 보기 설정 모두 처음으로
        ipc(&mut c, json!({"cmd": "resetPrefs", "scope": "general"}));
        for key in ["historyBasis", "historyFrom", "historyTo", "historyRange", "historyMsReset", "historyMsAlerts"] {
            assert!(c.state().0["prefs"].get(key).is_none(), "{key}");
        }
    }

    #[test]
    fn removing_an_account_drops_its_history() {
        let mut c = ctl("windows", None);
        seed(&mut c, &["codex-1", "claude-1"]);
        let now = time::now();
        ipc(&mut c, json!({"cmd": "pref", "key": "history", "value": true}));
        c.apply_snapshot(recorded_snapshot(now));
        assert!(c.history.points(now).iter().any(|p| p.account_id == "codex-1"));
        c.remove_account("codex-1", |_, _| Ok(()));
        assert!(c.history.points(now).is_empty());
    }

    #[test]
    fn resets_turn_history_off_but_keep_the_file() {
        let mut c = ctl("windows", None);
        seed(&mut c, &["codex-1"]);
        let host = HostInfo::default();
        let now = time::now();
        ipc(&mut c, json!({"cmd": "pref", "key": "history", "value": true}));
        c.apply_snapshot(recorded_snapshot(now));
        ipc(&mut c, json!({"cmd": "resetSettings"}));
        assert!(!crate::history::enabled(c.state()));
        assert_eq!((c.settings_state(&host)["history"]["enabled"].clone(), c.settings_state(&host)["history"]["stored"].clone()), (json!(false), json!(true)));
        ipc(&mut c, json!({"cmd": "pref", "key": "history", "value": true}));
        ipc(&mut c, json!({"cmd": "pref", "key": "historyRange", "value": "7d"}));
        ipc(&mut c, json!({"cmd": "resetPrefs", "scope": "alerts"}));
        assert!(crate::history::enabled(c.state()), "다른 페이지 초기화는 그대로");
        ipc(&mut c, json!({"cmd": "resetPrefs", "scope": "general"}));
        assert!(!crate::history::enabled(c.state()));
        assert_eq!(c.state().pref_str("historyRange", "24h"), "24h");
        assert!(c.history.stored());
    }

    #[test]
    fn history_off_still_prunes_an_old_file_but_records_nothing() {
        let mut c = ctl("windows", None);
        seed(&mut c, &["codex-1"]);
        let now = time::now().floor();
        let point = |ts: f64| crate::history::Point { ts, account_id: "codex-1".into(), meter: "주간".into(), ratio: 0.5, resets_at: None };
        let path = crate::history::path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // 켰다가 끈 뒤 남은 파일: 30일 지난 값과 아직 남길 값
        let line = |p| format!("{}\n", serde_json::to_string(&p).unwrap());
        std::fs::write(&path, line(point(now - 31.0 * time::DAY)) + &line(point(now - 10.0 * time::DAY))).unwrap();
        assert!(!crate::history::enabled(c.state()));
        c.apply_snapshot(recorded_snapshot(now));
        assert_eq!(c.history.points(now), [point(now - 10.0 * time::DAY)], "30일 지난 값만 지우고, 꺼져 있어 새 값은 적지 않음");
        // 6시간에 한 번 (켜 두었을 때의 정리부터 셈). 남는 값이 없으면 파일을 지움
        ipc(&mut c, json!({"cmd": "pref", "key": "history", "value": true}));
        ipc(&mut c, json!({"cmd": "pref", "key": "history", "value": false}));
        std::fs::write(&path, line(point(now - 31.0 * time::DAY))).unwrap();
        c.apply_snapshot(recorded_snapshot(now + 60.0));
        assert!(c.history.stored(), "6시간에 한 번");
        c.apply_snapshot(recorded_snapshot(now + 6.0 * time::HOUR));
        assert!(!c.history.stored() && !path.exists());
    }

    #[test]
    fn theme_follows_the_system_by_default() {
        let mut c = ctl("windows", None);
        let host = HostInfo::default();
        assert_eq!(c.settings_state(&host)["prefs"]["theme"], "system");
        let fx = ipc(&mut c, json!({"cmd": "pref", "key": "theme", "value": "light"}));
        assert!(fx.contains(&Effect::Push) && !fx.contains(&Effect::Redraw), "위젯은 다시 그리지 않음");
        assert_eq!(c.settings_state(&host)["prefs"]["theme"], "light");
        ipc(&mut c, json!({"cmd": "pref", "key": "theme", "value": "sepia"}));
        assert_eq!(c.settings_state(&host)["prefs"]["theme"], "light", "잘못된 값은 무시");
    }

    #[test]
    fn page_reset_only_touches_that_page() {
        let mut c = ctl("windows", None);
        seed(&mut c, &["claude-1", "codex-1"]);
        ipc(&mut c, json!({"cmd": "pref", "key": "mode", "value": "time"}));
        ipc(&mut c, json!({"cmd": "pref", "key": "barPx", "value": 180}));
        ipc(&mut c, json!({"cmd": "pref", "key": "theme", "value": "dark"}));
        ipc(&mut c, json!({"cmd": "pref", "key": "usageNotify", "value": false}));
        ipc(&mut c, json!({"cmd": "expiry", "id": "codex-1", "kind": "login", "on": false, "days": 7}));
        ipc(&mut c, json!({"cmd": "meterWidget", "key": "claude-1:", "target": "screen", "value": false}));
        let shown = |c: &Controller| c.settings_state(&HostInfo::default())["accounts"][0]["screen"].clone();
        assert_eq!(shown(&c), 0);
        c.notices.state.0.insert("alerts".into(), json!({"claude-1:5시간": {"on": true, "at": [80]}}));
        // 작업 표시줄 위젯: 표시 값·막대 길이만. 화면 위젯과 켜고 끈 상태는 그대로
        c.set_pref("widget", json!(false));
        let fx = ipc(&mut c, json!({"cmd": "resetPrefs", "scope": "bar"}));
        assert!(fx.contains(&Effect::PlatformPref("widget".into())) && fx.contains(&Effect::Push));
        assert!(!time_shown(&c) && !c.state().pref_bool("widget", true));
        assert_eq!(c.state().pref_f64("barPx"), None);
        assert_eq!(shown(&c), 0, "화면 위젯에서 뺀 계정은 그대로");
        ipc(&mut c, json!({"cmd": "resetPrefs", "scope": "screen"}));
        assert_eq!(shown(&c), 2, "다시 표시");
        assert_eq!(c.state().pref_str("theme", "system"), "dark", "일반 설정은 그대로");
        assert!(c.state().0.get("alerts").is_some(), "알림 기준은 그대로");
        // 알림: 알림 켜기·끄기와 그래프별 기준
        ipc(&mut c, json!({"cmd": "resetPrefs", "scope": "alerts"}));
        assert!(c.state().pref_bool("usageNotify", true));
        assert!(c.state().0.get("alerts").is_none());
        assert_eq!(crate::expiry::rule(c.state(), "codex-1", crate::expiry::Kind::Login), crate::expiry::Rule { on: true, days: 3 });
        assert_eq!(c.state().pref_str("theme", "system"), "dark");
        // 일반: 테마
        ipc(&mut c, json!({"cmd": "resetPrefs", "scope": "general"}));
        assert_eq!(c.state().pref_str("theme", "system"), "system");
        assert_eq!(accounts::load(c.state()).len(), 2, "계정은 그대로");
        assert!(ipc(&mut c, json!({"cmd": "resetPrefs", "scope": "nope"})).is_empty());
    }

    #[test]
    fn reset_keeps_accounts_and_clears_settings() {
        let mut c = ctl("windows", None);
        seed(&mut c, &["claude-1", "codex-1"]);
        let before = accounts::load(c.state()).len();
        ipc(&mut c, json!({"cmd": "pref", "key": "mode", "value": "time"}));
        ipc(&mut c, json!({"cmd": "pref", "key": "barPx", "value": 180}));
        c.notices.state.0.insert("alerts".into(), json!({"claude-1:5시간": {"on": true, "at": [80]}}));
        let fx = ipc(&mut c, json!({"cmd": "resetSettings"}));
        assert!(fx.contains(&Effect::PlatformPref("widget".into())) && fx.contains(&Effect::Push));
        assert!(!time_shown(&c));
        assert_eq!(c.state().pref_f64("barPx"), None);
        assert!(c.state().0.get("alerts").is_none());
        assert_eq!(accounts::load(c.state()).len(), before, "계정은 그대로");
    }

    #[test]
    fn expiry_rules_are_per_account_and_per_kind() {
        use crate::expiry::{Kind, Rule};
        let mut c = ctl("windows", None);
        seed(&mut c, &["claude-1", "codex-1"]);
        let fx = ipc(&mut c, json!({"cmd": "expiry", "id": "codex-1", "kind": "subscription", "on": false, "days": 7}));
        assert!(fx.contains(&Effect::Push));
        assert_eq!(crate::expiry::rule(c.state(), "codex-1", Kind::Subscription), Rule { on: false, days: 7 });
        // 시점만 보내면 켜짐은 그대로, 범위 밖 시점은 맞춤
        ipc(&mut c, json!({"cmd": "expiry", "id": "codex-1", "kind": "refill", "days": 40}));
        assert_eq!(crate::expiry::rule(c.state(), "codex-1", Kind::Refill), Rule { on: true, days: 14 });
        // 그 계정에 없는 종류, 없는 계정, 모르는 종류는 무시
        for msg in [
            json!({"cmd": "expiry", "id": "claude-1", "kind": "subscription", "on": false}),
            json!({"cmd": "expiry", "id": "codex-9", "kind": "login", "on": false}),
            json!({"cmd": "expiry", "id": "codex-1", "kind": "nap", "on": false}),
        ] {
            ipc(&mut c, msg);
        }
        assert!(c.state().0["expiry"].get("claude-1").is_none() && c.state().0["expiry"].get("codex-9").is_none());
        // 설정 창: 계정 종류에 있는 항목만, 끝나는 날은 알 때만
        let st = c.settings_state(&HostInfo::default());
        let kinds = |i: usize| st["accounts"][i]["expiry"].as_array().unwrap().iter()
            .map(|e| (e["kind"].as_str().unwrap().to_string(), e["on"].as_bool().unwrap(), e["days"].as_u64().unwrap(), e["ends"].is_null()))
            .collect::<Vec<_>>();
        let (claude, codex) = if st["accounts"][0]["provider"] == "claude" { (0, 1) } else { (1, 0) };
        assert_eq!(kinds(claude), [("login".into(), true, 3, true), ("refill".into(), true, 1, true), ("coupon".into(), true, 1, true)]);
        assert_eq!(kinds(codex), [("login".into(), true, 3, true), ("refill".into(), true, 14, true), ("subscription".into(), false, 7, true)]);
        // 계정을 지우면 만료 설정도
        ipc(&mut c, json!({"cmd": "remove", "id": "codex-1"}));
        assert!(c.state().0["expiry"].get("codex-1").is_none());
    }

    #[test]
    fn locale_switches_language() {
        let mut c = ctl("windows", None);
        let host = HostInfo::default();
        assert_eq!(c.settings_state(&host)["prefs"]["locale"], "system");
        let fx = ipc(&mut c, json!({"cmd": "pref", "key": "locale", "value": "en"}));
        assert!(fx.contains(&Effect::PlatformPref("locale".into())) && fx.contains(&Effect::Redraw));
        assert_eq!(c.settings_state(&host)["lang"], "en");
        assert_eq!(crate::texts::meter_label("Fable 주간"), "Fable weekly");
        ipc(&mut c, json!({"cmd": "pref", "key": "locale", "value": "ko"}));
        assert_eq!(c.settings_state(&host)["lang"], "ko");
        assert_eq!(crate::texts::meter_label("5시간"), "5시간");
        ipc(&mut c, json!({"cmd": "pref", "key": "locale", "value": "fr"}));
        assert_eq!(c.settings_state(&host)["prefs"]["locale"], "ko", "잘못된 값은 무시");
    }

    #[test]
    fn menubar_rows_choice() {
        let mut c = ctl("mac", None);
        let host = HostInfo::default();
        assert_eq!(c.settings_state(&host)["prefs"]["menubarRows"], 2, "기본은 2줄");
        let fx = ipc(&mut c, json!({"cmd": "pref", "key": "menubarRows", "value": 5}));
        assert!(fx.contains(&Effect::Redraw) && fx.contains(&Effect::Push), "메뉴 막대를 다시 그림");
        assert_eq!(c.settings_state(&host)["prefs"]["menubarRows"], 5);
        for wrong in [json!(0), json!(7), json!("three")] {
            ipc(&mut c, json!({"cmd": "pref", "key": "menubarRows", "value": wrong}));
            assert_eq!(crate::widget_graphs::lines(c.state(), Target::Bar), 5, "잘못된 값은 무시");
        }
        // 화면 위젯은 따로
        assert_eq!(c.settings_state(&host)["prefs"]["screenWidgetRows"], 4);
        ipc(&mut c, json!({"cmd": "pref", "key": "screenWidgetRows", "value": 3}));
        let rows = |c: &Controller| [Target::Bar, Target::Screen].map(|t| crate::widget_look::account(c.state(), t, "claude-1").lines);
        assert_eq!(rows(&c), [5, 3]);
        ipc(&mut c, json!({"cmd": "resetPrefs", "scope": "screen"}));
        assert_eq!(rows(&c), [5, 4]);
        // 메뉴 막대 페이지 초기화로 되돌아옴
        ipc(&mut c, json!({"cmd": "resetPrefs", "scope": "bar"}));
        assert_eq!(c.settings_state(&host)["prefs"]["menubarRows"], 2);
        // 0.7.0까지 저장한 값
        c.notices.state.set_pref("menubarRows", json!("one"));
        assert_eq!(crate::widget_graphs::lines(c.state(), Target::Bar), 1);
    }

    #[test]
    fn only_the_screen_widget_puts_accounts_side_by_side() {
        let mut c = ctl("windows", None);
        for (key, kept) in [("widgetView", "all"), ("screenWidgetView", "across")] {
            ipc(&mut c, json!({"cmd": "pref", "key": key, "value": "across"}));
            assert_eq!(c.state().pref_str(key, "all"), kept);
        }
        assert!(crate::screen_widget::across(c.state()));
        assert_eq!(c.settings_state(&HostInfo::default())["prefs"]["screen"]["view"], "across");
        ipc(&mut c, json!({"cmd": "resetPrefs", "scope": "screen"}));
        assert!(!crate::screen_widget::across(c.state()));
    }

    #[test]
    fn widget_bars_can_be_turned_off() {
        let mut c = ctl("windows", None);
        let host = HostInfo { widget_preview: Some(json!({"keep": true})), ..HostInfo::default() };
        assert_eq!(c.settings_state(&host)["prefs"]["bar"]["bars"], true, "기본은 막대 표시");
        assert_eq!(c.settings_state(&host)["widgetPreview"]["keep"], true, "미리 보기는 그대로 전달");
        let fx = ipc(&mut c, json!({"cmd": "pref", "key": "bars", "value": false}));
        assert!(fx.contains(&Effect::Redraw) && fx.contains(&Effect::Push));
        assert_eq!(c.settings_state(&host)["prefs"]["bar"]["bars"], false);
        // 위젯 페이지 초기화로 되돌아옴
        ipc(&mut c, json!({"cmd": "resetPrefs", "scope": "bar"}));
        assert_eq!(c.settings_state(&host)["prefs"]["bar"]["bars"], true);
    }

    #[test]
    fn bar_length_is_pixels_with_a_default() {
        let mut c = ctl("windows", None);
        let host = HostInfo { bar_range: Some((75.0, 77.0, 240.0)), ..HostInfo::default() };
        let st = c.settings_state(&host);
        assert!(st["prefs"]["barPx"].is_null(), "설정 없음 = 기본");
        assert_eq!(st["prefs"]["barDefault"], 77.0);
        let fx = ipc(&mut c, json!({"cmd": "pref", "key": "barPx", "value": 130.4}));
        assert!(fx.contains(&Effect::Redraw));
        assert_eq!(c.state().pref_f64("barPx"), Some(130.0));
        ipc(&mut c, json!({"cmd": "pref", "key": "barPx", "value": null}));
        assert_eq!(c.state().pref_f64("barPx"), None, "기본값으로");
        // 설정 창의 슬라이더: 0은 끔. 끈 동안 길이는 남고, 길이를 정하면 켜짐
        for (target, keys, set) in [
            (Target::Bar, ["barPx", "bars"], json!({"cmd": "pref"})),
            (Target::Screen, ["screenWidgetBarPx", "screenWidgetBars"], json!({"cmd": "pref"})),
            (Target::Bar, ["barPx", "bars"], json!({"cmd": "accountLook", "id": "claude-1", "target": "bar"})),
            (Target::Screen, ["barPx", "bars"], json!({"cmd": "accountLook", "id": "claude-1", "target": "screen"})),
        ] {
            let mut send = |key: &str, value: Value| {
                let key = match key { "barPx" => keys[0], "bars" => keys[1], _ => key };
                let mut m = set.clone();
                (m["key"], m["value"]) = (json!(key), value);
                ipc(&mut c, m);
                let l = widget_look::account(c.state(), target, "claude-1");
                (l.bars, l.bar_px)
            };
            if set["cmd"] == "accountLook" {
                send("on", json!(true));
            }
            assert_eq!(send("barPx", json!(90)), (true, Some(90.0)));
            assert_eq!(send("barPx", json!(0)), (false, Some(90.0)));
            assert_eq!(send("bars", json!(true)), (true, Some(90.0)));
            send("bars", json!(false));
            assert_eq!(send("barPx", json!(50)), (true, Some(50.0)));
        }
    }

    #[test]
    fn sliders_apply_before_saving_and_go_back_when_settings_close() {
        let mut c = ctl("windows", None);
        let drag = |key: &str, value: f64| json!({"cmd": "draft", "set": {"cmd": "pref", "key": key, "value": value}});
        assert!(ipc(&mut c, drag("screenWidgetSize", 70.0)).is_empty(), "위젯 설정을 보는 동안만");
        ipc(&mut c, json!({"cmd": "widgetPreview", "target": "screen"}));
        for (key, dragged, saved) in [("barPx", 140.0, 160.0), ("screenWidgetBarPx", 90.0, 100.0), ("screenWidgetSize", 70.0, 80.0), ("screenWidgetOpacity", 40.0, 60.0)] {
            let now = |c: &Controller| (c.widget_state().pref_f64(key), c.state().pref_f64(key));
            assert_eq!(ipc(&mut c, drag(key, dragged)), vec![Effect::Preview]);
            assert_eq!(now(&c), (Some(dragged), None), "위젯에만 적용하고 저장하지 않음");
            assert!(ipc(&mut c, drag(key, dragged)).is_empty(), "같은 값은 다시 그리지 않음");
            assert_eq!(ipc(&mut c, json!({"cmd": "draft"})), vec![Effect::Preview]);
            assert_eq!(now(&c), (None, None), "제자리에 놓으면 저장된 값");
            ipc(&mut c, drag(key, dragged));
            c.set_pref(key, json!(saved));
            assert_eq!(now(&c), (Some(saved), Some(saved)));
        }
        // 계정에 따로 정한 막대 길이
        c.set_pref("barPx", json!(160));
        let own = json!({"cmd": "accountLook", "id": "claude-1", "target": "bar", "key": "barPx", "value": 90});
        ipc(&mut c, json!({"cmd": "accountLook", "id": "claude-1", "target": "bar", "key": "on", "value": true}));
        assert_eq!(ipc(&mut c, json!({"cmd": "draft", "set": own})), vec![Effect::Preview]);
        let px = |state: &State| widget_look::account(state, Target::Bar, "claude-1").bar_px;
        assert_eq!((px(c.widget_state()), px(c.state())), (Some(90.0), Some(160.0)));
        // 놓지 않고 설정 창이 닫힘
        assert_eq!(c.settings_closed(), vec![Effect::Preview]);
        assert_eq!(px(c.widget_state()), Some(160.0));
        // 슬라이더가 아닌 설정은 끄는 중인 값으로 받지 않음
        ipc(&mut c, json!({"cmd": "widgetPreview", "target": "bar"}));
        assert!(ipc(&mut c, json!({"cmd": "draft", "set": {"cmd": "pref", "key": "notify", "value": false}})).is_empty());
    }

    #[test]
    fn an_account_left_out_of_every_widget_comes_back_at_once() {
        let mut c = ctl("windows", None);
        seed(&mut c, &["codex-1"]);
        c.snap = Some(codex_snapshot(time::now()));
        for on in [false, true] {
            ipc(&mut c, json!({"cmd": "meterWidget", "key": "codex-1:", "target": "", "value": on, "graphs": []}));
            assert_eq!(c.snap.as_ref().unwrap().providers[0].show, on);
        }
    }

    #[test]
    fn logo_color_can_be_fixed() {
        let mut c = ctl("windows", None);
        let host = HostInfo::default();
        assert_eq!(c.settings_state(&host)["prefs"]["logo"], "auto");
        let fx = ipc(&mut c, json!({"cmd": "pref", "key": "logo", "value": "ink"}));
        assert!(fx.contains(&Effect::PlatformPref("logo".into())), "알림 아이콘을 다시 쓰게 플랫폼에 알림");
        assert_eq!(c.settings_state(&host)["prefs"]["logo"], "ink");
        ipc(&mut c, json!({"cmd": "pref", "key": "logo", "value": "gold"}));
        assert_eq!(c.settings_state(&host)["prefs"]["logo"], "ink", "잘못된 값은 무시");
    }

    #[test]
    fn faint_text_colors_are_flagged_but_platform_colors_are_not() {
        let hard_to_see = |text, light| crate::ui::hard_to_see(text, crate::screen_widget::background(light));
        assert!(hard_to_see((0, 0, 0), false) && hard_to_see((0x50, 0x50, 0x50), false), "어두운 배경의 검은색·짙은 회색");
        assert!(hard_to_see((255, 255, 255), true) && hard_to_see((0xFF, 0xD6, 0x0A), true), "밝은 배경의 흰색·노란색");
        assert!(!hard_to_see((255, 255, 255), false) && !hard_to_see((0, 0, 0), true));
        for id in [engine::ProviderId::Claude, engine::ProviderId::Antigravity] {
            let color = crate::logos::brand_color(id).unwrap();
            assert!(!hard_to_see(color, true) && !hard_to_see(color, false), "{id:?}");
        }
    }

    #[test]
    fn menubar_text_color_follows_account_then_overall() {
        use crate::ui::TextInk;
        let text_ink = |state: &State, target, id: &str| widget_look::account(state, target, id).ink;
        let account = |id: &str, target: &str, key: &str, value: Value| json!({"cmd": "accountLook", "id": id, "target": target, "key": key, "value": value});
        let mut c = ctl("mac", None);
        let host = HostInfo::default();
        assert_eq!(c.settings_state(&host)["prefs"]["bar"]["ink"], "plain");
        assert_eq!(text_ink(c.state(), Target::Bar, "claude-1"), TextInk::Plain, "기본은 메뉴 막대 밝기를 따름");
        let fx = ipc(&mut c, json!({"cmd": "pref", "key": "menubarInk", "value": "brand"}));
        assert!(fx.contains(&Effect::Redraw), "메뉴 막대에 바로 적용");
        assert_eq!(text_ink(c.state(), Target::Bar, "claude-1"), TextInk::Brand);
        // 계정에 따로 정한 색이 먼저
        ipc(&mut c, account("claude-1", "bar", "on", json!(true)));
        ipc(&mut c, account("claude-1", "bar", "ink", json!("f80")));
        assert_eq!(text_ink(c.state(), Target::Bar, "claude-1"), TextInk::Custom(0xFF, 0x88, 0x00));
        assert_eq!(text_ink(c.state(), Target::Bar, "codex-1"), TextInk::Brand);
        for bad in ["gold", "#12345", "#GGGGGG", ""] {
            ipc(&mut c, account("claude-1", "bar", "ink", json!(bad)));
            ipc(&mut c, json!({"cmd": "pref", "key": "menubarInk", "value": bad}));
        }
        assert_eq!(text_ink(c.state(), Target::Bar, "claude-1"), TextInk::Custom(0xFF, 0x88, 0x00), "잘못된 값은 무시");
        assert_eq!(text_ink(c.state(), Target::Bar, "codex-1"), TextInk::Brand);
        ipc(&mut c, account("claude-1", "bar", "on", json!(false)));
        assert_eq!(text_ink(c.state(), Target::Bar, "claude-1"), TextInk::Brand, "전체 설정을 따라감");
        for target in ["bar", "screen"] {
            ipc(&mut c, account("codex-1", target, "on", json!(true)));
        }
        ipc(&mut c, account("codex-1", "bar", "ink", json!("plain")));
        assert_eq!(text_ink(c.state(), Target::Bar, "codex-1"), TextInk::Plain);
        // 화면 위젯은 따로
        assert_eq!(text_ink(c.state(), Target::Screen, "codex-1"), TextInk::Plain);
        ipc(&mut c, account("codex-1", "screen", "ink", json!("brand")));
        ipc(&mut c, json!({"cmd": "pref", "key": "screenWidgetInk", "value": "#102030"}));
        assert_eq!((text_ink(c.state(), Target::Screen, "codex-1"), text_ink(c.state(), Target::Screen, "claude-1")), (TextInk::Brand, TextInk::Custom(0x10, 0x20, 0x30)));
        assert_eq!((text_ink(c.state(), Target::Bar, "codex-1"), text_ink(c.state(), Target::Bar, "claude-1")), (TextInk::Plain, TextInk::Brand));
        ipc(&mut c, json!({"cmd": "resetPrefs", "scope": "bar"}));
        assert_eq!(text_ink(c.state(), Target::Bar, "claude-1"), TextInk::Plain);
        assert!(c.state().0["prefs"].get("widget_accounts").is_none());
    }

    #[test]
    fn screen_widget_settings_are_checked_and_reset() {
        let mut c = ctl("windows", None);
        let host = HostInfo::default();
        assert_eq!(c.settings_state(&host)["prefs"]["screenWidget"], false, "기본은 꺼짐");
        let fx = c.set_pref("screenWidget", json!(true));
        assert!(fx.contains(&Effect::PlatformPref("screenWidget".into())) && fx.contains(&Effect::Redraw));
        c.set_pref("screenWidgetSize", json!(70));
        c.set_pref("screenWidgetSize", json!("huge"));
        assert_eq!(crate::screen_widget::zoom(c.state()), 0.7);
        c.set_pref("screenWidgetOpacity", json!(5));
        c.set_pref("screenWidgetBack", json!("#1f3a68"));
        c.set_pref("screenWidgetBack", json!("gold"));
        assert_eq!(c.settings_state(&host)["prefs"]["screenWidgetBack"], "#1F3A68");
        let prefs = c.settings_state(&host)["prefs"].clone();
        assert_eq!((&prefs["screenWidget"], &prefs["screenWidgetSize"], &prefs["screenWidgetOpacity"]), (&json!(true), &json!(70.0), &json!(10.0)));
        c.move_screen_widget(&crate::screen_widget::Spot { screen: "A".into(), right: true, bottom: false, dx: 1.0, dy: 2.0, mid: None });
        assert_eq!(c.state().0["prefs"]["screenWidgetAt"]["screen"], "A");
        let fx = c.set_pref("screenWidgetAt", Value::Null);
        assert!(fx.contains(&Effect::PlatformPref("screenWidget".into())), "창이 처음 위치로 옮기게 알림");
        assert!(c.state().0["prefs"].get("screenWidgetAt").is_none());
        c.move_screen_widget(&crate::screen_widget::Spot { screen: "A".into(), right: true, bottom: false, dx: 1.0, dy: 2.0, mid: None });
        let fx = c.set_pref("screenWidgetLock", json!(true));
        assert!(fx.contains(&Effect::PlatformPref("screenWidget".into())), "창이 마우스를 받지 않게 알림");
        assert_eq!(c.settings_state(&host)["prefs"]["screenWidgetLock"], true);
        c.reset_scope("screen");
        assert!(crate::screen_widget::enabled(c.state()), "켠 상태는 그대로");
        assert!(!crate::screen_widget::locked(c.state()), "잠금은 풀림");
        let prefs = &c.settings_state(&host)["prefs"];
        assert_eq!((&prefs["screenWidgetSize"], &prefs["screenWidgetBack"]), (&json!(100.0), &json!("auto")));
        assert!(c.state().0["prefs"].get("screenWidgetAt").is_none());
    }

    #[test]
    fn toggle_mode_flips() {
        let mut c = ctl("mac", None);
        for target in Target::BOTH {
            let time = |c: &Controller, t| widget_look::widget(c.state(), t).show == Show::Time;
            c.toggle_mode(target);
            assert_eq!(Target::BOTH.map(|t| time(&c, t)), Target::BOTH.map(|t| t == target), "그 위젯만");
            c.toggle_mode(target);
            assert!(!time(&c, target));
        }
    }

    #[test]
    fn both_mode_swaps_order() {
        for platform in ["mac", "windows"] {
            let host = HostInfo::default();
            let mut c = ctl(platform, None);
            for target in Target::BOTH {
                let keys = target.keys();
                let show = |c: &Controller| widget_look::widget(c.state(), target).show;
                ipc(&mut c, json!({"cmd": "pref", "key": keys.mode, "value": "both"}));
                assert_eq!(show(&c), Show::Both { time_first: false }, "기본은 퍼센트가 앞");
                c.toggle_mode(target);
                assert_eq!(show(&c), Show::Both { time_first: true }, "둘 다 보는 중에는 순서만 바꿈");
                assert_eq!(c.settings_state(&host)["prefs"][keys.name]["order"], "time");
                ipc(&mut c, json!({"cmd": "pref", "key": keys.order, "value": "bogus"}));
                assert_eq!(show(&c), Show::Both { time_first: true }, "잘못된 값은 무시");
                ipc(&mut c, json!({"cmd": "resetPrefs", "scope": keys.name}));
                assert_eq!(show(&c), Show::Percent);
            }
        }
    }

    #[test]
    fn usage_pages_are_fixed_urls() {
        let mut c = ctl("mac", None);
        assert!(ipc(&mut c, json!({"cmd": "openUsage", "provider": "claude"})).contains(&Effect::Open(USAGE_URL_CLAUDE.into())));
        assert!(ipc(&mut c, json!({"cmd": "openUsage", "provider": "codex"})).contains(&Effect::Open(USAGE_URL_CODEX.into())));
        assert!(ipc(&mut c, json!({"cmd": "openUsage", "provider": "antigravity"})).contains(&Effect::OpenAntigravity));
        assert!(!ipc(&mut c, json!({"cmd": "openUsage", "provider": "file:///etc"})).iter().any(|e| matches!(e, Effect::Open(_))));
        assert!(ipc(&mut c, json!({"cmd": "openGuide", "provider": "antigravity"})).contains(&Effect::Open(crate::antigravity::CLI_GUIDE_URL.into())));
        assert!(!ipc(&mut c, json!({"cmd": "openGuide", "provider": "file:///etc"})).iter().any(|e| matches!(e, Effect::Open(_))));
    }

    #[test]
    fn invalid_provider_does_not_start_a_connection() {
        let mut c = ctl("mac", None);
        ipc(&mut c, json!({"cmd":"addNew","provider":"other"}));
        assert!(!c.busy());
        assert!(accounts::load(c.state()).is_empty());
    }

    #[test]
    fn new_sign_in_uses_a_separate_profile_even_with_a_valid_default_login() {
        const FIXTURE: &str = "USAGI_TEST_NEW_ACCOUNT_CLI";
        if let Some(program) = std::env::var_os(FIXTURE) {
            login::remember_program("codex", PathBuf::from(program));
            let default = accounts::default_codex_dir().unwrap();
            let mut c = ctl("test", None);
            let wait_for_accounts = |c: &mut Controller, count| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
                loop {
                    c.tick();
                    let accounts = accounts::load(c.state());
                    if accounts.len() == count {
                        return accounts;
                    }
                    assert!(
                        c.error().is_none() && std::time::Instant::now() < deadline,
                        "connection error: {:?}, login: {}",
                        c.error(),
                        c.settings_state(&HostInfo::default())["login"],
                    );
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            };

            ipc(&mut c, json!({"cmd":"addNew","provider":"codex"}));
            let added = wait_for_accounts(&mut c, 1);
            assert!(accounts::is_managed(&added[0]));
            let new_login = login::file_status("codex", &added[0].path()).unwrap();
            assert_eq!(new_login.organization_id.as_deref(), Some("new-account"));

            ipc(&mut c, json!({"cmd":"addNew","provider":"codex","preferExisting":true}));
            let added = wait_for_accounts(&mut c, 2);
            assert!(login::same_dir(&added[1].path(), Some(default)));
            return;
        }

        let fixture = tempfile::tempdir().unwrap();
        let default = fixture.path().join("default");
        std::fs::create_dir(&default).unwrap();
        let new_auth = fixture.path().join("new-account.json");
        let claims = format!(r#"{{"exp":{:.0}}}"#, time::now() + 3600.0);
        let payload = crate::b64::encode(claims.as_bytes());
        let token = format!("header.{}.signature", payload.trim_end_matches('='));
        for (auth, workspace) in [(default.join("auth.json"), "old-account"), (new_auth.clone(), "new-account")] {
            std::fs::write(auth, json!({"auth_mode":"chatgpt","tokens":{"access_token":token,"account_id":workspace}}).to_string()).unwrap();
        }
        #[cfg(windows)]
        let (filename, script) = ("codex.cmd", concat!(
            "@echo off\r\n",
            "if \"%1\"==\"--version\" (echo codex-cli fixture& exit /b 0)\r\n",
            "if \"%1\"==\"login\" copy /y \"%USAGI_TEST_NEW_ACCOUNT_AUTH%\" \"%CODEX_HOME%\\auth.json\" >nul\r\n",
        ));
        #[cfg(unix)]
        let (filename, script) = ("codex", concat!(
            "#!/bin/sh\n",
            "if [ \"$1\" = --version ]; then echo 'codex-cli fixture'; exit 0; fi\n",
            "[ \"$1\" = login ] && cp \"$USAGI_TEST_NEW_ACCOUNT_AUTH\" \"$CODEX_HOME/auth.json\"\n",
        ));
        let program = fixture.path().join(filename);
        std::fs::write(&program, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "controller::tests::new_sign_in_uses_a_separate_profile_even_with_a_valid_default_login", "--nocapture"])
            .env(FIXTURE, program)
            .env("CODEX_HOME", default)
            .env("USAGI_TEST_NEW_ACCOUNT_AUTH", new_auth)
            .output()
            .unwrap();
        assert!(result.status.success(), "{}\n{}", String::from_utf8_lossy(&result.stdout), String::from_utf8_lossy(&result.stderr));
    }

    #[test]
    fn remove_drops_account_and_its_settings() {
        let mut c = ctl("windows", None);
        seed(&mut c, &["claude-1", "codex-1"]);
        let list = accounts::load(c.state());
        let id = list[0].id.clone();
        ipc(&mut c, json!({"cmd": "alert", "key": format!("{id}:5시간"), "on": true, "at": [70]}));
        ipc(&mut c, json!({"cmd": "meterBasis", "key": format!("{id}:5시간"), "value": "left"}));
        let fx = ipc(&mut c, json!({"cmd": "remove", "id": id}));
        assert!(fx.contains(&Effect::Redraw));
        assert!(!accounts::load(c.state()).iter().any(|a| a.id == id));
        let alerts = c.state().0.get("alerts").and_then(|v| v.as_object()).map(|m| m.len()).unwrap_or(0);
        assert_eq!(alerts, 0, "지운 계정의 알림 기준도 정리");
    }

    #[test]
    fn meter_basis_default_removes_override() {
        let mut c = ctl("mac", None);
        ipc(&mut c, json!({"cmd": "meterBasis", "key": "a:5시간", "value": "left"}));
        assert!(ui::meter_left(c.state(), "a:5시간"));
        ipc(&mut c, json!({"cmd": "meterBasis", "key": "a:5시간", "value": "default"}));
        assert!(!ui::meter_left(c.state(), "a:5시간"));
        ipc(&mut c, json!({"cmd": "alert", "key": "a:5시간", "at": 150}));
        assert_eq!(c.state().0["alerts"]["a:5시간"]["at"], json!([100.0]), "하나만 보내도, 범위 안으로");
    }

    #[test]
    fn meter_basis_for_every_graph_of_an_account() {
        let mut c = ctl("mac", None);
        let graphs = ["a:5시간", "a:주간", "a:Claude·GPT 5시간"];
        ipc(&mut c, json!({"cmd": "meterBasis", "graphs": graphs, "value": "left"}));
        assert!(graphs.iter().all(|k| ui::meter_left(c.state(), k)));
        assert!(!ui::meter_left(c.state(), "b:5시간"), "다른 계정은 그대로");
        // 모르는 값은 무시, 그래프 키가 아닌 것은 건너뜀
        ipc(&mut c, json!({"cmd": "meterBasis", "graphs": graphs, "value": "sideways"}));
        assert!(graphs.iter().all(|k| ui::meter_left(c.state(), k)));
        ipc(&mut c, json!({"cmd": "meterBasis", "graphs": ["a"], "value": "used"}));
        assert!(c.state().0["prefs"]["basis_meters"].get("a").is_none());
        ipc(&mut c, json!({"cmd": "meterBasis", "graphs": graphs, "value": "used"}));
        assert!(graphs.iter().all(|k| !ui::meter_left(c.state(), k)));
    }

    #[test]
    fn install_copy_is_offered_only_from_a_transient_location() {
        // 테스트 실행 파일은 target 폴더에 있으므로 내려받기·임시 폴더가 아님
        let mut c = ctl("windows", None);
        let state = c.settings_state(&HostInfo { install_dir: Some(r"C:\Users\me\AppData\Local\Programs\usAgI".into()), ..HostInfo::default() });
        assert_eq!(state["location"], Value::Null);
        assert!(!ipc(&mut c, json!({"cmd": "installCopy"})).contains(&Effect::InstallCopy));
    }

    #[test]
    fn same_state_shape_on_every_platform() {
        let win = ctl("windows", None).settings_state(&HostInfo { autostart: true, urgent_supported: true, urgent_allowed: Some(false), monitors: vec![json!({"id": "D1", "label": "모니터 1"})], taskbar_light: Some(true), bar_range: None, widget_preview: None, install_dir: None });
        assert_eq!(win["taskbarLight"], true);
        let mac = ctl("mac", None).settings_state(&HostInfo::default());
        assert_eq!(win["platform"], "windows");
        assert_eq!(mac["platform"], "mac");
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&win), keys(&mac));
        assert_eq!(keys(&win["prefs"]), keys(&mac["prefs"]));
        assert_eq!(win["prefs"]["autostart"], true);
        assert_eq!(win["prefs"]["urgentAllowed"], false);
        assert_eq!(mac["prefs"]["urgentAllowed"], Value::Null);
        assert_eq!(win["monitors"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn schedules_controller_ticks_only_for_pending_work() {
        let mut c = ctl("mac", None);
        let now = 100.0;
        let seconds = |n| Some(std::time::Duration::from_secs(n));
        c.next_update_check = now + 60.0;
        assert_eq!(c.next_tick_delay(now), seconds(60));

        c.notices.state.set_pref("updateCheck", json!(false));
        assert_eq!(c.next_tick_delay(now), None);

        c.login_rechecks = 1;
        c.next_recheck = now + 3.0;
        assert_eq!(c.next_tick_delay(now), seconds(3));
        let (_sender, receiver) = std::sync::mpsc::channel();
        c.deleted_profiles.push((PathBuf::from("deleted"), receiver));
        assert_eq!(c.next_tick_delay(now), seconds(1));
        c.deleted_profiles.clear();
        c.login_rechecks = 0;

        c.update.staged = staged("new", &rel("9.0.0"));
        c.settings_opened();
        assert_eq!(c.next_tick_delay(now), None);
        c.settings_open = false;
        assert_eq!(c.next_tick_delay(now), seconds(0));
    }

    #[test]
    fn auto_update_downloads_then_waits_for_settings_to_close() {
        let mut c = ctl("windows", None);
        let fx = c.update_checked(Ok(found(rel("9.0.0"))), false);
        assert!(fx.iter().any(|e| matches!(e, Effect::DownloadUpdate { install: true, .. })));
        c.settings_opened();
        let fx = c.update_downloaded(rel("9.0.0"), Ok(PathBuf::from("new")), true);
        assert!(!fx.iter().any(|e| matches!(e, Effect::ApplyUpdate(_))), "설정 창을 보는 중엔 기다림");
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "ready");
        assert_eq!(c.settings_closed(), vec![Effect::ApplyUpdate(PathBuf::from("new"))]);
        c.update_apply_failed("x".into());
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "error");
    }

    #[test]
    fn manual_check_offers_update_now_and_the_button_installs_right_away() {
        let mut c = ctl("windows", None);
        assert!(c.auto_update(), "자동 업데이트가 켜져 있어도 직접 확인은 받지 않음");
        c.settings_opened();
        let beta = c.beta_updates();
        assert!(ipc(&mut c, json!({"cmd": "checkUpdate"})).contains(&Effect::CheckUpdate { manual: true, beta }));
        let fx = c.update_checked(Ok(found(rel("9.0.0"))), true);
        assert!(!fx.iter().any(|e| matches!(e, Effect::DownloadUpdate { .. } | Effect::Notify(..))));
        let st = c.settings_state(&HostInfo::default());
        assert_eq!(st["update"]["status"], "available");
        assert_eq!(st["update"]["retry"], false);

        let fx = ipc(&mut c, json!({"cmd": "installUpdate"}));
        assert!(fx.iter().any(|e| matches!(e, Effect::DownloadUpdate { install: true, .. })));
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "downloading");
        let fx = c.update_downloaded(rel("9.0.0"), Ok(PathBuf::from("new")), true);
        assert!(fx.contains(&Effect::ApplyUpdate(PathBuf::from("new"))), "단추로 받았으면 설정 창이 열려 있어도 바로 설치");
    }

    /// 버전 선택 상자: 새 버전부터, 베타 표시, 설치 확인 창 글자 (이전 버전·자동 업데이트 끔·다시 시작). 한국어
    #[test]
    fn version_choices_reach_settings_with_confirm_text_in_korean() {
        let mut c = ctl("windows", None);
        pref(&mut c, "locale", json!("ko"));
        pref(&mut c, "betaUpdates", json!(true));
        listed(&mut c, &["9.0.0", "0.9.0-beta.1", "0.8.1"]);
        let cur = crate::VERSION;
        let older = format!("지금 버전(v{cur})보다 이전 버전. 그 버전에 없는 기능과 설정은 쓸 수 없음. 설치하면 자동 업데이트 끔. 다시 켜면 최신 버전으로 업데이트. 설치 후 usAgI 다시 시작.");
        let row = |v: &str, label: &str, detail: &str| (v.to_string(), label.to_string(), format!("v{v} 설치 확인"), detail.to_string());
        assert_eq!(choice_rows(&c), vec![
            row("9.0.0", "v9.0.0", "설치 후 usAgI 다시 시작."),
            row("0.9.0-beta.1", "v0.9.0-beta.1 · 베타", &older),
            row("0.8.1", "v0.8.1", &older),
        ]);
        assert!(c.settings_state(&HostInfo::default())["update"]["choicesNote"].is_null());
        // 자동 업데이트가 꺼져 있으면 끈다는 안내 없음
        pref(&mut c, "autoUpdate", json!(false));
        assert_eq!(choice_rows(&c)[2].3, format!("지금 버전(v{cur})보다 이전 버전. 그 버전에 없는 기능과 설정은 쓸 수 없음. 설치 후 usAgI 다시 시작."));
        // 지금 계정을 불러오지 못하는 이전 버전은 빼고 개수 안내 (Kiro는 0.9.0-beta.3부터)
        let kiro = Account {
            id: "kiro-1".into(), provider: "kiro".into(), dir: "fake-kiro".into(), label: String::new(), show: true, chain: None,
            revision: 0, statusline_original: None, identity: None, key_mode: None, key_hint: None,
        };
        accounts::save(&mut c.notices.state, &[kiro]).unwrap();
        assert_eq!(choice_rows(&c).iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["9.0.0"]);
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["choicesNote"], "지금 계정을 불러오지 못하는 이전 버전 2개 제외");
        // 베타를 끄면 베타는 목록에서도 빠짐
        accounts::save(&mut c.notices.state, &[]).unwrap();
        pref(&mut c, "betaUpdates", json!(false));
        assert_eq!(choice_rows(&c).iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["9.0.0", "0.8.1"]);
    }

    /// 지금 버전도 버전 순서 자리에 (현재)로 한 줄. 고를 수 있는 다른 버전이 없으면(확인 전) 빈 목록, 그 줄은 설치하지 않음
    #[test]
    fn version_choices_mark_the_current_version_in_both_languages() {
        let cur = crate::VERSION;
        let beta = crate::version::is_prerelease(cur);
        let all = |c: &Controller| c.settings_state(&HostInfo::default())["update"]["choices"].as_array().unwrap().iter()
            .map(|r| (r["version"].as_str().unwrap().to_string(), r["current"] == true)).collect::<Vec<_>>();
        let current = |c: &Controller| c.settings_state(&HostInfo::default())["update"]["choices"].as_array().unwrap().iter()
            .find(|r| r["current"] == true).map(|r| r["label"].as_str().unwrap().to_string());
        let mut c = ctl("windows", None);
        pref(&mut c, "betaUpdates", json!(true));
        pref(&mut c, "locale", json!("ko"));
        assert!(all(&c).is_empty(), "업데이트 확인 전");
        listed(&mut c, &["9.0.0", "0.9.0-beta.1", "0.8.1"]);
        assert_eq!(all(&c), [("9.0.0".into(), false), (cur.to_string(), true), ("0.9.0-beta.1".into(), false), ("0.8.1".into(), false)]);
        assert_eq!(current(&c), Some(if beta { format!("v{cur} · 베타 (현재)") } else { format!("v{cur} (현재)") }));
        pref(&mut c, "locale", json!("en"));
        assert_eq!(current(&c), Some(if beta { format!("v{cur} · beta (current)") } else { format!("v{cur} (current)") }));
        // 지금이 가장 새 버전이면 맨 위, 다른 버전이 모두 새 버전이면 맨 아래. 베타를 꺼도 지금 버전은 남음
        listed(&mut c, &["0.8.1"]);
        assert_eq!(all(&c), [(cur.to_string(), true), ("0.8.1".into(), false)]);
        listed(&mut c, &["9.0.1", "9.0.0"]);
        assert_eq!(all(&c).last(), Some(&(cur.to_string(), true)));
        pref(&mut c, "betaUpdates", json!(false));
        assert_eq!(all(&c).len(), 3);
        // 지금 버전 줄은 설치하지 않고 자동 업데이트도 그대로
        let fx = ipc(&mut c, json!({"cmd": "installVersion", "id": cur}));
        assert!(!fx.iter().any(|e| matches!(e, Effect::DownloadUpdate { .. } | Effect::ApplyUpdate(_))));
        assert!(c.auto_update());
    }

    /// 같은 상자와 확인 창의 영어
    #[test]
    fn version_choices_reach_settings_with_confirm_text_in_english() {
        let mut c = ctl("windows", None);
        pref(&mut c, "locale", json!("en"));
        pref(&mut c, "betaUpdates", json!(true));
        listed(&mut c, &["9.0.0", "0.9.0-beta.1"]);
        let cur = crate::VERSION;
        assert_eq!(choice_rows(&c), vec![
            ("9.0.0".into(), "v9.0.0".into(), "Install v9.0.0?".into(), "usAgI restarts after installing.".into()),
            ("0.9.0-beta.1".into(), "v0.9.0-beta.1 · beta".into(), "Install v0.9.0-beta.1?".into(), format!(
                "This is older than the current version (v{cur}). Features and settings it lacks won't be available. \
                 Installing turns off automatic updates. Turn them back on to return to the latest version. usAgI restarts after installing."
            )),
        ]);
        let kiro = Account {
            id: "kiro-1".into(), provider: "kiro".into(), dir: "fake-kiro".into(), label: String::new(), show: true, chain: None,
            revision: 0, statusline_original: None, identity: None, key_mode: None, key_hint: None,
        };
        accounts::save(&mut c.notices.state, &[kiro]).unwrap();
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["choicesNote"], "1 older version that can't load your current accounts is hidden");
        listed(&mut c, &["9.0.0", "0.9.0-beta.1", "0.8.1"]);
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["choicesNote"], "2 older versions that can't load your current accounts are hidden");
    }

    /// 고른 버전 설치: 목록에 있는 버전만, 가장 새 버전이 아니면 자동 업데이트를 끄고 저장한 뒤 받아 바로 설치
    #[test]
    fn install_version_downloads_the_picked_release_and_stops_auto_update_for_older_ones() {
        let mut c = ctl("windows", None);
        c.settings_opened();
        pref(&mut c, "betaUpdates", json!(true));
        listed(&mut c, &["9.0.0", "0.9.0-beta.1", "0.8.1"]);
        let downloads = |fx: &[Effect]| fx.iter().filter_map(|e| match e {
            Effect::DownloadUpdate { release, install: true } => Some(release.version.clone()),
            _ => None,
        }).collect::<Vec<_>>();
        // 목록에 없는 버전, 화면이 보낸 아무 글자는 받지 않음
        for bad in ["1.2.3", "", "../x", "v0.8.1"] {
            let fx = ipc(&mut c, json!({"cmd": "installVersion", "id": bad}));
            assert!(downloads(&fx).is_empty(), "{bad}");
        }
        assert!(c.auto_update());
        // 이전 버전: 자동 업데이트를 끄고 저장, 받은 뒤 같은 버전이면 설정 창이 열려 있어도 바로 설치
        let fx = ipc(&mut c, json!({"cmd": "installVersion", "id": "0.8.1"}));
        assert_eq!(downloads(&fx), ["0.8.1"]);
        assert!(!c.auto_update(), "이전 버전 설치 전에 자동 업데이트 끔");
        assert_eq!(c.notices.state.0["prefs"]["autoUpdate"], json!(false));
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "downloading");
        // 받는 중에는 다른 버전을 고르지 않음
        assert!(downloads(&ipc(&mut c, json!({"cmd": "installVersion", "id": "9.0.0"}))).is_empty());
        let fx = c.update_downloaded(rel("0.8.1"), Ok(PathBuf::from("old")), true);
        assert!(fx.contains(&Effect::ApplyUpdate(PathBuf::from("old"))));

        // 받기 실패: 오류와 다시 시도. 이전 버전은 "새 버전"으로 표시하지 않음
        let mut c = ctl("windows", None);
        listed(&mut c, &["9.0.0", "0.8.1"]);
        ipc(&mut c, json!({"cmd": "installVersion", "id": "0.8.1"}));
        c.update_downloaded(rel("0.8.1"), Err("x".into()), true);
        let st = c.settings_state(&HostInfo::default());
        assert_eq!((st["update"]["status"].clone(), st["update"]["retry"].clone()), (json!("error"), json!(true)));
        c.update.error = None;
        assert_ne!(c.settings_state(&HostInfo::default())["update"]["status"], "available");

        // 가장 새 버전: 자동 업데이트는 그대로, 받아 둔 다른 버전은 버림
        let mut c = ctl("windows", None);
        c.settings_opened();
        listed(&mut c, &["9.0.0", "0.8.1"]);
        c.update.staged = staged("other", &rel("8.9.0"));
        let fx = ipc(&mut c, json!({"cmd": "installVersion", "id": "9.0.0"}));
        assert_eq!(downloads(&fx), ["9.0.0"]);
        assert!(c.auto_update());
        assert!(c.update.staged.is_none());
        let fx = c.update_downloaded(rel("9.0.0"), Ok(PathBuf::from("new")), true);
        assert!(fx.contains(&Effect::ApplyUpdate(PathBuf::from("new"))));
        // 고른 버전을 이미 받아 두었으면 다시 받지 않고 바로 설치
        let mut c = ctl("windows", None);
        c.settings_opened();
        listed(&mut c, &["9.0.0", "0.8.1"]);
        c.update.staged = staged("ready", &rel("9.0.0"));
        let fx = ipc(&mut c, json!({"cmd": "installVersion", "id": "9.0.0"}));
        assert!(downloads(&fx).is_empty());
        assert!(fx.contains(&Effect::ApplyUpdate(PathBuf::from("ready"))));

        // 계정을 불러오지 못하는 버전, 패키지 관리자 설치는 받지 않음
        let mut c = ctl("windows", None);
        listed(&mut c, &["9.0.0", "0.8.1"]);
        let kiro = Account {
            id: "kiro-1".into(), provider: "kiro".into(), dir: "fake-kiro".into(), label: String::new(), show: true, chain: None,
            revision: 0, statusline_original: None, identity: None, key_mode: None, key_hint: None,
        };
        accounts::save(&mut c.notices.state, &[kiro]).unwrap();
        assert!(downloads(&ipc(&mut c, json!({"cmd": "installVersion", "id": "0.8.1"}))).is_empty());
        assert!(c.auto_update(), "설치하지 않으면 자동 업데이트도 그대로");
        let mut c = ctl("mac", Some("brew upgrade --cask usagi"));
        listed(&mut c, &["9.0.0", "0.8.1"]);
        assert!(downloads(&ipc(&mut c, json!({"cmd": "installVersion", "id": "9.0.0"}))).is_empty());
    }

    /// 목록을 받지 못한 확인은 지난 목록을 그대로 둠
    #[test]
    fn version_choices_survive_a_check_without_a_list() {
        let mut c = ctl("windows", None);
        listed(&mut c, &["9.0.0", "0.8.1"]);
        c.update_checked(Ok(found(rel("9.0.0"))), false);
        assert_eq!(choice_rows(&c).len(), 2);
        c.update_checked(Err("offline".into()), true);
        assert_eq!(choice_rows(&c).len(), 2);
    }

    #[cfg(feature = "mock")]
    #[test]
    fn mock_update_controls_stay_visible_and_never_run_updater_effects() {
        let mut c = Controller::new(Engine::idle(), Platform { name: "windows", repo: "o/r", managed_update: None });
        c.notices.state.0 = serde_json::Map::new();
        assert!(c.mock_updates);
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["brew"], false);
        let safe = |fx: Vec<Effect>| {
            assert!(fx.iter().all(|effect| !matches!(effect, Effect::CheckUpdate { .. } | Effect::DownloadUpdate { .. } | Effect::ApplyUpdate(_))));
        };

        safe(pref(&mut c, "betaUpdates", json!(false)));
        safe(pref(&mut c, "betaUpdates", json!(true)));
        safe(pref(&mut c, "autoUpdate", json!(false)));
        safe(pref(&mut c, "autoUpdate", json!(true)));
        assert!(c.notices.state.pref_bool("betaUpdates", false));
        assert!(c.notices.state.pref_bool("autoUpdate", false));
        let state = c.settings_state(&HostInfo::default());
        assert_eq!(state["prefs"]["betaUpdates"], true);
        assert_eq!(state["prefs"]["autoUpdate"], true);

        c.update.busy = Some("downloading");
        safe(ipc(&mut c, json!({"cmd": "checkUpdate"})));
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "latest");
        safe(c.check_update(false));
        safe(c.update_checked(Ok(found(rel("9.0.0"))), false));
        safe(ipc(&mut c, json!({"cmd": "installUpdate"})));
        c.update.staged = staged("new", &rel("9.0.0"));
        safe(c.settings_closed());
        assert_eq!(c.update.busy, None);
    }

    fn pref(c: &mut Controller, key: &str, value: Value) -> Vec<Effect> {
        ipc(c, json!({"cmd": "pref", "key": key, "value": value}))
    }

    fn checks(fx: &[Effect]) -> Vec<(bool, bool)> {
        fx.iter().filter_map(|e| match e {
            Effect::CheckUpdate { manual, beta } => Some((*manual, *beta)),
            _ => None,
        }).collect()
    }

    #[test]
    fn beta_updates_default_to_the_build_and_ride_along_with_checks() {
        let mut c = ctl("windows", None);
        let default = crate::version::is_prerelease(crate::VERSION);
        assert_eq!(c.beta_updates(), default, "정식 빌드는 끔, 베타 빌드는 켬");
        assert_eq!(c.settings_state(&HostInfo::default())["prefs"]["betaUpdates"], default);
        c.notices.state.set_pref(update::BETA_PREF, json!(false));
        assert_eq!(checks(&ipc(&mut c, json!({"cmd": "checkUpdate"}))), [(true, false)]);
        c.update_checked(Err("old".into()), true);
        // 켜면 지난 결과를 지우고 바로 확인만 (받지 않음)
        assert_eq!(checks(&pref(&mut c, "betaUpdates", json!(true))), [(true, true)]);
        let st = c.settings_state(&HostInfo::default());
        assert_eq!((st["prefs"]["betaUpdates"].clone(), st["update"]["error"].clone()), (json!(true), Value::Null));
        let fx = c.update_checked(Ok(found(rel("9.0.0-beta.1"))), true);
        assert!(!fx.iter().any(|e| matches!(e, Effect::DownloadUpdate { .. } | Effect::Notify(..))), "켜면서 한 확인은 받지 않음");
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["latest"], "9.0.0-beta.1");
        // 같은 값을 다시 보내면 다시 확인하지 않음, 다른 설정도 확인을 부르지 않음
        assert!(checks(&pref(&mut c, "betaUpdates", json!(true))).is_empty());
        assert!(checks(&pref(&mut c, "autoUpdate", json!(false))).is_empty());
        assert_eq!(checks(&ipc(&mut c, json!({"cmd": "checkUpdate"}))), [(true, true)], "직접 확인도 베타 포함");
    }

    #[test]
    fn turning_beta_updates_off_forgets_a_staged_beta_but_keeps_a_stable_update() {
        let mut c = ctl("windows", None);
        c.notices.state.set_pref(update::BETA_PREF, json!(true));
        let fx = c.update_checked(Ok(found(rel("9.0.0-beta.1"))), false);
        assert!(fx.iter().any(|e| matches!(e, Effect::DownloadUpdate { install: true, .. })));
        c.settings_opened();
        c.update_downloaded(rel("9.0.0-beta.1"), Ok(PathBuf::from("beta")), true);
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "ready");
        let fx = pref(&mut c, "betaUpdates", json!(false));
        assert!(checks(&fx).is_empty() && !fx.iter().any(|e| matches!(e, Effect::ApplyUpdate(_))));
        let st = c.settings_state(&HostInfo::default());
        assert_eq!((st["update"]["status"].clone(), st["update"]["latest"].clone()), (json!("latest"), Value::Null));
        assert!(!c.settings_closed().iter().any(|e| matches!(e, Effect::ApplyUpdate(_))), "받아 둔 베타를 설치하지 않음");
        assert!(ipc(&mut c, json!({"cmd": "installUpdate"})).iter().all(|e| !matches!(e, Effect::ApplyUpdate(_) | Effect::DownloadUpdate { .. })));
        // 정식 새 버전은 베타를 꺼도 그대로
        c.notices.state.set_pref(update::BETA_PREF, json!(true));
        c.update_checked(Ok(found(rel("9.0.0"))), true);
        pref(&mut c, "betaUpdates", json!(false));
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "available");
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["latest"], "9.0.0");
    }

    #[test]
    fn beta_switches_during_a_check_or_download_are_respected() {
        let mut c = ctl("windows", None);
        c.notices.state.set_pref(update::BETA_PREF, json!(false));
        assert_eq!(checks(&ipc(&mut c, json!({"cmd": "checkUpdate"}))), [(true, false)]);
        // 확인 중에 켬: 그 확인이 끝나면 베타 포함으로 다시 확인
        assert!(checks(&pref(&mut c, "betaUpdates", json!(true))).is_empty());
        assert_eq!(checks(&c.update_checked(Ok(update::Checked::default()), true)), [(true, true)]);
        // 확인 중에 끔: 베타 결과를 버리고 다시 확인
        pref(&mut c, "betaUpdates", json!(false));
        assert_eq!(checks(&c.update_checked(Ok(found(rel("9.0.0-beta.1"))), false)), [(true, false)]);
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["latest"], Value::Null);
        assert!(checks(&c.update_checked(Ok(update::Checked::default()), true)).is_empty(), "설정과 같은 확인의 결과는 그대로");
        // 받는 중에 끔: 받은 베타는 두지도 설치하지도 않음
        c.notices.state.set_pref(update::BETA_PREF, json!(true));
        assert!(c.update_checked(Ok(found(rel("9.0.0-beta.1"))), false).iter().any(|e| matches!(e, Effect::DownloadUpdate { .. })));
        pref(&mut c, "betaUpdates", json!(false));
        let fx = c.update_downloaded(rel("9.0.0-beta.1"), Ok(PathBuf::from("beta")), true);
        assert!(!fx.iter().any(|e| matches!(e, Effect::ApplyUpdate(_))));
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "latest");
    }

    #[test]
    fn reset_restores_the_default_beta_setting() {
        let default = crate::version::is_prerelease(crate::VERSION);
        let mut c = ctl("windows", None);
        c.notices.state.set_pref(update::BETA_PREF, json!(!default));
        c.update_checked(Ok(found(rel("9.0.0-beta.1"))), true);
        c.update.staged = staged("beta", &rel("9.0.0-beta.1"));
        let fx = ipc(&mut c, json!({"cmd": "resetSettings"}));
        assert_eq!(c.beta_updates(), default);
        assert_eq!(c.settings_state(&HostInfo::default())["prefs"]["betaUpdates"], default);
        if default {
            assert_eq!(checks(&fx), [(true, true)], "베타 빌드: 다시 켜고 확인");
        } else {
            assert!(checks(&fx).is_empty());
            assert!(c.update.staged.is_none() && c.update.latest.is_none(), "정식 빌드: 받아 둔 베타를 잊음");
        }
    }

    #[test]
    fn github_flagged_prereleases_count_as_beta() {
        let mut c = ctl("windows", None);
        c.notices.state.set_pref(update::BETA_PREF, json!(true));
        c.update_checked(Ok(found(flagged("9.0.0"))), false);
        c.settings_opened();
        c.update_downloaded(flagged("9.0.0"), Ok(PathBuf::from("flagged")), true);
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "ready");
        // 끄면 태그가 정식 모양이어도 잊음
        pref(&mut c, "betaUpdates", json!(false));
        assert!(c.update.staged.is_none() && c.update.latest.is_none());
        assert!(!c.settings_closed().iter().any(|e| matches!(e, Effect::ApplyUpdate(_))));
        // 끈 뒤에 온 확인 결과·받은 파일도 베타면 쓰지 않음
        c.update_checked(Ok(found(flagged("9.0.0"))), false);
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "latest");
        let fx = c.update_downloaded(flagged("9.0.0"), Ok(PathBuf::from("flagged")), true);
        assert!(!fx.iter().any(|e| matches!(e, Effect::ApplyUpdate(_))) && c.update.staged.is_none());
    }

    #[test]
    fn a_staged_file_never_outlives_the_version_shown() {
        let mut c = ctl("windows", None);
        c.notices.state.set_pref(update::BETA_PREF, json!(false));
        c.settings_opened();
        c.update_checked(Ok(found(rel("9.0.0"))), false);
        c.update_downloaded(rel("9.0.0"), Ok(PathBuf::from("stable")), true);
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "ready");
        // 베타를 켜면 받아 둔 정식 버전을 버리고 확인만
        assert_eq!(checks(&pref(&mut c, "betaUpdates", json!(true))), [(true, true)]);
        assert!(c.update.staged.is_none());
        c.update_checked(Ok(found(rel("9.1.0-beta.1"))), true);
        let st = c.settings_state(&HostInfo::default());
        assert_eq!((st["update"]["status"].clone(), st["update"]["latest"].clone()), (json!("available"), json!("9.1.0-beta.1")));
        // 지금 업데이트: 예전 파일이 아니라 보이는 베타를 받음
        let fx = ipc(&mut c, json!({"cmd": "installUpdate"}));
        assert!(fx.iter().any(|e| matches!(e, Effect::DownloadUpdate { release, .. } if release.version == "9.1.0-beta.1")));
        assert!(!fx.iter().any(|e| matches!(e, Effect::ApplyUpdate(_))));

        // 자동 확인이 다른 버전을 알려 주면 받아 둔 파일을 버리고 새 버전을 받음
        let mut c = ctl("windows", None);
        c.notices.state.set_pref(update::BETA_PREF, json!(false));
        c.settings_opened();
        c.update_checked(Ok(found(rel("9.0.0"))), false);
        c.update_downloaded(rel("9.0.0"), Ok(PathBuf::from("old")), true);
        let fx = c.update_checked(Ok(found(rel("9.0.1"))), false);
        assert!(fx.iter().any(|e| matches!(e, Effect::DownloadUpdate { release, .. } if release.version == "9.0.1")));
        assert!(c.update.staged.is_none());
        c.update_downloaded(rel("9.0.1"), Ok(PathBuf::from("new")), true);
        // 같은 버전이면 그대로, 새 버전이 없어지면 버림
        c.update_checked(Ok(found(rel("9.0.1"))), false);
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "ready");
        c.update_checked(Ok(update::Checked::default()), false);
        assert!(c.update.staged.is_none());
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "latest");
        assert!(!c.settings_closed().iter().any(|e| matches!(e, Effect::ApplyUpdate(_))));
    }

    #[test]
    fn turning_beta_off_clears_an_earlier_beta_check_error() {
        let mut c = ctl("windows", None);
        c.notices.state.set_pref(update::BETA_PREF, json!(true));
        c.update_checked(Err("v9.1.0-beta.1 업데이트 서명 없음".into()), true);
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "error");
        pref(&mut c, "betaUpdates", json!(false));
        let st = c.settings_state(&HostInfo::default());
        assert_eq!((st["update"]["status"].clone(), st["update"]["error"].clone(), st["update"]["retry"].clone()), (json!("latest"), Value::Null, json!(false)));
    }

    #[test]
    fn turning_beta_on_during_a_download_checks_right_after_it() {
        let mut c = ctl("windows", None);
        c.notices.state.set_pref(update::BETA_PREF, json!(false));
        c.settings_opened();
        assert!(c.update_checked(Ok(found(rel("9.0.0"))), false).iter().any(|e| matches!(e, Effect::DownloadUpdate { .. })));
        assert!(checks(&pref(&mut c, "betaUpdates", json!(true))).is_empty(), "받는 중에는 기다림");
        let fx = c.update_downloaded(rel("9.0.0"), Ok(PathBuf::from("stable")), true);
        assert_eq!(checks(&fx), [(true, true)], "받기가 끝나면 바로 확인만");
        assert!(!fx.iter().any(|e| matches!(e, Effect::ApplyUpdate(_))));
        c.update_checked(Ok(found(rel("9.1.0-beta.1"))), true);
        assert!(c.update.staged.is_none(), "받아 둔 정식 버전은 보이는 베타와 다름");
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "available");
        // 받기 실패·설치 실패 뒤에도 한 번
        c.notices.state.set_pref(update::BETA_PREF, json!(false));
        c.update.latest = None;
        c.update_checked(Ok(found(rel("9.0.0"))), false);
        pref(&mut c, "betaUpdates", json!(true));
        assert_eq!(checks(&c.update_downloaded(rel("9.0.0"), Err("x".into()), true)), [(true, true)]);
        c.update_checked(Ok(update::Checked::default()), true);
        c.update.busy = Some("installing");
        pref(&mut c, "betaUpdates", json!(false));
        pref(&mut c, "betaUpdates", json!(true));
        assert_eq!(checks(&c.update_apply_failed("x".into())), [(true, true)]);
        // 끄면 기다리던 확인도 취소
        c.update_checked(Ok(update::Checked::default()), true);
        c.update.busy = Some("downloading");
        pref(&mut c, "betaUpdates", json!(false));
        pref(&mut c, "betaUpdates", json!(true));
        pref(&mut c, "betaUpdates", json!(false));
        assert!(checks(&c.update_downloaded(rel("9.0.0"), Err("x".into()), true)).is_empty());
    }

    #[test]
    fn package_managed_builds_do_not_check_when_beta_is_turned_on() {
        let mut c = ctl("mac", Some("brew upgrade --cask usagi"));
        c.notices.state.set_pref(update::BETA_PREF, json!(false));
        assert!(checks(&pref(&mut c, "betaUpdates", json!(true))).is_empty());
        assert!(c.beta_updates());
    }

    #[test]
    fn auto_update_respects_changes_after_download_started() {
        let mut c = ctl("windows", None);
        c.update_checked(Ok(found(rel("9.0.0"))), false);
        c.set_pref("autoUpdate", json!(false));
        let effects = c.update_downloaded(rel("9.0.0"), Ok(PathBuf::from("new")), true);
        assert!(!effects.iter().any(|e| matches!(e, Effect::ApplyUpdate(_))));
        let effects = ipc(&mut c, json!({"cmd": "installUpdate"}));
        assert!(effects.contains(&Effect::ApplyUpdate(PathBuf::from("new"))));
    }

    #[test]
    fn failed_update_version_backs_off_and_is_remembered() {
        let mut c = ctl("windows", None);
        let downloads = |fx: &[Effect]| fx.iter().any(|e| matches!(e, Effect::DownloadUpdate { .. }));
        let wait = |c: &Controller| c.state().0[UPDATE_FAILURE_KEY]["retryAt"].as_f64().unwrap() - time::now();
        let near = |a: f64, b: f64| (a - b).abs() < 60.0;

        // 첫 실패: 평소 확인 주기만큼 기다림
        assert!(downloads(&c.update_checked(Ok(found(rel("9.0.0"))), false)));
        c.update_downloaded(rel("9.0.0"), Err("업데이트 서명 확인 실패".into()), true);
        assert_eq!(c.state().0[UPDATE_FAILURE_KEY]["failures"], 1);
        assert!(near(wait(&c), UPDATE_EVERY_SECS));

        // 다음 자동 확인: 같은 버전은 다시 받지 않고 지난 오류와 다음 시도 시각을 보여 줌
        assert!(!downloads(&c.update_checked(Ok(found(rel("9.0.0"))), false)));
        let st = c.settings_state(&HostInfo::default());
        assert_eq!(st["update"]["status"], "error");
        assert!(st["update"]["error"].as_str().unwrap().contains("업데이트 서명 확인 실패"));

        // 앱을 다시 켜도 기록이 이어짐 (state.json)
        let reopened = Controller::new(Engine::idle(), Platform { name: "windows", repo: "o/r", managed_update: None });
        assert!(reopened.update_backoff("9.0.0", time::now()).is_some());
        assert!(reopened.update_backoff("9.0.1", time::now()).is_none(), "다른 버전은 미루지 않음");

        // 설치 단추는 바로 다시 시도하고, 실패할수록 오래 기다림. 직접 확인은 받지 않고 단추만 띄움
        assert!(downloads(&ipc(&mut c, json!({"cmd": "installUpdate"}))));
        c.update_downloaded(rel("9.0.0"), Err("x".into()), true);
        assert!(near(wait(&c), 24.0 * 3600.0));
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["retry"], true, "받기 실패는 다시 시도 단추");
        assert!(!downloads(&ipc(&mut c, json!({"cmd": "checkUpdate"}))));
        assert!(!downloads(&c.update_checked(Ok(found(rel("9.0.0"))), true)));
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "available");
        assert!(downloads(&ipc(&mut c, json!({"cmd": "installUpdate"}))));
        c.update_downloaded(rel("9.0.0"), Err("x".into()), true);
        assert!(near(wait(&c), 3.0 * 24.0 * 3600.0));
        c.notices.state.0[UPDATE_FAILURE_KEY]["failures"] = json!(10);
        c.notices.state.0[UPDATE_FAILURE_KEY]["retryAt"] = json!(time::now() - 1.0);
        // 기다릴 시각이 지나면 자동으로 다시 받음
        assert!(downloads(&c.update_checked(Ok(found(rel("9.0.0"))), false)));
        c.update_downloaded(rel("9.0.0"), Err("x".into()), true);
        assert!(near(wait(&c), 7.0 * 24.0 * 3600.0), "최대 7일");

        // 새 버전은 바로 받고, 성공하면 기록을 지움
        assert!(downloads(&c.update_checked(Ok(found(rel("9.0.1"))), false)));
        c.update_downloaded(rel("9.0.1"), Ok(PathBuf::from("new")), false);
        assert!(!c.state().0.contains_key(UPDATE_FAILURE_KEY));
    }

    #[test]
    fn managed_install_only_notifies() {
        let mut c = ctl("mac", Some("brew upgrade --cask usagi"));
        let fx = c.update_checked(Ok(found(rel("9.0.0"))), false);
        assert!(!fx.iter().any(|e| matches!(e, Effect::DownloadUpdate { .. })));
        assert!(fx.iter().any(|e| matches!(e, Effect::Notify(_, m) if m.contains("brew upgrade"))));
        let fx = c.update_checked(Ok(found(rel("9.0.0"))), true);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Notify(..) | Effect::DownloadUpdate { .. })), "직접 확인은 설정 창에만");
        assert!(ipc(&mut c, json!({"cmd": "installUpdate"})).iter().all(|e| !matches!(e, Effect::DownloadUpdate { .. })));
        let st = c.settings_state(&HostInfo::default());
        assert_eq!(st["update"]["brew"], true);
        assert_eq!(st["update"]["status"], "available");
    }

    #[test]
    fn release_page_falls_back_to_list() {
        let mut c = ctl("mac", None);
        assert!(ipc(&mut c, json!({"cmd": "openRelease"})).contains(&Effect::Open("https://github.com/o/r/releases".into())));
    }

    #[test]
    fn reorder_moves_accounts_and_keeps_unknown_last() {
        let mut c = ctl("windows", None);
        seed(&mut c, &["claude-1", "codex-1", "codex-9"]);
        let ids: Vec<String> = accounts::load(c.state()).iter().map(|a| a.id.clone()).collect();
        let last = ids.last().unwrap().clone();
        let fx = ipc(&mut c, json!({"cmd": "reorder", "ids": [last.clone()]}));
        assert!(fx.contains(&Effect::Redraw));
        let after: Vec<String> = accounts::load(c.state()).iter().map(|a| a.id.clone()).collect();
        assert_eq!(after[0], last, "맨 위로");
        let mut rest = ids.clone();
        rest.retain(|x| *x != last);
        assert_eq!(&after[1..], &rest[..], "나머지는 원래 순서");
        assert_eq!(after.len(), ids.len(), "계정이 없어지지 않음");
    }

    #[test]
    fn history_retention_and_compact_command_update_storage_preview() {
        let mut c = ctl("windows", None);
        let now = time::now();
        let hour = ((now - 3.0 * crate::time::DAY) / crate::time::HOUR).floor() * crate::time::HOUR;
        let points: Vec<crate::history::Point> = (0..8).map(|i| crate::history::Point {
            ts: hour + i as f64 * 300.0, account_id: "claude-1".into(), meter: "5시간".into(),
            ratio: i as f64 / 10.0, resets_at: None,
        }).collect();
        assert_eq!(c.history.record_points(points, now), 8);
        pref(&mut c, "history", json!(true));
        pref(&mut c, "historyRetention", json!("all"));
        pref(&mut c, "historyRange", json!("1y"));
        let host = HostInfo::default();
        let before = c.settings_state(&host);
        assert_eq!(before["prefs"]["historyRetention"], "all");
        assert_eq!(before["history"]["storage"]["ready"], false);
        assert_eq!(before["history"]["storage"]["afterSizeText"], "");
        let old_bytes = before["history"]["storage"]["bytes"].as_u64().unwrap();
        assert!(ipc(&mut c, json!({"cmd": "storagePreview"})).contains(&Effect::Push));
        let preview = c.settings_state(&host);
        assert_eq!(preview["history"]["storage"]["ready"], true);
        assert!(preview["history"]["storage"]["afterSizeText"].as_str().is_some_and(|text| !text.is_empty()));
        assert_eq!(preview["history"]["storage"]["canCompact"], true);
        assert!(ipc(&mut c, json!({"cmd": "compactHistory"})).contains(&Effect::Push));
        let after = c.settings_state(&host);
        assert!(after["history"]["storage"]["bytes"].as_u64().unwrap() < old_bytes);
        assert_eq!(after["history"]["storage"]["ready"], true);
        assert_eq!(after["history"]["storage"]["canCompact"], false);
        pref(&mut c, "historyRetention", json!("bad"));
        assert_eq!(c.state().pref_str("historyRetention", ""), "all");
        ipc(&mut c, json!({"cmd": "resetPrefs", "scope": "general"}));
        let reset = c.settings_state(&host);
        assert_eq!(reset["prefs"]["historyRetention"], "all");
        assert_eq!(reset["history"]["storage"]["bytes"], after["history"]["storage"]["bytes"]);
        ipc(&mut c, json!({"cmd": "resetSettings"}));
        let full_reset = c.settings_state(&host);
        assert_eq!(full_reset["prefs"]["historyRetention"], "all");
        assert_eq!(full_reset["history"]["storage"]["bytes"], after["history"]["storage"]["bytes"]);
    }
}
