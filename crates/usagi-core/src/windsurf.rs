//! Windsurf language server quota reader. Only the running local loopback server is contacted.
use crate::provider_quota::{self, Usage};
use serde_json::Value;
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const SERVICE: &str = "exa.language_server_pb.LanguageServerService/GetUserStatus";
static LOCAL: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(4)))
        .build()
        .new_agent()
});
static IDENTITY: Mutex<Option<(Option<String>, Option<String>)>> = Mutex::new(None);

pub(crate) fn identity() -> (Option<String>, Option<String>) {
    IDENTITY
        .lock()
        .ok()
        .and_then(|v| v.clone())
        .unwrap_or_default()
}

struct Server {
    pid: u32,
    csrf: String,
    explicit_port: Option<u16>,
    extension_port: Option<u16>,
}

#[cfg(windows)]
fn powershell(script: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let program = std::env::var_os("SystemRoot")
        .map(|root| {
            std::path::PathBuf::from(root)
                .join("System32/WindowsPowerShell/v1.0/powershell.exe")
        })
        .unwrap_or_else(|| "powershell.exe".into());
    let mut command = Command::new(program);
    command
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(0x0800_0000);
    command
}

fn capture(mut command: Command) -> Option<String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = command.spawn().ok()?;
    crate::login::capture_child_output(child, Duration::from_secs(6))
        .ok()
        .map(|(stdout, _)| stdout)
}

fn process_lines() -> Vec<String> {
    #[cfg(windows)]
    let command = powershell(
        r#"Get-CimInstance Win32_Process -Filter "Name LIKE 'language_server%'" | ForEach-Object { "$($_.ProcessId)`t$($_.CommandLine)" }"#,
    );
    #[cfg(not(windows))]
    let command = {
        let mut command = Command::new("ps");
        command.args(["-axo", "pid=,command="]);
        command
    };
    capture(command)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn argument<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    for (i, part) in parts.iter().enumerate() {
        if *part == name {
            return parts.get(i + 1).copied().map(|s| s.trim_matches('"'));
        }
        if let Some(value) = part.strip_prefix(name).and_then(|s| s.strip_prefix('=')) {
            return Some(value.trim_matches('"'));
        }
    }
    None
}

fn server(line: &str) -> Option<Server> {
    let line = line.trim_start();
    let split = line.find(char::is_whitespace)?;
    let pid = line[..split].parse::<u32>().ok().filter(|pid| *pid > 0)?;
    let command = line[split..].trim_start();
    if command.chars().any(char::is_control) {
        return None;
    }
    let lower = command.to_ascii_lowercase();
    if !lower.contains("language_server") || lower.contains("antigravity") {
        return None;
    }
    let ide = argument(command, "--ide_name").is_some_and(|v| v.eq_ignore_ascii_case("windsurf"));
    if !ide && !lower.contains("windsurf") {
        return None;
    }
    let csrf = argument(command, "--csrf_token")?.to_string();
    if csrf.is_empty() || csrf.len() > 256 || csrf.chars().any(char::is_control) {
        return None;
    }
    let extension_port = argument(command, "--extension_server_port")
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|port| *port > 0);
    let explicit_port = [
        "--port",
        "--http_port",
        "--server_port",
        "--lsp_port",
    ]
    .iter()
    .find_map(|flag| argument(command, flag).and_then(|s| s.parse::<u16>().ok()))
    .filter(|port| *port > 0 && Some(*port) != extension_port);
    Some(Server {
        pid,
        csrf,
        explicit_port,
        extension_port,
    })
}

fn listening_ports(output: &str, extension_port: Option<u16>) -> Vec<u16> {
    let mut ports = Vec::new();
    for token in output.split_whitespace() {
        let Some((address, port)) = token.rsplit_once(':') else {
            continue;
        };
        let address = address.trim_matches(['[', ']']);
        if !matches!(address, "127.0.0.1" | "0.0.0.0" | "::1" | "::" | "*") {
            continue;
        }
        let Some(port) = port.parse::<u16>().ok().filter(|port| *port > 0) else {
            continue;
        };
        if Some(port) != extension_port && !ports.contains(&port) {
            ports.push(port);
            if ports.len() == 16 {
                break;
            }
        }
    }
    ports
}

fn candidate_ports(server: &Server) -> Vec<u16> {
    if let Some(port) = server.explicit_port {
        return vec![port];
    }
    #[cfg(windows)]
    let command = powershell(&format!(
        "Get-NetTCPConnection -OwningProcess {} -State Listen -ErrorAction SilentlyContinue | Where-Object {{ $_.LocalAddress -in @('127.0.0.1','0.0.0.0','::1','::') }} | ForEach-Object {{ \"$($_.LocalAddress):$($_.LocalPort)\" }}",
        server.pid
    ));
    #[cfg(not(windows))]
    let command = {
        let mut command = Command::new("lsof");
        command.args([
            "-nP",
            "-a",
            "-iTCP",
            "-sTCP:LISTEN",
            "-p",
            &server.pid.to_string(),
        ]);
        command
    };
    listening_ports(&capture(command).unwrap_or_default(), server.extension_port)
}

fn rpc(server: &Server, port: u16, scheme: &str) -> Result<Value, &'static str> {
    let url = format!("{scheme}://127.0.0.1:{port}/{SERVICE}");
    let mut csrf = ureq::http::HeaderValue::from_str(&server.csrf)
        .map_err(|_| "Windsurf local server unavailable")?;
    csrf.set_sensitive(true);
    let mut response = LOCAL
        .post(&url)
        .header("Content-Type", "application/json")
        .header("Connect-Protocol-Version", "1")
        .header("X-Codeium-Csrf-Token", csrf)
        .send(r#"{"metadata":{"ideName":"windsurf","extensionName":"windsurf","locale":"en"}}"#)
        .map_err(|_| "Windsurf local server unavailable")?;
    match response.status().as_u16() {
        200 => {}
        401 | 403 => return Err("Windsurf sign-in required"),
        429 => return Err("Windsurf usage rate limited"),
        _ => return Err("Windsurf local server unavailable"),
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(512 * 1024)
        .read_to_vec()
        .map_err(|_| "Windsurf response unavailable")?;
    serde_json::from_slice(&bytes).map_err(|_| "Windsurf response unavailable")
}

fn number(v: &Value, name: &str) -> Option<f64> {
    v.get(name)
        .and_then(|n| n.as_f64().or_else(|| n.as_str()?.parse().ok()))
        .filter(|n| n.is_finite())
}

fn parse(value: &Value) -> Option<Usage> {
    let status = value.get("userStatus").unwrap_or(value);
    let field = |name: &str| {
        status
            .get(name)
            .or_else(|| status.get("userInfo").and_then(|v| v.get(name)))
            .and_then(Value::as_str)
            .filter(|s| s.len() <= 128 && !s.chars().any(char::is_control))
            .map(str::to_owned)
    };
    let email = field("email").filter(|s| s.contains('@'));
    let display = field("displayName");
    let plan_status = status.get("planStatus").unwrap_or(status);
    let plan = plan_status
        .get("planInfo")
        .and_then(|v| v.get("planName"))
        .and_then(Value::as_str)
        .filter(|s| s.len() <= 64 && !s.chars().any(char::is_control))
        .map(str::to_owned);
    let reset = plan_status
        .get("planEnd")
        .or_else(|| status.get("planEnd"))
        .and_then(provider_quota::timestamp);
    let mut meters = Vec::new();
    for (used_key, available_key, fallback_used, fallback_available, label) in [
        (
            "usedPromptCredits",
            "availablePromptCredits",
            "",
            "",
            "프롬프트 30일",
        ),
        (
            "usedFlowActionCredits",
            "availableFlowActionCredits",
            "usedFlexCredits",
            "availableFlexCredits",
            "플로우 30일",
        ),
    ] {
        let used = number(plan_status, used_key)
            .or_else(|| number(status, used_key))
            .or_else(|| number(plan_status, fallback_used))
            .or_else(|| number(status, fallback_used))
            .unwrap_or(0.0);
        let total = number(plan_status, available_key)
            .or_else(|| number(status, available_key))
            .or_else(|| number(plan_status, fallback_available))
            .or_else(|| number(status, fallback_available));
        if let Some(total) = total.filter(|t| *t > 0.0) {
            if used >= 0.0 {
                if let Some(meter) =
                    provider_quota::meter(label, (used / total).clamp(0.0, 1.0), reset)
                {
                    meters.push(meter);
                }
            }
        }
    }
    if meters.is_empty() {
        return None;
    }
    if let Ok(mut identity) = IDENTITY.lock() {
        *identity = Some((email, display));
    }
    Some(Usage {
        ts: crate::time::now(),
        meters,
        plan,
        balance: None,
    })
}

pub(crate) fn read_usage() -> Result<Usage, &'static str> {
    let servers: Vec<_> = process_lines()
        .iter()
        .filter_map(|line| server(line))
        .collect();
    if servers.is_empty() {
        return Err("Windsurf app closed");
    }
    let mut failure = "Windsurf local server unavailable";
    for server in servers {
        for port in candidate_ports(&server) {
            let value = rpc(&server, port, "https").or_else(|error| {
                if error == "Windsurf local server unavailable" {
                    rpc(&server, port, "http")
                } else {
                    Err(error)
                }
            });
            match value.and_then(|v| parse(&v).ok_or("Windsurf response unavailable")) {
                Ok(usage) => return Ok(usage),
                Err(error) if error != "Windsurf local server unavailable" => failure = error,
                Err(_) => {}
            }
        }
    }
    Err(failure)
}

pub(crate) fn available() -> bool {
    process_lines().iter().any(|line| server(line).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn process_must_be_windsurf_and_quota_is_bounded() {
        assert!(server(
            "321 /Antigravity/language_server --ide_name antigravity --random_port --extension_server_port 55555 --csrf_token secret"
        )
        .is_none());
        let parsed = server("123 /Windsurf/language_server --ide_name windsurf --random_port --extension_server_port 55555 --csrf_token secret").unwrap();
        assert_eq!(parsed.pid, 123);
        assert_eq!(parsed.explicit_port, None);
        assert_eq!(parsed.extension_port, Some(55555));
        assert_eq!(server("456 /Windsurf/language_server --ide_name windsurf --random_port --extension_server_port 55555 --port 55555 --csrf_token secret").unwrap().explicit_port, None);
        assert_eq!(server("789 /Windsurf/language_server --ide_name windsurf --port 43210 --csrf_token secret").unwrap().explicit_port, Some(43210));
        assert!(server("987 /Windsurf/language_server --ide_name windsurf --csrf_token bad\u{7}token").is_none());
        assert!(server("987 /Windsurf/language_server --ide_name windsurf --csrf_token \"bad\ttoken\"").is_none());
        assert!(server(&format!("987 /Windsurf/language_server --ide_name windsurf --csrf_token {}", "x".repeat(257))).is_none());
        let usage = parse(&serde_json::json!({"userStatus":{"planStatus":{"planInfo":{"planName":"Pro"},"usedPromptCredits":30,"availablePromptCredits":100,"usedFlowActionCredits":2,"availableFlowActionCredits":10,"planEnd":"2026-12-31T00:00:00Z"}}})).unwrap();
        assert_eq!(usage.meters[0].ratio, 0.3);
        assert_eq!(usage.meters[1].ratio, 0.2);
        let over_quota = parse(&serde_json::json!({"userStatus":{"usedPromptCredits":130,"availablePromptCredits":100}})).unwrap();
        assert_eq!(over_quota.meters[0].ratio, 1.0);
        assert!(parse(&serde_json::json!({"userStatus":{"availablePromptCredits":0}})).is_none());
    }

    #[test]
    fn listening_ports_are_loopback_only_and_exclude_extension_host() {
        let powershell = "127.0.0.1:55555\n0.0.0.0:54321\n::1:54322\n:::54323\n192.168.1.2:54324\n0.0.0.0:54321";
        assert_eq!(listening_ports(powershell, Some(55555)), [54321, 54322, 54323]);
        let lsof = "COMMAND PID USER FD TYPE DEVICE SIZE/OFF NODE NAME\nlanguage_server 123 user 8u IPv4 0t0 TCP 127.0.0.1:55555 (LISTEN)\nlanguage_server 123 user 9u IPv6 0t0 TCP [::1]:60001 (LISTEN)\nlanguage_server 123 user 10u IPv4 0t0 TCP *:60002 (LISTEN)\nlanguage_server 123 user 11u IPv4 0t0 TCP 192.168.1.2:60003 (LISTEN)";
        assert_eq!(listening_ports(lsof, Some(55555)), [60001, 60002]);
    }
}
