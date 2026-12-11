//! Claude Code의 `/usage` 명령으로 정확한 사용량 받기.
//!
//! `claude -p "/usage"`는 Claude Code 안에서 처리되는 로컬 명령이라 모델 요청이 없습니다
//! (토큰 0, 5시간 창도 새로 열지 않음). 화면에 보이는 것과 같은 값이 나옵니다:
//!
//! ```text
//! Current session: 30% used · resets Nov 22, 8am (Asia/Seoul)
//! Current week (all models): 61% used · resets Nov 22, 10am (Asia/Seoul)
//! Current week (Fable): 0% used · resets Nov 22, 10am (Asia/Seoul)
//! ```
//!
//! 파일 기반 로그인은 HTTPS로 먼저 확인합니다. CLI가 `/usage`에 모델을 호출한 것으로
//! 확인되면 그 계정에는 같은 명령을 다시 보내지 않습니다.
//!
//! 사용량 API가 요청 제한(429)이면 API만 기다리고, 기다리는 동안은 요청 없는 경로만 확인합니다:
//! Claude Code가 저장해 둔 최근 값 (받은 시각이 확인된 값만). 공식 CLI `/usage`는 같은 로그인으로
//! 같은 사용량 서버에 묻기 때문에 이때 실행하지 않습니다 (실행하면 서버가 쉬지 못해 대기가 끝나자마자 다시 제한됨).
//! CLI는 사용량 API를 쓸 수 없을 때(로그인 파일 없음·만료·인증 거부) 씁니다.
//! CLI도 요청 제한으로 새 값을 받지 못하면 CLI도 기다립니다 (기다리는 동안은 실행하지 않음).
//! 사용량 API가 다시 값을 받으면 CLI의 대기와 연달아 받은 횟수도 지웁니다.

use crate::accounts::Account;
use crate::bridge::{BridgeFile, BridgeWindow, ModelWindow};
use crate::login::SavedUsage;
use crate::logs::parse_reset;
use crate::probe::run_cli;
use crate::usage_retry::{self, UsageError, UsageMode};
use std::collections::HashSet;
use std::sync::Mutex;

/// 혹시 모델로 넘어가더라도 가장 싼 모델·도구 없음으로
pub const USAGE_ARGS: &[&str] = &[
    "-p",
    "/usage",
    "--model",
    "haiku",
    "--tools",
    "",
    "--strict-mcp-config",
    "--setting-sources",
    "local",
    "--no-session-persistence",
    "--output-format",
    "json",
];

/// `/usage`를 지원하지 않는 것으로 확인된 계정 (이번 실행 동안)
static UNSUPPORTED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

pub fn supported(account_id: &str) -> bool {
    UNSUPPORTED.lock().ok().is_none_or(|g| g.as_ref().is_none_or(|s| !s.contains(account_id)))
}

pub(crate) fn available(acc: &Account) -> bool {
    supported(&acc.usage_key()) || crate::claude_oauth::available(&acc.path())
}

/// Claude Code가 저장해 둔 값은 이 시간 안의 것만 씀
const SAVED_MAX_AGE_SECS: f64 = 10.0 * 60.0;

pub(crate) fn read_usage_for_session(acc: &Account, fingerprint: Option<u64>, mode: UsageMode) -> Result<BridgeFile, UsageError> {
    let key = acc.usage_key();
    read_routes(
        &key,
        mode,
        || crate::claude_oauth::read(acc, fingerprint),
        || saved(acc, crate::bridge::read(&key).map_or(0.0, |file| file.updated_at), crate::time::now()),
        || cli(acc, &key),
    )
}

/// 경로 순서: 사용량 API → (API나 CLI가 요청 제한으로 기다리는 중이면) Claude Code 저장 값 → 공식 CLI `/usage`.
/// `saved`는 요청 없이 파일만 읽음. `cli`는 API를 쓸 수 없을 때만 (API가 요청 제한으로 기다리는 동안은 실행하지 않음)
fn read_routes(
    key: &str,
    mode: UsageMode,
    api: impl FnOnce() -> Result<Option<BridgeFile>, UsageError>,
    saved: impl FnOnce() -> Option<BridgeFile>,
    cli: impl FnOnce() -> Result<BridgeFile, UsageError>,
) -> Result<BridgeFile, UsageError> {
    usage_retry::run(key, || {
        let api_key = usage_retry::api_key(key);
        // 사용량 API. 요청 제한(429)이면 API만 기다림 (기다리는 동안은 묻지 않음)
        let api_limited = match usage_retry::run(&api_key, api) {
            Ok(Some(usage)) => {
                // 사용량 서버가 이 로그인에 다시 답함: CLI의 지난 요청 제한 대기와 횟수는 근거가 없어 지움
                usage_retry::clear(&usage_retry::cli_key(key));
                return Ok(usage);
            }
            Ok(None) => false,
            Err(UsageError::RateLimited(_) | UsageError::Deferred) => true,
            Err(error) => return Err(error),
        };
        if api_limited || usage_retry::cli_waiting(key) {
            if let Some(file) = saved() {
                crate::event_log::record(format_args!("saved age={:.0}s", (crate::time::now() - file.updated_at).max(0.0)));
                return Ok(file);
            }
        }
        // CLI `/usage`도 같은 로그인으로 같은 사용량 서버에 물음. API가 기다리는 동안 실행하면 서버가 쉬지 못해
        // 대기가 끝나자마자 다시 제한됨. 계정은 막지 않아 다음 확인에서 저장 값을 다시 확인
        if api_limited {
            return Err(api_waiting(usage_retry::deadline(&api_key), crate::time::now()));
        }
        if mode == UsageMode::ApiOnly {
            return Err(UsageError::NoApiSession);
        }
        cli()
    })
}

/// 사용량 API가 요청 제한으로 기다리는 중이고 Claude Code 저장 값에도 새 값이 없음
fn api_waiting(until: Option<f64>, now: f64) -> UsageError {
    UsageError::Limited(match until.filter(|at| *at > now) {
        Some(at) => {
            let clock = crate::texts::fmt_clock(at, now);
            crate::tr!(format!("사용량 API 요청 제한 · {clock}까지 대기"), format!("Usage API rate limited · Waiting until {clock}"))
        }
        None => crate::tr!("사용량 API 요청 제한으로 대기", "Usage API rate limited · Waiting").into(),
    })
}

/// 공식 CLI `/usage` (사용량 API를 쓸 수 없을 때: 로그인 파일 없음·만료·인증 거부).
/// CLI도 요청 제한으로 새 값을 받지 못하면 CLI만 기다림 (기다리는 동안은 실행하지 않음)
fn cli(acc: &Account, key: &str) -> Result<BridgeFile, UsageError> {
    let rejected = crate::claude_oauth::file_session_rejected(&acc.path());
    let result = if supported(key) {
        usage_retry::run(&usage_retry::cli_key(key), || run(acc))
    } else {
        Err(UsageError::Failed(crate::tr!(
            "설치된 Claude Code 버전은 사용량 조회 미지원. Claude Code 업데이트 필요",
            "This Claude Code version does not support usage checks. Update Claude Code."
        ).into()))
    };
    result.map_err(|error| match error {
        UsageError::RateLimited(_) | UsageError::Deferred => UsageError::Limited(crate::tr!(
            "Claude Code 요청 제한으로 새 값 없음",
            "Claude Code got no new values (rate limited)"
        ).into()),
        UsageError::Failed(error) if rejected => UsageError::Failed(crate::tr!(
            format!("Claude 인증 거부 (401/403) · {error}"),
            format!("Claude authentication was rejected (401/403) · {error}")
        )),
        other => other,
    })
}

/// Claude Code가 저장해 둔 최근 사용량 (요청 없음). 지금 보이는 값(`shown`)보다 새롭고 10분 안의 값만
/// (받은 시각이 지금보다 뒤면 시각을 믿을 수 없어 쓰지 않음)
fn saved(acc: &Account, shown: f64, now: f64) -> Option<BridgeFile> {
    let SavedUsage::Found(at, value) = crate::login::claude_saved_usage(&acc.path()) else {
        return None;
    };
    if at <= shown || at > now || now - at > SAVED_MAX_AGE_SECS {
        return None;
    }
    let mut file = crate::claude_oauth::parse(&value, at)?;
    file.source = Some(crate::routes::Route::Saved);
    Some(file)
}

fn mark_unsupported(account_id: &str) {
    if let Ok(mut g) = UNSUPPORTED.lock() {
        g.get_or_insert_with(HashSet::new).insert(account_id.to_string());
    }
}

/// `/usage` 글자 → 사용량 파일. 알아볼 줄이 하나도 없으면 None.
pub fn parse(text: &str, now: f64) -> Option<BridgeFile> {
    let mut file = BridgeFile { updated_at: now, from_usage: true, source: Some(crate::routes::Route::Cli), ..Default::default() };
    let mut any = false;
    for raw in text.lines() {
        let line = raw.trim();
        // 추가 사용량(크레딧)을 켠 계정만 나오는 줄. 형식이 공개되지 않아 글자 그대로 보관
        let lower = line.to_lowercase();
        if file.extra.is_none() && !line.starts_with("Current ") && (lower.starts_with("extra usage") || lower.starts_with("usage credits") || lower.starts_with("credits")) {
            file.extra = Some(line.chars().take(60).collect());
            continue;
        }
        let Some(rest) = line.strip_prefix("Current ") else { continue };
        let Some(colon) = rest.find(':') else { continue };
        let (head, tail) = (rest[..colon].trim(), &rest[colon + 1..]);
        // f64 파싱은 "NaN"·"inf"·"1e999"도 받아들임
        let Some(pct) = tail.trim_start().split('%').next().and_then(|p| p.trim().parse::<f64>().ok()).filter(|p| p.is_finite()) else { continue };
        // parse_reset가 직접 "reset"을 찾음. 소문자로 바꾼 글자의 위치로 원문을 자르면 글자 중간에서 패닉
        let resets_at = parse_reset(tail, now);
        let w = BridgeWindow { used_percentage: pct, resets_at };
        if head.eq_ignore_ascii_case("session") {
            file.five_hour = Some(w);
        } else if let Some(name) = head.strip_prefix("week (").and_then(|s| s.strip_suffix(')')) {
            if name.eq_ignore_ascii_case("all models") {
                file.seven_day = Some(w);
            } else {
                file.models.push(ModelWindow { name: name.trim().to_string(), window: w });
            }
        } else if head.eq_ignore_ascii_case("week") {
            file.seven_day = Some(w);
        } else {
            continue;
        }
        any = true;
    }
    file.weekly_anchor = file.seven_day.and_then(|w| w.resets_at);
    any.then_some(file)
}

/// 공식 CLI로 `/usage`를 실행해 사용량을 받습니다.
/// 요청 제한으로 새 값을 받지 못했으면 `RateLimited` (CLI만 기다림)
fn run(acc: &Account) -> Result<BridgeFile, UsageError> {
    let started = crate::time::now();
    let text = run_text(acc)?;
    // Claude Code는 사용량 서버가 요청 제한(429)이면 최대 1시간 전에 받아 둔 값을 그대로 보여 줌 (글자로는 구분 안 됨).
    // 받은 값과 받은 시각이 설정 파일에 함께 남으므로 이번 실행에서 받은 값인지 확인하고, 값과 시각을 같은 저장본에서 씀
    // (1분 안에 받은 값은 Claude Code도 다시 묻지 않음)
    match cli_value(crate::login::claude_saved_usage(&acc.path()), started, crate::time::now()) {
        CliValue::At(at, value) => {
            let mut file = crate::claude_oauth::parse(&value, at).ok_or_else(|| {
                UsageError::Failed(crate::tr!("Claude Code 저장 값 형식 확인 실패", "Could not read the values Claude Code saved").into())
            })?;
            file.source = Some(crate::routes::Route::Cli);
            Ok(file)
        }
        CliValue::Stale => Err(UsageError::rate_limited(None)),
        CliValue::Unchecked => Err(UsageError::Failed(crate::tr!(
            "Claude Code가 받은 시각 확인 실패",
            "Could not confirm when Claude Code received the values"
        ).into())),
        CliValue::OldVersion => Ok(text),
    }
}

#[derive(Debug, PartialEq)]
enum CliValue {
    /// 이번 실행에서 받은 값 (받은 시각, 사용량 응답)
    At(f64, serde_json::Value),
    /// 예전에 받아 둔 값을 다시 보여 준 것 (요청 제한)
    Stale,
    /// 설정 파일을 읽지 못했거나 형식이 달라 받은 시각을 알 수 없음
    Unchecked,
    /// 받은 값을 저장하지 않는 이전 버전 (오래된 값을 대신 보여 주지도 않음)
    OldVersion,
}

/// CLI `/usage` 값이 언제 받은 것인지: 설정 파일에 남은 받은 시각과 실행 시작 시각으로 판단
fn cli_value(saved: SavedUsage, started: f64, now: f64) -> CliValue {
    match saved {
        SavedUsage::Found(at, value) if at >= started - 65.0 => CliValue::At(at.min(now), value),
        SavedUsage::Found(..) => CliValue::Stale,
        SavedUsage::Missing => CliValue::OldVersion,
        SavedUsage::Unknown => CliValue::Unchecked,
    }
}

fn run_text(acc: &Account) -> Result<BridgeFile, UsageError> {
    let failed = |error: String| UsageError::Failed(error);
    let out = run_cli(acc, USAGE_ARGS, 60).map_err(failed)?;
    let v: serde_json::Value = serde_json::from_str(out.trim())
        .map_err(|_| failed(crate::tr!("사용량 결과 읽기 실패", "Failed to read the usage result").into()))?;
    // 모델이 불렸다면 로컬 명령이 아님 → 다시 쓰지 않음 (토큰 낭비 방지)
    let model_used = v.get("modelUsage").and_then(|m| m.as_object()).is_some_and(|m| !m.is_empty())
        || v.get("total_cost_usd").and_then(|c| c.as_f64()).is_some_and(|c| c > 0.0);
    if model_used {
        mark_unsupported(&acc.usage_key());
        return Err(failed(crate::tr!("이 Claude Code 버전은 /usage 바로 실행 불가", "This Claude Code version cannot run /usage directly").into()));
    }
    let text = v.get("result").and_then(|r| r.as_str()).unwrap_or("");
    if v.get("is_error").and_then(|e| e.as_bool()) == Some(true) {
        return Err(failed(text.lines().next().unwrap_or(crate::tr!("사용량 수신 실패", "Failed to receive usage")).to_string()));
    }
    parse(text, crate::time::now()).ok_or_else(|| {
        // 한도 없이 비용 요약만 나오면 이 프로필의 Claude Code가 구독 계정으로 로그인되지 않은 것
        if text.contains("Total cost:") {
            return failed(crate::tr!("Claude CLI 로그인 필요 (한도 없이 비용 요약만 표시)", "Claude CLI is not signed in (cost summary only)").into());
        }
        failed(text.lines().next().filter(|l| !l.is_empty()).unwrap_or(crate::tr!("사용량 정보 없음", "No usage info")).to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::Route;

    fn usage_from(route: Route, at: f64) -> BridgeFile {
        BridgeFile { updated_at: at, from_usage: true, source: Some(route), ..Default::default() }
    }

    fn no_cli() -> Result<BridgeFile, UsageError> {
        panic!("CLI /usage를 실행함")
    }

    #[test]
    fn api_rate_limit_rests_the_server_and_checks_saved_values_only() {
        let key = "usage-cmd-api-wait-test";
        let now = crate::time::now();
        // 429: API만 기다리고 Claude Code 저장 값을 씀. CLI는 같은 사용량 서버에 물으므로 실행하지 않음
        let first = read_routes(key, UsageMode::WithCli, || Err(UsageError::rate_limited(None)), || Some(usage_from(Route::Saved, now - 30.0)), no_cli);
        assert_eq!(first.map(|file| file.source), Ok(Some(Route::Saved)));
        assert!(usage_retry::api_waiting(key));
        // 대기 중: API에도 묻지 않고 저장 값만 확인. 새 값이 없으면 조회 제한
        let waiting = read_routes(key, UsageMode::WithCli, || panic!("대기 중 API 요청"), || None, no_cli);
        let Err(UsageError::Limited(message)) = &waiting else { panic!("{waiting:?}") };
        assert!(message.contains("API"), "{message}");
        // 계정은 막지 않음: 다음 확인에서 저장 값을 다시 확인 (Claude Code가 새 값을 받으면 바로 반영)
        assert_eq!(usage_retry::deadline(key), None);
        let later = read_routes(key, UsageMode::WithCli, || panic!("대기 중 API 요청"), || Some(usage_from(Route::Saved, now - 5.0)), no_cli);
        assert_eq!(later.map(|file| file.updated_at), Ok(now - 5.0));
        // 리셋 직후 확인(API만)도 같음
        let reset = read_routes(key, UsageMode::ApiOnly, || panic!("대기 중 API 요청"), || None, no_cli);
        assert!(matches!(reset, Err(UsageError::Limited(_))), "{reset:?}");
        assert!(!usage_retry::cli_waiting(key), "CLI를 실행하지 않았으므로 CLI 대기도 없음");
        usage_retry::forget(key);
    }

    #[test]
    fn api_misses_without_a_rate_limit_still_use_the_cli() {
        let key = "usage-cmd-cli-fallback-test";
        let now = crate::time::now();
        let no_saved = || -> Option<BridgeFile> { panic!("요청 제한이 아닌데 저장 값 확인") };
        // 로그인 파일 없음·만료·인증 거부(401/403)는 모두 Ok(None): 바로 CLI /usage
        let cli = read_routes(key, UsageMode::WithCli, || Ok(None), no_saved, || Ok(usage_from(Route::Cli, now)));
        assert_eq!(cli.map(|file| file.source), Ok(Some(Route::Cli)));
        // 리셋 직후 확인은 API만
        let reset = read_routes(key, UsageMode::ApiOnly, || Ok(None), no_saved, no_cli);
        assert_eq!(reset.unwrap_err(), UsageError::NoApiSession);
        // 요청 제한이 아닌 API 오류는 그대로
        let failed = read_routes(key, UsageMode::WithCli, || Err(UsageError::Failed("timeout".into())), no_saved, no_cli);
        assert_eq!(failed.unwrap_err(), UsageError::Failed("timeout".into()));
        assert!(!usage_retry::api_waiting(key));
        usage_retry::forget(key);
    }

    #[test]
    fn api_values_clear_the_cli_wait_and_streak() {
        let key = "usage-cmd-cli-clear-test";
        let now = crate::time::now();
        let cli_key = usage_retry::cli_key(key);
        // CLI가 요청 제한으로 새 값을 받지 못함 (API 로그인 파일이 없던 때)
        assert!(usage_retry::run::<()>(&cli_key, || Err(UsageError::rate_limited(None))).is_err());
        assert!(usage_retry::cli_waiting(key));
        // CLI가 기다리는 동안은 저장 값을 먼저 확인
        let saved = read_routes(key, UsageMode::WithCli, || Ok(None), || Some(usage_from(Route::Saved, now - 20.0)), no_cli);
        assert_eq!(saved.map(|file| file.source), Ok(Some(Route::Saved)));
        // 사용량 API가 값을 받으면 CLI의 지난 대기와 횟수를 지움
        let api = read_routes(key, UsageMode::WithCli, || Ok(Some(usage_from(Route::Api, now))), || panic!("API 값을 받았는데 저장 값 확인"), no_cli);
        assert_eq!(api.map(|file| file.source), Ok(Some(Route::Api)));
        assert!(!usage_retry::cli_waiting(key));
        let again = usage_retry::run::<()>(&cli_key, || Err(UsageError::rate_limited(None)));
        let Err(UsageError::RateLimited(again)) = again else { panic!("{again:?}") };
        assert!(again - crate::time::now() < 310.0, "다시 5분부터 (10분이 아님)");
        usage_retry::forget(key);
    }

    #[test]
    fn api_wait_message_names_the_resume_time_when_known() {
        let now = 1_796_301_200.0;
        let text = |error| match error {
            UsageError::Limited(text) => text,
            other => panic!("{other:?}"),
        };
        let timed = text(api_waiting(Some(now + 300.0), now));
        let plain = text(api_waiting(None, now));
        assert!(timed.contains(&crate::texts::fmt_clock(now + 300.0, now)), "{timed}");
        assert_ne!(timed, plain);
        assert_eq!(api_waiting(Some(now - 1.0), now), api_waiting(None, now), "지난 시각은 말하지 않음");
    }

    fn profile_with_saved_usage(fetched_at: f64, account: &str, saved_for: &str) -> (tempfile::TempDir, Account) {
        let dir = tempfile::tempdir().unwrap();
        let reset = "2026-12-03T15:19:59.543205+00:00";
        std::fs::write(dir.path().join(".claude.json"), serde_json::json!({
            "oauthAccount": {"accountUuid": account},
            "cachedUsageUtilization": {
                "fetchedAtMs": fetched_at * 1000.0,
                "accountUuid": saved_for,
                "utilization": {"five_hour": {"utilization": 18, "resets_at": reset}, "seven_day": {"utilization": 42, "resets_at": reset}},
            },
        }).to_string()).unwrap();
        let acc = Account {
            id: "claude-9".into(), provider: "claude".into(), dir: dir.path().to_string_lossy().into_owned(), label: String::new(),
            show: true, chain: None, revision: 0, statusline_original: None, identity: None, key_mode: None, key_hint: None,
        };
        (dir, acc)
    }

    #[test]
    fn saved_usage_is_used_only_when_newer_recent_and_same_account() {
        let now = 1_796_301_200.0;
        let (_dir, acc) = profile_with_saved_usage(now - 120.0, "acct-a", "acct-a");
        let file = saved(&acc, now - 600.0, now).expect("보이는 값보다 새 값");
        assert_eq!(file.updated_at, now - 120.0, "받은 시각 그대로");
        assert_eq!(file.source, Some(crate::routes::Route::Saved));
        assert_eq!(file.five_hour.map(|w| w.used_percentage), Some(18.0));
        assert!(saved(&acc, now - 60.0, now).is_none(), "보이는 값이 더 새로움");
        let (_dir, old) = profile_with_saved_usage(now - 11.0 * 60.0, "acct-a", "acct-a");
        assert!(saved(&old, 0.0, now).is_none(), "10분 지난 값");
        let (_dir, other) = profile_with_saved_usage(now - 30.0, "acct-a", "acct-b");
        assert!(saved(&other, 0.0, now).is_none(), "다른 계정의 값");
        assert_eq!(crate::login::claude_saved_usage(&other.path()), SavedUsage::Unknown);
        let (_dir, ahead) = profile_with_saved_usage(now + 30.0, "acct-a", "acct-a");
        assert!(saved(&ahead, 0.0, now).is_none(), "받은 시각이 지금보다 뒤");
    }

    #[test]
    fn saved_usage_tells_missing_from_unreadable() {
        let (dir, acc) = profile_with_saved_usage(1000.0, "acct-a", "acct-a");
        let file = dir.path().join(".claude.json");
        std::fs::write(&file, r#"{"oauthAccount":{"accountUuid":"acct-a"}}"#).unwrap();
        assert_eq!(crate::login::claude_saved_usage(&acc.path()), SavedUsage::Missing, "값을 저장하지 않는 이전 버전");
        std::fs::write(&file, r#"{"oauthAccount":{"accountUuid":"acct-a"},"cachedUsageUtilization":{"fetchedAtMs":"x"}}"#).unwrap();
        assert_eq!(crate::login::claude_saved_usage(&acc.path()), SavedUsage::Unknown, "형식이 다름");
        std::fs::write(&file, "{").unwrap();
        assert_eq!(crate::login::claude_saved_usage(&acc.path()), SavedUsage::Unknown, "읽지 못함");
        std::fs::remove_file(&file).unwrap();
        assert_eq!(crate::login::claude_saved_usage(&acc.path()), SavedUsage::Unknown, "파일 없음");
        // 예전 이름(.config.json)이 있으면 Claude Code처럼 그 파일을 씀
        std::fs::write(dir.path().join(".config.json"), r#"{"oauthAccount":{"accountUuid":"acct-a"}}"#).unwrap();
        assert_eq!(crate::login::claude_saved_usage(&acc.path()), SavedUsage::Missing);
    }

    #[test]
    fn cli_values_must_be_fetched_by_this_run() {
        let (started, now) = (1000.0, 1010.0);
        let value = || serde_json::json!({"five_hour": {"utilization": 5}});
        assert_eq!(cli_value(SavedUsage::Found(1002.0, value()), started, now), CliValue::At(1002.0, value()));
        assert_eq!(
            cli_value(SavedUsage::Found(950.0, value()), started, now),
            CliValue::At(950.0, value()),
            "1분 안에 받은 값은 Claude Code도 다시 묻지 않음"
        );
        assert_eq!(cli_value(SavedUsage::Found(1100.0, value()), started, now), CliValue::At(now, value()), "지금보다 뒤인 시각은 지금으로");
        assert_eq!(cli_value(SavedUsage::Found(started - 3000.0, value()), started, now), CliValue::Stale, "요청 제한이라 예전 값을 보여 준 것");
        assert_eq!(cli_value(SavedUsage::Missing, started, now), CliValue::OldVersion);
        assert_eq!(cli_value(SavedUsage::Unknown, started, now), CliValue::Unchecked, "확인 못 하면 쓰지 않음");
    }

    #[test]
    fn keeps_extra_usage_line_as_is() {
        let text = "Current session: 30% used · resets Nov 22, 8am (Asia/Seoul)
Extra usage: $3.20 of $50.00 used
";
        let file = parse(text, 1_795_000_000.0).unwrap();
        assert_eq!(file.extra.as_deref(), Some("Extra usage: $3.20 of $50.00 used"));
        assert!(file.from_usage);
        assert!(parse("Current session: 30% used
", 0.0).unwrap().extra.is_none());
    }

    #[test]
    fn parses_usage_text_with_model_windows() {
        let sent = crate::time::to_ts_in(2026, 11, 22, 5, 10, &crate::time::tz_named("Asia/Seoul").unwrap()).unwrap();
        let text = "You are currently using your subscription to power your Claude Code usage\n\n\
            Current session: 30% used · resets Nov 22, 8am (Asia/Seoul)\n\
            Current week (all models): 61% used · resets Nov 22, 10am (Asia/Seoul)\n\
            Current week (Fable): 0% used · resets Nov 22, 10am (Asia/Seoul)\n\n\
            What's contributing to your limits usage?\n  98% of your usage was at >150k context\n";
        let f = parse(text, sent).unwrap();
        let seoul = |h| crate::time::to_ts_in(2026, 11, 22, h, 0, &crate::time::tz_named("Asia/Seoul").unwrap());
        assert_eq!(f.five_hour, Some(BridgeWindow { used_percentage: 30.0, resets_at: seoul(8) }));
        assert_eq!(f.seven_day, Some(BridgeWindow { used_percentage: 61.0, resets_at: seoul(10) }));
        assert_eq!(f.models.len(), 1);
        assert_eq!(f.models[0].name, "Fable");
        assert_eq!(f.models[0].window.used_percentage, 0.0);
        assert_eq!(f.weekly_anchor, seoul(10));
    }

    #[test]
    fn letters_that_shrink_when_lowercased_do_not_break_the_reset_search() {
        // 켈빈 기호(U+212A, 3바이트)는 소문자 k(1바이트)가 됨
        let file = parse("Current session: 30% \u{212A} resets 9pm (Asia/Seoul)", 1_795_000_000.0).unwrap();
        let window = file.five_hour.unwrap();
        assert_eq!(window.used_percentage, 30.0);
        assert!(window.resets_at.is_some_and(|at| at > 1_795_000_000.0));
    }

    #[test]
    fn non_finite_percentages_are_skipped() {
        assert!(parse("Current session: NaN% used\nCurrent week: inf% used\nCurrent week (Fable): 1e999% used", 0.0).is_none());
    }

    #[test]
    fn ignores_unrelated_text() {
        assert!(parse("/usage isn't available in this environment.", 0.0).is_none());
    }
}
