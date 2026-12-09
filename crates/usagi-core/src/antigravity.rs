//! Antigravity(Google) 사용량.
//!
//! Google 로그인 토큰은 읽지 않음 (Antigravity 로그인을 다른 도구에서 쓰는 것은 Google 약관 위반).
//! 다른 쿼타 앱들과 같은 공식 경로만 씀:
//! 1. 이미 떠 있는 내장 서버 (localhost, 가장 가벼움): Antigravity 앱, 또는 실행 중인 agy CLI가 띄운 것.
//!    포트·CSRF 키는 `~/.gemini/antigravity/daemon/hub_*.json`
//! 2. 공식 agy CLI `agy usage --output-format json` (1.5.23부터, 그 전 버전은 `agy -p /usage`).
//!    모델을 부르지 않고 앱이 꺼져 있어도 됨.
//!    한 번에 약 5초·170 MB 프로세스라 떠 있는 서버가 없을 때만
//!
//! 둘 다 안 되면 오류 (화면에는 "연결 오류"). 앱이나 CLI가 로그인 안 됨이라고 답하면 "로그인 필요".
//! 한도는 모델 그룹마다 5시간·주간 (그룹 안의 모델은 한도를 같이 씀). 쓸 수 없는 그룹은 응답에 없거나 disabled로 옴.

use crate::accounts::Account;
use crate::routes::{Route, RouteRow, RouteStatus};
use crate::usage_http::read_bounded;
use crate::usage_retry::{self, UsageError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const SERVICE: &str = "exa.language_server_pb.LanguageServerService";
const MAX_BYTES: u64 = 1024 * 1024;
/// 그래프 이름에 그룹 이름을 붙이지 않는 기본 그룹 (Gemini 모델)
const PRIMARY_GROUP: &str = "gemini";
/// `/usage`를 바로 실행하는 agy CLI 최소 버전 (그보다 낮으면 `/usage`가 모델 요청으로 갈 수 있음)
const MIN_CLI: (u32, u32, u32) = (1, 1, 11);
/// 전용 `agy usage` 명령이 있는 버전 (모델 세션 없이 한도만 보여 줌). 그보다 낮으면 `-p /usage`
const USAGE_COMMAND_CLI: (u32, u32, u32) = (1, 5, 23);
const CLI_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgySnapshot {
    pub ts: f64,
    pub groups: Vec<AgyGroup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// 요금제 이름 ("Google AI Pro")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// 이 값을 받은 경로 (Antigravity 앱 / agy CLI). 예전 파일은 None
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Route>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgyGroup {
    /// 버킷 ID 앞부분 ("gemini-5h" → "gemini"). 그래프 이름·알림 설정이 이 값을 따름
    pub key: String,
    /// 화면 이름 ("Claude and GPT Models" → "Claude·GPT")
    pub name: String,
    pub windows: Vec<AgyWindow>,
    /// 확인 결과에 빠져 값 없이 자리만 남은 묶음: 마지막으로 받은 시각 ([`keep_missing_groups`])
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_since: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgyWindow {
    /// 창 길이(분): 300 = 5시간, 10080 = 주간
    pub minutes: u32,
    /// 남은 비율 0~1. 서버가 값을 주지 않으면 None ("–")
    pub remaining: Option<f64>,
    pub resets_at: Option<f64>,
}

impl AgyWindow {
    /// 지금 기준 사용률. 값이 없거나 리셋 시각이 지났으면 None (다음 확인까지 "–")
    pub fn used_at(&self, now: f64) -> Option<f64> {
        let remaining = self.remaining?;
        self.resets_at.is_none_or(|at| at > now).then(|| (1.0 - remaining).clamp(0.0, 1.0))
    }
}

impl AgyGroup {
    /// 그래프 이름 (저장 키): 기본 그룹은 "5시간"·"주간", 다른 그룹은 "Claude·GPT 주간"
    pub fn label(&self, w: &AgyWindow) -> String {
        let window = crate::codex::window_label(w.minutes);
        if self.key == PRIMARY_GROUP { window } else { format!("{} {window}", self.name) }
    }
}

// ------------------------------------------------------------------ 응답 읽기

fn first<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| v.get(*k).filter(|x| !x.is_null()))
}

fn first_str<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str)).map(str::trim).filter(|s| !s.is_empty())
}

/// "5h" / "weekly" 같은 창 이름 → 분
fn window_minutes(text: &str) -> Option<u32> {
    let t = text.trim().to_ascii_lowercase().replace(['_', '-', ' '], "");
    match t.as_str() {
        "5h" | "fivehour" | "fivehours" | "5hour" | "5hours" => Some(300),
        "weekly" | "week" | "7d" | "sevenday" | "sevendays" => Some(10080),
        "daily" | "day" | "1d" => Some(1440),
        _ => {
            let unit = t.chars().last()?;
            // 마지막 글자가 여러 바이트(한글 등)여도 글자 경계에서 자름 (바이트 하나만 빼면 앱이 종료됨)
            let n: u32 = t[..t.len() - unit.len_utf8()].parse().ok().filter(|n| *n > 0)?;
            match unit {
                'h' => n.checked_mul(60),
                'd' => n.checked_mul(1440),
                'm' => Some(n),
                _ => None,
            }
        }
    }
}

/// 남은 비율: remainingFraction / remaining_fraction / remaining.{remainingFraction | case·value}
fn remaining_of(bucket: &Value) -> Option<f64> {
    let direct = first(bucket, &["remainingFraction", "remaining_fraction"]).and_then(Value::as_f64);
    let nested = || {
        let r = bucket.get("remaining")?;
        first(r, &["remainingFraction", "remaining_fraction"]).and_then(Value::as_f64).or_else(|| {
            (r.get("case").and_then(Value::as_str) == Some("remainingFraction")).then(|| r.get("value")?.as_f64()).flatten()
        })
    };
    direct.or_else(nested).filter(|f| f.is_finite()).map(|f| f.clamp(0.0, 1.0))
}

fn reset_of(bucket: &Value) -> Option<f64> {
    match first(bucket, &["resetTime", "reset_time"])? {
        Value::String(s) => crate::time::parse_iso(s),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
    .filter(|t| t.is_finite() && *t > 0.0)
}

/// "Claude and GPT Models" → "Claude·GPT"
fn short_name(name: &str) -> String {
    let mut n = name.trim();
    for suffix in [" Models", " models", " Model", " model"] {
        if let Some(stripped) = n.strip_suffix(suffix) {
            n = stripped;
            break;
        }
    }
    n.replace(" and ", "·").replace(" & ", "·").replace(" + ", "·").trim().to_string()
}

/// 화면에 그릴 수 있는 이름: 64바이트 이하, 제어 문자 없음
fn plain_label(text: &str) -> bool {
    text.len() <= 64 && !text.chars().any(char::is_control)
}

/// 그룹 목록 (앱 응답·CLI 응답 둘 다: camelCase·snake_case). 쓸 수 없는(disabled) 버킷과 창을 모르는 버킷은 뺌
fn parse_groups(groups: &Value) -> Vec<AgyGroup> {
    let mut out: Vec<AgyGroup> = Vec::new();
    for g in groups.as_array().into_iter().flatten() {
        // 화면 이름은 위젯 글자 크기를 정하므로 길이·제어 문자를 Claude 모델 이름과 같은 규칙으로 거름
        let display = first_str(g, &["displayName", "display_name", "name"]).filter(|name| plain_label(name)).unwrap_or("");
        let mut ids = Vec::new();
        let mut windows: Vec<AgyWindow> = Vec::new();
        for b in g.get("buckets").and_then(Value::as_array).into_iter().flatten() {
            if b.get("disabled").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let id = first_str(b, &["bucketId", "bucket_id", "id"]).unwrap_or("");
            let minutes = first_str(b, &["window"]).and_then(window_minutes)
                .or_else(|| id.rsplit_once('-').and_then(|(_, w)| window_minutes(w)));
            let Some(minutes) = minutes else { continue };
            if windows.iter().any(|w| w.minutes == minutes) {
                continue;
            }
            if let Some((prefix, _)) = id.rsplit_once('-') {
                ids.push(prefix.to_ascii_lowercase());
            }
            windows.push(AgyWindow { minutes, remaining: remaining_of(b), resets_at: reset_of(b) });
        }
        if windows.is_empty() {
            continue;
        }
        windows.sort_by_key(|w| w.minutes);
        // 그룹 키: 버킷 ID 앞부분이 모두 같으면 그것, 아니면 화면 이름
        let key = match ids.first() {
            Some(first) if ids.iter().all(|id| id == first) && !first.is_empty() => first.clone(),
            _ => short_name(display).to_ascii_lowercase().replace(['·', ' '], "-"),
        };
        let name = match short_name(display) {
            n if !n.is_empty() => n,
            _ => key.clone(),
        };
        if key.is_empty() || !plain_label(&key) || out.iter().any(|o| o.key == key) {
            continue;
        }
        out.push(AgyGroup { key, name, windows, missing_since: None });
    }
    // 기본 그룹(Gemini)이 먼저, 나머지는 서버 순서
    out.sort_by_key(|g| g.key != PRIMARY_GROUP);
    out
}

/// 앱 내장 서버의 RetrieveUserQuotaSummary 응답 → 그룹 ({"response": {...}} 또는 {"groups": [...]})
fn summary_groups(v: &Value) -> Vec<AgyGroup> {
    let root = first(v, &["response", "summary"]).unwrap_or(v);
    parse_groups(root.get("groups").unwrap_or(&Value::Null))
}

/// GetUserStatus → (이메일, 요금제 이름)
fn user_info(v: &Value) -> (Option<String>, Option<String>) {
    let user = v.get("userStatus").unwrap_or(v);
    let email = first_str(user, &["email"]).filter(|e| e.contains('@')).map(str::to_string);
    let plan = user.get("userTier").and_then(|t| first_str(t, &["name"]))
        .or_else(|| user.get("planStatus").and_then(|p| p.get("planInfo")).and_then(|p| first_str(p, &["planName"])))
        .map(str::to_string);
    (email, plan)
}

/// agy CLI `/usage` JSON 보고서 → 그룹. 모델을 부른 흔적(대화 차례·토큰)이 있으면 거부
fn cli_report(text: &str) -> Result<Vec<AgyGroup>, CliError> {
    let v = json_in(text).ok_or(CliError::Failed)?;
    let turns = v.get("num_turns").and_then(Value::as_f64).unwrap_or(0.0);
    let tokens = v.get("usage").and_then(Value::as_object)
        .is_some_and(|u| u.values().any(|x| x.as_f64().is_some_and(|n| n > 0.0)));
    if turns > 0.0 || tokens {
        return Err(CliError::NotDirect);
    }
    let command = v.get("command");
    let status_ok = v.get("status").and_then(Value::as_str).is_some_and(|s| s.eq_ignore_ascii_case("success"));
    let is_usage = command.and_then(|c| c.get("name")).and_then(Value::as_str).is_some_and(|n| n == "usage" || n == "quota");
    if !status_ok || !is_usage {
        if asks_sign_in(v.get("response").and_then(Value::as_str).unwrap_or("")) {
            return Err(CliError::LoggedOut);
        }
        return Err(CliError::Failed);
    }
    let data = command.and_then(|c| c.get("data")).unwrap_or(&Value::Null);
    let groups = parse_groups(data.get("groups").unwrap_or(&Value::Null));
    if groups.is_empty() { Err(CliError::Failed) } else { Ok(groups) }
}

/// 출력에서 JSON 객체 (앞뒤에 다른 글자가 붙어 있어도 마지막 객체)
fn json_in(text: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
        return v.is_object().then_some(v);
    }
    text.lines().rev().map(str::trim).filter(|l| l.starts_with('{')).find_map(|l| serde_json::from_str(l).ok())
}

// ------------------------------------------------------------------ 앱 내장 서버

/// Antigravity 데이터 폴더 (계정 카드의 폴더)
pub fn data_dir() -> Option<PathBuf> {
    crate::logs::home_dir().map(|h| h.join(".gemini").join("antigravity"))
}

struct Hub {
    port: u16,
    csrf: String,
}

/// 지금 실행 중인 앱의 서버 정보 (최근 것부터). 꺼진 프로세스가 남긴 파일은 뺌
fn live_hubs(dir: &Path) -> Vec<Hub> {
    let mut found: Vec<(std::time::SystemTime, Hub)> = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("hub_") && name.ends_with(".json")) {
            continue;
        }
        let Ok(bytes) = read_bounded(&entry.path()) else { continue };
        let Ok(v) = serde_json::from_slice::<Value>(&bytes) else { continue };
        let pid = v.get("pid").and_then(Value::as_u64).and_then(|p| u32::try_from(p).ok());
        let port = v.get("httpPort").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0);
        let csrf = v.get("csrfToken").and_then(Value::as_str).filter(|t| !t.is_empty() && t.len() <= 256);
        let (Some(pid), Some(port), Some(csrf)) = (pid, port, csrf) else { continue };
        if !process_alive(pid) {
            continue;
        }
        let modified = entry.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        found.push((modified, Hub { port, csrf: csrf.to_string() }));
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, hub)| hub).collect()
}

/// 설치된 앱의 resources 폴더 후보
fn app_resources() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(windows) {
        for base in ["LOCALAPPDATA", "ProgramFiles"] {
            if let Some(dir) = std::env::var_os(base) {
                let dir = PathBuf::from(dir);
                let dir = if base == "LOCALAPPDATA" { dir.join("Programs") } else { dir };
                out.push(dir.join("Antigravity").join("resources"));
            }
        }
    } else if cfg!(target_os = "macos") {
        let bundle = Path::new("Antigravity.app").join("Contents").join("Resources");
        out.push(Path::new("/Applications").join(&bundle));
        if let Some(home) = crate::logs::home_dir() {
            out.push(home.join("Applications").join(&bundle));
        }
    }
    out
}

#[derive(Debug, PartialEq)]
enum AppBuild {
    /// 2.0 이후: 실행하면 서버 정보(hub_*.json)를 남김
    Current,
    /// 2.0 이전: 편집기 확장 안의 서버라 서버 정보를 남기지 않음
    Old,
}

fn app_build(resources: &Path) -> Option<AppBuild> {
    let server = if cfg!(windows) { "language_server.exe" } else { "language_server" };
    if resources.join("bin").join(server).is_file() {
        Some(AppBuild::Current)
    } else if resources.join("app").join("extensions").join("antigravity").is_dir() {
        Some(AppBuild::Old)
    } else {
        None
    }
}

/// 설치된 앱이 모두 2.0 이전이라 읽을 수 없는지 (서버 정보가 없을 때만 확인)
fn only_old_app(found: &[AppBuild]) -> bool {
    found.contains(&AppBuild::Old) && !found.contains(&AppBuild::Current)
}

fn old_app() -> bool {
    let found: Vec<AppBuild> = app_resources().iter().filter_map(|r| app_build(r)).collect();
    only_old_app(&found)
}

/// Antigravity 앱 열기 (로그인 전이면 앱이 로그인 화면을 띄움, 이미 켜져 있으면 앞으로). 설치된 앱이 없으면 false.
/// 정해진 설치 위치의 앱만 실행
pub fn open_app() -> bool {
    for resources in app_resources() {
        if app_build(&resources) != Some(AppBuild::Current) {
            continue;
        }
        let Some(root) = resources.parent() else { continue };
        let opened = if cfg!(target_os = "macos") {
            // resources = Antigravity.app/Contents/Resources
            let Some(bundle) = root.parent() else { continue };
            std::process::Command::new("/usr/bin/open").arg(bundle).status().is_ok_and(|s| s.success())
        } else {
            // 사용자가 쓰는 IDE: CLI용 실행 환경(설정 폴더 작업 폴더, cmd.exe 검색 규칙)을 물려주지 않고 설치 폴더에서 실행
            let exe = root.join("Antigravity.exe");
            exe.is_file()
                && std::process::Command::new(&exe)
                    .current_dir(root)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .is_ok()
        };
        if opened {
            return true;
        }
    }
    false
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: 핸들은 이 함수 안에서만 쓰고 닫음
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code) != 0;
        CloseHandle(handle);
        ok && code == STILL_ACTIVE as u32
    }
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    // 0번 신호는 보내지 않고 프로세스가 있는지만 확인. 0·음수는 그룹을 가리키므로 실제 번호만
    i32::try_from(pid).ok().filter(|&p| p > 0).is_some_and(|p| unsafe { kill(p, 0) } == 0)
}

/// localhost 전용 연결: 프록시를 거치지 않음
static LOCAL: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .new_agent()
});

#[derive(Debug, PartialEq)]
enum AppError {
    /// 서버가 요청을 받지 않음 (CSRF 키가 바뀌었거나 다른 프로그램)
    Rejected,
    /// 로그인하지 않은 앱
    LoggedOut,
    Failed,
}

fn rpc(hub: &Hub, method: &str) -> Result<Value, AppError> {
    let url = format!("http://127.0.0.1:{}/{SERVICE}/{method}", hub.port);
    let mut csrf = ureq::http::HeaderValue::from_str(&hub.csrf).map_err(|_| AppError::Failed)?;
    csrf.set_sensitive(true);
    let mut response = LOCAL
        .post(&url)
        .header("Content-Type", "application/json")
        .header("Connect-Protocol-Version", "1")
        .header("X-Codeium-Csrf-Token", csrf)
        .send("{}")
        .map_err(|_| AppError::Failed)?;
    let status = response.status().as_u16();
    let bytes = response.body_mut().with_config().limit(MAX_BYTES).read_to_vec().map_err(|_| AppError::Failed)?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| AppError::Failed)?;
    match status {
        200 => Ok(v),
        401 if v.get("message").and_then(Value::as_str).is_some_and(|m| m.contains("CSRF")) => Err(AppError::Rejected),
        401 | 403 => Err(AppError::LoggedOut),
        _ => Err(AppError::Failed),
    }
}

/// 실행 중인 앱에서 사용량. 앱이 꺼져 있으면 Ok(None).
/// 로그인은 이 PC에 하나라 계정이 바뀔 수 있음: 확인마다 로그인된 계정부터 물어 값과 이메일이 같은 계정의 것이 되게 함
/// (로컬 요청이라 가벼움)
fn app_usage(dir: &Path, now: f64) -> Result<Option<AgySnapshot>, AppError> {
    let hubs = live_hubs(&dir.join("daemon"));
    let mut last = None;
    for hub in &hubs {
        let (email, plan) = match rpc(hub, "GetUserStatus") {
            Ok(v) => user_info(&v),
            Err(error) => {
                last = Some(error);
                continue;
            }
        };
        if let Some(email) = &email {
            remember_signed_in(email, now);
            remember_login(LastLogin::App);
        }
        match rpc(hub, "RetrieveUserQuotaSummary") {
            Ok(v) => {
                let groups = summary_groups(&v);
                if groups.is_empty() {
                    last = Some(AppError::Failed);
                    continue;
                }
                return Ok(Some(AgySnapshot { ts: now, groups, email, plan, source: Some(Route::App) }));
            }
            Err(error) => last = Some(error),
        }
    }
    last.map_or(Ok(None), Err)
}

fn same_email(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

// ------------------------------------------------------------------ 마지막으로 본 로그인 계정

/// agy CLI 출력에는 계정 정보가 없음. 앱에서 마지막으로 본 로그인 계정으로 CLI 결과의 주인을 정함
/// (로그인은 앱·CLI가 같이 씀)
#[derive(Serialize, Deserialize)]
struct SignedIn {
    email: String,
    at: f64,
}

fn signed_in_path() -> PathBuf {
    crate::config::config_dir().join("antigravity-signed-in.json")
}

/// 앱에서 본 로그인 계정 기억 (바뀌었을 때만 씀)
fn remember_signed_in(email: &str, now: f64) {
    if last_signed_in().is_some_and(|known| same_email(&known, email)) {
        return;
    }
    let _ = crate::config::write_json(&signed_in_path(), &SignedIn { email: email.trim().to_string(), at: now });
}

fn last_signed_in() -> Option<String> {
    let s: SignedIn = serde_json::from_slice(&read_bounded(&signed_in_path()).ok()?).ok()?;
    Some(s.email).filter(|e| e.contains('@'))
}

// ------------------------------------------------------------------ agy CLI

#[derive(Debug, PartialEq)]
enum CliError {
    /// 이 CLI는 `/usage`를 바로 실행하지 못함 (모델 요청으로 감). 이번 실행 동안 다시 쓰지 않음
    NotDirect,
    LoggedOut,
    Failed,
}

/// `/usage`를 바로 실행하지 못하는 것으로 확인된 CLI (이번 실행 동안)
static NOT_DIRECT: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

/// 앱이나 CLI가 마지막에 답한 로그인 상태 (로그인은 이 PC에 하나라 하나만).
/// 앱이 꺼져 있을 때 CLI를 다시 실행하지 않고 로그인 상태를 알려 줌
#[derive(Clone, Copy, Debug, PartialEq)]
enum LastLogin {
    SignedOut,
    /// 앱이 로그인됨이라고 답함. 앱에서 로그아웃하면 앱이 꺼지므로, 앱이 꺼진 뒤에는 로그인 여부를 모름
    App,
    /// agy CLI가 사용량을 읽음: 앱이 꺼져 있어도 로그인됨
    Cli,
}

static LAST_LOGIN: Mutex<Option<LastLogin>> = Mutex::new(None);

fn remember_login(answer: LastLogin) {
    if let Ok(mut known) = LAST_LOGIN.lock() {
        *known = Some(answer);
    }
}

/// CLI 결과가 알려 주는 로그인 상태. CLI가 없거나 다른 이유로 실패하면 모름
fn cli_login(result: &Result<Option<AgySnapshot>, CliError>) -> Option<LastLogin> {
    match result {
        Ok(Some(_)) => Some(LastLogin::Cli),
        Err(CliError::LoggedOut) => Some(LastLogin::SignedOut),
        _ => None,
    }
}

fn remember_cli_login(result: &Result<Option<AgySnapshot>, CliError>) {
    if let Some(answer) = cli_login(result) {
        remember_login(answer);
    }
}

fn last_login() -> Option<LastLogin> {
    LAST_LOGIN.lock().ok().and_then(|known| *known)
}

pub(crate) fn last_signed_out() -> bool {
    last_login() == Some(LastLogin::SignedOut)
}

/// 말풍선에 보일 앱·agy CLI의 마지막 답 (앱이 답하면 CLI는 쓰지 않았으므로 비움)
static APP_SEEN: Mutex<Option<RouteStatus>> = Mutex::new(None);
static CLI_SEEN: Mutex<Option<RouteStatus>> = Mutex::new(None);

fn remember_seen(memo: &Mutex<Option<RouteStatus>>, status: Option<RouteStatus>) {
    if let Ok(mut seen) = memo.lock() {
        *seen = status;
    }
}

fn seen(memo: &Mutex<Option<RouteStatus>>) -> Option<RouteStatus> {
    memo.lock().ok().and_then(|seen| *seen)
}

/// 빠진 묶음의 자리를 유지하는 시간. 그 뒤에도 빠져 있으면 없어진 묶음으로 봄 (요금제 변경 등)
const KEEP_MISSING: f64 = 6.0 * 3600.0;

/// agy CLI 보고서에 묶음(Claude·GPT 등)이 잠깐 빠질 때가 있음 (구독을 바꾼 직후 등). 같은 계정의 앞선 결과에 있던 묶음은
/// [`KEEP_MISSING`] 동안 값 없이("–") 리셋 시각만 남겨 그래프·알림·위젯 자리를 유지 (예전 값을 지금 값처럼 보이지 않음).
/// 순서는 앞선 결과대로. 앱과 CLI의 버킷 ID가 달라도 같은 묶음이면 화면 이름이 같음
fn keep_missing_groups(cli: Vec<AgyGroup>, previous: &AgySnapshot, now: f64) -> Vec<AgyGroup> {
    let mut cli = cli;
    let mut out = Vec::with_capacity(previous.groups.len().max(cli.len()));
    for old in &previous.groups {
        match cli.iter().position(|g| g.key == old.key || g.name == old.name) {
            Some(i) => out.push(cli.remove(i)),
            None => {
                let since = old.missing_since.unwrap_or(previous.ts);
                if now - since <= KEEP_MISSING {
                    out.push(AgyGroup {
                        windows: old.windows.iter().map(|w| AgyWindow { remaining: None, ..*w }).collect(),
                        missing_since: Some(since),
                        ..old.clone()
                    });
                }
            }
        }
    }
    out.extend(cli);
    out
}

fn app_seen(app: &Result<Option<AgySnapshot>, AppError>) -> RouteStatus {
    match app {
        Ok(Some(_)) => RouteStatus::SignedIn,
        Ok(None) => RouteStatus::AppOff,
        Err(AppError::LoggedOut) => RouteStatus::SignedOut,
        Err(_) => RouteStatus::NoAnswer,
    }
}

fn cli_seen(cli: &Result<Option<AgySnapshot>, CliError>) -> RouteStatus {
    match cli {
        Ok(Some(_)) => RouteStatus::SignedIn,
        Ok(None) => RouteStatus::NotInstalled,
        Err(CliError::LoggedOut) => RouteStatus::SignedOut,
        Err(CliError::NotDirect) => RouteStatus::NeedsUpdate,
        Err(CliError::Failed) => RouteStatus::Failed,
    }
}

/// 말풍선의 경로 두 줄: 앱 → agy CLI (조회 순서). 앱이 꺼져 있으면 설치·버전 상태를 함께 봄
pub(crate) fn route_rows() -> Vec<RouteRow> {
    let app = match seen(&APP_SEEN) {
        Some(RouteStatus::AppOff) | None if app_resources().iter().all(|r| app_build(r).is_none()) => RouteStatus::NotInstalled,
        Some(RouteStatus::AppOff) | None if old_app() => RouteStatus::NeedsUpdate,
        Some(status) => status,
        None => RouteStatus::Unchecked,
    };
    let programs = crate::login::installed_programs(PROVIDER);
    let cli = match (programs.is_empty(), seen(&CLI_SEEN)) {
        (true, _) => RouteStatus::NotInstalled,
        (false, Some(status)) => status,
        (false, None) => RouteStatus::Installed,
    };
    // 버전은 이미 알아낸 것만 (말풍선 때문에 CLI를 실행하지 않음)
    let version = programs.first().and_then(|program| known_cli_version(program));
    let cli_name = version.map_or_else(|| "agy CLI".to_owned(), |(a, b, c)| format!("agy CLI {a}.{b}.{c}"));
    vec![
        RouteRow {
            route: Route::App,
            name: crate::tr!("Antigravity 앱", "Antigravity app").into(),
            detail: crate::tr!("실행 중인 앱에 직접 조회", "Asked from the running app").into(),
            status: app,
        },
        RouteRow {
            route: Route::Cli,
            name: cli_name,
            detail: crate::tr!("앱이 꺼져 있을 때 CLI로 조회", "Checked with the CLI while the app is off").into(),
            status: cli,
        },
    ]
}

fn version_of(text: &str) -> Option<(u32, u32, u32)> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.')).find_map(|word| {
        let mut parts = word.split('.').map(|p| p.parse::<u32>().ok());
        match (parts.next()??, parts.next()??, parts.next()??) {
            (a, b, c) if parts.next().is_none() => Some((a, b, c)),
            _ => None,
        }
    })
}

/// 실행 파일별 버전 (크기·수정 시각이 그대로면 다시 묻지 않음: 확인마다 0.3초·100 MB 프로세스를 아낌).
/// 알아낸 버전만 기억: 한 번 실패했다고 계속 건너뛰지 않게
static VERSIONS: LazyLock<Mutex<Vec<KnownVersion>>> = LazyLock::new(Mutex::default);

type FileStamp = (u64, Option<std::time::SystemTime>);
type KnownVersion = (PathBuf, FileStamp, (u32, u32, u32));

fn file_stamp(program: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(program).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

/// 이미 알아낸 버전 (실행 파일이 그대로일 때만)
fn known_cli_version(program: &Path) -> Option<(u32, u32, u32)> {
    let stamp = file_stamp(program);
    VERSIONS.lock().ok().and_then(|cache| {
        cache.iter().find(|(path, at, _)| path == program && Some(*at) == stamp).map(|(_, _, version)| *version)
    })
}

fn cli_version(program: &Path) -> Option<(u32, u32, u32)> {
    let known = known_cli_version(program);
    if known.is_some() {
        return known;
    }
    let version = run_cli(program, &["--version"], Duration::from_secs(5)).and_then(|(out, _)| version_of(&out))?;
    if let (Some(stamp), Ok(mut cache)) = (file_stamp(program), VERSIONS.lock()) {
        cache.retain(|(path, ..)| path != program);
        cache.push((program.to_path_buf(), stamp, version));
    }
    Some(version)
}

/// (표준 출력, 오류 출력)
fn run_cli(program: &Path, args: &[&str], timeout: Duration) -> Option<(String, String)> {
    let mut cmd = crate::login::quiet_command(program);
    cmd.args(args).env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    let child = cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped()).spawn().ok()?;
    crate::login::capture_child_output(child, timeout).ok()
}

/// 사용량 명령의 결과. 로그인 안 됨은 JSON 없이 오류 출력에 글로만 옴
/// ("Error: Please sign in to view account usage. …")
fn cli_result(out: &str, err: &str) -> Result<Vec<AgyGroup>, CliError> {
    match cli_report(out) {
        Err(CliError::Failed) if json_in(out).is_none() && asks_sign_in(err) => Err(CliError::LoggedOut),
        other => other,
    }
}

/// 로그인하라는 답인지. 인터넷이 끊기면 agy가 로그인돼 있어도 "timed out waiting for authentication"이라고 하므로
/// 연결 실패의 글은 로그아웃으로 보지 않음. Windows는 오류 설명이 시스템 언어로 나올 수 있어 앞에 붙는 소켓 함수 이름으로도 구분
fn asks_sign_in(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    let offline = [
        "timed out", "timeout", "deadline exceeded", "dial tcp", "read tcp", "write tcp", "no such host", "connection refused", "connection reset",
        "unreachable", "no route to host", "forcibly closed", "actively refused", "connectex", "wsarecv", "wsasend", "getaddrinfow",
    ];
    !offline.iter().any(|w| text.contains(w)) && ["sign in", "log in", "login", "not logged in", "authenticat"].iter().any(|w| text.contains(w))
}

/// 버전에 맞는 사용량 명령: 전용 `usage` 명령이 있으면 그것 (출력 모양은 `-p /usage`와 같음)
fn usage_args(version: (u32, u32, u32)) -> &'static [&'static str] {
    if version >= USAGE_COMMAND_CLI {
        &["usage", "--output-format", "json"]
    } else {
        &["-p", "/usage", "--output-format", "json", "--print-timeout", "60s"]
    }
}

/// 공식 agy CLI로 사용량. CLI가 없으면 Ok(None)
fn cli_usage(now: f64) -> Result<Option<AgySnapshot>, CliError> {
    let programs = crate::login::installed_programs(PROVIDER);
    let mut last = None;
    for program in programs {
        if NOT_DIRECT.lock().is_ok_and(|set| set.contains(&program)) {
            last = Some(CliError::NotDirect);
            continue;
        }
        // 버전을 모르거나 낮으면 실행하지 않음: `/usage`가 모델 요청으로 가면 한도를 씀
        let Some(version) = cli_version(&program).filter(|v| *v >= MIN_CLI) else {
            last = Some(CliError::NotDirect);
            continue;
        };
        let Some((out, err)) = run_cli(&program, usage_args(version), CLI_TIMEOUT) else {
            last = Some(CliError::Failed);
            continue;
        };
        match cli_result(&out, &err) {
            Ok(groups) => return Ok(Some(AgySnapshot { ts: now, groups, email: None, plan: None, source: Some(Route::Cli) })),
            Err(CliError::NotDirect) => {
                if let Ok(mut set) = NOT_DIRECT.lock() {
                    set.insert(program);
                }
                last = Some(CliError::NotDirect);
            }
            Err(error) => last = Some(error),
        }
    }
    last.map_or(Ok(None), Err)
}

// ------------------------------------------------------------------ 조회

pub const PROVIDER: &str = "antigravity";

/// 공식 내려받기 페이지 (정해진 주소만 엶)
pub const DOWNLOAD_URL: &str = "https://antigravity.google/download";
/// agy CLI 공식 설치 안내
pub const CLI_GUIDE_URL: &str = "https://antigravity.google/docs/getting-started?tab=cli";

/// 계정 폴더 (데이터 폴더). 계정마다 다른 폴더를 쓸 수 없음: 로그인은 이 사용자에게 하나
fn account_dir(acc: &Account) -> PathBuf {
    if acc.dir.trim().is_empty() { data_dir().unwrap_or_default() } else { acc.path() }
}

/// 앱 → CLI 순서로 사용량. 둘 다 안 되면 이유를 담은 오류.
/// 카드는 이 PC에 로그인된 계정을 따라감 (로그인이 하나라 카드도 하나)
pub(crate) fn read_usage(acc: &Account) -> Result<AgySnapshot, UsageError> {
    usage_retry::run(&acc.usage_key(), || {
        let now = crate::time::now();
        let app = app_usage(&account_dir(acc), now);
        remember_seen(&APP_SEEN, Some(app_seen(&app)));
        let app = match app {
            Ok(Some(snapshot)) => {
                // 앱이 답하면 CLI는 쓰지 않음 (예전 CLI 답은 지금 상태가 아님)
                remember_seen(&CLI_SEEN, None);
                return Ok(snapshot);
            }
            other => other,
        };
        if app == Err(AppError::LoggedOut) {
            remember_login(LastLogin::SignedOut);
        }
        let app_text = match &app {
            Ok(_) if old_app() => crate::tr!("Antigravity 앱 업데이트 필요", "Update the Antigravity app"),
            Ok(_) => crate::tr!("Antigravity 앱 꺼짐", "Antigravity app is not running"),
            Err(AppError::LoggedOut) => crate::tr!("Antigravity 로그인 필요", "Sign in to Antigravity"),
            Err(_) => crate::tr!("Antigravity 앱 응답 없음", "No response from the Antigravity app"),
        };
        // CLI 출력에는 계정 정보가 없음: 앱에서 마지막으로 본 로그인 계정 (요금제는 그 계정 것일 때만)
        let previous = load(&acc.usage_key());
        let cli = cli_usage(now);
        remember_cli_login(&cli);
        remember_seen(&CLI_SEEN, Some(cli_seen(&cli)));
        let cli = cli.map(|found| found.map(|mut snapshot| {
            snapshot.email = last_signed_in();
            let same = previous.filter(|p| match (&p.email, &snapshot.email) {
                (Some(old), Some(new)) => same_email(old, new),
                _ => false,
            });
            if let Some(same) = same {
                snapshot.groups = keep_missing_groups(snapshot.groups, &same, now);
                snapshot.plan = same.plan;
            }
            snapshot
        }));
        match cli {
            Ok(Some(snapshot)) => Ok(snapshot),
            Ok(None) => Err(UsageError::Failed(crate::tr!(
                format!("{app_text} · agy CLI 없음"),
                format!("{app_text} · agy CLI not found")
            ))),
            Err(error) => {
                let cli_text = match error {
                    CliError::NotDirect => crate::tr!("agy CLI 업데이트 필요", "Update the agy CLI"),
                    CliError::LoggedOut => crate::tr!("agy CLI 로그인 필요", "Sign in to the agy CLI"),
                    CliError::Failed => crate::tr!("agy CLI 사용량 조회 실패", "agy CLI usage check failed"),
                };
                Err(UsageError::Failed(format!("{app_text} · {cli_text}")))
            }
        }
    })
}

/// 지금 앱(또는 실행 중인 agy)에 로그인된 계정
pub(crate) enum Current {
    /// 앱이 꺼져 있음
    Off,
    LoggedOut,
    /// 앱이 응답하지 않음
    NoAnswer,
    /// (이메일, 요금제)
    User(String, Option<String>),
}

pub(crate) fn current(dir: &Path) -> Current {
    let hubs = live_hubs(&dir.join("daemon"));
    let mut answer = Current::Off;
    for hub in &hubs {
        match rpc(hub, "GetUserStatus") {
            Ok(v) => match user_info(&v) {
                (Some(email), plan) => {
                    remember_signed_in(&email, crate::time::now());
                    remember_login(LastLogin::App);
                    remember_seen(&APP_SEEN, Some(RouteStatus::SignedIn));
                    return Current::User(email, plan);
                }
                (None, _) => {
                    remember_login(LastLogin::SignedOut);
                    remember_seen(&APP_SEEN, Some(RouteStatus::SignedOut));
                    return Current::LoggedOut;
                }
            },
            Err(AppError::LoggedOut) => {
                remember_login(LastLogin::SignedOut);
                remember_seen(&APP_SEEN, Some(RouteStatus::SignedOut));
                return Current::LoggedOut;
            }
            Err(_) => answer = Current::NoAnswer,
        }
    }
    remember_seen(&APP_SEEN, Some(if matches!(answer, Current::NoAnswer) { RouteStatus::NoAnswer } else { RouteStatus::AppOff }));
    answer
}

/// 로그인 상태: 실행 중인 앱에 물어봄. 앱에 물을 수 없으면 앱·CLI의 마지막 답, 그것도 없으면 모름 (이유를 error에)
pub(crate) fn login_status(acc: &Account) -> crate::login::LoginStatus {
    status_from(current(&account_dir(acc)), last_login(), old_app)
}

fn status_from(current: Current, last: Option<LastLogin>, old_app: impl FnOnce() -> bool) -> crate::login::LoginStatus {
    let mut status = crate::login::LoginStatus { checked_at: crate::time::now(), ..Default::default() };
    match current {
        Current::User(email, plan) => {
            status.logged_in = Some(true);
            status.email = Some(email);
            status.plan = plan;
        }
        Current::LoggedOut => status.logged_in = Some(false),
        // 로그인은 앱이나 CLI로만 바뀜: 앱이 꺼져 있으면 마지막 답이 그대로 (CLI로 다시 로그인하면 다음 확인에서 바뀜)
        Current::Off | Current::NoAnswer if last == Some(LastLogin::SignedOut) => status.logged_in = Some(false),
        // agy CLI가 사용량을 읽었으면 앱이 꺼져 있어도 로그인됨 (계정 이름은 CLI가 알려 주지 않음)
        Current::Off | Current::NoAnswer if last == Some(LastLogin::Cli) => status.logged_in = Some(true),
        Current::NoAnswer => status.error = Some(crate::tr!("Antigravity 앱 응답 없음", "No response from the Antigravity app").into()),
        Current::Off if old_app() => {
            status.error = Some(crate::tr!("Antigravity 앱 업데이트 필요", "Update the Antigravity app").into());
        }
        Current::Off => status.error = Some(crate::tr!("Antigravity 앱 꺼짐", "Antigravity app is not running").into()),
    }
    status
}

/// 앱 데이터 폴더가 있는지 (계정 추가 전 확인)
pub fn installed() -> bool {
    data_dir().is_some_and(|d| d.is_dir()) || !crate::login::installed_programs(PROVIDER).is_empty()
}

pub(crate) fn saved_path(account_id: &str) -> PathBuf {
    let safe: String = account_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    crate::config::config_dir().join(format!("antigravity-usage-{safe}.json"))
}

pub fn save(account_id: &str, s: &AgySnapshot) -> std::io::Result<()> {
    crate::config::write_json(&saved_path(account_id), s)
}

pub fn load(account_id: &str) -> Option<AgySnapshot> {
    serde_json::from_slice(&read_bounded(&saved_path(account_id)).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn app_summary() -> Value {
        json!({"response": {
            "groups": [
                {"displayName": "Claude and GPT Models", "buckets": [
                    {"bucketId": "claude-gpt-weekly", "window": "weekly", "remainingFraction": 0.25, "resetTime": "2026-12-10T07:10:30Z"},
                    {"bucketId": "claude-gpt-5h", "window": "5h", "remainingFraction": 0, "resetTime": "2026-12-03T12:10:30Z"}
                ]},
                {"displayName": "Gemini Models", "description": "Models within this group: Gemini 4 Hydrogen", "buckets": [
                    {"bucketId": "gemini-weekly", "displayName": "Weekly Limit Remaining", "window": "weekly", "remainingFraction": 1, "resetTime": "2026-12-10T07:10:30Z"},
                    {"bucketId": "gemini-5h", "displayName": "Five Hour Limit Remaining", "window": "5h", "remainingFraction": 0.6, "resetTime": "2026-12-03T12:10:30Z"}
                ]},
                {"displayName": "Gemini 4 Argon", "buckets": [
                    {"bucketId": "argon-weekly", "window": "weekly", "disabled": true}
                ]}
            ]
        }})
    }

    #[test]
    fn app_summary_reads_groups_with_gemini_first_and_skips_disabled() {
        let groups = summary_groups(&app_summary());
        assert_eq!(groups.len(), 2);
        assert_eq!((groups[0].key.as_str(), groups[0].name.as_str()), ("gemini", "Gemini"));
        assert_eq!(groups[0].windows.iter().map(|w| w.minutes).collect::<Vec<_>>(), [300, 10080]);
        assert_eq!(groups[0].label(&groups[0].windows[0]), "5시간");
        assert_eq!(groups[0].label(&groups[0].windows[1]), "주간");
        assert_eq!((groups[1].key.as_str(), groups[1].name.as_str()), ("claude-gpt", "Claude·GPT"));
        assert_eq!(groups[1].label(&groups[1].windows[1]), "Claude·GPT 주간");
        // 0은 다 쓴 것 (oneof라 값이 있으면 0도 옴)
        assert_eq!(groups[1].windows[0].remaining, Some(0.0));
        let reset = crate::time::parse_iso("2026-12-03T12:10:30Z").unwrap();
        assert_eq!(groups[0].windows[0].used_at(reset - 1.0).map(|u| (u * 100.0).round()), Some(40.0));
        assert_eq!(groups[0].windows[0].used_at(reset + 1.0), None, "리셋 뒤에는 다음 확인까지 모름");
    }

    #[test]
    fn missing_fraction_is_unknown_not_zero() {
        let groups = summary_groups(&json!({"response": {"groups": [{"displayName": "Gemini Models", "buckets": [
            {"bucketId": "gemini-5h", "window": "5h", "resetTime": "2026-12-03T12:10:30Z"},
            {"bucketId": "gemini-weekly", "window": "weekly", "remaining": {"case": "remainingFraction", "value": 0.5}}
        ]}]}}));
        assert_eq!(groups[0].windows[0].remaining, None);
        assert_eq!(groups[0].windows[0].used_at(0.0), None);
        assert_eq!(groups[0].windows[1].remaining, Some(0.5));
    }

    #[test]
    fn window_comes_from_the_bucket_id_when_the_field_is_missing() {
        let groups = parse_groups(&json!([{"name": "Gemini Models", "buckets": [{"id": "gemini-weekly", "remaining_fraction": 0.9}]}]));
        assert_eq!(groups[0].windows[0].minutes, 10080);
        assert_eq!(window_minutes("24h"), Some(1440));
        assert_eq!(window_minutes("monthly"), None);
    }

    #[test]
    fn non_ascii_windows_and_oversized_names_are_skipped_without_a_crash() {
        for window in ["주간", "5時", "5h\u{200b}", "é"] {
            assert_eq!(window_minutes(window), None, "{window}");
        }
        let groups = parse_groups(&json!([
            {"displayName": "x", "buckets": [{"bucketId": "gemini-5h", "window": "주간"}, {"bucketId": "gemini-é"}]},
            {"displayName": "y".repeat(100_000), "buckets": [{"bucketId": "long-5h"}]},
            {"displayName": "z\u{1b}[2J", "buckets": [{"bucketId": "esc-weekly"}]},
            {"displayName": "w", "buckets": [{"bucketId": format!("{}-5h", "k".repeat(1000))}]},
        ]));
        assert_eq!(groups.iter().map(|g| (g.key.as_str(), g.name.as_str())).collect::<Vec<_>>(), [("gemini", "x"), ("long", "long"), ("esc", "esc")]);
    }

    #[test]
    fn cli_report_needs_a_direct_usage_command() {
        let report = json!({
            "conversation_id": "", "status": "SUCCESS", "response": "Synthetic quota report",
            "num_turns": 0, "usage": {"input_tokens": 0, "output_tokens": 0, "total_tokens": 0},
            "command": {"name": "usage", "data": {"groups": [{"name": "Gemini Models", "buckets": [
                {"id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 0.86, "reset_time": "2026-09-17T18:40:27Z"},
                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.5, "reset_time": "2026-09-14T03:00:00Z"}
            ]}]}}
        });
        let groups = cli_report(&format!("update check skipped\n{report}\n")).unwrap();
        assert_eq!(groups[0].windows.len(), 2);
        assert_eq!(groups[0].windows[1].remaining, Some(0.86));
        // 모델로 넘어간 보고서는 받지 않음 (한도를 쓴 것)
        let mut prompted = report.clone();
        prompted["num_turns"] = json!(1);
        assert_eq!(cli_report(&prompted.to_string()), Err(CliError::NotDirect));
        let mut spent = report.clone();
        spent["usage"]["input_tokens"] = json!(12);
        assert_eq!(cli_report(&spent.to_string()), Err(CliError::NotDirect));
        let login = json!({"status": "ERROR", "response": "Please sign in to continue", "num_turns": 0});
        assert_eq!(cli_report(&login.to_string()), Err(CliError::LoggedOut));
        assert_eq!(cli_report("not json"), Err(CliError::Failed));
        // 로그인 안 된 agy 1.5.23: JSON 없이 오류 출력에 글만
        let signed_out = "Error: Please sign in to view account usage. Launch the CLI without arguments to sign in.\n";
        assert_eq!(cli_result("", signed_out), Err(CliError::LoggedOut));
        assert_eq!(cli_result("", "Error: network is unreachable\n"), Err(CliError::Failed));
        // 로그인돼 있어도 인터넷이 끊기면 나오는 글 (agy 1.5.23)
        assert_eq!(cli_result("", "Error: timed out waiting for authentication\n"), Err(CliError::Failed));
        // Windows의 연결 실패 (영어, 한국어 설명)
        for offline in [
            "Error: failed to authenticate: An existing connection was forcibly closed by the remote host.\n",
            "Error: failed to authenticate: wsarecv: 현재 연결은 원격 호스트에 의해 강제로 끊겼습니다.\n",
            "Error: login check failed: connectex: 대상 컴퓨터에서 연결을 거부했으므로 연결하지 못했습니다.\n",
        ] {
            assert_eq!(cli_result("", offline), Err(CliError::Failed), "{offline}");
        }
        assert_eq!(cli_result("", "Error: authentication required. Run 'agy' to log in, then retry.\n"), Err(CliError::LoggedOut));
        assert_eq!(cli_result(&report.to_string(), signed_out).map(|g| g.len()), Ok(1));
    }

    #[test]
    fn missing_groups_stay_without_values_for_a_while() {
        let w = |minutes, remaining: Option<f64>, resets_at| AgyWindow { minutes, remaining, resets_at: Some(resets_at) };
        let group = |key: &str, name: &str, remaining| AgyGroup {
            key: key.into(), name: name.into(), windows: vec![w(300, remaining, 1000.0), w(10080, remaining, 9000.0)], missing_since: None,
        };
        let snapshot = |ts, groups| AgySnapshot { ts, groups, email: None, plan: None, source: None };
        let previous = snapshot(100.0, vec![group("claude-gpt", "Claude·GPT", Some(0.4)), group("gemini", "Gemini", Some(0.9))]);
        let cli = vec![group("gemini", "Gemini", Some(0.7)), group("new", "New", Some(1.0))];
        let kept = keep_missing_groups(cli.clone(), &previous, 160.0);
        assert_eq!(kept.iter().map(|g| g.key.as_str()).collect::<Vec<_>>(), ["claude-gpt", "gemini", "new"]);
        // 빠진 묶음: 예전 값 대신 "–", 리셋 시각은 유지, 마지막으로 받은 시각 표시
        assert_eq!(kept[0].windows, [w(300, None, 1000.0), w(10080, None, 9000.0)]);
        assert_eq!((kept[0].name.as_str(), kept[0].missing_since), ("Claude·GPT", Some(100.0)));
        // 받은 묶음은 받은 값
        assert_eq!((kept[1].windows[0].remaining, kept[1].missing_since), (Some(0.7), None));
        // 계속 빠져 있으면 처음 빠진 시각을 유지하고, KEEP_MISSING이 지나면 없앰
        let later = snapshot(160.0, kept);
        let again = keep_missing_groups(cli.clone(), &later, 100.0 + KEEP_MISSING);
        assert_eq!(again[0].missing_since, Some(100.0));
        let gone = keep_missing_groups(cli, &snapshot(5000.0, again), 101.0 + KEEP_MISSING);
        assert_eq!(gone.iter().map(|g| g.key.as_str()).collect::<Vec<_>>(), ["gemini", "new"]);
        // 버킷 ID가 달라도 이름이 같으면 같은 묶음 (받은 값을 씀)
        let renamed = keep_missing_groups(vec![group("3p", "Claude·GPT", Some(1.0))], &snapshot(100.0, vec![group("claude-gpt", "Claude·GPT", Some(0.4))]), 160.0);
        assert_eq!(renamed.len(), 1);
        assert_eq!((renamed[0].windows[0].remaining, renamed[0].missing_since), (Some(1.0), None));
        assert!(keep_missing_groups(Vec::new(), &snapshot(0.0, Vec::new()), 1.0).is_empty());
    }

    #[test]
    fn user_info_reads_email_and_tier_name() {
        let v = json!({"userStatus": {"email": "a@b.dev", "userTier": {"id": "g1-pro-tier", "name": "Google AI Pro"},
            "planStatus": {"planInfo": {"planName": "Pro"}}}});
        assert_eq!(user_info(&v), (Some("a@b.dev".into()), Some("Google AI Pro".into())));
        let v = json!({"userStatus": {"email": "", "planStatus": {"planInfo": {"planName": "Pro"}}}});
        assert_eq!(user_info(&v), (None, Some("Pro".into())));
    }

    #[test]
    fn versions_compare_by_number() {
        assert_eq!(version_of("agy 1.2.2 (build 7)"), Some((1, 2, 2)));
        assert_eq!(version_of("1.10.0"), Some((1, 10, 0)));
        assert!(version_of("1.1.10").unwrap() < MIN_CLI);
        assert_eq!(version_of("no version"), None);
        // 전용 usage 명령은 1.5.23부터. 그 전 버전에 "usage"를 넘기면 모델 요청이 될 수 있음
        assert_eq!(usage_args((1, 5, 23))[0], "usage");
        assert_eq!(usage_args((1, 6, 0))[0], "usage");
        assert_eq!(usage_args((1, 5, 22))[..2], ["-p", "/usage"]);
    }

    #[test]
    fn signed_out_answer_shows_sign_in_needed_while_the_app_is_off() {
        let snapshot = AgySnapshot { ts: 0.0, groups: Vec::new(), email: None, plan: None, source: None };
        assert_eq!(cli_login(&Ok(Some(snapshot))), Some(LastLogin::Cli));
        assert_eq!(cli_login(&Err(CliError::LoggedOut)), Some(LastLogin::SignedOut));
        // CLI 없음·실패는 로그인 여부를 알려 주지 않음
        assert_eq!(cli_login(&Ok(None)), None);
        assert_eq!(cli_login(&Err(CliError::Failed)), None);
        assert_eq!(cli_login(&Err(CliError::NotDirect)), None);

        // 앱이 꺼져 있어도 마지막 답이 로그아웃이면 "로그인 필요"
        let out = Some(LastLogin::SignedOut);
        let off = status_from(Current::Off, out, || false);
        assert_eq!((off.logged_in, off.error), (Some(false), None));
        assert_eq!(status_from(Current::NoAnswer, out, || false).logged_in, Some(false));
        // 앱이 꺼져 있어도 agy CLI가 사용량을 읽었으면 로그인됨 (꺼짐 안내 없음)
        for current in [Current::Off, Current::NoAnswer] {
            let by_cli = status_from(current, Some(LastLogin::Cli), || false);
            assert_eq!((by_cli.logged_in, by_cli.error), (Some(true), None));
        }
        // 마지막 답이 없거나 앱의 로그인 답뿐이면 꺼짐 안내 (앱에서 로그아웃하면 앱이 꺼지므로 로그인 여부는 모름)
        for last in [None, Some(LastLogin::App)] {
            let unknown = status_from(Current::Off, last, || false);
            assert_eq!(unknown.logged_in, None);
            assert!(unknown.error.is_some_and(|e| e.contains("Antigravity")));
        }
        assert!(status_from(Current::Off, None, || true).error.is_some_and(|e| e.contains("업데이트") || e.contains("Update")));
        // 실행 중인 앱의 답이 마지막 답보다 우선
        let user = status_from(Current::User("me@example.com".into(), None), out, || false);
        assert_eq!((user.logged_in, user.email.as_deref()), (Some(true), Some("me@example.com")));
        assert_eq!(status_from(Current::LoggedOut, Some(LastLogin::Cli), || false).logged_in, Some(false));
    }

    #[test]
    fn apps_before_2_0_are_told_apart_from_apps_that_are_off() {
        let old = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(old.path().join("app/extensions/antigravity/bin")).unwrap();
        assert_eq!(app_build(old.path()), Some(AppBuild::Old));

        let current = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(current.path().join("bin")).unwrap();
        let server = if cfg!(windows) { "language_server.exe" } else { "language_server" };
        std::fs::write(current.path().join("bin").join(server), "").unwrap();
        assert_eq!(app_build(current.path()), Some(AppBuild::Current));

        let empty = tempfile::tempdir().unwrap();
        assert_eq!(app_build(empty.path()), None);

        assert!(only_old_app(&[AppBuild::Old]));
        // 새 앱이 따로 있으면 꺼진 것으로 봄
        assert!(!only_old_app(&[AppBuild::Old, AppBuild::Current]));
        assert!(!only_old_app(&[]));
    }

    #[test]
    fn hubs_skip_files_of_stopped_processes() {
        let dir = tempfile::tempdir().unwrap();
        let me = std::process::id();
        std::fs::write(dir.path().join("hub_1.json"), json!({"pid": me, "httpPort": 4100, "csrfToken": "t"}).to_string()).unwrap();
        // 끝난 프로세스 번호 (아주 큰 수)
        std::fs::write(dir.path().join("hub_2.json"), json!({"pid": 4_000_000_000u32, "httpPort": 4200, "csrfToken": "t"}).to_string()).unwrap();
        std::fs::write(dir.path().join("hub_3.json"), "{not json").unwrap();
        std::fs::write(dir.path().join("other.json"), json!({"pid": me, "httpPort": 4300, "csrfToken": "t"}).to_string()).unwrap();
        let hubs = live_hubs(dir.path());
        assert_eq!(hubs.iter().map(|h| h.port).collect::<Vec<_>>(), [4100]);
    }

    #[test]
    fn app_usage_reads_a_local_server_with_the_csrf_header() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("daemon")).unwrap();
        std::fs::write(dir.path().join("daemon").join("hub_9.json"),
            json!({"pid": std::process::id(), "httpPort": port, "csrfToken": "secret-key"}).to_string()).unwrap();
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut asked = 0;
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.to_ascii_lowercase().starts_with("content-length:") {
                        length = line[15..].trim().parse().unwrap();
                    }
                    if line == "\r\n" { break; }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let csrf = head.to_ascii_lowercase().contains("x-codeium-csrf-token: secret-key");
                // 두 번째 확인 전에 앱에서 다른 계정으로 바꾼 상황
                let reply = if head.contains("RetrieveUserQuotaSummary") { app_summary() } else {
                    asked += 1;
                    let email = if asked == 1 { "me@example.com" } else { "other@example.com" };
                    json!({"userStatus": {"email": email, "userTier": {"name": "Google AI Pro"}}})
                };
                let (status, text) = if csrf { ("200 OK", reply.to_string()) } else {
                    ("401 Unauthorized", json!({"code": "unauthenticated", "message": "missing CSRF token"}).to_string())
                };
                write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).unwrap();
                seen.push(head.lines().next().unwrap_or("").to_string());
            }
            seen
        });
        let snap = app_usage(dir.path(), 100.0).unwrap().unwrap();
        assert_eq!(snap.groups.len(), 2);
        assert_eq!(snap.email.as_deref(), Some("me@example.com"));
        assert_eq!(snap.plan.as_deref(), Some("Google AI Pro"));
        // 확인마다 로그인 계정부터: 계정이 바뀌면 값과 이메일이 함께 새 계정 것
        let switched = app_usage(dir.path(), 160.0).unwrap().unwrap();
        assert_eq!(switched.email.as_deref(), Some("other@example.com"));
        let seen = server.join().unwrap();
        assert!(seen[0].contains("/exa.language_server_pb.LanguageServerService/GetUserStatus"));
        assert!(seen[1].contains("RetrieveUserQuotaSummary"));
        assert!(seen[2].contains("GetUserStatus") && seen[3].contains("RetrieveUserQuotaSummary"));
        // CLI 결과에 붙일 계정은 앱에서 마지막으로 본 계정
        assert_eq!(last_signed_in().as_deref(), Some("other@example.com"));
        // 앱이 꺼져 있으면 Ok(None)
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(app_usage(empty.path(), 0.0), Ok(None));
    }
}
