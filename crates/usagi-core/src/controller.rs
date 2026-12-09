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
    /// 업데이트 확인 (백그라운드) → 끝나면 [`Controller::update_checked`]
    CheckUpdate { manual: bool },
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
    staged: Option<PathBuf>,
    manual_install: bool,
    checked_at: Option<f64>,
    error: Option<String>,
    /// 지금 오류가 받기·설치 실패인지 (확인 실패와 구분: 화면이 다시 시도 단추를 띄움)
    install_failed: bool,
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
            next_update_check: time::now() + UPDATE_FIRST_SECS,
            next_rule_check: None,
            settings_open: false,
            preview_target: None,
            preview_focus: String::new(),
            paces: Paces::default(),
            draft: None,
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
        for account in accounts.iter_mut().filter(|account| account.identity.is_none() && !account.is_antigravity()) {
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
        self.snap = Some(snap);
        fx.push(Effect::Redraw);
        fx.push(Effect::Push);
        fx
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
        self.login.is_some() || self.connecting.is_some()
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
        json!({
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
            "loginSession": self.connecting.as_ref().map(|connection| json!({
                "id": connection.account_id.as_deref().unwrap_or(connection.provider),
                "message": connection.message(),
            })).unwrap_or_else(|| ui::login_session_json(self.login.as_ref())),
        })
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
            (None, None, Some(_), None) => "available",
            _ if u.checked_at.is_some() => "latest",
            _ => "idle",
        };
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
            "probeNow" => self.engine.probe_now(Some(id)),
            "refresh" => self.refresh_all(),
            "resetSettings" => return self.reset_settings(),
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
            "addNew" => {
                let prefer_existing = msg["preferExisting"].as_bool().unwrap_or(false);
                match provider.as_str() {
                    "claude" => self.connect("claude", None, prefer_existing),
                    "codex" => self.connect("codex", None, prefer_existing),
                    crate::antigravity::PROVIDER => self.connect(crate::antigravity::PROVIDER, None, prefer_existing),
                    _ => {}
                }
            }
            "openInstall" => {
                match self.install_help.as_deref() {
                    Some("claude") => fx.push(Effect::Open("https://code.claude.com/docs/en/setup#install-claude-code".into())),
                    Some("codex") => fx.push(Effect::Open("https://developers.openai.com/codex/cli".into())),
                    Some(crate::antigravity::PROVIDER) => fx.push(Effect::Open(crate::antigravity::DOWNLOAD_URL.into())),
                    _ => {}
                }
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
        let effects = self.set_pref_inner(key, value);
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
        if let (crate::antigravity::PROVIDER, Some(id), Destination::Existing { .. }) = (provider, target, &destination) {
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
        if let Some(snap) = self.snap.as_mut() {
            snap.retain_current(&list);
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

    /// 설정 초기화: 계정·로그인은 그대로, 나머지 설정과 그래프별 알림 기준을 기본값으로
    pub fn reset_settings(&mut self) -> Vec<Effect> {
        let previous = self.notices.state.clone();
        let st = &mut self.notices.state;
        st.0.remove("prefs");
        st.0.remove("alerts");
        st.0.remove("refill_rules");
        st.0.remove("expiry");
        for account in st.0.get_mut("accounts").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
            account.remove("show");
        }
        if !self.save_settings(previous) { return vec![Effect::Push]; }
        self.draft = None;
        crate::i18n::set(crate::i18n::resolve("system"));
        self.engine.refresh();
        // 위젯(표시·위치·모니터·막대), 로고 색, 언어를 플랫폼이 다시 맞춤
        vec![
            Effect::PlatformPref("widget".into()),
            Effect::PlatformPref("logo".into()),
            Effect::PlatformPref("locale".into()),
            Effect::Redraw,
            Effect::Push,
        ]
    }

    /// 한 페이지 설정만 기본값으로. 계정·로그인, 다른 페이지 설정, 시작 시 실행(시스템 등록)은 그대로
    /// - bar, screen: 그 위젯의 그래프·모양·위치. 켜고 끈 상태는 그대로
    /// - alerts: 알림 켜기·끄기, 사용량·만료 알림(계정별 만료 설정 포함), 그래프별 알림 기준
    /// - general: 화면 테마·언어·로고 색·갱신 주기
    pub fn reset_scope(&mut self, scope: &str) -> Vec<Effect> {
        let previous = self.notices.state.clone();
        let widget = Target::of(scope);
        let keys: &[&str] = match scope {
            "bar" => &["side", "monitor", "barPx"],
            "screen" => &["screenWidgetSize", "screenWidgetOpacity", "screenWidgetBack", "screenWidgetBarPx", "screenWidgetAt", "screenWidgetLock"],
            // 예전 한도·로그인·리필권 알림 설정도 함께 (만료 알림 기본값이 그 값을 따르지 않게)
            "alerts" => &["notify", "usageNotify", "expiryNotify", "napNotify", "loginNotify", "refillNotify", "refillLead", "urgent"],
            "general" => &["theme", "locale", "logo", "refresh_minutes", "poll"],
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
        if self.update.busy.is_some() {
            return Vec::new();
        }
        self.update.busy = Some("checking");
        self.update.error = None;
        self.update.install_failed = false;
        vec![Effect::CheckUpdate { manual }, Effect::Push]
    }

    fn download_update(&mut self, install: bool) -> Vec<Effect> {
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
        self.update.manual_install = true;
        if self.update.staged.is_some() {
            return self.apply_staged_when_ready(true).into_iter().collect();
        }
        self.download_update(true)
    }

    fn apply_staged_when_ready(&mut self, from_button: bool) -> Option<Effect> {
        if !self.can_apply_update(from_button) {
            return None;
        }
        let path = self.update.staged.take()?;
        self.update.manual_install = false;
        self.update.busy = Some("installing");
        Some(Effect::ApplyUpdate(path))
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
    pub fn update_checked(&mut self, result: Result<Option<Release>, String>, manual: bool) -> Vec<Effect> {
        let now = time::now();
        self.update.busy = None;
        self.update.checked_at = Some(now);
        self.update.install_failed = false;
        let mut fx = Vec::new();
        match result {
            Ok(Some(rel)) => {
                let ver = rel.version.clone();
                let first = self.update.latest.as_ref().map(|x| &x.version) != Some(&ver);
                self.update.latest = Some(rel);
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
                self.update.latest = None;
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
        let mut fx = Vec::new();
        match result {
            Ok(path) => {
                self.clear_update_failure();
                self.update.staged = Some(path.clone());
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
        fx.push(Effect::Push);
        fx
    }

    pub fn update_apply_failed(&mut self, e: String) -> Vec<Effect> {
        self.update.staged = None;
        self.update.busy = None;
        self.update.manual_install = false;
        self.update.error = Some(e);
        self.update.install_failed = true;
        vec![Effect::Push]
    }
}

fn account_save_error(error: &std::io::Error) -> String {
    crate::tr!(format!("계정 설정 저장 실패 ({error})"), format!("Could not save account settings ({error})"))
}

fn storage_error(error: &std::io::Error) -> String {
    crate::tr!(format!("설정 저장 실패 ({error})"), format!("Could not save settings ({error})"))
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
        c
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
            .map(|id| Account { id: id.to_string(), provider: if id.starts_with("codex") { "codex" } else { "claude" }.into(), dir: format!("x/{id}"), label: String::new(), show: true, chain: None, revision: 0, statusline_original: None, identity: None })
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
        }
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

        c.update.staged = Some(PathBuf::from("new"));
        c.settings_opened();
        assert_eq!(c.next_tick_delay(now), None);
        c.settings_open = false;
        assert_eq!(c.next_tick_delay(now), seconds(0));
    }

    #[test]
    fn auto_update_downloads_then_waits_for_settings_to_close() {
        let mut c = ctl("windows", None);
        let fx = c.update_checked(Ok(Some(rel("9.0.0"))), false);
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
        assert!(ipc(&mut c, json!({"cmd": "checkUpdate"})).contains(&Effect::CheckUpdate { manual: true }));
        let fx = c.update_checked(Ok(Some(rel("9.0.0"))), true);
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

    #[test]
    fn auto_update_respects_changes_after_download_started() {
        let mut c = ctl("windows", None);
        c.update_checked(Ok(Some(rel("9.0.0"))), false);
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
        assert!(downloads(&c.update_checked(Ok(Some(rel("9.0.0"))), false)));
        c.update_downloaded(rel("9.0.0"), Err("업데이트 서명 확인 실패".into()), true);
        assert_eq!(c.state().0[UPDATE_FAILURE_KEY]["failures"], 1);
        assert!(near(wait(&c), UPDATE_EVERY_SECS));

        // 다음 자동 확인: 같은 버전은 다시 받지 않고 지난 오류와 다음 시도 시각을 보여 줌
        assert!(!downloads(&c.update_checked(Ok(Some(rel("9.0.0"))), false)));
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
        assert!(!downloads(&c.update_checked(Ok(Some(rel("9.0.0"))), true)));
        assert_eq!(c.settings_state(&HostInfo::default())["update"]["status"], "available");
        assert!(downloads(&ipc(&mut c, json!({"cmd": "installUpdate"}))));
        c.update_downloaded(rel("9.0.0"), Err("x".into()), true);
        assert!(near(wait(&c), 3.0 * 24.0 * 3600.0));
        c.notices.state.0[UPDATE_FAILURE_KEY]["failures"] = json!(10);
        c.notices.state.0[UPDATE_FAILURE_KEY]["retryAt"] = json!(time::now() - 1.0);
        // 기다릴 시각이 지나면 자동으로 다시 받음
        assert!(downloads(&c.update_checked(Ok(Some(rel("9.0.0"))), false)));
        c.update_downloaded(rel("9.0.0"), Err("x".into()), true);
        assert!(near(wait(&c), 7.0 * 24.0 * 3600.0), "최대 7일");

        // 새 버전은 바로 받고, 성공하면 기록을 지움
        assert!(downloads(&c.update_checked(Ok(Some(rel("9.0.1"))), false)));
        c.update_downloaded(rel("9.0.1"), Ok(PathBuf::from("new")), false);
        assert!(!c.state().0.contains_key(UPDATE_FAILURE_KEY));
    }

    #[test]
    fn managed_install_only_notifies() {
        let mut c = ctl("mac", Some("brew upgrade --cask usagi"));
        let fx = c.update_checked(Ok(Some(rel("9.0.0"))), false);
        assert!(!fx.iter().any(|e| matches!(e, Effect::DownloadUpdate { .. })));
        assert!(fx.iter().any(|e| matches!(e, Effect::Notify(_, m) if m.contains("brew upgrade"))));
        let fx = c.update_checked(Ok(Some(rel("9.0.0"))), true);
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
}
