//! 계정 연결 준비 한 번 (백그라운드). CLI가 필요하면 설치 안내를 반환합니다.
//! 컨트롤러가 수명을 관리함.
use crate::{accounts, login};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

pub(crate) enum Destination {
    /// 기본 프로필이 이미 구독 계정으로 로그인됨 → 로그인 없이 바로 추가
    Existing {
        profile: PathBuf,
        program: Option<PathBuf>,
    },
    /// 공식 로그인 진행
    SignIn(PathBuf),
    NeedsCli,
}

pub(crate) struct Connection {
    pub provider: &'static str,
    pub account_id: Option<String>,
    result: mpsc::Receiver<Result<Destination, String>>,
    cancel: Arc<AtomicBool>,
    /// 진행 안내 (없으면 "계정 연결 준비 중")
    note: Option<String>,
}

impl Connection {
    pub fn restore(provider: &'static str, profile: PathBuf) -> std::io::Result<Self> {
        let (tx, result) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        std::thread::Builder::new().name("usagi-restore".into()).spawn(move || {
            let account: accounts::Account = serde_json::from_value(serde_json::json!({
                "id": profile.file_name().and_then(|name| name.to_str()).unwrap_or(provider),
                "provider": provider,
                "dir": profile,
            })).expect("profile account");
            let result = if login::status(&account).logged_in == Some(true) {
                Ok(Destination::Existing { profile, program: None })
            } else {
                Err(crate::tr!("보관된 프로필의 유효한 로그인 없음", "No usable sign-in in the archived profile").into())
            };
            let _ = tx.send(result);
        })?;
        Ok(Self { provider, account_id: None, result, cancel, note: None })
    }

    pub fn start(
        provider: &'static str,
        account_id: Option<String>,
        existing: &[accounts::Account],
        prefer_existing: bool,
    ) -> std::io::Result<Self> {
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, result) = mpsc::channel();
        let worker_cancel = cancel.clone();
        if matches!(provider, "copilot" | "cursor" | "grok" | "gemini" | "windsurf" | "jetbrains" | "kiro") {
            let profile = match provider {
                "copilot" => if cfg!(windows) {
                    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).map(|h| h.join("github-copilot"))
                } else { crate::logs::home_dir().map(|h| h.join(".config/github-copilot")) },
                "cursor" => crate::cursor::state_path().and_then(|p| p.parent().map(Path::to_path_buf)),
                "grok" => crate::logs::home_dir().map(|h| h.join(".grok")),
                "gemini" => crate::logs::home_dir().map(|h| h.join(".gemini")),
                "windsurf" | "jetbrains" | "kiro" => Some(crate::config::config_dir().join(format!("local-{provider}"))),
                _ => None,
            };
            let available = match provider {
                "copilot" => crate::copilot::has_credential() || login::cli_installed("copilot"),
                "cursor" => profile.as_ref().is_some_and(|p| p.join("state.vscdb").is_file()) || crate::cursor::has_credential(),
                "grok" => crate::grok::has_credential() || login::cli_installed("grok"),
                "gemini" => crate::gemini_cli::has_credential() || login::cli_installed("gemini"),
                "windsurf" | "jetbrains" => true,
                "kiro" => login::cli_installed("kiro"),
                _ => false,
            };
            let _ = tx.send(if available {
                profile.map(|profile| Destination::Existing { profile, program: None }).ok_or_else(|| "Local profile unavailable".into())
            } else { Ok(Destination::NeedsCli) });
            return Ok(Self { provider, account_id, result, cancel, note: None });
        }
        if provider == crate::antigravity::PROVIDER {
            // 로그인은 이 PC에 하나 (앱·CLI가 같이 씀): 카드도 하나이고 로그인된 계정을 따라감
            // 다시 로그인(카드의 로그인 버튼): 로그인 창(Antigravity 앱)을 열고 로그인하면 반영
            let renew = account_id.is_some();
            let taken = !renew && existing.iter().any(accounts::Account::is_antigravity);
            let wait_for_login = renew || (!prefer_existing && !taken);
            std::thread::Builder::new()
                .name("usagi-connect".into())
                .spawn(move || {
                    let _ = tx.send(if taken {
                        Err(crate::tr!(
                            "Antigravity는 계정 하나만 추가 가능 · 이 PC에 로그인된 계정 표시",
                            "Only one Antigravity account can be added · It shows the account signed in on this PC"
                        ).into())
                    } else {
                        antigravity_destination(wait_for_login, &worker_cancel)
                    });
                })?;
            let note = wait_for_login.then(|| if renew {
                crate::tr!("Antigravity 앱에서 로그인하면 자동 반영", "Sign in to the Antigravity app; the card updates automatically").into()
            } else {
                crate::tr!("Antigravity 앱에서 로그인하면 자동 추가", "Sign in to the Antigravity app; it is added automatically").into()
            });
            return Ok(Self { provider, account_id, result, cancel, note });
        }
        let default_profile = if prefer_existing && account_id.is_none() {
            match provider {
                "claude" => accounts::default_claude_dir(),
                "codex" => accounts::default_codex_dir(),
                _ => None,
            }
            .filter(|dir| {
                dir.is_dir()
                    && !existing.iter().any(|a| {
                        a.provider == provider && login::same_dir(&a.path(), Some(dir.clone()))
                    })
            })
        } else {
            None
        };
        std::thread::Builder::new()
            .name("usagi-connect".into())
            .spawn(move || {
                let _ = tx.send(resolve(provider, default_profile, &worker_cancel));
            })?;
        Ok(Self {
            provider,
            account_id,
            result,
            cancel,
            note: None,
        })
    }

    pub fn next(&self) -> Option<Result<Destination, String>> {
        match self.result.try_recv() {
            Ok(event) => Some(event),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(crate::tr!(
                "계정 연결 준비 중 오류",
                "Error while preparing the account connection"
            )
            .into())),
        }
    }

    /// 화면에 보일 진행 상황
    pub fn message(&self) -> String {
        self.note.clone().unwrap_or_else(|| crate::tr!("계정 연결 준비 중", "Preparing the account connection").into())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// 새 로그인을 기다리는 시간
const AGY_WAIT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Antigravity 카드 추가·다시 로그인 (카드는 하나, 이 PC에 로그인된 계정을 따라감).
/// - 기존 로그인 우선: 바로 추가 (앱이 꺼져 있거나 로그인 전이어도 됨)
/// - 새 로그인·다시 로그인: 실행 중인 앱이 이미 로그인돼 있으면 바로 추가.
///   아니면 로그인 창(Antigravity 앱)을 열고 앱이 로그인된 계정을 알려 주면 추가
///   (이미 로그인돼 있으면 앱이 켜지자마자, 로그인 전이면 로그인한 뒤).
///   열 앱이 없으면(CLI만 설치) 바로 추가하고, 로그아웃으로 알려진 경우만 로그인 방법 안내
///
/// 앱도 agy CLI도 없으면 설치 안내
fn antigravity_destination(wait_for_login: bool, cancel: &AtomicBool) -> Result<Destination, String> {
    let profile = crate::antigravity::data_dir().filter(|_| crate::antigravity::installed());
    let signed_out = crate::antigravity::last_signed_out();
    antigravity_destination_in(profile, wait_for_login, signed_out, cancel, crate::antigravity::current, crate::antigravity::open_app)
}

fn antigravity_destination_in(
    profile: Option<PathBuf>,
    wait_for_login: bool,
    signed_out: bool,
    cancel: &AtomicBool,
    current: impl Fn(&Path) -> crate::antigravity::Current,
    open_app: impl FnOnce() -> bool,
) -> Result<Destination, String> {
    use crate::antigravity::Current;
    let Some(profile) = profile else {
        return Ok(Destination::NeedsCli);
    };
    if !wait_for_login {
        return Ok(Destination::Existing { profile, program: None });
    }
    let signed_out = match current(&profile) {
        Current::User(..) => return Ok(Destination::Existing { profile, program: None }),
        Current::LoggedOut => true,
        Current::Off | Current::NoAnswer => signed_out,
    };
    if !open_app() {
        if !signed_out {
            return Ok(Destination::Existing { profile, program: None });
        }
        return Err(crate::tr!(
            "로그인 창을 열 Antigravity 앱 없음 · 앱을 설치하거나 터미널에서 agy를 실행해 로그인",
            "No Antigravity app to open the sign-in window · Install the app, or run agy in a terminal to sign in"
        ).into());
    }
    let deadline = std::time::Instant::now() + AGY_WAIT;
    loop {
        for _ in 0..10 {
            if cancel.load(Ordering::Relaxed) {
                return Err(crate::tr!("연결 취소", "Connection canceled").into());
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        if matches!(current(&profile), Current::User(..)) {
            return Ok(Destination::Existing { profile, program: None });
        }
        if std::time::Instant::now() >= deadline {
            return Err(crate::tr!(
                "로그인 대기 시간 초과 · Antigravity 앱에서 로그인한 뒤 다시 시도",
                "Timed out waiting for a sign-in · Sign in to the Antigravity app, then try again"
            ).into());
        }
    }
}

fn resolve(
    provider: &str,
    profile: Option<PathBuf>,
    cancel: &AtomicBool,
) -> Result<Destination, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err(crate::tr!("연결 취소", "Connection canceled").into());
    }
    if let Some(profile) = profile.as_ref().filter(|dir| login::has_file_session(provider, dir)) {
        return Ok(Destination::Existing {
            profile: profile.clone(),
            program: None,
        });
    }
    let programs = login::installed_programs(provider);
    if programs.is_empty() {
        return Ok(Destination::NeedsCli);
    }
    for program in programs {
        if cancel.load(Ordering::Relaxed) {
            return Err(crate::tr!("연결 취소", "Connection canceled").into());
        }
        if login::usable_program(provider, &program) {
            return Ok(
                match profile.filter(|_| login::has_subscription(provider, &program)) {
                    Some(profile) => Destination::Existing {
                        profile,
                        program: Some(program),
                    },
                    None => Destination::SignIn(program),
                },
            );
        }
    }
    let (cli, hint) = (login::cli_name(provider), login::install_hint(provider));
    Err(crate::tr!(
        format!("{cli} 실행 실패. {hint}"),
        format!("Failed to run {cli}. {hint}")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravity_has_one_card_that_can_be_added_with_the_app_closed() {
        // 앱이 꺼져 있는 빈 데이터 폴더 (실제 Antigravity 폴더는 건드리지 않음)
        let dir = tempfile::tempdir().unwrap();
        let idle = AtomicBool::new(false);
        use crate::antigravity::Current;
        let profile = || Some(dir.path().to_owned());
        // 앱을 열면 안 되는 경우에 열면 실패
        let never = || -> bool { panic!("로그인이 필요 없는데 앱을 엶") };
        let added = antigravity_destination_in(profile(), false, true, &idle, |_| Current::Off, never).unwrap();
        assert!(matches!(added, Destination::Existing { profile, program: None } if profile == dir.path()));
        assert!(matches!(antigravity_destination_in(None, false, false, &idle, |_| Current::Off, never), Ok(Destination::NeedsCli)));
        // 새 로그인: 실행 중인 앱이 이미 로그인돼 있으면 창 없이 바로 추가
        let user = || Current::User("me@example.com".into(), None);
        assert!(matches!(antigravity_destination_in(profile(), true, true, &idle, |_| user(), never), Ok(Destination::Existing { .. })));
        // 로그인 전인 앱: 로그인 창(앱)을 열고, 로그인하면 추가
        let opened = std::cell::Cell::new(false);
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let signs_in = |_: &Path| if asked.fetch_add(1, Ordering::Relaxed) == 0 { Current::LoggedOut } else { user() };
        let result = antigravity_destination_in(profile(), true, false, &idle, signs_in, || { opened.set(true); true });
        assert!(matches!(result, Ok(Destination::Existing { .. })) && opened.get());
        // 앱이 꺼져 있으면 앱을 열고, 켜진 앱이 계정을 알려 주면 추가 (이미 로그인돼 있던 경우)
        let opened = std::cell::Cell::new(false);
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let starts = |_: &Path| if asked.fetch_add(1, Ordering::Relaxed) == 0 { Current::Off } else { user() };
        let result = antigravity_destination_in(profile(), true, false, &idle, starts, || { opened.set(true); true });
        assert!(matches!(result, Ok(Destination::Existing { .. })) && opened.get());
        let canceled = AtomicBool::new(true);
        assert!(antigravity_destination_in(profile(), true, true, &canceled, |_| Current::Off, || true).is_err(), "기다리다 취소하면 끝남");
        // 열 앱이 없으면(CLI만) 바로 추가. 로그아웃으로 알려졌으면 로그인 방법 안내
        assert!(matches!(antigravity_destination_in(profile(), true, false, &idle, |_| Current::Off, || false), Ok(Destination::Existing { .. })));
        let result = antigravity_destination_in(profile(), true, false, &idle, |_| Current::LoggedOut, || false);
        assert!(result.is_err_and(|e| e.contains("agy")));
        // 이미 카드가 있으면 하나만 된다고 알림
        let card: accounts::Account = serde_json::from_value(serde_json::json!({
            "id": "antigravity-1", "provider": "antigravity", "dir": dir.path(),
        })).unwrap();
        let connection = Connection::start(crate::antigravity::PROVIDER, None, &[card], true).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let result = loop {
            if let Some(result) = connection.next() { break result; }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert!(result.is_err_and(|e| e.contains("하나만")));
    }

    #[test]
    fn connects_a_valid_existing_codex_file_before_checking_for_the_cli() {
        let profile = tempfile::tempdir().unwrap();
        let claims = format!(r#"{{"exp":{:.0}}}"#, crate::time::now() + 3600.0);
        let payload = crate::b64::encode(claims.as_bytes());
        let token = format!("header.{}.signature", payload.trim_end_matches('='));
        std::fs::write(
            profile.path().join("auth.json"),
            serde_json::json!({
                "auth_mode": "chatgpt",
                "tokens": { "access_token": token, "account_id": "workspace-fixture" }
            })
            .to_string(),
        )
        .unwrap();
        let result = resolve(
            "codex",
            Some(profile.path().to_owned()),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(
            matches!(result, Destination::Existing { profile: path, program: None, .. } if path == profile.path())
        );
    }
}
