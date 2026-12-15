//! Read-only use of the active Codex profile's file-backed ChatGPT login.
use super::{CodexSnapshot, CodexWindow, Credits, Refills};
use crate::usage_http::{self, read_bounded, RequestError, CLIENT};
use crate::usage_retry::{self, UsageError};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

const BACKEND: &str = "https://chatgpt.com/backend-api";

#[derive(Deserialize)]
struct AuthFile {
    auth_mode: Option<String>,
    #[serde(rename = "OPENAI_API_KEY")]
    api_key: Option<serde::de::IgnoredAny>,
    tokens: Option<AuthTokens>,
}

#[derive(Deserialize)]
struct AuthTokens {
    access_token: String,
    account_id: Option<String>,
    id_token: Option<String>,
}

struct Session {
    access_token: String,
    expires_at: f64,
    account_id: String,
    email: Option<String>,
    subscription_until: Option<f64>,
}

/// 날짜 값: ISO 문자열 또는 초(밀리초면 초로)
fn date_value(v: &Value) -> Option<f64> {
    v.as_f64()
        .map(|t| if t > 1e12 { t / 1000.0 } else { t })
        .or_else(|| crate::time::parse_iso(v.as_str()?))
        .and_then(crate::time::timestamp)
        .filter(|&t| t > 0.0)
}

/// 로그인 정보(id_token)의 `chatgpt_subscription_active_until`. 문서에 없는 값이고, 토큰을 새로 받아도
/// 로그인할 때의 값이 남아 구독이 갱신된 뒤에는 지난 날짜가 됨 → [`ACCOUNTS_CHECK`]를 받기 전에만 씀
fn subscription_until(claims: &Value) -> Option<f64> {
    date_value(&claims["https://api.openai.com/auth"]["chatgpt_subscription_active_until"])
}

/// ChatGPT 웹이 구독 상태를 읽는 주소 (사용량 API와 같은 로그인). 문서에 없는 주소
const ACCOUNTS_CHECK: &str = concat!("https://chatgpt.com/backend-api", "/accounts/check/v4-2023-04-27");
/// 구독 기간 다시 확인 간격 (기간은 한 달에 한 번 바뀜). 실패했거나 받은 기간이 지났으면 [`SUBSCRIPTION_RETRY`]
const SUBSCRIPTION_EVERY: f64 = 6.0 * 3600.0;
const SUBSCRIPTION_RETRY: f64 = 3600.0;

/// ChatGPT 계정(워크스페이스)별 마지막 구독 기간 확인
#[derive(Clone, Copy, Debug, PartialEq)]
struct SubscriptionCheck {
    at: f64,
    /// 마지막 확인에서 답을 받았는지
    ok: bool,
    /// 받은 기간의 끝 (구독이 없으면 None). 실패하면 앞서 받은 값 유지
    until: Option<f64>,
    /// 답을 한 번이라도 받았는지 (받기 전에는 로그인 정보의 값을 씀)
    known: bool,
}

static SUBSCRIPTIONS: LazyLock<Mutex<HashMap<String, SubscriptionCheck>>> = LazyLock::new(Mutex::default);

/// accounts/check 응답의 이 계정 구독 기간 끝: 해지 예정이면 그날, 아니면 다음 갱신일(없으면 만료일).
/// 구독이 없으면 Some(None), 이 계정의 정보가 없으면 None
fn entitlement_until(value: &Value, account_id: &str) -> Option<Option<f64>> {
    let entitlement = value["accounts"].get(account_id)?.get("entitlement").filter(|e| e.is_object())?;
    if entitlement["has_active_subscription"].as_bool() == Some(false) {
        return Some(None);
    }
    Some(["cancels_at", "renews_at", "expires_at"].into_iter().find_map(|key| date_value(&entitlement[key])))
}

/// 구독 기간을 확인할 때면 accounts/check를 한 번 요청 (사용량을 받은 뒤, 같은 로그인으로).
/// 간격 안이면 보내지 않고, 바로 확인을 눌렀어도 직전 확인 1분 안이면 보내지 않음 (요청 제한 보호)
fn refresh_subscription(client: &ureq::Agent, url: &str, key: &str, session: &Session, now: f64) {
    let last = SUBSCRIPTIONS.lock().unwrap_or_else(|e| e.into_inner()).get(&session.account_id).copied();
    let interval = match last {
        Some(check) if check.ok && check.until.is_none_or(|until| until > now) => SUBSCRIPTION_EVERY,
        _ => SUBSCRIPTION_RETRY,
    };
    if !crate::manual_check::due(key, last.map(|check| check.at), interval, crate::manual_check::MIN_GAP_SECS, now) {
        return;
    }
    let found = get_json(client, url, session).ok().and_then(|value| entitlement_until(&value, &session.account_id));
    let check = match found {
        Some(until) => SubscriptionCheck { at: now, ok: true, until, known: true },
        None => SubscriptionCheck {
            at: now,
            ok: false,
            until: last.and_then(|check| check.until),
            known: last.is_some_and(|check| check.known),
        },
    };
    SUBSCRIPTIONS.lock().unwrap_or_else(|e| e.into_inner()).insert(session.account_id.clone(), check);
}

/// accounts/check에서 받은 구독 기간 끝 (받은 적이 없으면 None → 로그인 정보의 값)
pub(super) fn known_subscription(account_id: &str) -> Option<Option<f64>> {
    SUBSCRIPTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(account_id)
        .filter(|check| check.known)
        .map(|check| check.until)
}

fn jwt_claims(token: &str) -> Option<Value> {
    let mut parts = token.split('.');
    let (_, payload, _) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || payload.is_empty() {
        return None;
    }
    let mut encoded = payload.replace('-', "+").replace('_', "/");
    encoded.push_str(&"=".repeat((4 - encoded.len() % 4) % 4));
    serde_json::from_slice(&crate::b64::decode(&encoded)?).ok()
}

fn session_from(auth: AuthFile, now: f64) -> Option<Session> {
    if auth
        .auth_mode
        .as_deref()
        .is_some_and(|mode| mode != "chatgpt")
        || (auth.auth_mode.is_none() && auth.api_key.is_some())
    {
        return None;
    }
    let tokens = auth.tokens?;
    let claims = jwt_claims(&tokens.access_token)?;
    let expires_at = claims["exp"].as_f64()?;
    if expires_at <= now + 60.0 {
        return None;
    }
    let id_claims = tokens.id_token.as_deref().and_then(jwt_claims);
    let auth_claim = "https://api.openai.com/auth";
    for claim in std::iter::once(&claims).chain(id_claims.as_ref()) {
        if claim[auth_claim]["chatgpt_account_is_fedramp"].as_bool() == Some(true) {
            return None;
        }
    }
    let account_id = tokens.account_id.or_else(|| {
        id_claims.as_ref()?[auth_claim]["chatgpt_account_id"]
            .as_str()
            .map(str::to_owned)
    })?;
    if !account_id.is_empty()
        && account_id.len() <= 128
        && account_id
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
    {
        let email = id_claims
            .as_ref()
            .and_then(|claims| claims["email"].as_str())
            .or_else(|| claims["https://api.openai.com/profile"]["email"].as_str())
            .filter(|email| {
                email.len() <= 254 && email.contains('@') && !email.chars().any(char::is_control)
            })
            .map(str::to_owned);
        return Some(Session {
            access_token: tokens.access_token,
            expires_at,
            account_id,
            email,
            subscription_until: id_claims.as_ref().and_then(subscription_until),
        });
    }
    None
}

fn load_session(dir: &Path, now: f64) -> Option<Session> {
    if dir.as_os_str().is_empty() {
        return None;
    }
    match read_bounded(&dir.join("config.toml")) {
        Ok(bytes) => {
            let config: toml::Value = toml::from_str(std::str::from_utf8(&bytes).ok()?).ok()?;
            if config
                .get("cli_auth_credentials_store")
                .is_some_and(|store| store.as_str() != Some("file"))
                || config.get("chatgpt_base_url").is_some_and(|base| {
                    !matches!(
                        base.as_str().map(|base| base.trim_end_matches('/')),
                        Some(BACKEND | "https://chat.openai.com/backend-api")
                    )
                })
                || config.get("profile").is_some()
            {
                return None;
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    let auth = read_bounded(&dir.join("auth.json")).ok()?;
    session_from(serde_json::from_slice(&auth).ok()?, now)
}

pub(super) fn profile_identity(dir: &Path) -> Option<(String, String)> {
    let session = load_session(dir, f64::NEG_INFINITY)?;
    Some((session.account_id, session.email?))
}

#[derive(Default)]
struct RejectedSessions {
    tokens: HashMap<PathBuf, RejectedSession>,
    hasher: RandomState,
}

struct RejectedSession {
    fingerprint: u64,
    expires_at: f64,
    retry_cli_at: f64,
}

impl RejectedSessions {
    fn contains(&mut self, dir: &Path, session: &Session, now: f64) -> bool {
        self.tokens.retain(|_, rejected| rejected.expires_at > now);
        let same = self.tokens.get(dir).is_some_and(|rejected| rejected.fingerprint == self.hasher.hash_one(&session.access_token));
        if !same {
            self.tokens.remove(dir);
        }
        same
    }

    fn reject(&mut self, dir: PathBuf, session: &Session) {
        self.tokens.insert(dir, RejectedSession {
            fingerprint: self.hasher.hash_one(&session.access_token),
            expires_at: session.expires_at,
            retry_cli_at: 0.0,
        });
    }
}

static REJECTED: LazyLock<Mutex<RejectedSessions>> = LazyLock::new(Mutex::default);

pub(super) fn recover_with_cli<T>(dir: &Path, recover: impl FnOnce() -> Result<T, String>) -> Result<T, UsageError> {
    let now = crate::time::now();
    let rejected = load_session(dir, now).and_then(|session| {
        let mut state = REJECTED.lock().unwrap_or_else(|e| e.into_inner());
        state.contains(dir, &session, now).then(|| {
            let rejected = &state.tokens[dir];
            (rejected.fingerprint, rejected.retry_cli_at)
        })
    });
    let auth = crate::tr!("Codex 인증 거부 (401/403)", "Codex authentication rejected (401/403)");
    if rejected.is_some_and(|(_, at)| at > now) {
        return Err(UsageError::Failed(auth.into()));
    }
    recover().map_err(|error| {
        if let Some((fingerprint, _)) = rejected {
            if let Some(session) = REJECTED.lock().unwrap_or_else(|e| e.into_inner()).tokens.get_mut(dir)
                .filter(|session| session.fingerprint == fingerprint)
            {
                session.retry_cli_at = crate::time::now() + 600.0;
            }
            UsageError::Failed(format!("{auth} · {error}"))
        } else {
            UsageError::Failed(error)
        }
    })
}

/// 사용량 API에 쓸 로그인. 없거나 거부된 로그인이면 그 답 (경로 말풍선에 기록)
fn usable_session(dir: &Path, now: f64) -> Result<Session, crate::routes::ApiAnswer> {
    let session = load_session(dir, now).ok_or(crate::routes::ApiAnswer::NoSession)?;
    if REJECTED.lock().unwrap_or_else(|e| e.into_inner()).contains(dir, &session, now) {
        return Err(crate::routes::ApiAnswer::Rejected);
    }
    Ok(session)
}

pub(super) fn login_status(dir: &Path) -> Option<crate::login::LoginStatus> {
    let checked_at = crate::time::now();
    let session = load_session(dir, checked_at)?;
    let rejected = REJECTED.lock().unwrap_or_else(|e| e.into_inner()).contains(dir, &session, checked_at);
    let subscription_until = known_subscription(&session.account_id).unwrap_or(session.subscription_until);
    Some(crate::login::LoginStatus {
        logged_in: Some(!rejected),
        email: session.email,
        org: Some("ChatGPT".into()),
        organization_id: Some(session.account_id),
        subscription_until,
        checked_at,
        ..Default::default()
    })
}

fn get_json(client: &ureq::Agent, url: &str, session: &Session) -> Result<Value, RequestError> {
    usage_http::get_json(
        client,
        url,
        &session.access_token,
        &[("ChatGPT-Account-Id", &session.account_id)],
    )
}

fn refills(value: &Value) -> Option<Refills> {
    let available = u32::try_from(value["available_count"].as_u64()?).ok()?;
    let expires_at = value["credits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|credit| credit["status"].as_str() == Some("available"))
        .filter_map(|credit| {
            let at = &credit["expires_at"];
            at.as_f64().or_else(|| crate::time::parse_iso(at.as_str()?)).and_then(crate::time::timestamp)
        })
        .min_by(f64::total_cmp);
    Some(Refills {
        available,
        expires_at,
    })
}

fn snapshot(value: &Value, session: &Session, now: f64) -> Option<CodexSnapshot> {
    if value["account_id"]
        .as_str()
        .is_some_and(|id| id != session.account_id)
    {
        return None;
    }
    let rate = &value["rate_limit"];
    let mut windows = ["primary_window", "secondary_window"]
        .into_iter()
        .filter_map(|key| {
            let window = &rate[key];
            let seconds = window["limit_window_seconds"].as_u64()?;
            let minutes = u32::try_from(seconds / 60).ok()?;
            let used_percent = window["used_percent"].as_f64().filter(|p| p.is_finite())?;
            if minutes == 0 || used_percent < 0.0 {
                return None;
            }
            let resets_at = window["reset_at"].as_f64().and_then(crate::time::timestamp).filter(|at| *at > 0.0);
            Some(CodexWindow {
                minutes,
                used_percent,
                resets_at,
            })
        })
        .collect::<Vec<_>>();
    windows.sort_by_key(|window| window.minutes);
    if windows.is_empty() {
        return None;
    }
    let credits = value["credits"].as_object().map(|credit| Credits {
        has: credit
            .get("has_credits")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        unlimited: credit
            .get("unlimited")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        balance: credit
            .get("balance")
            .and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()))
            .filter(|balance| balance.is_finite())
            .unwrap_or(0.0),
    });
    Some(CodexSnapshot {
        ts: now,
        windows,
        plan: value["plan_type"].as_str().map(str::to_owned),
        reached: rate["limit_reached"].as_bool().unwrap_or(false),
        email: session.email.clone(),
        workspace_id: Some(session.account_id.clone()),
        credits,
        refills: refills(&value["rate_limit_reset_credits"]),
        source: Some(crate::routes::Route::Api),
    })
}

pub(super) fn read(
    account: &crate::accounts::Account,
) -> Result<Option<CodexSnapshot>, UsageError> {
    use crate::routes::{note_api, ApiAnswer};
    let dir = account.path();
    let key = account.usage_key();
    // 경로 말풍선의 사용량 API 상태는 실제 조회의 답으로 기록
    let session = match usable_session(&dir, crate::time::now()) {
        Ok(session) => session,
        Err(answer) => {
            note_api(&key, answer);
            return Ok(None);
        }
    };
    let response = get_json(
        &CLIENT,
        concat!("https://chatgpt.com/backend-api", "/wham/usage"),
        &session,
    );
    if matches!(&response, Err(RequestError::AuthRejected)) {
        REJECTED.lock().unwrap_or_else(|e| e.into_inner()).reject(dir, &session);
        note_api(&key, ApiAnswer::Rejected);
    }
    let Some(mut usage) = usage_snapshot(response, &session, crate::time::now())? else {
        return Ok(None);
    };
    note_api(&key, ApiAnswer::Received(usage.ts));
    refresh_subscription(&CLIENT, ACCOUNTS_CHECK, &key, &session, crate::time::now());
    // The usage response reports the count. Fetch expiry details only if credits exist.
    if usage
        .refills
        .as_ref()
        .is_some_and(|refills| refills.available > 0 && refills.expires_at.is_none())
    {
        let retry_key = format!("{}:refills", account.usage_key());
        let details = usage_retry::run(&retry_key, || get_json(
            &CLIENT,
            "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits",
            &session,
        ).map_err(|error| match error {
            RequestError::RateLimited(delay) => UsageError::rate_limited(delay),
            _ => UsageError::Failed("Codex refill details unavailable".into()),
        }));
        if let Some(details) = details.ok().as_ref().and_then(refills) {
            usage.refills = Some(details);
        }
    }
    Ok(Some(usage))
}

fn usage_snapshot(
    response: Result<Value, RequestError>,
    session: &Session,
    now: f64,
) -> Result<Option<CodexSnapshot>, UsageError> {
    match response {
        Ok(value) => snapshot(&value, session, now).map(Some).ok_or_else(|| {
            UsageError::Failed(crate::tr!("Codex 사용량 정보 없음", "No Codex usage info").into())
        }),
        Err(RequestError::RateLimited(delay)) => Err(UsageError::rate_limited(delay)),
        Err(RequestError::AuthRejected) => Ok(None),
        Err(RequestError::Server) => Err(UsageError::Failed(
            crate::tr!(
                "Codex 사용량 서버 응답 없음",
                "The Codex usage server is temporarily unavailable"
            )
            .into(),
        )),
        Err(RequestError::Unavailable) => Err(UsageError::Failed(
            crate::tr!(
                "Codex 사용량 조회 실패",
                "Could not fetch Codex usage"
            )
            .into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn jwt(value: Value) -> String {
        let payload = serde_json::to_vec(&value).unwrap();
        let encoded = crate::b64::encode(&payload)
            .replace('+', "-")
            .replace('/', "_");
        format!("header.{}.signature", encoded.trim_end_matches('='))
    }

    #[test]
    fn subscription_end_is_read_only_when_it_is_a_real_date() {
        let claims = |v: Value| json!({"https://api.openai.com/auth": {"chatgpt_subscription_active_until": v}});
        assert_eq!(subscription_until(&claims(json!("2026-12-23T00:00:00Z"))), crate::time::parse_iso("2026-12-23T00:00:00Z"));
        assert_eq!(subscription_until(&claims(json!(1_800_000_000))), Some(1_800_000_000.0));
        assert_eq!(subscription_until(&claims(json!(1_800_000_000_000.0))), Some(1_800_000_000.0), "밀리초도 초로");
        for unknown in [json!("2026-12-23"), json!("soon"), json!(null), json!(true), json!(-5)] {
            assert_eq!(subscription_until(&claims(unknown.clone())), None, "{unknown}");
        }
        assert_eq!(subscription_until(&json!({})), None);
    }

    #[test]
    fn uses_current_chatgpt_file_sessions_only() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("auth.json");
        let mut auth = json!({
            "auth_mode": "chatgpt",
            "OPENAI_API_KEY": null,
            "tokens": {
                "access_token": jwt(json!({"exp": 500})),
                "refresh_token": "unused-fixture",
                "id_token": jwt(json!({"email":"tracker@example.test"})),
                "account_id": "workspace-test"
            }
        });
        let fixture = serde_json::to_vec(&auth).unwrap();
        std::fs::write(&file, &fixture).unwrap();
        let session = load_session(dir.path(), 100.0).unwrap();
        assert_eq!(session.account_id, "workspace-test");
        assert_eq!(session.email.as_deref(), Some("tracker@example.test"));
        assert_eq!(session.subscription_until, None, "구독 기간 정보가 없으면 없음");
        assert_eq!(std::fs::read(&file).unwrap(), fixture);
        assert!(load_session(dir.path(), 445.0).is_none());

        let config = dir.path().join("config.toml");
        for text in [
            r#"cli_auth_credentials_store = "keyring""#,
            r#"chatgpt_base_url = "https://test.invalid""#,
        ] {
            std::fs::write(&config, text).unwrap();
            assert!(load_session(dir.path(), 100.0).is_none());
        }
        std::fs::write(&config, r#"cli_auth_credentials_store = "file""#).unwrap();
        auth["auth_mode"] = json!("apikey");
        std::fs::write(&file, serde_json::to_vec(&auth).unwrap()).unwrap();
        assert!(load_session(dir.path(), 100.0).is_none());
    }

    #[test]
    fn only_authentication_rejection_selects_the_cli_after_an_http_response() {
        let session = Session {
            expires_at: 4000.0,
            access_token: "test-token".into(),
            account_id: "workspace-test".into(),
            email: None,
            subscription_until: None,
        };
        assert!(
            usage_snapshot(Err(RequestError::AuthRejected), &session, 100.0)
                .unwrap()
                .is_none()
        );
        for error in [RequestError::Unavailable, RequestError::Server] {
            assert!(matches!(
                usage_snapshot(Err(error), &session, 100.0),
                Err(UsageError::Failed(_))
            ));
        }
        assert!(matches!(
            usage_snapshot(Ok(json!({"unexpected": "shape"})), &session, 100.0),
            Err(UsageError::Failed(_))
        ));
        let before = crate::time::now();
        let result = usage_snapshot(
            Err(RequestError::RateLimited(Some(Duration::from_secs(120)))),
            &session,
            100.0,
        );
        assert!(matches!(result, Err(UsageError::RateLimited(at)) if at >= before + 120.0));
    }

    #[test]
    fn rejected_codex_token_waits_after_failed_cli_recovery_and_new_token_bypasses_wait() {
        let dir = tempfile::tempdir().unwrap();
        let now = crate::time::now();
        let write = |serial: &str| {
            let data = json!({
                "auth_mode": "chatgpt",
                "tokens": { "account_id": "workspace-test", "access_token": jwt(json!({"exp": now + 1000.0, "serial": serial})) }
            });
            std::fs::write(dir.path().join("auth.json"), data.to_string()).unwrap();
        };
        write("old");
        let session = usable_session(dir.path(), now).unwrap();
        REJECTED.lock().unwrap().reject(dir.path().to_path_buf(), &session);
        assert_eq!(usable_session(dir.path(), now).err(), Some(crate::routes::ApiAnswer::Rejected));
        assert_eq!(login_status(dir.path()).unwrap().logged_in, Some(false));
        assert!(recover_with_cli::<()>(dir.path(), || Err("fixture failure".into())).is_err());
        assert!(recover_with_cli::<()>(dir.path(), || panic!("recovery must wait")).is_err());
        write("new");
        assert!(usable_session(dir.path(), now).is_ok());
        assert_eq!(login_status(dir.path()).unwrap().logged_in, Some(true));
        assert_eq!(recover_with_cli(dir.path(), || Ok(17)), Ok(17));
    }

    #[test]
    fn subscription_end_comes_from_the_account_entitlement() {
        let iso = |s| crate::time::parse_iso(s);
        let check = |entitlement: Value| json!({"accounts": {"ws-a": {"entitlement": entitlement}, "default": {"entitlement": {"renews_at": "2030-01-01T00:00:00Z"}}}});
        // 해지 예정 → 그날, 자동 갱신 → 다음 갱신일, 갱신일이 없으면 만료일
        let cases = [
            (json!({"has_active_subscription": true, "renews_at": "2027-01-15T15:45:33+00:00", "expires_at": "2027-01-15T21:45:33+00:00", "cancels_at": null}), Some(iso("2027-01-15T15:45:33+00:00"))),
            (json!({"has_active_subscription": true, "renews_at": "2027-01-15T15:45:33+00:00", "cancels_at": "2026-12-20T00:00:00Z"}), Some(iso("2026-12-20T00:00:00Z"))),
            (json!({"has_active_subscription": true, "expires_at": 1_800_000_000_000.0_f64}), Some(Some(1_800_000_000.0))),
            // 구독 없음: 알고 있는 "없음" (로그인 정보의 지난 값으로 돌아가지 않음)
            (json!({"has_active_subscription": false, "renews_at": "2027-01-15T15:45:33+00:00"}), Some(None)),
            (json!({"has_active_subscription": true}), Some(None)),
            // 이 계정의 정보가 아님
            (json!("broken"), None),
        ];
        for (entitlement, expected) in cases {
            assert_eq!(entitlement_until(&check(entitlement.clone()), "ws-a"), expected, "{entitlement}");
        }
        assert_eq!(entitlement_until(&check(json!({})), "ws-other"), None, "다른 계정의 default 값은 쓰지 않음");
        assert_eq!(entitlement_until(&json!({}), "ws-a"), None);
    }

    #[test]
    fn subscription_check_is_rare_and_manual_check_waits_a_minute() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let account = "workspace-subscription-test";
        let key = "codex-subscription-test-r1";
        let session = Session {
            expires_at: 4000.0,
            access_token: "test-token".into(),
            account_id: account.into(),
            email: None,
            // 로그인 정보에 남은 지난 기간 (구독을 갱신해도 바뀌지 않는 값)
            subscription_until: Some(500.0),
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/accounts/check", listener.local_addr().unwrap());
        let answers = [
            json!({"accounts": {account: {"entitlement": {"has_active_subscription": true, "renews_at": 5_000_000.0}}}}),
            json!({"accounts": {account: {"entitlement": {"has_active_subscription": true, "renews_at": 5_000_000.0, "cancels_at": 4_000_000.0}}}}),
        ];
        let server = std::thread::spawn(move || {
            for answer in answers {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut request = String::new();
                while !request.ends_with("\r\n\r\n") {
                    assert_ne!(reader.read_line(&mut request).unwrap(), 0);
                }
                let request = request.to_ascii_lowercase();
                assert!(request.starts_with("get /accounts/check http/1.1"));
                assert!(request.contains("\r\nchatgpt-account-id: workspace-subscription-test\r\n"));
                let body = answer.to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let client = ureq::Agent::config_builder().proxy(None).timeout_global(Some(Duration::from_secs(3))).build().new_agent();
        let at = || SUBSCRIPTIONS.lock().unwrap().get(account).map(|check| check.at);
        // 받기 전에는 로그인 정보의 값
        assert_eq!(known_subscription(account), None);
        let t0 = 1_000_000.0;
        refresh_subscription(&client, &url, key, &session, t0);
        assert_eq!(known_subscription(account), Some(Some(5_000_000.0)));
        // 간격 안: 다시 묻지 않음
        refresh_subscription(&client, &url, key, &session, t0 + 600.0);
        assert_eq!(at(), Some(t0));
        // 바로 확인을 눌러도 직전 확인 1분 안이면 묻지 않음 (요청 제한 보호)
        crate::manual_check::request(key, t0 + 30.0);
        refresh_subscription(&client, &url, key, &session, t0 + 30.0);
        assert_eq!(at(), Some(t0));
        // 1분이 지나면 그 요청으로 한 번 다시 받음 (해지 예정일)
        refresh_subscription(&client, &url, key, &session, t0 + 61.0);
        assert_eq!(known_subscription(account), Some(Some(4_000_000.0)));
        // 같은 요청으로 또 묻지 않음
        refresh_subscription(&client, &url, key, &session, t0 + 200.0);
        assert_eq!(at(), Some(t0 + 61.0));
        server.join().unwrap();
        // 화면·알림의 로그인 정보에 받은 값 반영 (로그인 정보의 지난 값 대신)
        let mut login = crate::login::LoginStatus { organization_id: Some(account.into()), subscription_until: Some(500.0), ..Default::default() };
        super::super::apply_known_subscription(&mut login);
        assert_eq!(login.subscription_until, Some(4_000_000.0));
        // 실패해도 앞서 받은 값 유지 (서버는 닫힘), 다음 시도는 한 시간 뒤
        refresh_subscription(&client, &url, key, &session, t0 + 61.0 + SUBSCRIPTION_EVERY);
        assert_eq!(known_subscription(account), Some(Some(4_000_000.0)));
        let failed_at = t0 + 61.0 + SUBSCRIPTION_EVERY;
        refresh_subscription(&client, &url, key, &session, failed_at + SUBSCRIPTION_RETRY - 1.0);
        assert_eq!(at(), Some(failed_at));
    }

    #[test]
    fn reads_a_single_response_and_preserves_workspace_scoped_usage() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let session = Session {
            expires_at: 4000.0,
            access_token: "test-token".into(),
            account_id: "workspace-test".into(),
            email: None,
            subscription_until: None,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/wham/usage", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut request = String::new();
            while !request.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut request).unwrap(), 0);
            }
            let request = request.to_ascii_lowercase();
            assert!(request.starts_with("get /wham/usage http/1.1"));
            assert!(request.contains("\r\nauthorization: bearer test-token\r\n"));
            assert!(request.contains("\r\nchatgpt-account-id: workspace-test\r\n"));
            let response = json!({
                "account_id":"workspace-test", "plan_type":"pro", "credits":{"has_credits":true,"balance":"12.5"},
                "rate_limit": {"limit_reached":false,"primary_window":{
                    "limit_window_seconds":604800,"reset_at":1000,"used_percent":37.5}, "secondary_window":null},
                "rate_limit_reset_credits":{"available_count":0}
            }).to_string();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
        });
        let client = ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(3)))
            .build()
            .new_agent();
        let mut value = get_json(&client, &url, &session).unwrap();
        server.join().unwrap();
        let usage = snapshot(&value, &session, 100.0).unwrap();
        assert_eq!(usage.windows.len(), 1);
        assert_eq!(usage.windows[0].minutes, 10080);
        assert_eq!(usage.windows[0].used_percent, 37.5);
        assert_eq!(usage.credits.unwrap().balance, 12.5);
        assert_eq!(usage.refills.unwrap().available, 0);
        value["account_id"] = json!("other-workspace");
        assert!(snapshot(&value, &session, 100.0).is_none());
    }
}
