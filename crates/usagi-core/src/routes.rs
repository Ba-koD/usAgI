//! 사용량 조회 경로: 설정 창 카드의 상태 점에 마우스를 올리면 보이는 말풍선.
//!
//! 지금 보이는 값을 받은 경로(저장된 사용량에 함께 적어 둠)와, 공급자별로 쓸 수 있는 경로의 상태.
//! 확인한 것만 보임: 설치 여부·로그인 파일·상태 표시줄 연결은 파일만 보고 (토큰은 읽지 않음),
//! Antigravity 앱·agy CLI 상태는 마지막 조회에서 받은 답. 모르는 것은 "확인 전".

use crate::accounts::Account;
use serde::{Deserialize, Serialize};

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
    Ready,
    /// 로그인 파일은 있지만 지금은 쓸 수 없음 (CLI를 쓰면 갱신됨)
    Expired,
    NoLoginFile,
    Rejected,
    /// 요청 제한(429)으로 기다리는 중
    Limited,
    /// 사용량 API가 요청 제한일 때만 씀
    Standby,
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
            Self::Ready => crate::tr!("사용 가능", "Available").into(),
            Self::Expired => crate::tr!("로그인 파일 만료", "Sign-in file expired").into(),
            Self::NoLoginFile => crate::tr!("로그인 파일 없음", "No sign-in file").into(),
            Self::Rejected => crate::tr!("인증 거부", "Authentication rejected").into(),
            Self::Limited => crate::tr!("조회 제한", "Rate limited").into(),
            Self::Standby => crate::tr!("API 제한 때 사용", "Used when the API is limited").into(),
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
            Self::Linked | Self::Received(_) | Self::Ready | Self::Installed | Self::SignedIn => Tone::Good,
            Self::NotLinked | Self::NoRecords | Self::Expired | Self::NoLoginFile | Self::NotInstalled | Self::AppOff
            | Self::Standby | Self::Unchecked => Tone::Off,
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

/// 사용량 API 상태: 요청 제한으로 기다리는 중이면 그것이 먼저
fn api_status(acc: &Account, status: RouteStatus) -> RouteStatus {
    if crate::usage_retry::api_waiting(&acc.usage_key()) { RouteStatus::Limited } else { status }
}

/// 공급자별 경로와 상태 (조회 순서대로).
/// `used`: 지금 값을 받은 경로와 시각, `records_at`: 사용량 기록으로 마지막에 값을 받은 시각
pub(crate) fn check(acc: &Account, used: Option<(Route, f64)>, records_at: Option<f64>) -> Vec<RouteRow> {
    let dir = acc.path();
    match acc.provider.as_str() {
        "claude" => {
            let linked = matches!(crate::accounts::link_state(acc), crate::accounts::Link::Linked);
            let records = match (linked, records_at) {
                (false, _) => RouteStatus::NotLinked,
                (true, Some(at)) => RouteStatus::Received(at),
                (true, None) => RouteStatus::Linked,
            };
            let api = if crate::claude_oauth::file_session_rejected(&dir) {
                RouteStatus::Rejected
            } else if crate::claude_oauth::available(&dir) {
                RouteStatus::Ready
            } else if dir.join(".credentials.json").is_file() {
                RouteStatus::Expired
            } else {
                RouteStatus::NoLoginFile
            };
            let cli = match installed("claude") {
                RouteStatus::Installed if !crate::usage_cmd::supported(&acc.usage_key()) => RouteStatus::NeedsUpdate,
                status => status,
            };
            let saved = match used {
                Some((Route::Saved, at)) => RouteStatus::Received(at),
                _ => RouteStatus::Standby,
            };
            vec![
                row(Route::Records, records_name(), crate::tr!("Claude Code를 쓸 때 받은 사용량", "Values Claude Code passes while in use"), records),
                api_row(api_status(acc, api)),
                row(Route::Saved, crate::tr!("Claude Code 저장 값", "Saved by Claude Code"), crate::tr!("Claude Code가 최근에 받아 둔 사용량", "Usage Claude Code received recently"), saved),
                row(Route::Cli, "Claude CLI", crate::tr!("/usage 명령으로 조회", "Checked with the /usage command"), cli),
            ]
        }
        "codex" => {
            let records = records_at.map_or(RouteStatus::NoRecords, RouteStatus::Received);
            let api = match crate::codex::file_login_status(&dir).and_then(|status| status.logged_in) {
                Some(true) => RouteStatus::Ready,
                Some(false) => RouteStatus::Rejected,
                None => RouteStatus::NoLoginFile,
            };
            vec![
                row(Route::Records, records_name(), crate::tr!("Codex 실행 기록의 사용량", "Values from Codex session logs"), records),
                api_row(api_status(acc, api)),
                row(Route::Cli, "Codex CLI", crate::tr!("app-server 명령으로 조회", "Checked with the app-server command"), installed("codex")),
            ]
        }
        crate::antigravity::PROVIDER => crate::antigravity::route_rows(),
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
    fn only_known_problems_are_marked_bad() {
        assert_eq!(RouteStatus::Unchecked.tone(), Tone::Off);
        assert_eq!(RouteStatus::NotInstalled.tone(), Tone::Off);
        assert_eq!(RouteStatus::SignedOut.tone(), Tone::Bad);
        assert_eq!(RouteStatus::Received(0.0).tone(), Tone::Good);
    }
}
