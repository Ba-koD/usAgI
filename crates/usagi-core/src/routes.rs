//! 사용량 조회 경로: 설정 창 카드의 상태 점에 마우스를 올리면 보이는 말풍선.
//!
//! 지금 보이는 값을 받은 경로(저장된 사용량에 함께 적어 둠)와, 공급자별로 쓸 수 있는 경로의 상태.
//! 확인한 것만 보임: 설치 여부·로그인 파일은 파일이 있는지만 보고 (로그인 파일 내용은 읽지 않음),
//! 상태 표시줄 연결은 설정 파일로, 사용량 API·Antigravity 앱·agy CLI 상태는 이번 실행의 마지막 조회에서 받은 답.
//! 모르는 것은 "확인 전".

use crate::accounts::Account;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;

/// 사용량 API의 마지막 답 (이번 실행 동안, 실제 조회에서 기록)
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ApiAnswer {
    /// 값을 받음 (받은 시각)
    Received(f64),
    /// 쓸 수 있는 로그인이 없어 묻지 않음
    NoSession,
    /// 인증 거부 (401/403)
    Rejected,
}

static API_ANSWERS: Mutex<Option<HashMap<String, ApiAnswer>>> = Mutex::new(None);

/// 사용량 API 조회의 답을 기록 (`usage_key`별)
pub(crate) fn note_api(usage_key: &str, answer: ApiAnswer) {
    API_ANSWERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(usage_key.to_owned(), answer);
}

fn api_answer(usage_key: &str) -> Option<ApiAnswer> {
    API_ANSWERS.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(usage_key).copied()
}

/// 사용량 API 상태: 마지막 조회의 답과 로그인 파일이 있는지만으로
fn api_from_answer(answer: Option<ApiAnswer>, has_login_file: bool) -> RouteStatus {
    match answer {
        Some(ApiAnswer::Received(at)) => RouteStatus::Received(at),
        Some(ApiAnswer::Rejected) => RouteStatus::Rejected,
        _ if !has_login_file => RouteStatus::NoLoginFile,
        Some(ApiAnswer::NoSession) => RouteStatus::Expired,
        None => RouteStatus::Unchecked,
    }
}

fn windsurf_status(available: Option<bool>) -> RouteStatus {
    match available {
        Some(false) => RouteStatus::AppOff,
        Some(true) | None => RouteStatus::Unchecked,
    }
}

/// 사용량을 받은 경로 (저장된 사용량 파일에 함께 기록)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    /// 사용량 기록 기반: Claude Code 상태 표시줄·Codex 실행 기록 (서버에 따로 묻지 않음)
    Records,
    /// 로그인 파일로 직접 조회하는 사용량 API
    Api,
    /// Claude Code가 저장해 둔 최근 사용량 (.claude.json). 사용량 API가 요청 제한일 때
    Saved,
    /// 공식 CLI (Claude `/usage`, Codex app-server, agy CLI)
    Cli,
    /// 실행 중인 Antigravity 앱
    App,
}

/// Quota readers report the transport represented by the matching status row.
pub(crate) const fn quota_route(id: crate::engine::ProviderId) -> Option<Route> {
    use crate::engine::ProviderId;
    match id {
        ProviderId::Grok | ProviderId::Kiro => Some(Route::Cli),
        ProviderId::Windsurf | ProviderId::JetBrains => Some(Route::App),
        ProviderId::Copilot | ProviderId::Cursor | ProviderId::Gemini | ProviderId::OpenRouter
        | ProviderId::DeepSeek | ProviderId::Kimi | ProviderId::Zai => Some(Route::Api),
        ProviderId::Claude | ProviderId::Codex | ProviderId::Antigravity => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Good,
    Off,
    Bad,
}

/// 경로 하나의 상태
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RouteStatus {
    /// Claude Code 상태 표시줄에 usAgI가 연결됨 (받은 값은 아직 없음)
    Linked,
    /// 이 경로로 마지막에 값을 받은 시각
    Received(f64),
    NotLinked,
    NoRecords,
    /// 로그인 파일은 있지만 지금은 쓸 수 없음 (CLI를 쓰면 갱신됨)
    Expired,
    NoLoginFile,
    Rejected,
    /// 요청 제한(429)으로 기다리는 중
    Limited,
    /// 사용량 API가 요청 제한일 때만 씀
    Standby,
    /// 사용량 API가 요청 제한으로 기다리는 동안 쓰지 않음 (같은 사용량 서버에 묻는 경로)
    Paused,
    Installed,
    NotInstalled,
    NeedsUpdate,
    SignedIn,
    SignedOut,
    AppOff,
    NoAnswer,
    Failed,
    Unchecked,
}

impl RouteStatus {
    pub fn text(self, now: f64) -> String {
        match self {
            Self::Received(at) => {
                let age = crate::engine::age_text((now - at).max(0.0));
                crate::tr!(format!("{age} 받음"), format!("Received {age}"))
            }
            Self::Linked => crate::tr!("연결됨", "Connected").into(),
            Self::NotLinked => crate::tr!("연결 안 됨", "Not connected").into(),
            Self::NoRecords => crate::tr!("최근 기록 없음", "No recent records").into(),
            Self::Expired => crate::tr!("로그인 파일 만료", "Sign-in file expired").into(),
            Self::NoLoginFile => crate::tr!("로그인 파일 없음", "No sign-in file").into(),
            Self::Rejected => crate::tr!("인증 거부", "Authentication rejected").into(),
            Self::Limited => crate::tr!("조회 제한", "Rate limited").into(),
            Self::Standby => crate::tr!("요청 제한 때 사용", "Used when requests are limited").into(),
            Self::Paused => crate::tr!("API 대기 중 사용 안 함", "Not used while the API waits").into(),
            Self::Installed => crate::tr!("설치됨", "Installed").into(),
            Self::NotInstalled => crate::tr!("설치 안 됨", "Not installed").into(),
            Self::NeedsUpdate => crate::tr!("업데이트 필요", "Update needed").into(),
            Self::SignedIn => crate::tr!("로그인됨", "Signed in").into(),
            Self::SignedOut => crate::tr!("로그인 필요", "Sign-in needed").into(),
            Self::AppOff => crate::tr!("꺼짐", "Not running").into(),
            Self::NoAnswer => crate::tr!("응답 없음", "No response").into(),
            Self::Failed => crate::tr!("조회 실패", "Check failed").into(),
            Self::Unchecked => crate::tr!("확인 전", "Not checked yet").into(),
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            Self::Linked | Self::Received(_) | Self::Installed | Self::SignedIn => Tone::Good,
            Self::NotLinked | Self::NoRecords | Self::Expired | Self::NoLoginFile | Self::NotInstalled | Self::AppOff
            | Self::Standby | Self::Paused | Self::Unchecked => Tone::Off,
            Self::Rejected | Self::Limited | Self::NeedsUpdate | Self::SignedOut | Self::NoAnswer | Self::Failed => Tone::Bad,
        }
    }
}

/// 말풍선의 경로 한 줄 (조회 순서대로)
#[derive(Clone, Debug, PartialEq)]
pub struct RouteRow {
    pub route: Route,
    pub name: String,
    pub detail: String,
    pub status: RouteStatus,
}

/// 계정 하나의 조회 경로
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RouteReport {
    /// 지금 보이는 값을 받은 경로와 그 값의 시각
    pub used: Option<(Route, f64)>,
    pub rows: Vec<RouteRow>,
}

impl RouteReport {
    pub fn name_of(&self, route: Route) -> Option<&str> {
        self.rows.iter().find(|row| row.route == route).map(|row| row.name.as_str())
    }
}

fn row(route: Route, name: impl Into<String>, detail: &str, status: RouteStatus) -> RouteRow {
    RouteRow { route, name: name.into(), detail: detail.into(), status }
}

fn records_name() -> &'static str {
    crate::tr!("사용량 기록 기반", "Usage records")
}

fn api_row(status: RouteStatus) -> RouteRow {
    row(Route::Api, crate::tr!("사용량 API", "Usage API"), crate::tr!("로그인 파일로 직접 조회", "Checked directly with the sign-in file"), status)
}

fn installed(provider: &str) -> RouteStatus {
    if crate::login::cli_installed(provider) { RouteStatus::Installed } else { RouteStatus::NotInstalled }
}

/// 사용량 API 상태: 요청 제한으로 기다리는 중이면 그것이 먼저.
/// 그 밖에는 마지막 조회의 답 (로그인 파일은 있는지만 봄)
fn api_status(acc: &Account, login_file: &str) -> RouteStatus {
    let key = acc.usage_key();
    if crate::usage_retry::api_waiting(&key) {
        return RouteStatus::Limited;
    }
    api_from_answer(api_answer(&key), acc.path().join(login_file).is_file())
}

/// Claude CLI 상태: 설치·버전 → CLI 자신의 요청 제한 → 사용량 API가 기다리는 동안은 쓰지 않음
/// (`/usage`도 같은 사용량 서버에 묻기 때문)
fn claude_cli_status(installed: RouteStatus, supported: bool, cli_waiting: bool, api_waiting: bool) -> RouteStatus {
    match installed {
        RouteStatus::Installed if !supported => RouteStatus::NeedsUpdate,
        RouteStatus::Installed if cli_waiting => RouteStatus::Limited,
        RouteStatus::Installed if api_waiting => RouteStatus::Paused,
        status => status,
    }
}

/// 공급자별 경로와 상태 (조회 순서대로).
/// `used`: 지금 값을 받은 경로와 시각, `records_at`: 사용량 기록으로 마지막에 값을 받은 시각
pub(crate) fn check(acc: &Account, used: Option<(Route, f64)>, records_at: Option<f64>) -> Vec<RouteRow> {
    let quota = crate::engine::ProviderId::of(&acc.provider).and_then(quota_route);
    match acc.provider.as_str() {
        "claude" => {
            let linked = matches!(crate::accounts::link_state(acc), crate::accounts::Link::Linked);
            let records = match (linked, records_at) {
                (false, _) => RouteStatus::NotLinked,
                (true, Some(at)) => RouteStatus::Received(at),
                (true, None) => RouteStatus::Linked,
            };
            let api = if crate::claude_oauth::file_session_rejected(&acc.path()) {
                RouteStatus::Rejected
            } else {
                api_status(acc, ".credentials.json")
            };
            let key = acc.usage_key();
            let cli = claude_cli_status(
                installed("claude"),
                crate::usage_cmd::supported(&key),
                crate::usage_retry::cli_waiting(&key),
                crate::usage_retry::api_waiting(&key),
            );
            let saved = match used {
                Some((Route::Saved, at)) => RouteStatus::Received(at),
                _ => RouteStatus::Standby,
            };
            vec![
                row(Route::Records, records_name(), crate::tr!("Claude Code를 쓸 때 받은 사용량", "Values Claude Code passes while in use"), records),
                api_row(api),
                row(Route::Saved, crate::tr!("Claude Code 저장 값", "Saved by Claude Code"), crate::tr!("Claude Code가 최근에 받아 둔 사용량", "Usage Claude Code received recently"), saved),
                row(Route::Cli, "Claude CLI", crate::tr!("/usage 명령으로 조회", "Checked with the /usage command"), cli),
            ]
        }
        "codex" => {
            let records = records_at.map_or(RouteStatus::NoRecords, RouteStatus::Received);
            vec![
                row(Route::Records, records_name(), crate::tr!("Codex 실행 기록의 사용량", "Values from Codex session logs"), records),
                api_row(api_status(acc, "auth.json")),
                row(Route::Cli, "Codex CLI", crate::tr!("app-server 명령으로 조회", "Checked with the app-server command"), installed("codex")),
            ]
        }
        crate::antigravity::PROVIDER => crate::antigravity::route_rows(),
        "copilot" => vec![
            row(Route::Cli, "GitHub CLI", crate::tr!("gh auth token · gh auth login", "gh auth token · gh auth login"), installed("copilot")),
            row(quota.expect("Copilot quota route"), crate::tr!("Copilot 할당량", "Copilot quota"), crate::tr!("GitHub Copilot 사용자 할당량", "GitHub Copilot user quota"), used.map_or(RouteStatus::Unchecked, |(_, at)| RouteStatus::Received(at))),
        ],
        "cursor" => vec![
            row(Route::App, "Cursor", crate::tr!("로컬 앱 로그인", "Local app login"), match crate::cursor::credential_state() { crate::cursor::CredentialState::Encrypted => RouteStatus::Expired, crate::cursor::CredentialState::Available => RouteStatus::SignedIn, crate::cursor::CredentialState::Missing => RouteStatus::NoLoginFile }),
            row(quota.expect("Cursor quota route"), crate::tr!("Cursor 할당량", "Cursor quota"), crate::tr!("대시보드 연결 RPC", "Dashboard Connect RPC"), used.map_or(RouteStatus::Unchecked, |(_, at)| RouteStatus::Received(at))),
        ],
        "grok" => vec![
            row(quota.expect("Grok quota route"), "Grok Build CLI", crate::tr!("grok agent stdio · grok login", "grok agent stdio · grok login"), used.map_or_else(|| if crate::grok::has_credential() { RouteStatus::SignedIn } else { installed("grok") }, |(_, at)| RouteStatus::Received(at))),
        ],
        "gemini" => vec![
            row(Route::Cli, "Gemini CLI", crate::tr!("로컬 OAuth 로그인", "Local OAuth login"), if crate::gemini_cli::has_credential() { RouteStatus::SignedIn } else { installed("gemini") }),
            row(quota.expect("Gemini quota route"), crate::tr!("Code Assist 할당량", "Code Assist quota"), crate::tr!("retrieveUserQuota 조회", "retrieveUserQuota"), used.map_or(RouteStatus::Unchecked, |(_, at)| RouteStatus::Received(at))),
        ],
        "windsurf" => vec![row(quota.expect("Windsurf quota route"), "Devin / Windsurf", crate::tr!("로컬 언어 서버 사용량", "Local language server usage"), used.map_or_else(|| windsurf_status(crate::windsurf::available()), |(_, at)| RouteStatus::Received(at)))],
        "jetbrains" => vec![row(quota.expect("JetBrains quota route"), "JetBrains AI", crate::tr!("로컬 XML 사용량 캐시", "Local XML quota cache"), used.map_or_else(|| if crate::jetbrains::available() { RouteStatus::Unchecked } else { RouteStatus::NoLoginFile }, |(_, at)| RouteStatus::Received(at)))],
        "kiro" => vec![row(quota.expect("Kiro quota route"), "Kiro CLI", crate::tr!("공식 CLI 사용량 명령", "Official CLI usage command"), used.map_or_else(|| installed("kiro"), |(_, at)| RouteStatus::Received(at)))],
        "openrouter" | "deepseek" | "kimi" | "zai" => vec![row(
            quota.expect("API key quota route"),
            crate::tr!("API", "API"),
            crate::tr!("읽기 전용 사용량 조회", "Read-only usage check"),
            used.map_or(RouteStatus::Unchecked, |(_, at)| RouteStatus::Received(at)),
        )],
        _ => Vec::new(),
    }
}

/// 말풍선 첫 줄: 지금 값을 받은 경로와 시각. 값이 정확하지 않으면 그 이유
pub fn headline(report: &RouteReport, shows_values: bool, reason: Option<&str>, now: f64) -> String {
    if let Some(reason) = reason {
        return crate::tr!(format!("지금 값 없음 · {reason}"), format!("No current values · {reason}"));
    }
    match report.used.filter(|_| shows_values) {
        Some((route, at)) => {
            let name = report.name_of(route).unwrap_or_default();
            let age = crate::engine::age_text((now - at).max(0.0));
            crate::tr!(format!("지금 값: {name} · {age}"), format!("Current values: {name} · {age}"))
        }
        None if shows_values => crate::tr!("조회 경로 확인 전", "Route not checked yet").into(),
        None => crate::tr!("받은 값 없음", "No values yet").into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windsurf_is_unchecked_until_first_probe_and_stays_observed_afterward() {
        assert_eq!(windsurf_status(None), RouteStatus::Unchecked);
        assert_eq!(windsurf_status(Some(true)), RouteStatus::Unchecked);
        assert_eq!(windsurf_status(Some(false)), RouteStatus::AppOff);
    }

    #[test]
    fn saved_route_names_stay_stable() {
        assert_eq!(serde_json::to_string(&Route::Records).unwrap(), "\"records\"");
        assert_eq!(serde_json::from_str::<Route>("\"app\"").unwrap(), Route::App);
    }

    #[test]
    fn headline_names_the_route_only_while_values_are_shown() {
        let report = RouteReport {
            used: Some((Route::Cli, 100.0)),
            rows: vec![row(Route::Cli, "agy CLI 1.5.23", "", RouteStatus::SignedIn)],
        };
        assert!(headline(&report, true, None, 130.0).contains("agy CLI 1.5.23"));
        // 그래프가 "–"이면 경로를 말하지 않음
        assert!(!headline(&report, false, None, 130.0).contains("agy CLI"));
        assert!(headline(&report, true, Some("연결 오류"), 130.0).contains("연결 오류"));
        let unknown = RouteReport { used: None, rows: Vec::new() };
        assert_ne!(headline(&unknown, true, None, 0.0), headline(&unknown, false, None, 0.0));
    }

    #[test]
    fn saved_route_is_named_and_waits_for_api_limits() {
        assert_eq!(serde_json::to_string(&Route::Saved).unwrap(), "\"saved\"");
        assert_eq!(RouteStatus::Standby.tone(), Tone::Off);
        assert_eq!(RouteStatus::Limited.tone(), Tone::Bad);
    }

    #[test]
    fn claude_cli_rests_while_the_api_waits() {
        use RouteStatus::*;
        assert_eq!(claude_cli_status(Installed, true, false, false), Installed);
        assert_eq!(claude_cli_status(Installed, true, false, true), Paused, "API 대기 중에는 CLI도 쓰지 않음");
        assert_eq!(claude_cli_status(Installed, true, true, true), Limited, "CLI 자신의 요청 제한이 먼저");
        assert_eq!(claude_cli_status(Installed, false, false, true), NeedsUpdate);
        assert_eq!(claude_cli_status(NotInstalled, true, false, true), NotInstalled);
        assert_eq!(Paused.tone(), Tone::Off, "고장이 아니라 쉬는 중");
        assert_ne!(Paused.text(0.0), Standby.text(0.0));
    }

    #[test]
    fn api_row_shows_the_last_answer_without_reading_login_files() {
        assert_eq!(api_from_answer(None, true), RouteStatus::Unchecked, "조회 전");
        assert_eq!(api_from_answer(None, false), RouteStatus::NoLoginFile);
        assert_eq!(api_from_answer(Some(ApiAnswer::NoSession), true), RouteStatus::Expired, "파일은 있지만 쓸 수 없음");
        assert_eq!(api_from_answer(Some(ApiAnswer::NoSession), false), RouteStatus::NoLoginFile);
        assert_eq!(api_from_answer(Some(ApiAnswer::Rejected), true), RouteStatus::Rejected);
        assert_eq!(api_from_answer(Some(ApiAnswer::Received(50.0)), true), RouteStatus::Received(50.0));
        let key = "route-answer-test";
        assert_eq!(api_answer(key), None);
        note_api(key, ApiAnswer::Received(10.0));
        note_api(key, ApiAnswer::Rejected);
        assert_eq!(api_answer(key), Some(ApiAnswer::Rejected), "마지막 답");
    }

    #[test]
    fn only_known_problems_are_marked_bad() {
        assert_eq!(RouteStatus::Unchecked.tone(), Tone::Off);
        assert_eq!(RouteStatus::NotInstalled.tone(), Tone::Off);
        assert_eq!(RouteStatus::SignedOut.tone(), Tone::Bad);
        assert_eq!(RouteStatus::Received(0.0).tone(), Tone::Good);
    }
}
