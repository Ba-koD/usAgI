//! Gemini CLI's own OAuth file and Code Assist quota API. No API keys or browser sessions.
use crate::engine::Meter;
use crate::provider_quota::{meter, request, timestamp, Usage};
use serde_json::Value;
use std::path::{Path, PathBuf};

const URL: &str = "https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota";
const LOAD_URL: &str = "https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist";

fn homes() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(path) = std::env::var_os("GEMINI_CLI_HOME") { roots.push(PathBuf::from(path)); }
    if let Some(path) = crate::logs::home_dir() { roots.push(path.join(".gemini")); }
    let mut homes = Vec::new();
    for root in roots {
        homes.push(root.clone());
        if let Ok(entries) = std::fs::read_dir(root.join("accounts")) {
            for entry in entries.flatten().take(8) {
                if entry.file_type().is_ok_and(|kind| kind.is_dir() && !kind.is_symlink()) {
                    homes.push(entry.path());
                }
            }
        }
    }
    homes
}

fn credential(dir: &Path, now: f64) -> Result<String, &'static str> {
    let bytes = crate::usage_http::read_bounded(&dir.join("oauth_creds.json")).map_err(|_| "Run gemini and sign in with Google")?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| "Gemini CLI login is invalid")?;
    let expiry = timestamp(&v["expiry_date"]).or_else(|| timestamp(&v["expiryDate"])).ok_or("Gemini CLI login expiry is unknown")?;
    if expiry <= now + 60.0 { return Err("Gemini CLI login expired; run gemini to refresh it"); }
    v["access_token"].as_str().or_else(|| v["accessToken"].as_str()).filter(|s| !s.is_empty())
        .map(str::to_owned).ok_or("Gemini CLI login is invalid")
}

pub(crate) fn has_credential() -> bool { homes().iter().any(|h| credential(h, crate::time::now()).is_ok()) }

pub(crate) fn read_usage() -> Result<Usage, &'static str> {
    let now = crate::time::now();
    let (home, token) = homes().into_iter().find_map(|h| credential(&h, now).ok().map(|t| (h, t)))
        .ok_or("Run gemini and sign in with Google")?;
    let project = std::env::var("GOOGLE_CLOUD_PROJECT").ok().or_else(|| {
        let bytes = crate::usage_http::read_bounded(&home.join("settings.json")).ok()?;
        let v: Value = serde_json::from_slice(&bytes).ok()?;
        v["projectId"].as_str().or_else(|| v["cloudaicompanionProject"].as_str()).map(str::to_owned)
    });
    let project = match project {
        Some(project) if !project.is_empty() => project,
        _ => {
            let data = request(LOAD_URL, &token, "Bearer", Some(r#"{"metadata":{"ideType":"IDE_UNSPECIFIED","platform":"PLATFORM_UNSPECIFIED","pluginType":"GEMINI"}}"#), &[])?;
            data["cloudaicompanionProject"].as_str().filter(|s| !s.is_empty()).ok_or("Gemini CLI project unavailable")?.to_owned()
        }
    };
    let body = serde_json::json!({"project": project}).to_string();
    let data = request(URL, &token, "Bearer", Some(&body), &[])?;
    let meters = parse(&data, now);
    if meters.is_empty() { Err("Gemini CLI quota unavailable") } else { Ok(Usage { ts: crate::time::now(), meters, plan: None, balance: None }) }
}

fn stable_window(bucket: &Value) -> String {
    let duration = [&bucket["windowDuration"], &bucket["windowDuration"]["seconds"],
        &bucket["windowSeconds"], &bucket["quotaWindowSeconds"], &bucket["window"]["seconds"]]
        .into_iter().find_map(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.strip_suffix('s').unwrap_or(s).parse::<f64>().ok())))
        .filter(|n| n.is_finite() && *n > 0.0);
    let Some(seconds) = duration else { return "24시간".into(); };
    let days = seconds / crate::time::DAY;
    if (days - 7.0).abs() < 0.001 { return "주간".into(); }
    if (days - days.round()).abs() < 0.001 && (1.0..=9999.0).contains(&days) { return format!("{}일", days.round() as u32); }
    let hours = seconds / crate::time::HOUR;
    if (hours - hours.round()).abs() < 0.001 && (1.0..=9999.0).contains(&hours) { return format!("{}시간", hours.round() as u32); }
    "24시간".into()
}

fn parse(data: &Value, _now: f64) -> Vec<Meter> {
    let mut out = std::collections::BTreeMap::<String, Meter>::new();
    for bucket in data["buckets"].as_array().into_iter().flatten() {
        if bucket["tokenType"].as_str() != Some("REQUESTS") { continue; }
        let Some(model) = bucket["modelId"].as_str() else { continue };
        let family = if model.starts_with("gemini-") {
            if model.contains("flash-lite") || model.contains("lite") { "Gemini Lite" }
            else if model.contains("flash") { "Gemini Flash" }
            else if model.contains("pro") { "Gemini Pro" }
            else { "Gemini" }
        } else if model.starts_with("gemma-") { "Gemma" } else { continue };
        let reset = timestamp(&bucket["resetTime"]);
        let window = stable_window(bucket);
        if let Some(r) = bucket["remainingFraction"].as_f64() {
            let label = format!("{family} {window}");
            if let Some(m) = meter(&label, 1.0 - r, reset) {
                out.entry(label).and_modify(|seen| {
                    if m.ratio > seen.ratio || (m.ratio == seen.ratio && m.resets_at < seen.resets_at) { *seen = m.clone(); }
                }).or_insert(m);
            }
        }
    }
    out.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_local_oauth_and_quota_without_model_pii() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("oauth_creds.json"), r#"{"access_token":"secret","expiry_date":1790000000000}"#).unwrap();
        assert_eq!(credential(dir.path(), 1_780_000_000.0).unwrap(), "secret");
        assert!(credential(dir.path(), 1_800_000_000.0).is_err());
        let data = serde_json::json!({"buckets":[{"modelId":"gemini-3-pro","tokenType":"REQUESTS","remainingFraction":0.75,"resetTime":"2027-01-01T04:00:00Z"},{"modelId":"someone@example.com","tokenType":"REQUESTS","remainingFraction":0.1}]});
        let m = parse(&data, crate::time::parse_iso("2027-01-01T00:00:00Z").unwrap());
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].label, "Gemini Pro 24시간");
        assert_eq!(m[0].ratio, 0.25);
    }
    #[test]
    fn stable_windows_lite_and_duplicate_family() {
        let buckets = serde_json::json!([{"modelId":"gemini-2.5-pro","tokenType":"REQUESTS","remainingFraction":0.8,"resetTime":"2027-01-01T01:00:00Z"},
            {"modelId":"gemini-3-pro","tokenType":"REQUESTS","remainingFraction":0.2,"resetTime":"2027-01-01T02:00:00Z"},
            {"modelId":"gemini-2.5-flash-lite","tokenType":"REQUESTS","remainingFraction":0.5,"windowDuration":"18000s"}]);
        let data = serde_json::json!({"buckets":buckets});
        let first = parse(&data, 0.0);
        let later = parse(&data, 100_000.0);
        assert_eq!(first.iter().map(|m| (&m.label, m.ratio)).collect::<Vec<_>>(), later.iter().map(|m| (&m.label, m.ratio)).collect::<Vec<_>>());
        assert!(first.iter().any(|m| m.label == "Gemini Lite 5시간"));
        assert_eq!(first.iter().find(|m| m.label == "Gemini Pro 24시간").unwrap().ratio, 0.8);
        let mut reversed = buckets.as_array().unwrap().clone();
        reversed.reverse();
        let reversed = parse(&serde_json::json!({"buckets":reversed}), 0.0);
        assert_eq!(first.iter().map(|m| (&m.label, m.ratio)).collect::<Vec<_>>(), reversed.iter().map(|m| (&m.label, m.ratio)).collect::<Vec<_>>());
        assert_eq!(stable_window(&serde_json::json!({"windowDuration":{"seconds":"2592000"}})), "30일");
    }
}
