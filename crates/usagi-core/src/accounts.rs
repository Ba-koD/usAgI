//! 계정 = 공급자별 로컬 프로필 폴더. 로그인 정보는 저장하지 않습니다.
//!
//! - Claude: Claude Code 설정 폴더 (기본 ~/.claude, CLAUDE_CONFIG_DIR로 다른 프로필 가능)
//!   연결 가능한 계정은 그 폴더의 settings.json에 usAgI 상태 표시줄 브리지를 넣습니다.
//!   원래 쓰던 상태 표시줄이 있으면 지우지 않고 이어서 실행(chain)하고, 연결 해제 시 되돌립니다.
//! - Codex: Codex 홈 폴더 (기본 ~/.codex). 로그에 정확한 사용률이 있어 연결 과정이 필요 없습니다.

use crate::config::State;
use crate::logs::home_dir;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::sync::atomic::{AtomicU64, Ordering};

static CHANGES: Mutex<()> = Mutex::new(());

pub(crate) fn lock_changes() -> MutexGuard<'static, ()> {
    CHANGES.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn new_revision() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = (crate::time::now() * 1_000_000.0) as u64;
    let mut previous = LAST.load(Ordering::Relaxed);
    loop {
        let next = now.max(previous + 1);
        match LAST.compare_exchange_weak(previous, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(current) => previous = current,
        }
    }
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatuslineBackup {
    Missing,
    Present(serde_json::Value),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    /// "claude" | "codex" | "antigravity"
    pub provider: String,
    pub dir: String,
    #[serde(default)]
    pub label: String,
    /// 작업 표시줄 위젯에 표시
    #[serde(default = "yes")]
    pub show: bool,
    /// 연결 전에 쓰던 상태 표시줄 명령 (이어서 실행)
    #[serde(default)]
    pub chain: Option<String>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statusline_original: Option<StatuslineBackup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) identity: Option<crate::login::Identity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_hint: Option<String>,
}

impl Account {
    pub fn path(&self) -> PathBuf {
        let path = PathBuf::from(&self.dir);
        if !path.is_absolute() && path.parent() == Some(Path::new("profiles"))
            && path.file_name().is_some_and(|name| name == self.id.as_str())
        {
            return profiles_dir().join(&self.id);
        }
        path
    }
    pub fn is_claude(&self) -> bool {
        self.provider == "claude"
    }
    pub fn is_antigravity(&self) -> bool {
        self.provider == crate::antigravity::PROVIDER
    }

    pub fn usage_key(&self) -> String {
        if self.revision == 0 { self.id.clone() } else { format!("{}-r{}", self.id, self.revision) }
    }

    pub(crate) fn commit_usage(&self, write: impl FnOnce() -> std::io::Result<()>) -> Result<(), crate::usage_retry::UsageError> {
        let _guard = lock_changes();
        if load(&State::load()).iter().any(|current| {
            current.id == self.id && current.revision == self.revision
                && current.provider == self.provider && current.dir == self.dir
        }) {
            write().map_err(|error| crate::usage_retry::UsageError::Failed(crate::tr!(
                format!("사용량 저장 실패 ({error})"),
                format!("Could not save usage ({error})")
            )))?;
        }
        Ok(())
    }
}

pub fn default_claude_dir() -> Option<PathBuf> {
    if let Some(env) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        if let Some(first) = std::env::split_paths(&env).next() {
            return Some(first);
        }
    }
    home_dir().map(|h| h.join(".claude"))
}

pub fn default_codex_dir() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME").map(PathBuf::from).or_else(|| home_dir().map(|h| h.join(".codex")))
}

/// 등록한 계정. 처음엔 비어 있어요 (설정의 "+ 추가"로 공식 로그인해서 추가).
pub fn load(state: &State) -> Vec<Account> {
    entries(state).filter_map(parse_account).collect()
}

fn entries(state: &State) -> impl Iterator<Item = &serde_json::Value> {
    state.0.get("accounts").and_then(|v| v.as_array()).into_iter().flatten()
}

fn parse_account(value: &serde_json::Value) -> Option<Account> {
    let mut acc: Account = serde_json::from_value(value.clone()).ok()?;
    if acc.dir.is_empty() || !matches!(acc.provider.as_str(), "claude" | "codex" | crate::antigravity::PROVIDER | "copilot" | "cursor" | "grok" | "gemini" | "windsurf" | "jetbrains" | "kiro" | "openrouter" | "deepseek" | "kimi" | "zai") {
        return None;
    }
    if crate::api_keys::is_api_key(&acc.provider) && (acc.dir != "api-key" || !matches!(acc.key_mode.as_deref(), Some("secret" | "env"))) {
        return None;
    }
    if crate::api_keys::is_api_key(&acc.provider) {
        acc.key_hint = match (acc.key_mode.as_deref(), acc.key_hint.take()) {
            (Some("secret"), Some(hint)) if hint == "••••" || hint.strip_prefix('…').is_some_and(|tail| tail.len() == 4 && tail.is_ascii() && !tail.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace())) => Some(hint),
            _ => None,
        };
    }
    let path = acc.path();
    // Older portable versions stored absolute paths. Relocate only a missing
    // managed path when the matching profile already exists beside this app.
    let destination = profiles_dir().join(&acc.id);
    let moved = crate::config::is_portable() && path.is_absolute() && !path.exists()
        && path.ends_with(Path::new("data").join("profiles").join(&acc.id))
        && validate_managed_profile(&destination).is_ok();
    if moved || is_managed_path(&path) {
        acc.dir = if moved { destination } else { path }.to_string_lossy().into();
    }
    Some(acc)
}

pub(crate) fn has_unread_accounts(state: &State) -> bool {
    state.0.get("accounts").is_some_and(|v| !v.is_array())
        || entries(state).any(|value| parse_account(value).is_none())
}

pub fn save(state: &mut State, accounts: &[Account]) -> std::io::Result<()> {
    if state.0.get("accounts").is_some_and(|v| !v.is_array()) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "accounts is not a list"));
    }
    let mut updated = state.clone();
    let mut saved = entries(state).filter(|value| parse_account(value).is_none()).cloned().collect::<Vec<_>>();
    for account in accounts {
        let mut account = account.clone();
        if crate::api_keys::is_api_key(&account.provider) {
            account.key_hint = match (account.key_mode.as_deref(), account.key_hint.take()) {
                (Some("secret"), Some(hint)) if hint == "••••" || hint.strip_prefix('…').is_some_and(|tail| tail.len() == 4 && tail.is_ascii() && !tail.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace())) => Some(hint),
                _ => None,
            };
        }
        let path = account.path();
        if is_managed_path(&path) && path.file_name().is_some_and(|name| name == account.id.as_str()) {
            account.dir = format!("profiles/{}", account.id);
        }
        saved.push(serde_json::to_value(account)?);
    }
    updated.0.insert("accounts".into(), serde_json::Value::Array(saved));
    updated.try_save()?;
    *state = updated;
    Ok(())
}

/// usAgI가 계정마다 만드는 프로필 폴더 (CLAUDE_CONFIG_DIR / CODEX_HOME 로 씀)
pub fn profiles_dir() -> PathBuf {
    crate::config::config_dir().join("profiles")
}

/// usAgI가 만든 프로필인지 (지울 때 로그아웃 후 폴더도 정리).
/// 프로필 폴더 **바로 아래** 한 단계만 인정해요. 이 판정으로 폴더를 지우므로,
/// `..`가 섞였거나 이름만 비슷한 옆 폴더(`profiles2`)는 관리 대상이 아니에요.
pub fn is_managed(acc: &Account) -> bool {
    is_managed_path(&acc.path())
}

fn is_managed_path(p: &Path) -> bool {
    use std::path::Component;
    if p.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return false;
    }
    match (p.parent(), p.file_name()) {
        (Some(parent), Some(name)) => !name.is_empty() && parent == profiles_dir(),
        _ => false,
    }
}

pub(crate) fn validate_managed_profile(path: &Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let root = profiles_dir();
    if !is_managed_path(path) || !plain_directory(&root)? || !plain_directory(path)?
        || std::fs::canonicalize(path)?.parent() != Some(std::fs::canonicalize(root)?.as_path())
    {
        return Err(Error::from(ErrorKind::PermissionDenied));
    }
    Ok(())
}

pub(crate) fn delete_managed_profile(path: &Path) -> std::io::Result<()> {
    // Only remove the app-owned directory. Calling provider logout could also
    // clear a shared credential store.
    validate_managed_profile(path)?;
    std::fs::remove_dir_all(path)
}

fn plain_directory(path: &Path) -> std::io::Result<bool> {
    let meta = std::fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Ok(false);
        }
    }
    Ok(meta.is_dir())
}

const INACTIVE_MARKER: &str = ".usagi-inactive";

pub(crate) fn profile_is_marked(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir.join(INACTIVE_MARKER)).is_ok()
}

pub(crate) fn fallback_profile_available(dir: &Path) -> bool {
    dir.is_dir() && !profile_is_marked(dir)
}

/// Fresh or discarded sign-ins may not supply credentials to other cards.
pub(crate) fn mark_profile_inactive(dir: &Path) -> std::io::Result<bool> {
    validate_managed_profile(dir)?;
    match std::fs::File::create_new(dir.join(INACTIVE_MARKER)) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

pub(crate) fn unmark_profile(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(INACTIVE_MARKER));
}

pub(crate) fn managed_profiles(root: &Path) -> Vec<PathBuf> {
    if !plain_directory(root).unwrap_or(false) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut paths: Vec<_> = entries.filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            name.to_str().and_then(|name| name.split_once('-')).is_some_and(|(provider, suffix)| {
                matches!(provider, "claude" | "codex") && suffix.bytes().all(|b| b.is_ascii_digit())
                    && suffix.parse::<u64>().is_ok_and(|number| number > 0)
            })
        })
        .map(|entry| entry.path())
        .filter(|path| plain_directory(path).unwrap_or(false))
        .collect();
    paths.sort();
    paths
}

/// 이미 있는 프로필 폴더도 이 사용자 전용으로 (앱 시작 때 한 번)
pub fn protect_profiles() -> std::io::Result<()> {
    let base = profiles_dir();
    match plain_directory(&base) {
        Ok(true) if crate::private_dir::make_private(&base) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(_) => Err(std::io::ErrorKind::PermissionDenied.into()),
    }
}

/// 새 계정용 빈 프로필을 만들고 계정 항목을 돌려줌 (이어서 공식 로그인을 띄움)
pub fn create_profile(provider: &str, existing: &[Account]) -> std::io::Result<Account> {
    let base = profiles_dir();
    std::fs::create_dir_all(&base)?;
    if !plain_directory(&base)? {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    // 공식 CLI의 로그인 파일이 들어갈 자리: 이 사용자만 접근 (상위 폴더 권한을 물려받지 않게)
    protect_profiles()?;
    let id = new_id(provider, existing);
    let dir = base.join(&id);
    std::fs::create_dir(&dir)?;
    if let Err(e) = mark_profile_inactive(&dir) {
        let _ = std::fs::remove_dir(&dir);
        return Err(e);
    }
    #[cfg(unix)]
    if !crate::private_dir::make_private(&dir) {
        let _ = std::fs::remove_file(dir.join(INACTIVE_MARKER));
        let _ = std::fs::remove_dir(&dir);
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    Ok(Account { id, provider: provider.into(), dir: dir.to_string_lossy().into(), label: String::new(), show: true, chain: None, revision: new_revision(), statusline_original: None, identity: None, key_mode: None, key_hint: None })
}

pub fn new_id(provider: &str, existing: &[Account]) -> String {
    (1..)
        .map(|n| format!("{provider}-{n}"))
        .find(|id| !existing.iter().any(|a| &a.id == id) && !profiles_dir().join(id).exists())
        .expect("id")
}

// ------------------------------------------------------------------ Claude Code 연결

/// 상태 표시줄 명령 (Claude Code가 셸로 실행). 셸이 해석할 글자가 끼어들지 않게 따옴표로 감싸요.
/// - Windows: bash/cmd 둘 다 읽을 수 있게 큰따옴표 + 슬래시 경로
/// - 그 외: 작은따옴표 (경로에 `$`, 백틱, 공백이 있어도 그대로)
pub fn bridge_command(exe: &Path, account_id: &str) -> String {
    let id: String = account_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    let exe = exe.to_string_lossy();
    if cfg!(windows) {
        format!("\"{}\" statusline --account {id}", exe.replace('\\', "/").replace('"', ""))
    } else {
        format!("'{}' statusline --account {id}", exe.replace('\'', "'\\''"))
    }
}

/// 이 위치의 실행 파일을 상태 표시줄 명령으로 걸어도 되는지.
/// - Windows는 큰따옴표 안에서도 Git Bash가 `$(…)`·백틱·`$변수`를, cmd가 `%변수%`를 풀어 쓰므로 그런 글자가 든 경로는 걸지 않음
/// - 내려받기·임시 폴더의 exe는 걸지 않음: Claude Code가 상태 표시줄을 그릴 때마다 실행하는 경로라,
///   지워지거나 같은 이름의 다른 파일로 바뀌기 쉬운 곳이면 안 됨
pub fn linkable(exe: &Path) -> bool {
    link_blocker(exe).is_none()
}

fn link_blocker(exe: &Path) -> Option<String> {
    if crate::config::DEV_BUILD {
        return Some(dev_build_note());
    }
    if cfg!(windows) && exe.to_string_lossy().chars().any(|c| matches!(c, '$' | '`' | '%' | '"')) {
        return Some(crate::tr!("실행 파일 경로에 $ ` % 글자가 있어 연결 불가", "Can't link: the app path contains $, ` or %").into());
    }
    crate::location::transient(exe).map(|kind| kind.blocked(("Claude Code 실시간 연결", "the Claude Code live link")))
}

pub fn is_our_command(cmd: &str) -> bool {
    cmd.contains("statusline --account")
}

/// 상태 표시줄 명령에 적힌 usAgI 실행 파일 경로 ([`bridge_command`]의 반대)
fn bridge_exe(cmd: &str) -> Option<PathBuf> {
    let (exe, _) = cmd.rsplit_once(" statusline --account ")?;
    if let Some(path) = exe.strip_prefix('"').and_then(|e| e.strip_suffix('"')) {
        return Some(PathBuf::from(path));
    }
    let path = exe.strip_prefix('\'')?.strip_suffix('\'')?;
    Some(PathBuf::from(path.replace("'\\''", "'")))
}

/// 이 계정의 상태 표시줄에 걸린 usAgI 실행 파일이 없어졌는지 (옮기거나 지운 exe)
pub fn bridge_missing(acc: &Account) -> bool {
    // 개발 빌드는 실제 앱의 연결을 고치거나 되돌리지 않음
    !crate::config::DEV_BUILD
        && acc.is_claude()
        && read_settings(&settings_path(acc)).ok().is_some_and(|map| {
            statusline_command(&map)
                .filter(|cmd| owns_statusline(cmd, acc))
                .and_then(bridge_exe)
                .is_some_and(|exe| !exe.is_file())
        })
}

fn statusline_command(map: &serde_json::Map<String, serde_json::Value>) -> Option<&str> {
    map.get("statusLine")?.get("command")?.as_str()
}

fn owns_statusline(cmd: &str, acc: &Account) -> bool {
    cmd.rsplit_once(" statusline --account ").is_some_and(|(exe, id)| {
        let same = id == acc.id || id.strip_prefix(acc.id.as_str()).and_then(|tail| tail.strip_prefix("-r"))
            .is_some_and(|revision| revision.parse::<u64>().is_ok());
        same && exe.starts_with(['"', '\'']) && exe.ends_with(['"', '\''])
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum Link {
    /// usAgI 브리지가 들어가 있음
    Linked,
    /// 아직 연결 안 함
    NotLinked,
    /// 폴더나 settings.json이 없음/깨짐
    Missing(String),
}

/// 개발 빌드는 Claude Code settings.json을 읽기만 함 (실제 앱이 건 상태 표시줄을 바꾸지 않게)
fn dev_build_note() -> String {
    crate::tr!("개발 빌드라 Claude Code 설정을 바꾸지 않음", "Dev build: Claude Code settings are left unchanged").into()
}

fn settings_path(acc: &Account) -> PathBuf {
    acc.path().join("settings.json")
}

fn read_settings(path: &Path) -> std::io::Result<serde_json::Map<String, serde_json::Value>> {
    match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(Default::default()),
        Ok(text) => serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .ok_or_else(|| std::io::Error::other(crate::tr!("settings.json 형식 읽기 실패", "settings.json could not be parsed"))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(e),
    }
}

fn write_settings(
    path: &Path,
    map: &serde_json::Map<String, serde_json::Value>,
) -> std::io::Result<()> {
    use std::io::Write;
    if crate::config::DEV_BUILD {
        return Err(std::io::Error::other(dev_build_note()));
    }
    let text = serde_json::to_string_pretty(map).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.usagi-tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    // 원래 파일의 권한을 그대로 (사용자가 0600으로 좁혀 둔 settings.json을 넓히지 않게). 만들 때부터 그 권한으로
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mode = match std::fs::metadata(path) {
            Ok(meta) => meta.permissions().mode() & 0o777,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0o600,
            Err(error) => return Err(error),
        };
        options.mode(mode);
    }
    // Windows에서는 임시 파일의 DACL을 적용하기 전까지 다른 프로세스가 핸들을 열지 못하게 한다.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_WRITE, WRITE_DAC};
        options
            .share_mode(0)
            .access_mode(FILE_GENERIC_WRITE | WRITE_DAC);
    }
    let mut file = options.open(&tmp)?;
    let result = (|| {
        #[cfg(windows)]
        protect_windows_settings(path, &file)?;
        file.write_all((text + "\n").as_bytes())?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// 새 파일에는 내용이 들어가기 전에 원본의 실제 DACL을 복사한다. 상속은 고정해
/// 부모 폴더의 더 넓은 ACL이 교체 파일에 추가되지 않게 한다.
#[cfg(windows)]
fn protect_windows_settings(original: &Path, target: &std::fs::File) -> std::io::Result<()> {
    let Some(source) = open_windows_settings_source(original)? else {
        // 아직 settings.json이 없다면 새 파일은 이 사용자 전용으로 만든다.
        return crate::private_dir::protect_new_file(target);
    };
    copy_windows_settings_acl(&source, target)
}

#[cfg(windows)]
fn open_windows_settings_source(path: &Path) -> std::io::Result<Option<std::fs::File>> {
    use std::io::{Error, ErrorKind};
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    let mut options = std::fs::OpenOptions::new();
    options.read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if metadata.file_attributes() & 0x400 != 0 || !metadata.is_file() {
        return Err(Error::from(ErrorKind::PermissionDenied));
    }
    Ok(Some(file))
}

#[cfg(windows)]
fn copy_windows_settings_acl(source: &std::fs::File, target: &std::fs::File) -> std::io::Result<()> {
    use std::io::Error;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        GetSecurityInfo, SetSecurityInfo, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    };
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let status = unsafe {
        GetSecurityInfo(
            source.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 {
        return Err(Error::from_raw_os_error(status as i32));
    }
    let status = unsafe {
        SetSecurityInfo(
            target.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            dacl,
            null_mut(),
        )
    };
    unsafe { LocalFree(descriptor.cast()) };
    if status == 0 {
        Ok(())
    } else {
        Err(Error::from_raw_os_error(status as i32))
    }
}

#[cfg(windows)]
fn back_up_windows_settings(original: &Path, backup: &Path) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_WRITE, WRITE_DAC};
    let mut source = open_windows_settings_source(original)?.ok_or(std::io::ErrorKind::NotFound)?;
    let mut options = std::fs::OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .share_mode(0)
        .access_mode(FILE_GENERIC_WRITE | WRITE_DAC);
    let mut target = options.open(backup)?;
    let result = (|| {
        copy_windows_settings_acl(&source, &target)?;
        std::io::copy(&mut source, &mut target)?;
        Ok(())
    })();
    drop(target);
    if result.is_err() {
        let _ = std::fs::remove_file(backup);
    }
    result
}

pub fn link_state(acc: &Account) -> Link {
    if !acc.path().is_dir() {
        return Link::Missing(crate::tr!("폴더 없음", "Folder not found").into());
    }
    // 개발 빌드: 같은 계정 ID로 실제 앱이 건 연결을 내 것으로 보지 않음 (계정을 지울 때 되돌리려 하지 않게)
    if crate::config::DEV_BUILD {
        return Link::NotLinked;
    }
    match read_settings(&settings_path(acc)) {
        Ok(map) => {
            if statusline_command(&map).is_some_and(|cmd| owns_statusline(cmd, acc)) {
                Link::Linked
            } else {
                Link::NotLinked
            }
        }
        Err(e) => Link::Missing(e.to_string()),
    }
}

/// 아직 연결하지 않았거나 기존 브리지의 실행 명령을 갱신해야 하는지.
pub fn needs_link(acc: &Account, exe: &Path) -> bool {
    if !acc.is_claude() || !acc.path().is_dir() || !linkable(exe) {
        return false;
    }
    match read_settings(&settings_path(acc)) {
        Ok(map) => match statusline_command(&map) {
            Some(cmd) if is_our_command(cmd) => owns_statusline(cmd, acc) && cmd != bridge_command(exe, &acc.usage_key()),
            _ => true,
        },
        Err(_) => false,
    }
}

/// Claude Code 프로필에 브리지를 넣습니다. 처음 한 번은 settings.json을 백업합니다.
pub fn link(acc: &mut Account, exe: &Path) -> std::io::Result<()> {
    if let Some(reason) = link_blocker(exe) {
        return Err(std::io::Error::other(reason));
    }
    let path = settings_path(acc);
    let mut map = read_settings(&path)?;
    let backup = acc.path().join("settings.json.usagi-backup");
    if path.exists() && !backup.exists() {
        #[cfg(windows)]
        back_up_windows_settings(&path, &backup)?;
        #[cfg(not(windows))]
        std::fs::copy(&path, &backup)?;
    }
    let original = (!statusline_command(&map).is_some_and(|cmd| owns_statusline(cmd, acc)))
        .then(|| {
            let value = map.get("statusLine").cloned().map_or(StatuslineBackup::Missing, StatuslineBackup::Present);
            (value, statusline_command(&map).map(str::to_owned))
        });
    if statusline_command(&map).is_some_and(|cmd| is_our_command(cmd) && !owns_statusline(cmd, acc)) {
        return Err(std::io::Error::other(crate::tr!("다른 usAgI 계정의 실시간 연결 사용 중", "Live link in use by another usAgI account")));
    }
    map.insert(
        "statusLine".into(),
        serde_json::json!({ "type": "command", "command": bridge_command(exe, &acc.usage_key()), "padding": 0 }),
    );
    write_settings(&path, &map)?;
    if let Some((original, command)) = original {
        acc.statusline_original = Some(original);
        acc.chain = command;
    }
    Ok(())
}

/// 연결 해제: 원래 상태 표시줄로 되돌리거나 항목을 지웁니다.
pub fn unlink(acc: &mut Account) -> std::io::Result<()> {
    unlink_with_backup(acc).map(|_| ())
}

pub(crate) struct UnlinkedStatusline {
    bridge: serde_json::Value,
    restored: Option<serde_json::Value>,
}

pub(crate) fn unlink_with_backup(acc: &mut Account) -> std::io::Result<Option<UnlinkedStatusline>> {
    let path = settings_path(acc);
    let mut map = read_settings(&path)?;
    let backup = if statusline_command(&map).is_some_and(|cmd| owns_statusline(cmd, acc)) {
        let bridge = map["statusLine"].clone();
        let restored = original_statusline(acc);
        if let Some(value) = &restored {
            map.insert("statusLine".into(), value.clone());
        } else {
            map.remove("statusLine");
        }
        write_settings(&path, &map)?;
        Some(UnlinkedStatusline { bridge, restored })
    } else {
        None
    };
    acc.chain = None;
    acc.statusline_original = None;
    Ok(backup)
}

impl UnlinkedStatusline {
    pub(crate) fn rollback(self, acc: &Account) -> std::io::Result<()> {
        let path = settings_path(acc);
        let mut map = read_settings(&path)?;
        if map.get("statusLine") != self.restored.as_ref() {
            return Err(std::io::Error::other(crate::tr!("상태 표시줄 설정이 별도로 변경됨", "Status line settings changed separately")));
        }
        map.insert("statusLine".into(), self.bridge);
        write_settings(&path, &map)
    }
}

fn original_statusline(acc: &Account) -> Option<serde_json::Value> {
    if let Some(original) = &acc.statusline_original {
        return match original {
            StatuslineBackup::Present(value) => Some(value.clone()),
            StatuslineBackup::Missing => None,
        };
    }
    let backup = read_settings(&acc.path().join("settings.json.usagi-backup")).ok();
    backup.and_then(|mut map| {
        (statusline_command(&map) == acc.chain.as_deref()).then(|| map.remove("statusLine")).flatten()
    }).or_else(|| acc.chain.as_ref().map(|command| serde_json::json!({ "type": "command", "command": command })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn dacl_sddl(path: &Path) -> String {
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::null_mut;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
            SE_FILE_OBJECT,
        };
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        let status = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(status, 0);
        let mut string = null_mut();
        let mut len = 0;
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                1,
                DACL_SECURITY_INFORMATION,
                &mut string,
                &mut len,
            )
        };
        assert_ne!(ok, 0);
        let result =
            String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(string, len as usize) });
        unsafe { LocalFree(string.cast()) };
        unsafe { LocalFree(descriptor.cast()) };
        result
    }

    #[test]
    fn malformed_and_legacy_entries_survive_a_valid_account_edit() {
        use serde_json::json;
        let invalid = json!({"id": "claude-2", "dir": 123});
        let legacy = json!({"id": "browser-1", "provider": "claude", "dir": ""});
        let mut state = State::default();
        state.0.insert("accounts".into(), json!([
            {"id": "claude-1", "provider": "claude", "dir": "fixture"},
            invalid, legacy
        ]));
        let mut list = load(&state);
        assert_eq!(list.len(), 1);
        list[0].label = "Edited".into();
        save(&mut state, &list).unwrap();
        let rows = state.0["accounts"].as_array().unwrap();
        assert!(rows.contains(&invalid));
        assert!(rows.contains(&legacy));
        assert_eq!(load(&state)[0].label, "Edited");
    }

    #[test]
    fn load_accepts_all_seven_provider_ids() {
        let mut state = State::default();
        let ids = ["claude", "codex", "antigravity", "copilot", "cursor", "grok", "gemini", "windsurf", "jetbrains", "kiro"];
        state.0.insert("accounts".into(), serde_json::Value::Array(ids.iter().map(|id| serde_json::json!({
            "id": format!("{id}-1"), "provider": id, "dir": format!("fixture/{id}"),
        })).collect()));
        let loaded = load(&state);
        assert_eq!(loaded.len(), ids.len());
        assert!(loaded.iter().zip(ids).all(|(account, id)| account.provider == id));
    }

    #[test]
    fn managed_means_direct_child_of_profiles_dir() {
        let acc = |dir: PathBuf| Account { id: "codex-2".into(), provider: "codex".into(), dir: dir.to_string_lossy().into(), label: String::new(), show: true, chain: None, revision: 0, statusline_original: None, identity: None, key_mode: None, key_hint: None };
        let base = profiles_dir();
        assert!(is_managed(&acc(base.join("codex-2"))));
        assert!(!is_managed(&acc(base.clone())), "프로필 폴더 자체");
        assert!(!is_managed(&acc(base.join("a").join("b"))), "두 단계 아래");
        assert!(!is_managed(&acc(base.join("..").join("..").join("Documents"))), ".. 로 빠져나감");
        assert!(!is_managed(&acc(base.join("codex-2").join("..").join("..").join("x"))));
        let sibling = PathBuf::from(format!("{}2", base.to_string_lossy())).join("x");
        assert!(!is_managed(&acc(sibling)), "이름만 비슷한 옆 폴더");
        assert!(!is_managed(&acc(PathBuf::from("relative"))));
    }

    #[test]
    fn explicit_delete_only_removes_the_managed_profile() {
        let root = profiles_dir();
        std::fs::create_dir_all(&root).unwrap();
        let managed = tempfile::tempdir_in(&root).unwrap();
        let external = tempfile::tempdir().unwrap();
        std::fs::write(managed.path().join("history"), "test").unwrap();
        std::fs::write(external.path().join("history"), "keep").unwrap();
        assert!(delete_managed_profile(external.path()).is_err());
        assert!(external.path().join("history").exists());
        delete_managed_profile(managed.path()).unwrap();
        assert!(!managed.path().exists());
    }

    #[test]
    fn paths_with_shell_characters_are_not_linked_on_windows() {
        assert!(linkable(Path::new(if cfg!(windows) { r"C:\Program Files\usAgI\usagi.exe" } else { "/Applications/usAgI.app/Contents/MacOS/usAgI" })));
        for bad in [r"C:\Tools\$(calc)\usagi.exe", r"C:\Tools\`x`\usagi.exe", r"C:\Tools\%TEMP%\usagi.exe"] {
            assert_eq!(linkable(Path::new(bad)), !cfg!(windows), "{bad}");
        }
    }

    #[test]
    fn executables_in_temporary_folders_are_not_linked() {
        let exe = tempfile::NamedTempFile::new().unwrap();
        assert!(!linkable(exe.path()), "임시 폴더의 exe");
        let mut acc = Account { id: "claude-1".into(), provider: "claude".into(), dir: String::new(), label: String::new(), show: true, chain: None, revision: 0, statusline_original: None, identity: None, key_mode: None, key_hint: None };
        let error = link(&mut acc, exe.path()).unwrap_err().to_string();
        // 다른 테스트가 잠시 영어로 바꿀 수 있어 두 언어 모두 허용
        assert!(error.contains("임시 폴더") || error.contains("temporary folder"), "{error}");
    }

    #[test]
    fn bridge_exe_reads_the_quoted_path_back() {
        let exe = if cfg!(windows) { r"C:\Program Files\it's usAgI\usagi.exe" } else { "/Applications/us $(x)'AgI/usAgI" };
        let read = bridge_exe(&bridge_command(Path::new(exe), "claude-1-r5")).unwrap();
        assert_eq!(read, PathBuf::from(if cfg!(windows) { "C:/Program Files/it's usAgI/usagi.exe" } else { exe }));
        assert_eq!(bridge_exe("~/.claude/mine.sh"), None);
        assert_eq!(bridge_exe("usagi statusline --account claude-1"), None, "따옴표 없는 명령은 usAgI가 건 것이 아님");
    }

    #[test]
    fn detects_a_bridge_whose_executable_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let app = tempfile::tempdir().unwrap();
        let acc = Account { id: "claude-1".into(), provider: "claude".into(), dir: dir.path().to_string_lossy().into(), label: String::new(), show: true, chain: None, revision: 0, statusline_original: None, identity: None, key_mode: None, key_hint: None };
        let write = |exe: &Path| {
            let settings = serde_json::json!({ "statusLine": { "type": "command", "command": bridge_command(exe, &acc.usage_key()) } });
            std::fs::write(dir.path().join("settings.json"), settings.to_string()).unwrap();
        };
        let exe = app.path().join(if cfg!(windows) { "usagi.exe" } else { "usagi" });
        std::fs::write(&exe, "").unwrap();
        write(&exe);
        assert!(!bridge_missing(&acc));
        std::fs::remove_file(&exe).unwrap();
        assert!(bridge_missing(&acc));
        assert!(!bridge_missing(&Account { id: "claude-2".into(), ..acc.clone() }), "다른 계정의 브리지");
        std::fs::write(dir.path().join("settings.json"), r#"{"statusLine":{"type":"command","command":"~/.claude/mine.sh"}}"#).unwrap();
        assert!(!bridge_missing(&acc), "usAgI가 건 명령이 아님");
    }

    #[test]
    fn bridge_command_is_quoted() {
        let cmd = bridge_command(Path::new(if cfg!(windows) { r"C:\Program Files\usAgI\usagi.exe" } else { "/Applications/us $(x)'AgI/usAgI" }), "claude-1; rm -rf ~");
        assert!(cmd.ends_with(" statusline --account claude-1rm-rf"), "{cmd}");
        assert!(is_our_command(&cmd));
        if cfg!(windows) {
            assert!(cmd.starts_with("\"C:/Program Files/usAgI/usagi.exe\" "));
        } else {
            assert!(cmd.starts_with("'/Applications/us $(x)'\\''AgI/usAgI' "), "{cmd}");
        }
    }

    #[test]
    fn link_and_unlink_preserve_other_settings_and_chain() {
        let dir = std::env::temp_dir().join(format!("usagi-acc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("settings.json"),
            r#"{"model":"opus","statusLine":{"type":"command","command":"~/.claude/mine.sh"},"zeta":1}"#,
        )
        .unwrap();
        let mut acc = Account {
            id: "claude-1".into(),
            provider: "claude".into(),
            dir: dir.to_string_lossy().into(),
            label: String::new(),
            show: true,
            chain: None,
            revision: 0,
            statusline_original: None,
            identity: None, key_mode: None, key_hint: None,
        };
        assert_eq!(link_state(&acc), Link::NotLinked);
        link(&mut acc, Path::new(if cfg!(windows) { r"C:\Apps\usagi.exe" } else { "/Apps/usagi" })).unwrap();
        assert_eq!(link_state(&acc), Link::Linked);
        assert_eq!(acc.chain.as_deref(), Some("~/.claude/mine.sh"));
        let text = std::fs::read_to_string(dir.join("settings.json")).unwrap();
        // 따옴표는 플랫폼마다 다름 (Windows 큰따옴표, 그 외 작은따옴표)
        let quoted = if cfg!(windows) { r#""C:/Apps/usagi.exe\" statusline --account claude-1"# } else { "'/Apps/usagi' statusline --account claude-1" };
        assert!(text.contains(quoted), "{text}");
        // 다른 설정과 순서 유지
        assert!(text.find("\"model\"").unwrap() < text.find("\"zeta\"").unwrap());
        assert!(dir.join("settings.json.usagi-backup").exists());

        // 이미 같은 명령이면 다시 걸 필요 없음, exe 위치가 바뀌면 다시 걸어야 함 (원래 상태 표시줄은 그대로 기억)
        let exe = Path::new(if cfg!(windows) { r"C:\Apps\usagi.exe" } else { "/Apps/usagi" });
        assert!(!needs_link(&acc, exe));
        let other = Account { id: "claude-2".into(), ..acc.clone() };
        assert!(!needs_link(&other, exe), "다른 계정의 브리지는 건드리지 않음");
        let moved = Path::new(if cfg!(windows) { r"D:\Tools\usagi.exe" } else { "/Tools/usagi" });
        assert!(needs_link(&acc, moved));
        link(&mut acc, moved).unwrap();
        assert!(!needs_link(&acc, moved));
        assert_eq!(acc.chain.as_deref(), Some("~/.claude/mine.sh"));

        unlink(&mut acc).unwrap();
        let text = std::fs::read_to_string(dir.join("settings.json")).unwrap();
        assert!(text.contains("~/.claude/mine.sh"));
        assert_eq!(link_state(&acc), Link::NotLinked);
        assert!(needs_link(&acc, exe));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn settings_replacement_and_backup_keep_a_restricted_dacl() {
        let dir = tempfile::tempdir().unwrap();
        crate::private_dir::open_to_everyone(dir.path());
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"env":{"TOKEN":"fixture"}}"#).unwrap();
        assert!(crate::private_dir::make_private(&path));
        let original_dacl = dacl_sddl(&path);
        let mut account = Account {
            id: "claude-test".into(),
            provider: "claude".into(),
            dir: dir.path().to_string_lossy().into(),
            label: String::new(),
            show: true,
            chain: None,
            revision: 0,
            statusline_original: None,
            identity: None, key_mode: None, key_hint: None,
        };
        link(&mut account, Path::new(r"C:\Apps\usagi.exe")).unwrap();
        let backup = dir.path().join("settings.json.usagi-backup");
        assert_eq!(dacl_sddl(&path), original_dacl, "교체한 설정 파일의 DACL");
        assert_eq!(dacl_sddl(&backup), original_dacl, "원본 설정 백업의 DACL");
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            r#"{"env":{"TOKEN":"fixture"}}"#
        );
        unlink(&mut account).unwrap();
        assert_eq!(dacl_sddl(&path), original_dacl, "연결 해제 후 DACL");
    }

    #[cfg(windows)]
    #[test]
    fn new_settings_are_private_and_acl_failure_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        crate::private_dir::open_to_everyone(dir.path());
        let path = dir.path().join("settings.json");
        let map = serde_json::Map::new();
        write_settings(&path, &map).unwrap();
        assert!(crate::private_dir::is_trusted_file(&path));
        assert!(
            !dacl_sddl(&path).contains(";;;WD"),
            "다른 사용자에게 접근 권한 없음"
        );

        let invalid = dir.path().join("directory.json");
        std::fs::create_dir(&invalid).unwrap();
        assert!(write_settings(&invalid, &map).is_err());
        assert!(invalid.is_dir(), "원본을 변경하지 않음");
        assert!(
            !dir.path().join("directory.json.usagi-tmp").exists(),
            "실패한 임시 파일 정리"
        );
    }
}
