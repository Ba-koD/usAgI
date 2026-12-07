//! 조회 기록 (설정 폴더의 `usagi.log`). 요청 제한 등 문제를 확인할 때 보는 짧은 기록.
//!
//! 개인정보는 남기지 않음: 이메일·이름·조직 ID·토큰·파일 경로·주소(URL)·서버 응답 내용·CLI 출력·오류 문구 없이
//! 시각, 계정 번호(`claude-1` 등), 조회 경로 이름, HTTP 상태, 대기 시간, 걸린 시간만.
//! 앱 패닉은 위치(크레이트 안 파일·줄)와 경로·주소·이메일·긴 낱말을 가린 문구 한 줄 ([`record_panic`]).
//! 512KB를 넘으면 `usagi.log.1`로 옮기고 새로 씀 (두 파일까지만 보관)

use std::cell::RefCell;
use std::fmt;
use std::io::Write as _;
use std::path::Path;
use std::sync::Mutex;

const FILE: &str = "usagi.log";
const OLD_FILE: &str = "usagi.log.1";
const MAX_BYTES: u64 = 512 * 1024;

static WRITE: Mutex<()> = Mutex::new(());

thread_local! {
    /// 이 스레드에서 확인 중인 계정 번호 (기록 줄에 붙음)
    static ACCOUNT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// 계정 확인 동안 기록 줄에 계정 번호를 붙임. 바깥쪽 확인이 정함 (`claude-1:api` → `claude-1`)
pub(crate) struct AccountScope(bool);

impl AccountScope {
    pub(crate) fn enter(key: &str) -> Self {
        let account = key.split(':').next().unwrap_or(key);
        Self(ACCOUNT.with(|current| {
            let mut current = current.borrow_mut();
            if current.is_some() {
                return false;
            }
            *current = Some(account.to_owned());
            true
        }))
    }
}

impl Drop for AccountScope {
    fn drop(&mut self) {
        if self.0 {
            ACCOUNT.with(|current| *current.borrow_mut() = None);
        }
    }
}

/// 한 줄 기록. 내용에는 개인정보를 넣지 않음 (위 설명)
pub(crate) fn record(event: fmt::Arguments<'_>) {
    // 테스트는 실제 설정 폴더에 쓰지 않음
    if cfg!(test) {
        return;
    }
    let account = ACCOUNT.with(|current| current.borrow().clone());
    let line = line(&jiff::ZonedDateTime::now(), account.as_deref(), event);
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    append(&crate::config::config_dir(), &line);
}

fn line(at: &jiff::ZonedDateTime, account: Option<&str>, event: fmt::Arguments<'_>) -> String {
    format!("{} {} {event}\n", at.strftime("%Y-%m-%d %H:%M:%S%:z"), account.unwrap_or("-"))
}

fn append(dir: &Path, line: &str) {
    let _ = (|| {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(FILE);
        if std::fs::metadata(&path).is_ok_and(|meta| meta.len() + line.len() as u64 > MAX_BYTES) {
            std::fs::rename(&path, dir.join(OLD_FILE))?;
        }
        std::fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(line.as_bytes())
    })();
}

/// HTTP 요청의 이름. 주소는 남기지 않음 (조직 ID가 들어가는 주소도 있음)
pub(crate) fn endpoint(url: &str) -> &'static str {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    if path.ends_with("/api/oauth/usage") {
        "claude-usage"
    } else if path.ends_with("/prepaid/credits") {
        "claude-prepaid"
    } else if path.ends_with("/wham/usage") {
        "codex-usage"
    } else if path.ends_with("/rate-limit-reset-credits") {
        "codex-refills"
    } else {
        "other"
    }
}

/// 패닉 기록 (앱의 패닉 처리기에서 부름). 위치는 크레이트 안 파일·줄만, 문구는 경로·주소·이메일·긴 낱말을 가린 한 줄
pub fn record_panic(info: &std::panic::PanicHookInfo<'_>) {
    if cfg!(test) {
        return;
    }
    let at = info.location().map_or_else(|| "?".to_owned(), |l| format!("{}:{}", short_location(l.file()), l.line()));
    let payload = info.payload();
    let message = payload.downcast_ref::<&str>().copied().or_else(|| payload.downcast_ref::<String>().map(String::as_str)).unwrap_or("");
    let account = ACCOUNT.try_with(|current| current.try_borrow().ok().and_then(|a| a.clone())).ok().flatten();
    let line = line(&jiff::ZonedDateTime::now(), account.as_deref(), format_args!("panic {at} {}", masked_message(message)));
    // 기록하던 중의 패닉이어도 멈추지 않게 잠금을 기다리지 않음
    let _guard = WRITE.try_lock().ok();
    append(&crate::config::config_dir(), &line);
}

/// 패닉 위치를 짧게: 작업 공간 파일은 상대 경로 그대로, 절대 경로(의존 크레이트·표준 라이브러리)는
/// 크레이트 폴더(`이름-버전`)부터, 없으면 파일 이름만. 빌드한 컴퓨터의 사용자 폴더 등은 남기지 않음
fn short_location(file: &str) -> String {
    let parts: Vec<&str> = file.split(['/', '\\']).filter(|part| !part.is_empty()).collect();
    let absolute = file.starts_with(['/', '\\']) || file.as_bytes().get(1) == Some(&b':');
    let start = if absolute { parts.iter().rposition(|part| crate_dir(part)).unwrap_or(parts.len().saturating_sub(1)) } else { 0 };
    parts[start..].join("/")
}

/// `ureq-3.2.1` 같은 크레이트 폴더 이름
fn crate_dir(part: &str) -> bool {
    part.rsplit_once('-').is_some_and(|(name, version)| {
        !name.is_empty()
            && version.split('.').count() == 3
            && version.split('.').all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// 패닉 문구를 한 줄로: 주소·이메일·경로·긴 낱말(토큰일 수 있음)은 가리고 200자까지
fn masked_message(message: &str) -> String {
    let words: Vec<&str> = message
        .split_whitespace()
        .map(|word| {
            if word.contains("://") {
                "<url>"
            } else if word.contains('@') {
                "<email>"
            } else if word.contains(['/', '\\']) {
                "<path>"
            } else if word.chars().count() > 40 {
                "<long>"
            } else {
                word
            }
        })
        .collect();
    let text = words.join(" ");
    match text.char_indices().nth(200) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text,
    }
}

/// 서버가 준 Retry-After 값: 숫자(초)만 그대로, 그 밖은 "date" (임의 글자를 남기지 않음)
pub(crate) fn retry_after_text(value: Option<&str>) -> String {
    match value.map(str::trim) {
        None => "none".into(),
        Some(value) if !value.is_empty() && value.len() <= 10 && value.bytes().all(|b| b.is_ascii_digit()) => value.into(),
        Some(_) => "date".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_carry_only_time_account_and_event() {
        let at: jiff::ZonedDateTime = "2026-12-03T22:49:42+09:00[Asia/Seoul]".parse().unwrap();
        assert_eq!(
            line(&at, Some("claude-1"), format_args!("http claude-usage 429")),
            "2026-12-03 22:49:42+09:00 claude-1 http claude-usage 429\n"
        );
        assert_eq!(line(&at, None, format_args!("x")), "2026-12-03 22:49:42+09:00 - x\n");
    }

    #[test]
    fn urls_are_reduced_to_names() {
        assert_eq!(endpoint("https://api.anthropic.com/api/oauth/usage?cedar_ember=1"), "claude-usage");
        assert_eq!(
            endpoint("https://api.anthropic.com/api/oauth/organizations/0e3c1b9a-0000-4000-8000-000000000000/prepaid/credits"),
            "claude-prepaid"
        );
        assert_eq!(endpoint("https://chatgpt.com/backend-api/wham/usage"), "codex-usage");
        assert_eq!(endpoint("https://example.com/private/path"), "other");
        assert_eq!(retry_after_text(Some(" 120 ")), "120");
        assert_eq!(retry_after_text(Some("Wed, 21 Oct 2015 07:28:00 GMT")), "date");
        assert_eq!(retry_after_text(None), "none");
    }

    #[test]
    fn account_scope_is_set_by_the_outer_check_only() {
        let current = || ACCOUNT.with(|a| a.borrow().clone());
        {
            let _outer = AccountScope::enter("claude-1");
            assert_eq!(current().as_deref(), Some("claude-1"));
            {
                let _inner = AccountScope::enter("claude-1:api");
                assert_eq!(current().as_deref(), Some("claude-1"));
            }
            assert_eq!(current().as_deref(), Some("claude-1"), "안쪽 확인이 끝나도 유지");
        }
        assert_eq!(current(), None);
        let _api = AccountScope::enter("codex-2:api");
        assert_eq!(current().as_deref(), Some("codex-2"));
    }

    #[test]
    fn panic_locations_drop_build_machine_folders() {
        assert_eq!(
            short_location(r"C:\Users\someone\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\ureq-3.2.1\src\unversioned\transport\mod.rs"),
            "ureq-3.2.1/src/unversioned/transport/mod.rs"
        );
        assert_eq!(short_location("/Users/someone/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/jiff-0.2.16/src/zoned.rs"), "jiff-0.2.16/src/zoned.rs");
        assert_eq!(short_location(r"crates\usagi-core\src\engine.rs"), "crates/usagi-core/src/engine.rs", "작업 공간 파일은 상대 경로 그대로");
        assert_eq!(short_location("/rustc/0ef1bc386/library/core/src/option.rs"), "option.rs", "크레이트 폴더가 없으면 파일 이름만");
        assert_eq!(short_location(r"C:\Users\someone\Desktop\main.rs"), "main.rs");
    }

    #[test]
    fn panic_messages_hide_paths_addresses_and_emails() {
        assert_eq!(
            masked_message("called `Result::unwrap()` on an Err value: \"C:\\\\Users\\\\Jane Doe\\\\x.json\" for me@example.com at https://api.example.com/v1"),
            "called `Result::unwrap()` on an Err value: <path> <path> for <email> at <url>"
        );
        assert_eq!(masked_message("uri scheme is https,\nprovider is NativeTls"), "uri scheme is https, provider is NativeTls", "한 줄로");
        assert_eq!(masked_message(&format!("token {}", "a".repeat(41))), "token <long>");
        let long = masked_message(&"가 ".repeat(150));
        assert!(long.ends_with('…') && long.chars().count() == 201);
    }

    #[test]
    fn rotates_after_the_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        // 다음 줄(6바이트)을 더하면 한도를 넘는 크기
        let big = "x".repeat(MAX_BYTES as usize - 3);
        append(dir.path(), &big);
        append(dir.path(), "first\n");
        assert_eq!(std::fs::read_to_string(dir.path().join(FILE)).unwrap(), "first\n");
        assert_eq!(std::fs::metadata(dir.path().join(OLD_FILE)).unwrap().len(), big.len() as u64);
        append(dir.path(), "second\n");
        assert_eq!(std::fs::read_to_string(dir.path().join(FILE)).unwrap(), "first\nsecond\n");
    }
}
