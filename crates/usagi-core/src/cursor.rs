//! Cursor quota from its local app login. Electron safeStorage is intentionally not decrypted.
use crate::engine::Meter;
use crate::provider_quota::{meter, request, timestamp, Usage};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

const URL: &str = "https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage";
pub const ENCRYPTED_TOKEN: &str = "Cursor 3.x encrypted local token is not read for security";

type CachedToken = (PathBuf, Option<SystemTime>, u64, Result<String, &'static str>);
static DB_TOKEN: LazyLock<Mutex<Option<CachedToken>>> = LazyLock::new(|| Mutex::new(None));

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CredentialState { Available, Encrypted, Missing }

pub(crate) fn credential_state() -> CredentialState {
    match local_token() {
        Ok(_) => CredentialState::Available,
        Err(ENCRYPTED_TOKEN) => CredentialState::Encrypted,
        Err(_) => CredentialState::Missing,
    }
}

fn db_token_with(cache: &Mutex<Option<CachedToken>>, path: &Path, read: impl FnOnce(&Path) -> Result<String, &'static str>) -> Result<String, &'static str> {
    let meta = std::fs::metadata(path).map_err(|_| "Cursor local token unavailable")?;
    let modified = meta.modified().ok();
    let len = meta.len();
    if let Ok(entry) = cache.lock() {
        if let Some((cached_path, cached_time, cached_len, result)) = entry.as_ref() {
            if cached_path == path && *cached_time == modified && *cached_len == len { return result.clone(); }
        }
    }
    let result = read(path);
    if let Ok(mut entry) = cache.lock() { *entry = Some((path.to_owned(), modified, len, result.clone())); }
    result
}

fn read_db_token(path: &Path) -> Result<String, &'static str> {
    for program in crate::login::installed_programs("sqlite3") {
        let mut cmd = crate::login::quiet_command(&program);
        cmd.arg("-readonly").arg(path).arg("SELECT value FROM ItemTable WHERE key='cursorAuth/accessToken' LIMIT 1;");
        if let Some(value) = crate::login::run_bounded_command(cmd, "", Duration::from_secs(3)) {
            let value = value.trim().trim_matches('"');
            if !value.is_empty() { return classify_token(value); }
        }
    }
    Err("Cursor local token unavailable")
}

pub(crate) fn state_path() -> Option<PathBuf> {
    #[cfg(windows)]
    { std::env::var_os("APPDATA").map(PathBuf::from).map(|p| p.join("Cursor/User/globalStorage/state.vscdb")) }
    #[cfg(target_os = "macos")]
    { crate::logs::home_dir().map(|p| p.join("Library/Application Support/Cursor/User/globalStorage/state.vscdb")) }
    #[cfg(not(any(windows, target_os = "macos")))]
    { crate::logs::home_dir().map(|p| p.join(".config/Cursor/User/globalStorage/state.vscdb")) }
}

fn classify_token(value: &str) -> Result<String, &'static str> {
    if value.starts_with("cursor-safe-storage:v1:") { return Err(ENCRYPTED_TOKEN); }
    if value.split('.').count() != 3 || value.len() < 20 || value.len() > 16_384 || value.chars().any(char::is_whitespace) {
        return Err("Cursor local token unavailable");
    }
    Ok(value.to_owned())
}

fn local_token() -> Result<String, &'static str> {
    if let Some(path) = state_path().filter(|p| p.is_file()) {
        match db_token_with(&DB_TOKEN, &path, read_db_token) {
            Ok(token) => return Ok(token),
            Err(ENCRYPTED_TOKEN) => return Err(ENCRYPTED_TOKEN),
            Err(_) => {}
        }
    }
    // Cursor Agent can keep its own local auth in a user-owned file.
    if let Some(home) = crate::logs::home_dir() {
        for path in [home.join(".cursor/cli-config.json"), home.join(".cursor/auth.json")] {
            let Ok(bytes) = crate::usage_http::read_bounded(&path) else { continue };
            let Ok(v) = serde_json::from_slice::<Value>(&bytes) else { continue };
            if let Some(token) = v["accessToken"].as_str().or_else(|| v["access_token"].as_str()) {
                return classify_token(token);
            }
        }
    }
    Err("Sign in to Cursor or install sqlite3 to read its local login")
}

pub(crate) fn has_credential() -> bool { credential_state() == CredentialState::Available }
pub(crate) fn encrypted_local_token() -> bool { credential_state() == CredentialState::Encrypted }
pub(crate) fn read_usage() -> Result<Usage, &'static str> {
    let token = local_token()?;
    let data = request(URL, &token, "Bearer", Some("{}"), &[("Connect-Protocol-Version", "1")])?;
    let meters = parse(&data);
    if meters.is_empty() { Err("Cursor quota unavailable") } else { Ok(Usage { ts: crate::time::now(), meters, plan: None, balance: None }) }
}

fn parse(data: &Value) -> Vec<Meter> {
    let usage = data.get("planUsage").unwrap_or(data);
    let reset = timestamp(&usage["billingCycleEnd"]).or_else(|| timestamp(&usage["periodEnd"]));
    [("totalPercentUsed", "Cursor 30일"), ("autoPercentUsed", "Auto 30일"), ("apiPercentUsed", "API 30일")]
        .into_iter().filter_map(|(key, label)| usage[key].as_f64().and_then(|p| meter(label, (p / 100.0).clamp(0.0, 1.0), reset))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unchanged_db_uses_cached_classification() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.vscdb");
        std::fs::write(&path, "one").unwrap();
        let cache = Mutex::new(None);
        let mut reads = 0;
        let first = db_token_with(&cache, &path, |_| { reads += 1; Err(ENCRYPTED_TOKEN) });
        let second = db_token_with(&cache, &path, |_| { reads += 1; Ok("unused".into()) });
        assert_eq!(first, Err(ENCRYPTED_TOKEN));
        assert_eq!(second, Err(ENCRYPTED_TOKEN));
        assert_eq!(reads, 1);
        std::fs::write(&path, "changed-size").unwrap();
        assert_eq!(db_token_with(&cache, &path, |_| { reads += 1; Ok("fresh".into()) }).as_deref(), Ok("fresh"));
        assert_eq!(reads, 2);
    }
    #[test]
    fn clamps_over_limit_percent() {
        let v = serde_json::json!({"planUsage":{"totalPercentUsed":125}});
        assert_eq!(parse(&v)[0].ratio, 1.0);
    }
    #[test]
    fn encrypted_token_is_never_read() {
        assert_eq!(classify_token("cursor-safe-storage:v1:abc"), Err(ENCRYPTED_TOKEN));
    }
    #[test]
    fn parses_connect_usage() {
        let v = serde_json::json!({"planUsage":{"totalPercentUsed":25,"autoPercentUsed":50,"apiPercentUsed":75,"billingCycleEnd":"2027-01-01T00:00:00Z"}});
        let m = parse(&v);
        assert_eq!(m.len(), 3);
        assert_eq!(m[1].ratio, 0.5);
        assert!(m.iter().all(|m| m.resets_at.is_some()));
    }
}
