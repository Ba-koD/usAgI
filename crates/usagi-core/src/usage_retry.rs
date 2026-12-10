//! Backoff for scheduled and manual usage checks, shared by both providers.

use crate::{config, time, usage_http};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// Retry-After가 없거나 0일 때 첫 대기. 기다리는 동안 같은 서버에 아무것도 묻지 않으면 대부분 이 안에 풀림
const DEFAULT_DELAY: Duration = Duration::from_secs(5 * 60);
const MAX_DELAY: Duration = Duration::from_secs(60 * 60);
const RETRY_FILE: &str = "usage-retries.json";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum UsageMode {
    WithCli,
    ApiOnly,
}

#[derive(Debug, PartialEq)]
pub(crate) enum UsageError {
    Failed(String),
    RateLimited(f64),
    /// 사용량 API는 요청 제한(429)으로 기다리는 중이고 다른 경로로도 새 값을 받지 못함.
    /// 계정 전체를 막지 않아 다음 확인에서 다른 경로를 다시 시도
    Limited(String),
    Deferred,
    Busy,
    NoApiSession,
    ProfileChanged,
    IdentityChanged,
}

impl UsageError {
    pub fn rate_limited(delay: Option<Duration>) -> Self {
        Self::RateLimited(retry_at(delay))
    }

    pub fn attempted(&self) -> bool {
        !matches!(self, Self::Deferred | Self::Busy | Self::NoApiSession)
    }

    pub fn auth_recheck(&self) -> bool {
        matches!(self, Self::Failed(message) if crate::fallback::auth_error(message))
    }
}

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Failed(message) | Self::Limited(message) => message,
            Self::RateLimited(_) | Self::Deferred => crate::tr!(
                "사용량 조회 제한",
                "Usage checks are rate limited"
            ),
            Self::Busy => crate::tr!("사용량 확인 중", "Usage check in progress"),
            Self::NoApiSession => crate::tr!("사용량 API 로그인 없음", "No usage API session"),
            Self::ProfileChanged => crate::tr!("Claude 대체 프로필 인증 변경 · 다시 확인 중", "Claude backup profile sign-in changed · Rechecking"),
            Self::IdentityChanged => crate::tr!("프로필 계정 변경 · 다시 연결 필요", "Profile account changed · Reconnect required"),
        })
    }
}

#[derive(Default)]
struct RetryState {
    deadlines: HashMap<String, f64>,
    in_flight: HashSet<String>,
    /// 연달아 받은 요청 제한 횟수 (성공하면 지움)
    streaks: HashMap<String, u32>,
}

impl RetryState {
    fn load(dir: &Path, now: f64) -> Self {
        let mut deadlines: HashMap<String, f64> = usage_http::read_bounded(&dir.join(RETRY_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        deadlines.retain(|_, at| at.is_finite() && *at > now);
        let max_at = now + MAX_DELAY.as_secs_f64();
        let mut adjusted = false;
        for at in deadlines.values_mut().filter(|at| **at > max_at) {
            *at = max_at;
            adjusted = true;
        }
        let state = Self {
            deadlines,
            in_flight: HashSet::new(),
            streaks: HashMap::new(),
        };
        if adjusted {
            state.persist(dir);
        }
        state
    }

    fn persist(&self, dir: &Path) {
        use std::io::Write as _;
        let _ = (|| {
            std::fs::create_dir_all(dir)?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(tmp.as_file_mut(), &self.deadlines)?;
            tmp.flush()?;
            tmp.persist(dir.join(RETRY_FILE))?;
            Ok::<(), std::io::Error>(())
        })();
    }
}

static STATE: LazyLock<Mutex<RetryState>> =
    LazyLock::new(|| Mutex::new(RetryState::load(&config::config_dir(), time::now())));

/// 요청 제한이 이어지면 기다리는 시간을 늘림: 첫 번째는 서버가 준 시간(없으면 5분), 그다음 10분 → 20분 → 40분 → 60분.
/// 대기 시간 안내 없이(Retry-After 없음·0) 같은 간격으로 계속 물으면 풀리지 않는다는 보고가 있음
fn escalated(at: f64, streak: u32, now: f64) -> f64 {
    let max_at = now + MAX_DELAY.as_secs_f64();
    if streak <= 1 {
        return at.min(max_at);
    }
    let wait = DEFAULT_DELAY.as_secs_f64() * 2f64.powi(streak.saturating_sub(1).min(4) as i32);
    at.max(now + wait).min(max_at)
}

/// 사용량 API만 기다리는 키. 요청 제한(429)이면 이 키로 API만 기다리고 계정은 다른 경로로 계속 확인
pub(crate) fn api_key(usage_key: &str) -> String {
    format!("{usage_key}:api")
}

/// 사용량 API가 지금 요청 제한으로 기다리는 중인지
pub(crate) fn api_waiting(usage_key: &str) -> bool {
    waiting(&api_key(usage_key))
}

/// 공식 CLI만 기다리는 키. CLI도 요청 제한으로 새 값을 받지 못하면 이 키로 CLI 실행을 쉼
/// (CLI가 같은 로그인으로 같은 사용량 서버에 다시 묻지 않게)
pub(crate) fn cli_key(usage_key: &str) -> String {
    format!("{usage_key}:cli")
}

/// 공식 CLI가 지금 요청 제한으로 기다리는 중인지
pub(crate) fn cli_waiting(usage_key: &str) -> bool {
    waiting(&cli_key(usage_key))
}

fn waiting(key: &str) -> bool {
    deadline(key).is_some_and(|at| at > time::now())
}

fn retry_at(delay: Option<Duration>) -> f64 {
    let delay = delay
        .filter(|delay| !delay.is_zero())
        .unwrap_or(DEFAULT_DELAY)
        .min(MAX_DELAY);
    time::now() + delay.as_secs_f64()
}

/// Keep an elapsed deadline until the account actually resumes its checks.
pub(crate) fn deadline(account_id: &str) -> Option<f64> {
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .deadlines
        .get(account_id)
        .copied()
}

pub(crate) fn is_running(account_id: &str) -> bool {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).in_flight.contains(account_id)
}

/// 한 키의 요청 제한 대기와 연달아 받은 횟수를 지움.
/// 같은 로그인으로 같은 서버에 묻는 다른 경로가 값을 받았을 때 (서버가 다시 답하므로 지난 대기는 근거가 없음)
pub(crate) fn clear(key: &str) {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.streaks.remove(key);
    if state.deadlines.remove(key).is_some() {
        state.persist(&config::config_dir());
    }
}

pub(crate) fn forget(account_id: &str) {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut changed = false;
    for key in [account_id.to_owned(), format!("{account_id}:refills"), api_key(account_id), cli_key(account_id)] {
        state.in_flight.remove(&key);
        state.streaks.remove(&key);
        changed |= state.deadlines.remove(&key).is_some();
    }
    if changed {
        state.persist(&config::config_dir());
    }
}

pub(crate) fn run<T>(
    account_id: &str,
    attempt: impl FnOnce() -> Result<T, UsageError>,
) -> Result<T, UsageError> {
    {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if state
            .deadlines
            .get(account_id)
            .is_some_and(|at| *at > time::now())
        {
            return Err(UsageError::Deferred);
        }
        if !state.in_flight.insert(account_id.to_owned()) {
            return Err(UsageError::Busy);
        }
    }
    // 조회 기록 줄에 계정 번호를 붙임 (이 함수가 끝날 때까지)
    let _scope = crate::event_log::AccountScope::enter(account_id);
    let started = std::time::Instant::now();
    let mut result = attempt();
    let ms = started.elapsed().as_millis();
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if !state.in_flight.remove(account_id) {
        return result;
    }
    let now = time::now();
    if result.is_ok() {
        state.streaks.remove(account_id);
    }
    let mut streak_now = 0;
    let changed = match &mut result {
        Err(UsageError::RateLimited(at)) => {
            let streak = state.streaks.entry(account_id.to_owned()).or_insert(0);
            *streak = streak.saturating_add(1);
            streak_now = *streak;
            *at = escalated(*at, *streak, now);
            state.deadlines.insert(account_id.to_owned(), *at);
            true
        }
        _ if state.deadlines.get(account_id).is_some_and(|at| *at <= now) => {
            state.deadlines.remove(account_id);
            true
        }
        _ => false,
    };
    if changed {
        state.persist(&config::config_dir());
    }
    drop(state);
    if let Some(outcome) = outcome(&result, streak_now, now) {
        let route = account_id.split_once(':').map_or("all", |(_, route)| route);
        crate::event_log::record(format_args!("check {route} {outcome} {ms}ms"));
    }
    result
}

/// 조회 기록에 남길 결과 (오류 문구는 남기지 않음). 묻지 않은 경우(대기·진행 중)는 None
fn outcome<T>(result: &Result<T, UsageError>, streak: u32, now: f64) -> Option<String> {
    Some(match result {
        Ok(_) => "ok".into(),
        Err(UsageError::RateLimited(at)) => format!("rate-limited wait={:.0}s streak={streak}", (at - now).max(0.0)),
        Err(UsageError::Limited(_)) => "limited".into(),
        Err(error @ UsageError::Failed(_)) if error.auth_recheck() => "failed-auth".into(),
        Err(UsageError::Failed(_)) => "failed".into(),
        Err(UsageError::NoApiSession) => "no-api-session".into(),
        Err(UsageError::ProfileChanged) => "profile-changed".into(),
        Err(UsageError::IdentityChanged) => "identity-changed".into(),
        Err(UsageError::Deferred | UsageError::Busy) => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_deadlines_and_ignores_elapsed_entries_on_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = RetryState::default();
        state.deadlines.insert("claude-1".into(), 200.0);
        state.in_flight.insert("claude-1".into());
        state.persist(dir.path());
        state.deadlines.insert("codex-1".into(), 300.0);
        state.persist(dir.path());

        let restarted = RetryState::load(dir.path(), 220.0);
        assert_eq!(
            restarted.deadlines,
            HashMap::from([("codex-1".into(), 300.0)])
        );
        assert!(restarted.in_flight.is_empty());
    }

    #[test]
    fn caps_new_and_stored_retry_after_to_one_hour() {
        let now = time::now();
        let at = retry_at(Some(Duration::from_secs(86_400)));
        assert!((3600.0..3602.0).contains(&(at - now)));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(RETRY_FILE), r#"{"codex-1":86400,"claude-1":1300}"#).unwrap();
        let state = RetryState::load(dir.path(), 1000.0);
        assert_eq!(state.deadlines.get("codex-1"), Some(&4600.0));
        assert_eq!(state.deadlines.get("claude-1"), Some(&1300.0));
        assert_eq!(RetryState::load(dir.path(), 1001.0).deadlines, state.deadlines);
    }

    #[test]
    fn repeated_rate_limits_wait_longer_up_to_an_hour() {
        let now = 1000.0;
        // 첫 번째는 서버가 준 시간 그대로
        assert_eq!(escalated(now + 120.0, 1, now), now + 120.0);
        assert_eq!(escalated(now + 300.0, 2, now), now + 600.0);
        assert_eq!(escalated(now + 300.0, 3, now), now + 1200.0);
        assert_eq!(escalated(now + 300.0, 4, now), now + 2400.0);
        assert_eq!(escalated(now + 300.0, 5, now), now + 3600.0);
        assert_eq!(escalated(now + 300.0, 40, now), now + 3600.0);
        // 서버가 더 길게 기다리라고 하면 그대로 (1시간까지)
        assert_eq!(escalated(now + 3000.0, 2, now), now + 3000.0);
    }

    #[test]
    fn rate_limit_streak_resets_after_a_success() {
        let id = "retry-streak-test";
        let first = run::<()>(id, || Err(UsageError::rate_limited(None)));
        let Err(UsageError::RateLimited(first)) = first else { panic!("{first:?}") };
        STATE.lock().unwrap().deadlines.insert(id.into(), time::now() - 1.0);
        let second = run::<()>(id, || Err(UsageError::rate_limited(None)));
        let Err(UsageError::RateLimited(second)) = second else { panic!("{second:?}") };
        assert!(second - first > 250.0, "두 번째는 10분 대기");
        STATE.lock().unwrap().deadlines.insert(id.into(), time::now() - 1.0);
        assert_eq!(run(id, || Ok(1)), Ok(1));
        let third = run::<()>(id, || Err(UsageError::rate_limited(None)));
        let Err(UsageError::RateLimited(third)) = third else { panic!("{third:?}") };
        assert!(third - time::now() < 310.0, "성공한 뒤에는 다시 5분부터");
        forget(id);
        assert_eq!(deadline(id), None);
    }

    #[test]
    fn clearing_a_key_drops_its_wait_and_streak() {
        let key = "retry-clear-test";
        let first = run::<()>(key, || Err(UsageError::rate_limited(None)));
        assert!(matches!(first, Err(UsageError::RateLimited(_))));
        assert!(waiting(key));
        clear(key);
        assert!(!waiting(key));
        assert_eq!(deadline(key), None);
        let again = run::<()>(key, || Err(UsageError::rate_limited(None)));
        let Err(UsageError::RateLimited(again)) = again else { panic!("{again:?}") };
        assert!(again - time::now() < 310.0, "횟수도 지워져 다시 5분부터 (10분이 아님)");
        clear("retry-clear-unknown");
        forget(key);
    }

    #[test]
    fn api_wait_is_separate_from_the_account() {
        let key = "api-wait-test";
        let api = api_key(key);
        assert!(run::<()>(&api, || Err(UsageError::rate_limited(None))).is_err());
        assert!(api_waiting(key));
        assert_eq!(deadline(key), None, "계정 확인은 막지 않음");
        assert_eq!(run(key, || Ok(5)), Ok(5));
        forget(key);
        assert!(!api_waiting(key));
    }

    #[test]
    fn one_account_waits_without_blocking_another() {
        let id = "retry-state-test";
        let scheduled = time::now() + 120.0;
        assert_eq!(
            run::<()>(id, || Err(UsageError::RateLimited(scheduled))),
            Err(UsageError::RateLimited(scheduled))
        );
        assert_eq!(
            run::<()>(id, || panic!("deferred request must not run")),
            Err(UsageError::Deferred)
        );
        assert_eq!(run("unaffected-account", || Ok(17)), Ok(17));

        {
            let mut state = STATE.lock().unwrap();
            state.deadlines.insert(id.into(), time::now() - 1.0);
        }
        assert_eq!(run(id, || Ok(42)), Ok(42));
        assert_eq!(deadline(id), None);
    }
}
