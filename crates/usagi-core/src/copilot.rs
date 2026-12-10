//! GitHub Copilot quota from the official GitHub CLI or Copilot's local OAuth file.
use crate::engine::Meter;
use crate::provider_quota::{meter, request, timestamp, Usage};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

const URL: &str = "https://api.github.com/copilot_internal/user";

fn config_files() -> Vec<PathBuf> {
    let dir = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from).map(|p| p.join("github-copilot"))
    } else {
        crate::logs::home_dir().map(|p| p.join(".config/github-copilot"))
    };
    dir.into_iter().flat_map(|p| [p.join("hosts.json"), p.join("apps.json")]).collect()
}

fn token_from_config(value: &Value) -> Option<String> {
    let hosts = value.as_object()?;
    hosts.iter().filter(|(host, _)| host.as_str() == "github.com" || host.starts_with("github.com:"))
        .find_map(|(_, entry)| entry.get("oauth_token").or_else(|| entry.get("oauthToken"))
            .and_then(Value::as_str).filter(|token| !token.is_empty()).map(str::to_owned))
}

fn local_token() -> Option<String> {
    for path in config_files() {
        let Ok(bytes) = crate::usage_http::read_bounded(&path) else { continue };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else { continue };
        if let Some(token) = token_from_config(&value) { return Some(token); }
    }
    None
}

fn gh_token() -> Option<String> {
    for program in crate::login::installed_programs("copilot") {
        let mut command = crate::login::quiet_command(&program);
        command.args(["auth", "token", "--hostname", "github.com"]);
        if let Some(output) = crate::login::run_bounded_command(command, "", Duration::from_secs(3)) {
            let token = output.trim();
            if !token.is_empty() && !token.chars().any(char::is_whitespace) { return Some(token.to_owned()); }
        }
    }
    None
}

pub(crate) fn has_credential() -> bool { local_token().is_some() || gh_token().is_some() }

pub(crate) fn read_usage() -> Result<Usage, &'static str> {
    let token = gh_token().or_else(local_token).ok_or("Sign in with gh auth login")?;
    let data = request(URL, &token, "token", None, &[])?;
    let meters = parse(&data);
    let plan = match data["copilot_plan"].as_str() {
        Some("free") => Some("Free".into()),
        Some("individual") => Some("Individual".into()),
        Some("business") => Some("Business".into()),
        Some("enterprise") => Some("Enterprise".into()),
        _ => None,
    };
    if meters.is_empty() { Err("Copilot quota unavailable") } else { Ok(Usage { ts: crate::time::now(), meters, plan, balance: None }) }
}

fn parse(data: &Value) -> Vec<Meter> {
    let reset = timestamp(&data["quota_reset_date_utc"]).or_else(|| timestamp(&data["quota_reset_date"]));
    let mut out = Vec::new();
    for (key, label) in [("premium_interactions", "Copilot 30일"), ("chat", "Chat 30일"), ("completions", "Completions 30일")] {
        let q = &data["quota_snapshots"][key];
        if q["unlimited"].as_bool() == Some(true) { continue; }
        let used = q["percent_remaining"].as_f64().map(|r| 1.0 - r / 100.0)
            .or_else(|| q["remaining"].as_f64().zip(q["entitlement"].as_f64()).and_then(|(r, total)| (total > 0.0).then_some(1.0 - r / total)))
            .or_else(|| q["percent_used"].as_f64().map(|p| p / 100.0));
        if let Some(m) = used.and_then(|r| meter(label, r.clamp(0.0, 1.0), reset)) { out.push(m); }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_config_ignores_enterprise_hosts() {
        let ghe = serde_json::json!({"github.company.example":{"oauth_token":"enterprise"}});
        assert_eq!(token_from_config(&ghe), None);
        let github = serde_json::json!({"github.company.example":{"oauth_token":"enterprise"},"github.com":{"oauth_token":"public"}});
        assert_eq!(token_from_config(&github).as_deref(), Some("public"));
        let app = serde_json::json!({"github.com:123":{"oauthToken":"public-app"}});
        assert_eq!(token_from_config(&app).as_deref(), Some("public-app"));
    }
    #[test]
    fn skips_unlimited_snapshots() {
        let v = serde_json::json!({"quota_snapshots":{"premium_interactions":{"percent_used":40},"chat":{"unlimited":true,"percent_used":0},"completions":{"unlimited":true,"percent_remaining":100}}});
        let meters = parse(&v);
        assert_eq!(meters.len(), 1);
        assert_eq!(meters[0].ratio, 0.4);
    }
    #[test]
    fn parses_quota_snapshots_without_identity() {
        let v = serde_json::json!({"copilot_plan":"individual","quota_reset_date_utc":"2027-01-01T00:00:00Z","quota_snapshots":{"premium_interactions":{"remaining":20,"entitlement":100},"chat":{"percent_remaining":10},"completions":{"percent_used":30}}});
        let m = parse(&v);
        assert_eq!(m.len(), 3);
        assert!((m[0].ratio - 0.8).abs() < 1e-9);
        assert_eq!(m[0].label, "Copilot 30일");
        assert!(m.iter().all(|m| m.resets_at.is_some()));
    }
}
