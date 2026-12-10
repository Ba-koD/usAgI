//! Grok Build billing through the official CLI's ACP stdio channel.
use crate::provider_quota::{meter, timestamp, Usage};
use serde_json::Value;
use std::time::Duration;

fn local_oauth_present() -> bool {
    if std::env::var("GROK_OAUTH_TOKEN").is_ok_and(|s| !s.is_empty()) { return true; }
    crate::logs::home_dir().and_then(|h| crate::usage_http::read_bounded(&h.join(".grok/auth.json")).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .is_some_and(|v| v["access_token"].as_str().is_some() || v["accessToken"].as_str().is_some())
}

pub(crate) fn has_credential() -> bool { local_oauth_present() }

pub(crate) fn read_usage() -> Result<Usage, &'static str> {
    let programs = crate::login::installed_programs("grok");
    if programs.is_empty() {
        return if local_oauth_present() { Err("Grok OAuth is present; install Grok Build CLI to read billing") }
            else { Err("Install Grok Build CLI and run grok login") };
    }
    let input = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":1,\"clientCapabilities\":{}}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"_x.ai/billing\",\"params\":{}}\n"
    );
    for program in programs {
        let mut command = crate::login::quiet_command(&program);
        command.args(["agent", "stdio"]).env("GROK_DISABLE_AUTOUPDATER", "1");
        if let Some(output) = crate::login::run_bounded_command(command, input, Duration::from_secs(5)) {
            if let Some(usage) = parse_lines(&output) { return Ok(usage); }
        }
    }
    if local_oauth_present() { Err("Grok billing is unavailable through the local CLI") }
    else { Err("Run grok login to see billing usage") }
}

fn parse_lines(output: &str) -> Option<Usage> {
    output.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| v["id"] == 2 && v.get("error").is_none())
        .find_map(|v| parse(&v["result"]))
}

fn parse(result: &Value) -> Option<Usage> {
    let config = result.get("config").unwrap_or(result);
    let period = &config["currentPeriod"];
    let weekly = period["type"].as_str().is_some_and(|s| s.contains("WEEKLY"));
    let label = if weekly { "Grok 주간" } else { "Grok 30일" };
    let reset = timestamp(&period["end"]).or_else(|| timestamp(&config["billingPeriodEnd"]));
    let used = config["creditUsagePercent"].as_f64().map(|p| p / 100.0)
        .or_else(|| config["used"]["val"].as_f64().zip(config["monthlyLimit"]["val"].as_f64())
            .and_then(|(u, limit)| (limit > 0.0).then_some(u / limit)));
    let meters: Vec<_> = used.and_then(|u| meter(label, u.clamp(0.0, 1.0), reset)).into_iter().collect();
    let balance = config["prepaidBalance"]["val"].as_f64().filter(|v| v.is_finite() && *v >= 0.0 && *v < 1e11)
        .map(|cents| crate::bridge::Balance { amount: cents / 100.0, currency: "USD".into(), auto_reload: None });
    if meters.is_empty() && balance.is_none() { return None; }
    let plan = match config["subscriptionTier"].as_str().map(str::to_ascii_lowercase).as_deref() {
        Some("free") => Some("Free".into()),
        Some("supergrok") => Some("SuperGrok".into()),
        Some("supergrok heavy") => Some("SuperGrok Heavy".into()),
        Some("premium") => Some("Premium".into()),
        _ => None,
    };
    Some(Usage { ts: crate::time::now(), meters, plan, balance })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_acp_billing_without_identity() {
        let s = r#"{"jsonrpc":"2.0","id":1,"result":{}}
{"jsonrpc":"2.0","id":2,"result":{"config":{"creditUsagePercent":42.5,"currentPeriod":{"type":"USAGE_PERIOD_TYPE_WEEKLY","end":"2027-01-01T00:00:00Z"},"prepaidBalance":{"val":1250}}}}"#;
        let usage = parse_lines(s).unwrap();
        assert_eq!(usage.meters.len(), 1);
        assert_eq!(usage.meters[0].label, "Grok 주간");
        assert_eq!(usage.meters[0].ratio, 0.425);
        assert_eq!(usage.balance.unwrap().amount, 12.5);
    }
}
