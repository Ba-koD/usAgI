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
//! 사용량 API가 요청 제한(429)이면 API만 기다리고 다른 경로로 이어서 확인합니다:
//! Claude Code가 저장해 둔 최근 값(요청 없음) → 공식 CLI `/usage`. 둘 다 받은 시각이 확인된 값만 씁니다.

use crate::accounts::Account;
use crate::bridge::{BridgeFile, BridgeWindow, ModelWindow};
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
    usage_retry::run(&key, || {
        // 사용량 API. 요청 제한(429)이면 API만 기다리고 (기다리는 동안은 묻지 않음) 아래 경로로 이어서 확인
        let limited = match usage_retry::run(&usage_retry::api_key(&key), || crate::claude_oauth::read(acc, fingerprint)) {
            Ok(Some(usage)) => return Ok(usage),
            Ok(None) => false,
            Err(UsageError::RateLimited(_) | UsageError::Deferred) => true,
            Err(error) => return Err(error),
        };
        if limited {
            let shown = crate::bridge::read(&key).map_or(0.0, |file| file.updated_at);
            if let Some(file) = saved(acc, shown, crate::time::now()) {
                return Ok(file);
            }
        }
        if mode == UsageMode::ApiOnly {
            return Err(UsageError::NoApiSession);
        }
        let rejected = crate::claude_oauth::file_session_rejected(&acc.path());
        let result = if supported(&key) {
            run(acc)
        } else {
            Err(UsageError::Failed(crate::tr!(
                "설치된 Claude Code 버전은 사용량 조회 미지원. Claude Code 업데이트 필요",
                "This Claude Code version does not support usage checks. Update Claude Code."
            ).into()))
        };
        result.map_err(|error| match error {
            UsageError::Failed(error) if limited => UsageError::Limited(crate::tr!(
                format!("사용량 API 요청 제한 · CLI 확인 실패: {error}"),
                format!("Usage API rate limited · CLI check failed: {error}")
            )),
            UsageError::Failed(error) if rejected => UsageError::Failed(crate::tr!(
                format!("Claude 인증 거부 (401/403) · {error}"),
                format!("Claude authentication was rejected (401/403) · {error}")
            )),
            other => other,
        })
    })
}

/// Claude Code가 저장해 둔 최근 사용량 (요청 없음). 지금 보이는 값(`shown`)보다 새롭고 10분 안의 값만
fn saved(acc: &Account, shown: f64, now: f64) -> Option<BridgeFile> {
    let (at, value) = crate::login::claude_saved_usage(&acc.path())?;
    if at <= shown || at > now + 60.0 || now - at > SAVED_MAX_AGE_SECS {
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
fn run(acc: &Account) -> Result<BridgeFile, UsageError> {
    let started = crate::time::now();
    let mut file = run_text(acc)?;
    // Claude Code는 사용량 서버가 요청 제한(429)이면 최대 1시간 전에 받아 둔 값을 그대로 보여 줌 (글자로는 구분 안 됨).
    // 받은 시각이 .claude.json에 남으므로 이번 실행에서 받은 값인지 확인 (1분 안에 받은 값은 Claude Code도 다시 묻지 않음)
    match cli_value_time(crate::login::claude_saved_usage(&acc.path()).map(|(at, _)| at), started) {
        CliValue::At(at) => file.updated_at = at.min(file.updated_at),
        CliValue::Stale => {
            return Err(UsageError::Limited(crate::tr!(
                "Claude Code도 요청 제한으로 새 값 없음",
                "Claude Code got no new values either (rate limited)"
            ).into()))
        }
        CliValue::Unknown => {}
    }
    Ok(file)
}

#[derive(Debug, PartialEq)]
enum CliValue {
    /// 이번 실행에서 받은 값 (받은 시각)
    At(f64),
    /// 예전에 받아 둔 값을 다시 보여 준 것
    Stale,
    /// 받은 값을 저장하지 않는 이전 버전 (오래된 값을 대신 보여 주지도 않음)
    Unknown,
}

/// CLI `/usage` 값이 언제 받은 것인지: `.claude.json`에 남은 받은 시각과 실행 시작 시각으로 판단
fn cli_value_time(saved_at: Option<f64>, started: f64) -> CliValue {
    match saved_at {
        Some(at) if at >= started - 65.0 => CliValue::At(at),
        Some(_) => CliValue::Stale,
        None => CliValue::Unknown,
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
            show: true, chain: None, revision: 0, statusline_original: None, identity: None,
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
    }

    #[test]
    fn cli_values_must_be_fetched_by_this_run() {
        let started = 1000.0;
        assert_eq!(cli_value_time(Some(1002.0), started), CliValue::At(1002.0));
        assert_eq!(cli_value_time(Some(950.0), started), CliValue::At(950.0), "1분 안에 받은 값은 Claude Code도 다시 묻지 않음");
        assert_eq!(cli_value_time(Some(started - 3000.0), started), CliValue::Stale, "요청 제한이라 예전 값을 보여 준 것");
        assert_eq!(cli_value_time(None, started), CliValue::Unknown);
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
