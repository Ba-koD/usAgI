//! 네 공급자의 읽기 전용 사용량 API. 키 유효성 확인에도 같은 무료 GET만 사용.

use crate::accounts::Account;
use crate::bridge::Balance;
use crate::provider_quota::{self, Usage};
use crate::usage_retry::UsageError;
use serde_json::Value;
use std::io::Read;
use std::sync::{LazyLock, Mutex};
use std::collections::HashSet;

pub(crate) const PROVIDERS: [&str; 4] = ["openrouter", "deepseek", "kimi", "zai"];

pub(crate) fn is_api_key(provider: &str) -> bool { PROVIDERS.contains(&provider) }

pub(crate) fn env_var(provider: &str) -> Option<&'static str> {
    Some(match provider {
        "openrouter" => "OPENROUTER_API_KEY",
        "deepseek" => "DEEPSEEK_API_KEY",
        "kimi" => "MOONSHOT_API_KEY",
        "zai" => "ZAI_API_KEY",
        _ => return None,
    })
}

fn env_key(provider: &str) -> Option<String> {
    let name = env_var(provider)?;
    let value = std::env::var(name).ok()?;
    crate::secret_store::validate_key(&value).ok()
}

pub(crate) fn env_detected(provider: &str) -> bool {
    env_key(provider).is_some()
}

pub(crate) fn settings_url(provider: &str) -> Option<&'static str> {
    Some(match provider {
        "openrouter" => "https://openrouter.ai/settings/keys",
        "deepseek" => "https://platform.deepseek.com/api_keys",
        "kimi" => "https://platform.moonshot.ai/console/api-keys",
        "zai" => "https://z.ai/manage-apikey/apikey-list",
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error { InvalidKey, RateLimited, Connection, Format }

impl Error {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::InvalidKey => crate::tr!("API 키 무효 또는 만료", "Invalid or expired API key"),
            Self::RateLimited => crate::tr!("사용량 조회 제한", "Usage rate limited"),
            Self::Connection => crate::tr!("서버 연결 오류", "Server connection error"),
            Self::Format => crate::tr!("예상하지 못한 응답 형식", "Unexpected response format"),
        }
    }
    fn usage_error(self) -> UsageError {
        match self {
            Self::RateLimited => UsageError::Limited(self.message().into()),
            _ => UsageError::Failed(self.message().into()),
        }
    }
}

static REJECTED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
pub(crate) fn invalid(id: &str) -> bool { REJECTED.lock().is_ok_and(|set| set.contains(id)) }
pub(crate) fn clear_invalid(id: &str) { if let Ok(mut set) = REJECTED.lock() { set.remove(id); } }
fn mark_invalid(id: &str) { if let Ok(mut set) = REJECTED.lock() { set.insert(id.into()); } }

fn status_error(status: u16) -> Result<(), Error> {
    match status {
        200 => Ok(()),
        401 | 403 => Err(Error::InvalidKey),
        429 => Err(Error::RateLimited),
        _ => Err(Error::Connection),
    }
}

fn get(url: &str, key: &str) -> Result<Value, Error> {
    if !url.starts_with("https://") { return Err(Error::Connection); }
    let header = crate::secret_store::Sensitive(format!("Bearer {key}").into_bytes());
    let mut authorization = ureq::http::HeaderValue::from_bytes(&header.0)
        .map_err(|_| Error::InvalidKey)?;
    authorization.set_sensitive(true);
    let result = crate::net::call(url, |proxy| {
        crate::usage_http::CLIENT.get(url).config().proxy(proxy).build()
            .header("Authorization", authorization.clone())
            .header("Accept", "application/json")
            .header("User-Agent", concat!("usAgI/", env!("CARGO_PKG_VERSION")))
            .call()
    });
    let mut response = result.map_err(|_| Error::Connection)?;
    status_error(response.status().as_u16())?;
    let mut bytes = Vec::new();
    response.body_mut().as_reader().take(512 * 1024 + 1).read_to_end(&mut bytes)
        .map_err(|_| Error::Connection)?;
    if bytes.len() > 512 * 1024 { return Err(Error::Format); }
    serde_json::from_slice(&bytes).map_err(|_| Error::Format)
}

fn finite_nonnegative(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
}
fn finite_number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok()).filter(|v| v.is_finite())
}
fn currency(value: &Value) -> Option<String> {
    let code = value.as_str()?;
    (code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase())).then(|| code.into())
}
fn balance(amount: f64, code: &str) -> Balance { Balance { amount, currency: code.into(), auto_reload: None } }
fn usage(meters: Vec<crate::engine::Meter>, plan: Option<String>, balance: Option<Balance>) -> Usage {
    Usage { ts: crate::time::now(), meters, plan, balance }
}
fn meter(label: &str, ratio: f64, reset: Option<f64>) -> Result<crate::engine::Meter, Error> {
    provider_quota::meter(label, ratio.clamp(0.0, 1.0), reset).ok_or(Error::Format)
}
fn plan(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty() && text.chars().count() <= 64 && !text.chars().any(char::is_control)).then(|| text.into())
}

fn openrouter_key(data: &Value) -> Result<Usage, Error> {
    let data = data.get("data").ok_or(Error::Format)?;
    let limit = data.get("limit").ok_or(Error::Format)?;
    let free = data.get("is_free_tier").and_then(Value::as_bool).unwrap_or(false);
    if let Some(limit) = finite_nonnegative(limit).filter(|n| *n > 0.0) {
        let used = finite_nonnegative(&data["usage"]).ok_or(Error::Format)?;
        let remaining = finite_number(&data["limit_remaining"]).map(|n| n.max(0.0)).unwrap_or((limit - used).max(0.0));
        let label = match data["limit_reset"].as_str() {
            Some("daily") => "일간", Some("weekly") => "주간", Some("monthly") => "월간", _ => "크레딧 한도",
        };
        return Ok(usage(vec![meter(label, used / limit, None)?], free.then(|| "Free".into()), Some(balance(remaining, "USD"))));
    }
    if limit.is_null() {
        let remaining = finite_number(&data["limit_remaining"]).map(|n| balance(n.max(0.0), "USD"));
        Ok(usage(Vec::new(), free.then(|| "Free".into()), remaining))
    } else { Err(Error::Format) }
}

fn openrouter_usage(response: &Value, credits: impl FnOnce() -> Result<Value, Error>) -> Result<Usage, Error> {
    let usage = openrouter_key(response)?;
    if !response["data"]["limit"].is_null() || response["data"]["is_management_key"].as_bool() != Some(true) {
        return Ok(usage);
    }
    if let Ok(mut extra) = credits().and_then(|response| openrouter_credits(&response)) {
        if usage.plan.is_some() { extra.plan = usage.plan; }
        return Ok(extra);
    }
    Ok(usage)
}

fn openrouter_credits(data: &Value) -> Result<Usage, Error> {
    let data = data.get("data").ok_or(Error::Format)?;
    let total = finite_nonnegative(&data["total_credits"]).ok_or(Error::Format)?;
    let used = finite_nonnegative(&data["total_usage"]).ok_or(Error::Format)?;
    if total > 0.0 {
        Ok(usage(vec![meter("크레딧", used / total, None)?], None, Some(balance((total - used).max(0.0), "USD"))))
    } else if used == 0.0 {
        Ok(usage(Vec::new(), Some("Free".into()), Some(balance(0.0, "USD"))))
    } else {
        Err(Error::Format)
    }
}

fn deepseek(data: &Value) -> Result<Usage, Error> {
    let available = data["is_available"].as_bool().ok_or(Error::Format)?;
    let infos = data["balance_infos"].as_array().ok_or(Error::Format)?;
    let valid = |entry: &&Value| -> Option<(f64, String)> {
        Some((finite_nonnegative(&entry["total_balance"])?, currency(&entry["currency"])?))
    };
    let selected = infos.iter().filter_map(|entry| valid(&entry))
        .find(|(_, code)| code == "USD")
        .or_else(|| infos.iter().filter_map(|entry| valid(&entry)).next())
        .ok_or(Error::Format)?;
    let meters = if !available && selected.0 == 0.0 { vec![meter("잔액", 1.0, None)?] } else { Vec::new() };
    Ok(usage(meters, None, Some(balance(selected.0, &selected.1))))
}

fn kimi(response: &Value, cn: bool) -> Result<Usage, Error> {
    let data = response.get("data").ok_or(Error::Format)?;
    let amount = finite_nonnegative(&data["available_balance"]).ok_or(Error::Format)?;
    let code = currency(&data["currency"]).or_else(|| currency(&response["currency"]))
        .unwrap_or_else(|| if cn { "CNY" } else { "USD" }.into());
    let meters = if amount == 0.0 { vec![meter("잔액", 1.0, None)?] } else { Vec::new() };
    Ok(usage(meters, None, Some(balance(amount, &code))))
}

fn zai(data: &Value) -> Result<Usage, Error> {
    let data = data.get("data").ok_or(Error::Format)?;
    let limits = data["limits"].as_array().ok_or(Error::Format)?;
    let mut meters = Vec::new();
    for limit in limits {
        let label = match limit["type"].as_str() {
            Some("TOKENS_LIMIT") => "5시간", Some("TIME_LIMIT") => "MCP 월간", _ => continue,
        };
        let ratio = finite_nonnegative(&limit["percentage"]).map(|n| n / 100.0)
            .or_else(|| Some(finite_nonnegative(&limit["currentValue"])? / finite_nonnegative(&limit["usage"]).filter(|n| *n > 0.0)?))
            .ok_or(Error::Format)?;
        let reset = provider_quota::timestamp(&limit["nextResetTime"]);
        meters.push(meter(label, ratio, reset)?);
    }
    let tier = plan(&data["planName"]).or_else(|| plan(&data["level"]));
    Ok(usage(meters, tier, None))
}

pub(crate) fn fetch_usage(provider: &str, key: &str) -> Result<Usage, Error> {
    if !crate::secret_store::valid_key(key) { return Err(Error::InvalidKey); }
    match provider {
        "openrouter" => {
            let response = get("https://openrouter.ai/api/v1/key", key)?;
            openrouter_usage(&response, || get("https://openrouter.ai/api/v1/credits", key))
        }
        "deepseek" => deepseek(&get("https://api.deepseek.com/user/balance", key)?),
        "kimi" => match get("https://api.moonshot.ai/v1/users/me/balance", key) {
            Ok(response) => kimi(&response, false),
            Err(Error::InvalidKey) => kimi(&get("https://api.moonshot.cn/v1/users/me/balance", key)?, true),
            Err(error) => Err(error),
        },
        "zai" => zai(&get("https://api.z.ai/api/monitor/usage/quota/limit", key)?),
        _ => Err(Error::Format),
    }
}

#[cfg(feature = "mock")]
pub(crate) fn mock_usage(provider: &str) -> Usage {
    let labels: &[(&str, f64)] = match provider {
        "openrouter" => &[("크레딧 한도", 0.42)],
        "deepseek" => &[("잔액", 0.25)],
        "kimi" => &[("잔액", 0.18)],
        "zai" => &[("5시간", 0.51), ("MCP 월간", 0.35)],
        _ => &[],
    };
    usage(labels.iter().filter_map(|(label, ratio)| provider_quota::meter(label, *ratio, None)).collect(), None, None)
}

pub(crate) fn read_usage(account: &Account) -> Result<Usage, UsageError> {
    let raw = match account.key_mode.as_deref() {
        Some("env") => env_key(&account.provider).ok_or_else(|| Error::InvalidKey.usage_error())?,
        Some("secret") => crate::secret_store::load(&account.id)
            .map_err(|_| Error::InvalidKey.usage_error())?
            .ok_or_else(|| Error::InvalidKey.usage_error())?,
        _ => return Err(Error::InvalidKey.usage_error()),
    };
    let raw = crate::secret_store::validate_key(&raw).map_err(|_| Error::InvalidKey.usage_error())?;
    let key = crate::secret_store::Sensitive(raw.into_bytes());
    let key = std::str::from_utf8(&key.0).map_err(|_| Error::InvalidKey.usage_error())?;
    match fetch_usage(&account.provider, key) {
        Ok(usage) => { clear_invalid(&account.id); Ok(usage) }
        Err(error) => {
            if error == Error::InvalidKey { mark_invalid(&account.id); }
            Err(error.usage_error())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn whitespace_padded_env_key_is_detected_and_normalized_for_polling() {
        const NAME: &str = "ZAI_API_KEY";
        let previous = std::env::var_os(NAME);
        std::env::set_var(NAME, "sk-test-1234 \r\n");
        assert!(env_detected("zai"));
        assert_eq!(env_key("zai").as_deref(), Some("sk-test-1234"));
        std::env::set_var(NAME, "sk-test-1234é");
        assert!(!env_detected("zai"));
        assert_eq!(env_key("zai"), None);
        if let Some(value) = previous { std::env::set_var(NAME, value); }
        else { std::env::remove_var(NAME); }
    }
    #[test]
    fn openrouter_key_and_credits() {
        let key = openrouter_key(&json!({"data":{"usage":2.0,"limit":10.0,"limit_remaining":8.0,"limit_reset":"daily","is_free_tier":false}})).unwrap();
        assert_eq!(key.meters[0].label, "일간");
        assert_eq!(key.meters[0].ratio, 0.2);
        assert_eq!(key.balance.unwrap().amount, 8.0);
        assert_eq!(openrouter_key(&json!({"data":{"usage":12,"limit":10,"limit_remaining":-2}})).unwrap().balance.unwrap().amount, 0.0);
        let unlimited = openrouter_key(&json!({"data":{"limit":null}})).unwrap();
        assert!(unlimited.meters.is_empty());
        assert!(unlimited.balance.is_none());
        let credits = openrouter_credits(&json!({"data":{"total_credits":20.0,"total_usage":5.0}})).unwrap();
        assert_eq!(credits.meters[0].label, "크레딧");
        assert_eq!(credits.balance.unwrap().amount, 15.0);
        let free = openrouter_credits(&json!({"data":{"total_credits":0,"total_usage":0}})).unwrap();
        assert_eq!(free.plan.as_deref(), Some("Free"));
        assert!(free.meters.is_empty());
        assert_eq!(openrouter_credits(&json!({"data":{"total_credits":0,"total_usage":1}})).err(), Some(Error::Format));
        assert_eq!(openrouter_key(&json!({"data":{"usage":3,"limit":0}})).err(), Some(Error::Format));
        assert_eq!(openrouter_credits(&json!({"data":{"total_credits":-1,"total_usage":0}})).err(), Some(Error::Format));
    }

    #[test]
    fn openrouter_normal_key_skips_credits_when_limit_is_null() {
        let response = json!({"data":{"limit":null,"limit_remaining":4.5,"is_management_key":false,"is_free_tier":true}});
        let usage = openrouter_usage(&response, || panic!("normal keys must not request credits")).unwrap();
        assert!(usage.meters.is_empty());
        assert_eq!(usage.plan.as_deref(), Some("Free"));
        assert_eq!(usage.balance.unwrap().amount, 4.5);
    }

    #[test]
    fn openrouter_management_key_falls_back_after_credits_forbidden() {
        let response = json!({"data":{"limit":null,"limit_remaining":2.0,"is_management_key":true}});
        let mut requested = false;
        let usage = openrouter_usage(&response, || {
            requested = true;
            Err(Error::InvalidKey)
        }).unwrap();
        assert!(requested);
        assert!(usage.meters.is_empty());
        assert!(usage.plan.is_none());
        assert_eq!(usage.balance.unwrap().amount, 2.0);
    }

    #[test]
    fn openrouter_negative_remaining_is_clamped() {
        let response = json!({"data":{"limit":null,"limit_remaining":-2.0,"is_management_key":false}});
        let usage = openrouter_usage(&response, || panic!("normal keys must not request credits")).unwrap();
        assert_eq!(usage.balance.unwrap().amount, 0.0);
    }
    #[test]
    fn balance_providers() {
        let d = deepseek(&json!({"is_available":false,"balance_infos":[{"currency":"CNY","total_balance":"1.2"},{"currency":"USD","total_balance":"0"}]})).unwrap();
        assert_eq!(d.balance.unwrap().currency, "USD");
        assert_eq!(d.meters[0].label, "잔액");
        let ai = kimi(&json!({"data":{"available_balance":4.5}}), false).unwrap();
        assert_eq!(ai.balance.unwrap().currency, "USD");
        let cn = kimi(&json!({"data":{"available_balance":"0"}}), true).unwrap();
        assert_eq!(cn.balance.unwrap().currency, "CNY");
        assert_eq!(cn.meters[0].ratio, 1.0);
        assert_eq!(kimi(&json!({"currency":"EUR","data":{"available_balance":1}}), true).unwrap().balance.unwrap().currency, "EUR");
        assert_eq!(kimi(&json!({"data":{"available_balance":-1}}), false).err(), Some(Error::Format));
        assert_eq!(deepseek(&json!({"is_available":true,"balance_infos":[{"currency":"US","total_balance":4}]})).err(), Some(Error::Format));
    }
    #[test]
    fn zai_limits_and_errors() {
        let result = zai(&json!({"data":{"planName":"Pro","limits":[{"type":"TOKENS_LIMIT","percentage":50,"nextResetTime":1800000000000_i64},{"type":"TIME_LIMIT","currentValue":3,"usage":10,"nextResetTime":1800000000}]}})).unwrap();
        assert_eq!(result.meters.iter().map(|m| m.label.as_str()).collect::<Vec<_>>(), ["5시간", "MCP 월간"]);
        assert_eq!(result.meters[0].ratio, 0.5);
        assert_eq!(result.meters[1].ratio, 0.3);
        assert_eq!(result.meters[0].resets_at, Some(1800000000.0));
        assert_eq!(result.plan.as_deref(), Some("Pro"));
        assert_eq!(status_error(401), Err(Error::InvalidKey));
        assert_eq!(status_error(429), Err(Error::RateLimited));
        assert_eq!(deepseek(&json!({"x":1})).err(), Some(Error::Format));
        assert_eq!(zai(&json!({"data":{"limits":[{"type":"TOKENS_LIMIT","usage":0,"currentValue":2}]}})).err(), Some(Error::Format));
    }
}
