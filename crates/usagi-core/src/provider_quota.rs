//! Small read-only transport for locally authenticated quota providers.
use crate::engine::Meter;
use serde_json::Value;
use std::path::PathBuf;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Usage {
    pub ts: f64,
    pub meters: Vec<Meter>,
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default)]
    pub balance: Option<crate::bridge::Balance>,
}

pub(crate) fn saved_path(account_id: &str) -> PathBuf {
    let safe: String = account_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    crate::config::config_dir().join(format!("provider-usage-{safe}.json"))
}

pub(crate) fn save(account_id: &str, usage: &Usage) -> std::io::Result<()> {
    crate::config::write_json(&saved_path(account_id), usage)
}

pub(crate) fn load(account_id: &str) -> Option<Usage> {
    let bytes = crate::usage_http::read_bounded(&saved_path(account_id)).ok()?;
    let usage: Usage = serde_json::from_slice(&bytes).ok()?;
    (usage.ts.is_finite() && usage.meters.iter().all(|m| m.ratio.is_finite() && (0.0..=1.0).contains(&m.ratio))).then_some(usage)
}

pub(crate) fn timestamp(value: &Value) -> Option<f64> {
    value.as_f64().map(|n| if n > 1e12 { n / 1000.0 } else { n })
        .or_else(|| value.as_str().and_then(|s| crate::time::parse_iso(s).or_else(|| {
            (s.len() == 10 && s.bytes().all(|c| c.is_ascii_digit() || c == b'-'))
                .then(|| format!("{s}T00:00:00Z")).and_then(|s| crate::time::parse_iso(&s))
        })))
        .filter(|n| n.is_finite() && *n > 0.0)
}

pub(crate) fn meter(label: &str, ratio: f64, reset: Option<f64>) -> Option<Meter> {
    (ratio.is_finite() && (0.0..=1.0).contains(&ratio)).then(|| Meter {
        label: label.into(), ratio, resets_at: reset, exact: true, missing: false,
    })
}

pub(crate) fn usage_error(message: &'static str) -> crate::usage_retry::UsageError {
    use crate::usage_retry::UsageError;
    if message == "quota checks limited" {
        return UsageError::Limited(crate::tr!("조회 제한", "Quota checks limited").into());
    }
    let localized = match message {
        "invalid local credential" => crate::tr!("로컬 로그인 정보가 올바르지 않음", "Invalid local credential"),
        "quota service unavailable" => crate::tr!("사용량 서버에 연결할 수 없음", "Quota service unavailable"),
        "quota response unavailable" => crate::tr!("사용량 응답을 읽을 수 없음", "Quota response unavailable"),
        "sign in again" => crate::tr!("다시 로그인 필요", "Sign in again"),
        "Sign in with gh auth login" => crate::tr!("gh auth login으로 로그인 필요", "Sign in with gh auth login"),
        "Copilot quota unavailable" => crate::tr!("Copilot 사용량 없음", "Copilot quota unavailable"),
        "Cursor local token unavailable" => crate::tr!("Cursor 로컬 토큰 없음", "Cursor local token unavailable"),
        "Cursor 3.x encrypted local token is not read for security" => crate::tr!("Cursor 3.x 암호화 토큰은 보안상 직접 읽지 않음", "Cursor 3.x encrypted local token is not read for security"),
        "Sign in to Cursor or install sqlite3 to read its local login" => crate::tr!("Cursor에 로그인하거나 sqlite3 설치 필요", "Sign in to Cursor or install sqlite3 to read its local login"),
        "Cursor quota unavailable" => crate::tr!("Cursor 사용량 없음", "Cursor quota unavailable"),
        "Run gemini and sign in with Google" => crate::tr!("gemini를 실행해 Google에 로그인 필요", "Run gemini and sign in with Google"),
        "Gemini CLI login is invalid" => crate::tr!("Gemini CLI 로그인 정보가 올바르지 않음", "Gemini CLI login is invalid"),
        "Gemini CLI login expiry is unknown" => crate::tr!("Gemini CLI 로그인 만료 시각을 알 수 없음", "Gemini CLI login expiry is unknown"),
        "Gemini CLI login expired; run gemini to refresh it" => crate::tr!("Gemini CLI 로그인 만료; gemini로 갱신 필요", "Gemini CLI login expired; run gemini to refresh it"),
        "Gemini CLI project unavailable" => crate::tr!("Gemini CLI 프로젝트 없음", "Gemini CLI project unavailable"),
        "Gemini CLI quota unavailable" => crate::tr!("Gemini CLI 사용량 없음", "Gemini CLI quota unavailable"),
        "Grok OAuth is present; install Grok Build CLI to read billing" => crate::tr!("Grok OAuth가 있음; 청구 정보를 보려면 Grok Build CLI 설치 필요", "Grok OAuth is present; install Grok Build CLI to read billing"),
        "Install Grok Build CLI and run grok login" => crate::tr!("Grok Build CLI 설치 후 grok login 실행 필요", "Install Grok Build CLI and run grok login"),
        "Grok billing is unavailable through the local CLI" => crate::tr!("로컬 Grok CLI에서 청구 정보를 읽을 수 없음", "Grok billing is unavailable through the local CLI"),
        "Run grok login to see billing usage" => crate::tr!("청구 사용량을 보려면 grok login 실행 필요", "Run grok login to see billing usage"),
        "Windsurf app closed" => crate::tr!("Windsurf 앱 꺼짐", "Windsurf app closed"),
        "Windsurf local server unavailable" => crate::tr!("Windsurf 로컬 서버 응답 없음", "Windsurf local server unavailable"),
        "Windsurf response unavailable" => crate::tr!("Windsurf 사용량 응답 없음", "Windsurf usage response unavailable"),
        "Windsurf sign-in required" => crate::tr!("Windsurf 로그인 필요", "Windsurf sign-in required"),
        "JetBrains AI quota cache unavailable" => crate::tr!("JetBrains AI 사용량 캐시 없음", "JetBrains AI quota cache unavailable"),
        "Kiro CLI not installed" => crate::tr!("Kiro CLI 설치 필요", "Kiro CLI installation needed"),
        "Kiro CLI unavailable" => crate::tr!("Kiro CLI 실행 실패", "Kiro CLI unavailable"),
        "Kiro CLI timed out" => crate::tr!("Kiro CLI 응답 시간 초과", "Kiro CLI response timed out"),
        "Kiro sign-in required" => crate::tr!("Kiro 로그인 필요", "Kiro sign-in required"),
        "Kiro usage unavailable" => crate::tr!("Kiro 사용량 응답 없음", "Kiro usage unavailable"),
        "Kiro usage rate limited" | "Windsurf usage rate limited" => return UsageError::Limited(crate::tr!("조회 제한", "Quota checks limited").into()),
        _ => crate::tr!("사용량 조회 실패", "Quota check failed"),
    };
    UsageError::Failed(localized.into())
}

pub(crate) fn request(url: &str, token: &str, scheme: &str, body: Option<&str>, headers: &[(&str, &str)]) -> Result<Value, &'static str> {
    if token.is_empty() || token.len() > 16_384 || token.chars().any(char::is_control) { return Err("invalid local credential"); }
    let mut authorization = ureq::http::HeaderValue::from_str(&format!("{scheme} {token}"))
        .map_err(|_| "invalid local credential")?;
    authorization.set_sensitive(true);
    let result = crate::net::call(url, |proxy| {
        if let Some(body) = body {
            let mut req = crate::usage_http::CLIENT.post(url).config().proxy(proxy).build()
                .header("Authorization", authorization.clone()).header("Accept", "application/json")
                .header("Content-Type", "application/json").header("User-Agent", "usAgI");
            for &(name, value) in headers { req = req.header(name, value); }
            req.send(body)
        } else {
            let mut req = crate::usage_http::CLIENT.get(url).config().proxy(proxy).build()
                .header("Authorization", authorization.clone()).header("Accept", "application/json")
                .header("User-Agent", "usAgI");
            for &(name, value) in headers { req = req.header(name, value); }
            req.call()
        }
    });
    let mut response = result.map_err(|_| "quota service unavailable")?;
    match response.status().as_u16() {
        200 => {}
        401 | 403 => return Err("sign in again"),
        429 => return Err("quota checks limited"),
        _ => return Err("quota service unavailable"),
    }
    let bytes = response.body_mut().with_config().limit(256 * 1024).read_to_vec().map_err(|_| "quota response unavailable")?;
    serde_json::from_slice(&bytes).map_err(|_| "quota response unavailable")
}

#[cfg(test)]
mod tests {
    #[test]
    fn http_429_becomes_rate_limited_trouble() {
        let error = super::usage_error("quota checks limited");
        assert!(matches!(error, crate::usage_retry::UsageError::Limited(_)));
    }
}
