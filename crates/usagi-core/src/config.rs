//! 설정 파일(config.toml)과 상태 기록(state.json: 알림 기록, 화면 설정).
//!
//! Windows: %APPDATA%\usAgI   macOS: ~/Library/Application Support/usAgI   기타: ~/.config/usAgI

use serde::Deserialize;
use std::path::PathBuf;

pub const TEMPLATE: &str = r#"# usAgI 고급 설정 — 대부분은 설정 창에서 변경 가능.
# 저장 후 설정 창의 '새로고침'을 누르면 바로 반영.

[alerts]
# 알림 영역 아이콘 모습이 바뀌는 사용량(%). 알림 기준은 설정 창에서 그래프마다 추가 (기본 없음).
tired_percent = 80
notify = true

[data]
# Claude Code 로그 폴더를 더 읽을 때 (사용 중인지 표시용). 보통 빈 값.
claude_dirs = []
# 표시할 공급자: "claude", "codex", "antigravity", "copilot", "cursor", "grok", "gemini", "windsurf", "jetbrains", "kiro", "openrouter", "deepseek", "kimi", "zai"
providers = ["claude", "codex", "antigravity", "copilot", "cursor", "grok", "gemini", "windsurf", "jetbrains", "kiro", "openrouter", "deepseek", "kimi", "zai"]
"#;

/// 영어 화면일 때 새로 만드는 설정 파일 (키는 같음)
pub const TEMPLATE_EN: &str = r#"# usAgI advanced settings. Most options are in the settings window.
# After saving, press Refresh in the settings window to apply.

[alerts]
# Usage (%) at which the tray icon changes. Alert thresholds are added per graph in the settings window (none by default).
tired_percent = 80
notify = true

[data]
# Extra Claude Code log folders to read (for the in-use indicator). Usually empty.
claude_dirs = []
# Providers to show: "claude", "codex", "antigravity", "copilot", "cursor", "grok", "gemini", "windsurf", "jetbrains", "kiro", "openrouter", "deepseek", "kimi", "zai"
providers = ["claude", "codex", "antigravity", "copilot", "cursor", "grok", "gemini", "windsurf", "jetbrains", "kiro", "openrouter", "deepseek", "kimi", "zai"]
"#;

#[derive(Clone, Debug)]
pub struct Config {
    pub tired_percent: f64,
    pub notify: bool,
    pub claude_dirs: Vec<String>,
    pub poll_seconds: f64,
    pub providers: Vec<String>,
    pub error: Option<String>,
}

impl Config {
    /// 이 공급자를 표시할지. Antigravity가 생기기 전의 기본값(claude·codex)을 그대로 둔 설정 파일은 전체로 봄
    pub fn shows(&self, provider: &str) -> bool {
        let legacy_default = self.providers == ["claude", "codex"]
            || self.providers == ["claude", "codex", "antigravity"]
            || self.providers == ["claude", "codex", "antigravity", "copilot", "cursor", "grok", "gemini"]
            || self.providers == ["claude", "codex", "antigravity", "copilot", "cursor", "grok", "gemini", "windsurf", "jetbrains", "kiro"];
        self.providers.iter().any(|p| p == provider)
            || (legacy_default && crate::engine::ProviderId::of(provider).is_some())
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tired_percent: 80.0,
            notify: true,
            claude_dirs: Vec::new(),
            poll_seconds: 3.0,
            providers: vec!["claude".into(), "codex".into(), crate::antigravity::PROVIDER.into(), "copilot".into(), "cursor".into(), "grok".into(), "gemini".into(), "windsurf".into(), "jetbrains".into(), "kiro".into(), "openrouter".into(), "deepseek".into(), "kimi".into(), "zai".into()],
            error: None,
        }
    }
}

#[derive(Deserialize, Default)]
struct FileAlerts {
    tired_percent: Option<f64>,
    notify: Option<bool>,
}

#[derive(Deserialize, Default)]
struct FileData {
    claude_dirs: Option<Vec<String>>,
    poll_seconds: Option<f64>,
    providers: Option<Vec<String>>,
}

#[derive(Deserialize, Default)]
struct FileConfig {
    #[serde(default)]
    alerts: FileAlerts,
    #[serde(default)]
    data: FileData,
}

/// 포터블 모드: exe 옆 `data` 폴더에 usAgI 데이터가 있으면 설정·데이터를 모두 거기에 둠 (VS Code와 같은 방식).
/// 설치 없이 폴더째 옮겨 쓰는 용도로, %APPDATA%와 시작 메뉴에는 아무것도 남기지 않음.
///
/// exe는 내려받기 폴더에서 바로 실행되기도 하므로, 그 옆의 data 폴더는 믿을 수 있을 때만 씀
/// (state.json이 상태 표시줄 명령과 실행할 CLI 위치를 정함): 링크가 아닌 실제 폴더, 소유자가 지금 사용자,
/// 다른 사용자에게 쓰기 권한 없음 ([`crate::private_dir::is_trusted_dir`]). 쓰기로 하면 data 전체를 이 사용자 전용으로 바꿈.
/// exe 옆의 예전 표시 파일(`usagi.portable`)만으로는 포터블 모드가 되지 않음.
pub fn portable_dir() -> Option<PathBuf> {
    portable().dir.clone()
}

/// exe 옆에 usAgI data 폴더가 있지만 쓰지 않았으면 그 경로와 이유 (앱 시작 때 알림)
pub fn ignored_portable() -> Option<(PathBuf, PortableRefusal)> {
    portable().ignored.clone()
}

/// 포터블 data 폴더를 쓰지 않은 이유
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortableRefusal {
    /// 링크이거나 다른 사용자가 만들었거나 바꿀 수 있는 폴더
    Untrusted,
    /// 인터넷에서 받은 파일 (Windows 웹 표시 `Zone.Identifier`, macOS 격리 표시 `com.apple.quarantine`)
    Downloaded,
    /// exe가 내려받기·임시 폴더에 있음
    Transient(crate::location::Transient),
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Portable {
    dir: Option<PathBuf>,
    ignored: Option<(PathBuf, PortableRefusal)>,
}

impl Portable {
    fn at(dir: PathBuf) -> Self {
        Self { dir: Some(dir), ignored: None }
    }

    #[cfg(test)]
    fn ignored(dir: PathBuf) -> Self {
        Self::refused(dir, PortableRefusal::Untrusted)
    }

    fn refused(dir: PathBuf, why: PortableRefusal) -> Self {
        Self { dir: None, ignored: Some((dir, why)) }
    }

    /// usAgI 데이터가 든 폴더면 믿을 수 있는지에 따라 사용 또는 무시
    fn check(data: PathBuf) -> Self {
        if !contains_portable_data(&data) {
            Self::default()
        } else if let Some(why) = refusal(&data) {
            Self::refused(data, why)
        } else {
            Self::at(data)
        }
    }
}

/// data 폴더를 쓰면 안 되는 이유. state.json이 실행할 명령과 CLI를 정하므로, 다른 사용자가 바꿀 수 있거나
/// 인터넷에서 받은 압축 파일과 함께 풀려 온 폴더(진짜 usagi.exe 옆에 심어 둔 data)는 쓰지 않음
fn refusal(data: &std::path::Path) -> Option<PortableRefusal> {
    if !trusted_data(data) {
        Some(PortableRefusal::Untrusted)
    } else if PORTABLE_FILES.iter().any(|name| from_internet(&data.join(name))) {
        Some(PortableRefusal::Downloaded)
    } else {
        None
    }
}

/// 인터넷에서 받은 파일 표시가 있는지 (Windows: 영역 3 인터넷·4 제한된 사이트, 영역 값이 없으면 받은 파일로 봄)
#[cfg(windows)]
fn from_internet(file: &std::path::Path) -> bool {
    use std::io::Read;
    let mut stream = file.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let Ok(handle) = std::fs::File::open(PathBuf::from(stream)) else { return false };
    let mut text = String::new();
    if handle.take(4096).read_to_string(&mut text).is_err() {
        return true;
    }
    zone_id(&text).is_none_or(|zone| zone >= 3)
}

#[cfg(any(windows, test))]
fn zone_id(text: &str) -> Option<u32> {
    text.lines().find_map(|line| line.trim().strip_prefix("ZoneId=")).and_then(|value| value.trim().parse().ok())
}

/// 인터넷에서 받은 파일 표시가 있는지 (macOS: 격리 표시)
#[cfg(target_os = "macos")]
fn from_internet(file: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn getxattr(
            path: *const std::ffi::c_char,
            name: *const std::ffi::c_char,
            value: *mut std::ffi::c_void,
            size: usize,
            position: u32,
            options: std::ffi::c_int,
        ) -> isize;
    }
    const XATTR_NOFOLLOW: std::ffi::c_int = 1;
    let Ok(path) = std::ffi::CString::new(file.as_os_str().as_bytes()) else { return false };
    // 값 없이 크기만 물음: 표시가 없으면 -1 (ENOATTR), 파일이 없어도 -1
    unsafe { getxattr(path.as_ptr(), c"com.apple.quarantine".as_ptr(), std::ptr::null_mut(), 0, 0, XATTR_NOFOLLOW) >= 0 }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn from_internet(_file: &std::path::Path) -> bool {
    false
}

fn portable() -> &'static Portable {
    static FOUND: std::sync::OnceLock<Portable> = std::sync::OnceLock::new();
    FOUND.get_or_init(|| {
        if cfg!(test) {
            return Portable::default();
        }
        let Some(exe) = std::env::current_exe().ok() else { return Portable::default() };
        let Some(dir) = exe.parent().map(PathBuf::from) else { return Portable::default() };
        let found = match crate::location::transient(&exe) {
            Some(place) => refuse_in_transient(&dir, place),
            None => find_portable(&dir),
        };
        if let Some(data) = &found.dir {
            // 상태 표시줄마다 다시 실행되므로 이미 전용이면 건드리지 않음 (Windows는 하위 항목까지 권한을 다시 퍼뜨림)
            if !crate::private_dir::is_private(data) {
                crate::private_dir::make_private(data);
            }
        }
        found
    })
}

fn find_portable(executable_dir: &std::path::Path) -> Portable {
    #[cfg(target_os = "macos")]
    if let Some(found) = mac_portable_dir(executable_dir) {
        return found;
    }
    Portable::check(executable_dir.join("data"))
}

/// 내려받기·임시 폴더에서 실행 중이면 옆의 data 폴더를 쓰지도 옮기지도 않음 (다른 파일과 함께 풀린 폴더일 수 있음).
/// 있으면 알림만
fn refuse_in_transient(executable_dir: &std::path::Path, place: crate::location::Transient) -> Portable {
    let mut candidates = Vec::new();
    #[cfg(target_os = "macos")]
    if let Some(bundle) = mac_bundle(executable_dir) {
        candidates.push(bundle.with_extension("data"));
    }
    candidates.push(executable_dir.join("data"));
    candidates
        .into_iter()
        .find(|data| contains_portable_data(data))
        .map(|data| Portable::refused(data, PortableRefusal::Transient(place)))
        .unwrap_or_default()
}

/// 포터블 data 폴더를 알아보는 파일
const PORTABLE_FILES: [&str; 3] = ["usagi.portable", "config.toml", "state.json"];

/// usAgI 데이터가 든 폴더인지: `usagi.portable` 표시 파일 또는 `config.toml`·`state.json`. 이름만 `data`인 다른 폴더는 쓰지 않음
fn contains_portable_data(data: &std::path::Path) -> bool {
    data.is_dir() && PORTABLE_FILES.iter().any(|file| data.join(file).is_file())
}

/// 폴더와 그 안의 설정 파일을 다른 사용자가 넣거나 바꿀 수 없는지
fn trusted_data(data: &std::path::Path) -> bool {
    crate::private_dir::is_trusted_dir(data)
        && ["config.toml", "state.json"].iter().all(|name| {
            let file = data.join(name);
            file.symlink_metadata().is_err() || crate::private_dir::is_trusted_file(&file)
        })
}

/// `<앱>.app/Contents/MacOS` 안의 실행 파일이면 그 앱 묶음 경로
#[cfg(any(target_os = "macos", test))]
fn mac_bundle(executable_dir: &std::path::Path) -> Option<&std::path::Path> {
    let contents = executable_dir.parent()?;
    let bundle = contents.parent()?;
    if executable_dir.file_name()? != "MacOS" || contents.file_name()? != "Contents" || bundle.extension()? != "app" {
        return None;
    }
    Some(bundle)
}

/// Keep portable data outside the replaceable bundle. Older updaters may
/// already have moved the only copy into .app.old when this version starts.
#[cfg(any(target_os = "macos", test))]
fn mac_portable_dir(executable_dir: &std::path::Path) -> Option<Portable> {
    let bundle = mac_bundle(executable_dir)?;
    let destination = bundle.with_extension("data");
    if contains_portable_data(&destination) {
        return Some(Portable::check(destination));
    }

    let previous_dir = bundle.with_extension("app.old").join("Contents/MacOS");
    let source = [executable_dir.join("data"), previous_dir.join("data")].into_iter().find(|data| contains_portable_data(data))?;
    if let Some(why) = refusal(&source) {
        return Some(Portable::refused(source, why));
    }
    if destination.symlink_metadata().is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) {
        let ready = std::fs::OpenOptions::new().create(true).append(true).open(source.join("usagi.portable")).map(drop);
        if ready.is_ok() && std::fs::rename(&source, &destination).is_ok() {
            return Some(Portable::check(destination));
        }
        if !source.exists() && contains_portable_data(&destination) {
            return Some(Portable::check(destination));
        }
    }
    // Keep using the original directory if the bundle's parent is read-only
    // or the destination is occupied by another folder.
    Some(Portable::at(source))
}

pub fn is_portable() -> bool {
    portable_dir().is_some()
}

/// 개발 빌드 (디버그 빌드와 로컬 release 프로필, 배포 프로필 dist·settings-release는 아님: 루트 Cargo.toml).
/// 실제 앱이 쓰는 것을 건드리지 않음: 데이터 폴더(`usAgI-dev`), 로그인할 때 실행 등록 이름, 중복 실행 잠금,
/// Claude Code settings.json(읽기만), Windows 시작 메뉴·알림 등록·설치 위치. 실제 앱과 동시에 실행 가능
pub const DEV_BUILD: bool = cfg!(debug_assertions) && !cfg!(test);

/// 데이터 폴더 이름 (개발 빌드는 따로)
const DIR_NAME: &str = if DEV_BUILD { "usAgI-dev" } else { "usAgI" };

pub fn config_dir() -> PathBuf {
    // 테스트는 절대 실제 사용자 데이터(state.json 등)를 건드리지 않음
    if cfg!(test) {
        return std::env::temp_dir().join(format!("usagi-test-{}", std::process::id()));
    }
    if let Some(dir) = portable_dir() {
        return dir;
    }
    let home = crate::logs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or(home).join(DIR_NAME)
    } else if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support").join(DIR_NAME)
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config")).join(DIR_NAME)
    }
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn ensure_file() -> std::io::Result<PathBuf> {
    let dir = config_dir();
    std::fs::create_dir_all(&dir)?;
    let path = config_path();
    if !path.exists() {
        std::fs::write(&path, crate::tr!(TEMPLATE, TEMPLATE_EN))?;
    }
    Ok(path)
}

pub fn load() -> Config {
    match ensure_file().and_then(std::fs::read_to_string) {
        Ok(text) => parse(&text),
        Err(e) => Config {
            error: Some(crate::tr!(format!("설정 파일 읽기 실패: {e}"), format!("Failed to read the config file: {e}"))),
            ..Config::default()
        },
    }
}

fn parse(text: &str) -> Config {
    let mut cfg = Config::default();
    let file: FileConfig = match toml::from_str(text) {
        Ok(f) => f,
        Err(e) => {
            cfg.error = Some(crate::tr!(
                format!("설정 파일 형식 오류: {}", e.message()),
                format!("Config file format error: {}", e.message())
            ));
            return cfg;
        }
    };
    // TOML은 nan·inf를 숫자로 받아들이고, clamp는 NaN을 그대로 둠
    let finite = |v: Option<f64>| v.filter(|v| v.is_finite());
    cfg.tired_percent = finite(file.alerts.tired_percent).unwrap_or(80.0).clamp(1.0, 99.0);
    cfg.notify = file.alerts.notify.unwrap_or(true);
    cfg.claude_dirs = file.data.claude_dirs.unwrap_or_default().into_iter().filter(|d| !d.trim().is_empty()).collect();
    cfg.poll_seconds = finite(file.data.poll_seconds).unwrap_or(3.0).clamp(1.0, 60.0);
    if let Some(p) = file.data.providers {
        cfg.providers = p.into_iter().map(|s| s.to_lowercase()).collect();
    }
    cfg
}

/// 설정 창에서 바꾼 값(state.json의 prefs)을 설정에 덮어씀
pub fn apply_prefs(cfg: &mut Config, state: &State) {
    cfg.notify = state.pref_bool("notify", cfg.notify);
    if let Some(seconds) = state.pref_f64("poll") {
        cfg.poll_seconds = seconds.clamp(1.0, 60.0);
    }
    if let Some(t) = state.pref_f64("tired") {
        cfg.tired_percent = t.clamp(50.0, 95.0);
    }
}

// ------------------------------------------------------------------ state.json

/// 알림 기록과 화면 설정. 작은 JSON 객체 하나.
#[derive(Clone, Debug, Default)]
pub struct State(pub serde_json::Map<String, serde_json::Value>);

impl State {
    pub fn path() -> PathBuf {
        #[cfg(not(test))]
        return config_dir().join("state.json");
        #[cfg(test)]
        {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            thread_local! { static ID: usize = NEXT.fetch_add(1, Ordering::Relaxed); }
            ID.with(|id| config_dir().join(format!("state-test-{id}.json")))
        }
    }

    /// 파일이 없으면 빈 설정. 읽지 못한 파일도 화면에는 빈 설정으로 보이지만, 저장은 [`Self::save_to`]가 막음
    pub fn load() -> Self {
        let path = Self::path();
        let Ok(bytes) = std::fs::read(&path) else { return Self::default() };
        match parse_state(&bytes) {
            Some(map) => State(map),
            None => {
                // 형식이 깨진 파일: 빈 설정으로 덮어쓰기 전에 한 번 보관해 둠 (설정이 사라지지 않게)
                let _ = back_up_unparsable(&path, &bytes);
                Self::default()
            }
        }
    }

    pub fn save(&self) {
        let _ = self.try_save();
    }

    pub(crate) fn try_save(&self) -> std::io::Result<()> {
        self.save_to(&Self::path())
    }

    fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        // 읽지 못한 파일(권한 등)은 내용을 모르므로 덮어쓰지 않음. 깨진 파일은 보관본이 있어야 덮어씀
        match std::fs::read(path) {
            Ok(bytes) if parse_state(&bytes).is_none() => back_up_unparsable(path, &bytes)?,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        write_json(path, &self.0)
    }
}

fn parse_state(bytes: &[u8]) -> Option<serde_json::Map<String, serde_json::Value>> {
    match serde_json::from_slice::<serde_json::Value>(bytes).ok()? {
        serde_json::Value::Object(map) => Some(map),
        _ => None,
    }
}

/// 깨진 state.json을 `state.json.bad-<내용 해시>`로 보관. 같은 내용은 한 번만 (불러올 때마다 쌓이지 않게)
fn back_up_unparsable(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind, Write};
    if bytes.trim_ascii().is_empty() {
        return Ok(());
    }
    let hash = crate::sha256::hex(bytes);
    let backup = path.with_extension(format!("json.bad-{}", &hash[..16]));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_WRITE, WRITE_DAC};
        options
            .share_mode(0)
            .access_mode(FILE_GENERIC_WRITE | WRITE_DAC);
    }
    match options.open(&backup) {
        Ok(mut file) => {
            // Windows에서 상위 폴더가 공유돼도, 내용을 쓰기 전에 열린 핸들에 전용 DACL을 적용한다.
            #[cfg(windows)]
            let result =
                crate::private_dir::protect_new_file(&file).and_then(|()| file.write_all(bytes));
            #[cfg(not(windows))]
            let result = file.write_all(bytes);
            drop(file);
            if result.is_err() {
                let _ = std::fs::remove_file(&backup);
            }
            result
        }
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            // 같은 내용을 이미 보관했을 때만 재사용한다. 링크·재분석 지점은 따라가지 않는다.
            let metadata = std::fs::symlink_metadata(&backup)?;
            #[cfg(windows)]
            let reparse = {
                use std::os::windows::fs::MetadataExt;
                metadata.file_attributes() & 0x400 != 0
            };
            #[cfg(not(windows))]
            let reparse = false;
            if reparse || !metadata.is_file() || std::fs::read(&backup)? != bytes {
                return Err(Error::from(ErrorKind::AlreadyExists));
            }
            // 구버전이 만든 보관본도 이후 저장 전에 비공개로 좁힌다.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o600))?;
            }
            #[cfg(windows)]
            if !crate::private_dir::make_private(&backup) {
                return Err(Error::from(ErrorKind::PermissionDenied));
            }
            Ok(())
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn write_json(path: &std::path::Path, value: &impl serde::Serialize) -> std::io::Result<()> {
    write_with(path, |file| Ok(serde_json::to_writer(file, value)?))
}

/// 파일 내용 전체를 새로 씀 (같은 폴더의 임시 파일에 쓰고 바꿔치기: 중간에 꺼져도 예전 파일이나 새 파일 중 하나)
pub(crate) fn write_bytes(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    write_with(path, |file| std::io::Write::write_all(file, bytes))
}

/// 같은 폴더의 임시 파일에 `write`로 쓰고 바꿔치기 (내용이 커도 메모리에 모으지 않고 쓸 때)
pub(crate) fn write_with(path: &std::path::Path, write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>) -> std::io::Result<()> {
    let dir = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    write(tmp.as_file_mut())?;
    // A short-lived file lock on Windows can block replacement.
    let mut retries = [8, 25].into_iter();
    loop {
        let failure = match tmp.persist(path) {
            Ok(_) => return Ok(()),
            Err(failure) => failure,
        };
        let Some(delay) = retries.next().filter(|_| {
            cfg!(windows) && matches!(failure.error.raw_os_error(), Some(5 | 32 | 33))
        }) else {
            return Err(failure.error);
        };
        tmp = failure.file;
        std::thread::sleep(std::time::Duration::from_millis(delay));
    }
}

impl State {
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|v| v.as_str())
    }

    pub fn set_str(&mut self, key: &str, value: &str) {
        self.0.insert(key.into(), serde_json::Value::String(value.into()));
    }

    pub fn pref_bool(&self, key: &str, default: bool) -> bool {
        self.0.get("prefs").and_then(|p| p.get(key)).and_then(|v| v.as_bool()).unwrap_or(default)
    }

    pub fn pref_f64(&self, key: &str) -> Option<f64> {
        self.0.get("prefs").and_then(|p| p.get(key)).and_then(|v| v.as_f64()).filter(|v| v.is_finite())
    }

    pub fn pref_str(&self, key: &str, default: &str) -> String {
        self.0
            .get("prefs")
            .and_then(|p| p.get(key))
            .and_then(|v| v.as_str())
            .unwrap_or(default)
            .to_string()
    }

    /// 저장된 언어 설정(prefs.locale)을 지금 언어로
    pub fn apply_locale(&self) {
        crate::i18n::set(crate::i18n::resolve(&self.pref_str("locale", "system")));
    }

    pub fn set_pref(&mut self, key: &str, value: serde_json::Value) {
        let prefs = self.0.entry("prefs").or_insert_with(|| serde_json::json!({}));
        if !prefs.is_object() {
            *prefs = serde_json::json!({});
        }
        prefs[key] = value;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_defaults_upgrade_without_overriding_explicit_subset() {
        let all: Vec<String> = crate::engine::ProviderId::ALL.iter().map(|id| id.key().into()).collect();
        for count in [2, 3, 7, 10, 14] {
            let config = Config { providers: all[..count].to_vec(), ..Config::default() };
            for id in crate::engine::ProviderId::ALL {
                assert!(config.shows(id.key()), "legacy {count}: {}", id.key());
            }
        }
        let subset = Config { providers: vec!["claude".into()], ..Config::default() };
        assert!(subset.shows("claude"));
        for id in crate::engine::ProviderId::ALL.into_iter().filter(|id| *id != crate::engine::ProviderId::Claude) {
            assert!(!subset.shows(id.key()), "explicit subset: {}", id.key());
        }
    }

    #[test]
    fn mac_portable_data_survives_replacement_by_an_older_updater() {
        let root = tempfile::tempdir().unwrap();
        let executable_dir = root.path().join("usAgI.app/Contents/MacOS");
        let previous = root.path().join("usAgI.app.old/Contents/MacOS/data");
        let profile = previous.join("profiles/codex-1");
        std::fs::create_dir_all(&executable_dir).unwrap();
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(previous.join("state.json"), b"{\"fixture\":true}").unwrap();
        std::fs::write(profile.join("fixture.txt"), b"existing profile").unwrap();

        let destination = root.path().join("usAgI.data");
        assert_eq!(mac_portable_dir(&executable_dir), Some(Portable::at(destination.clone())));
        assert_eq!(std::fs::read(destination.join("state.json")).unwrap(), b"{\"fixture\":true}");
        assert_eq!(std::fs::read(destination.join("profiles/codex-1/fixture.txt")).unwrap(), b"existing profile");
        assert_eq!(mac_portable_dir(&executable_dir), Some(Portable::at(destination)));
    }

    #[test]
    fn portable_data_needs_usagi_files_and_a_trusted_folder() {
        let root = tempfile::tempdir().unwrap();
        let exe_dir = root.path().join("Downloads");
        let data = exe_dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        assert_eq!(find_portable(&exe_dir), Portable::default(), "이름만 data인 빈 폴더");

        // 예전 표시 파일(exe 옆 usagi.portable)만으로는 포터블이 아님
        std::fs::write(exe_dir.join("usagi.portable"), "").unwrap();
        assert_eq!(find_portable(&exe_dir), Portable::default());

        std::fs::write(data.join("state.json"), "{}").unwrap();
        assert_eq!(find_portable(&exe_dir), Portable::at(data.clone()));

        crate::private_dir::open_to_everyone(&data);
        assert_eq!(find_portable(&exe_dir), Portable::ignored(data.clone()), "다른 사용자가 쓸 수 있는 data 폴더");
        assert!(crate::private_dir::make_private(&data));
        assert_eq!(find_portable(&exe_dir), Portable::at(data.clone()));

        crate::private_dir::open_to_everyone(&data.join("state.json"));
        assert_eq!(find_portable(&exe_dir), Portable::ignored(data), "다른 사용자가 바꿀 수 있는 state.json");
    }

    #[test]
    fn zone_identifier_values() {
        assert_eq!(zone_id("[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=https://example.com/\r\n"), Some(3));
        assert_eq!(zone_id("[ZoneTransfer]\nZoneId=1\n"), Some(1));
        assert_eq!(zone_id("[ZoneTransfer]\r\n"), None);
    }

    /// 진짜 usagi.exe와 함께 풀려 온 data 폴더 (인터넷에서 받은 표시가 있는 파일)는 쓰지 않음
    #[cfg(windows)]
    #[test]
    fn downloaded_portable_data_is_not_used() {
        let root = tempfile::tempdir().unwrap();
        let exe_dir = root.path().join("app");
        let data = exe_dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("state.json"), "{}").unwrap();
        let mark = |zone: &str| std::fs::write(data.join("state.json:Zone.Identifier"), format!("[ZoneTransfer]\r\nZoneId={zone}\r\n")).unwrap();
        mark("3");
        assert_eq!(find_portable(&exe_dir), Portable::refused(data.clone(), PortableRefusal::Downloaded), "인터넷 영역");
        mark("4");
        assert_eq!(find_portable(&exe_dir), Portable::refused(data.clone(), PortableRefusal::Downloaded), "제한된 사이트 영역");
        mark("1");
        assert_eq!(find_portable(&exe_dir), Portable::at(data.clone()), "로컬 인트라넷 영역");

        // 표시 파일에만 표시가 있어도
        std::fs::write(data.join("state.json:Zone.Identifier"), "").unwrap();
        std::fs::write(data.join("usagi.portable"), "").unwrap();
        std::fs::write(data.join("usagi.portable:Zone.Identifier"), "[ZoneTransfer]\r\n").unwrap();
        assert_eq!(find_portable(&exe_dir), Portable::refused(data, PortableRefusal::Downloaded), "영역 값이 없으면 받은 파일");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn quarantined_portable_data_is_not_used() {
        let root = tempfile::tempdir().unwrap();
        let exe_dir = root.path().join("app");
        let data = exe_dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("state.json"), "{}").unwrap();
        assert_eq!(find_portable(&exe_dir), Portable::at(data.clone()));
        let status = std::process::Command::new("/usr/bin/xattr")
            .args(["-w", "com.apple.quarantine", "0081;00000000;Safari;"])
            .arg(data.join("state.json"))
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(find_portable(&exe_dir), Portable::refused(data, PortableRefusal::Downloaded));
    }

    #[test]
    fn portable_data_beside_an_exe_in_downloads_is_only_reported() {
        use crate::location::Transient;
        let root = tempfile::tempdir().unwrap();
        let exe_dir = root.path().join("Downloads");
        std::fs::create_dir_all(&exe_dir).unwrap();
        assert_eq!(refuse_in_transient(&exe_dir, Transient::Downloads), Portable::default(), "data 폴더 없음");
        let data = exe_dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("state.json"), "{}").unwrap();
        assert_eq!(
            refuse_in_transient(&exe_dir, Transient::Downloads),
            Portable::refused(data.clone(), PortableRefusal::Transient(Transient::Downloads))
        );
        assert!(data.join("state.json").is_file(), "옮기거나 지우지 않음");
    }

    #[cfg(unix)]
    #[test]
    fn portable_data_must_not_be_a_link() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = root.path().join("elsewhere");
        let exe_dir = root.path().join("app");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::write(elsewhere.join("state.json"), "{}").unwrap();
        std::os::unix::fs::symlink(&elsewhere, exe_dir.join("data")).unwrap();
        assert_eq!(find_portable(&exe_dir), Portable::ignored(exe_dir.join("data")));

        std::fs::remove_file(exe_dir.join("data")).unwrap();
        std::fs::create_dir(exe_dir.join("data")).unwrap();
        std::os::unix::fs::symlink(elsewhere.join("state.json"), exe_dir.join("data/state.json")).unwrap();
        assert_eq!(find_portable(&exe_dir), Portable::ignored(exe_dir.join("data")), "링크로 된 state.json");
    }

    #[test]
    fn mac_portable_data_is_not_moved_from_an_untrusted_folder() {
        let root = tempfile::tempdir().unwrap();
        let executable_dir = root.path().join("usAgI.app/Contents/MacOS");
        let source = executable_dir.join("data");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("state.json"), b"state").unwrap();
        crate::private_dir::open_to_everyone(&source);

        assert_eq!(mac_portable_dir(&executable_dir), Some(Portable::ignored(source.clone())));
        assert!(source.join("state.json").is_file(), "옮기지 않음");
        assert!(!root.path().join("usAgI.data").exists());
    }

    #[test]
    fn mac_portable_data_stays_available_if_the_destination_is_occupied() {
        let root = tempfile::tempdir().unwrap();
        let executable_dir = root.path().join("usAgI.app/Contents/MacOS");
        let source = executable_dir.join("data");
        let destination = root.path().join("usAgI.data");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir(&destination).unwrap();
        std::fs::write(source.join("state.json"), b"state").unwrap();
        std::fs::write(destination.join("unrelated"), b"keep").unwrap();

        assert_eq!(mac_portable_dir(&executable_dir), Some(Portable::at(source.clone())));
        assert_eq!(std::fs::read(source.join("state.json")).unwrap(), b"state");
        assert_eq!(std::fs::read(destination.join("unrelated")).unwrap(), b"keep");
    }

    fn backups(path: &std::path::Path) -> Vec<PathBuf> {
        let prefix = format!("{}.bad-", path.file_name().unwrap().to_string_lossy());
        let mut list: Vec<PathBuf> = std::fs::read_dir(path.parent().unwrap()).unwrap().flatten().map(|e| e.path())
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(&prefix)).collect();
        list.sort();
        list
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_state_file_is_never_overwritten() {
        use std::os::unix::fs::PermissionsExt;
        let path = State::path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, br#"{"prefs":{"locale":"en"},"accounts":[1]}"#).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable = std::fs::read(&path).is_ok(); // root는 권한과 상관없이 읽음
        let mut state = State::load();
        state.set_str("touched", "yes");
        let saved = state.try_save();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let after = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        if readable { return; }
        assert!(saved.is_err(), "읽지 못한 파일 위에 저장하면 안 됨");
        assert_eq!(after, br#"{"prefs":{"locale":"en"},"accounts":[1]}"#);
    }

    #[test]
    fn an_unparsable_state_file_is_backed_up_once_before_it_is_replaced() {
        let path = State::path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for old in backups(&path) { let _ = std::fs::remove_file(old); }
        std::fs::write(&path, b"{\"prefs\": broken").unwrap();
        for _ in 0..3 {
            assert!(State::load().0.is_empty());
        }
        let list = backups(&path);
        assert_eq!(list.len(), 1, "같은 내용은 한 번만 보관");
        assert_eq!(std::fs::read(&list[0]).unwrap(), b"{\"prefs\": broken");
        // 보관본이 지워졌어도 저장 전에 다시 보관
        std::fs::remove_file(&list[0]).unwrap();
        let mut state = State::default();
        state.set_str("fresh", "1");
        state.try_save().unwrap();
        assert_eq!(backups(&path).len(), 1);
        assert_eq!(State::load().get_str("fresh"), Some("1"));
        for file in backups(&path).into_iter().chain([path]) { let _ = std::fs::remove_file(file); }
    }

    #[cfg(unix)]
    #[test]
    fn corrupt_state_backup_stays_owner_only_even_in_a_readable_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.path().join("state.json");
        let bytes = b"{\"accounts\": broken";
        std::fs::write(&path, bytes).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        back_up_unparsable(&path, bytes).unwrap();
        let backup = backups(&path).pop().unwrap();
        assert_eq!(
            std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // 이미 만들어진 구버전 백업도 재사용할 때 접근 권한을 좁힌다.
        std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o644)).unwrap();
        back_up_unparsable(&path, bytes).unwrap();
        assert_eq!(
            std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[cfg(windows)]
    #[test]
    fn corrupt_state_backup_is_private_in_a_shared_directory() {
        let dir = tempfile::tempdir().unwrap();
        crate::private_dir::open_to_everyone(dir.path());
        let path = dir.path().join("state.json");
        let bytes = b"{\"accounts\": broken";
        std::fs::write(&path, bytes).unwrap();
        back_up_unparsable(&path, bytes).unwrap();
        let backup = backups(&path).pop().unwrap();
        assert_eq!(std::fs::read(&backup).unwrap(), bytes);
        assert!(
            crate::private_dir::is_private_file(&backup),
            "다른 사용자에게 읽기를 허용하지 않음"
        );
        crate::private_dir::open_to_everyone(&backup);
        assert!(!crate::private_dir::is_private_file(&backup));
        back_up_unparsable(&path, bytes).unwrap();
        assert!(crate::private_dir::is_private_file(&backup), "기존 백업 권한도 복구");
    }

    #[test]
    fn mismatched_existing_backup_never_allows_corrupt_state_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let bytes = b"{\"accounts\": broken";
        std::fs::write(&path, bytes).unwrap();
        let backup = path.with_extension(format!("json.bad-{}", &crate::sha256::hex(bytes)[..16]));
        std::fs::write(&backup, b"different").unwrap();
        assert!(State::default().save_to(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::read(&backup).unwrap(), b"different");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_backup_is_not_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let bytes = b"{\"accounts\": broken";
        std::fs::write(&path, bytes).unwrap();
        let backup = path.with_extension(format!("json.bad-{}", &crate::sha256::hex(bytes)[..16]));
        let other = dir.path().join("other");
        std::fs::write(&other, bytes).unwrap();
        std::os::unix::fs::symlink(&other, &backup).unwrap();
        assert!(State::default().save_to(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::read(&other).unwrap(), bytes);
    }

    #[test]
    fn non_finite_numbers_in_the_config_fall_back_to_defaults() {
        let cfg = parse("[alerts]\ntired_percent = nan\n[data]\npoll_seconds = nan\n");
        assert!(cfg.error.is_none());
        assert_eq!(cfg.poll_seconds, 3.0);
        assert_eq!(cfg.tired_percent, 80.0);
        assert_eq!(parse("[data]\npoll_seconds = inf\n").poll_seconds, 3.0);
        assert_eq!(parse("[data]\npoll_seconds = 0.2\n").poll_seconds, 1.0);
    }

    #[test]
    fn both_templates_have_the_same_settings() {
        for text in [TEMPLATE, TEMPLATE_EN] {
            let f: FileConfig = toml::from_str(text).unwrap();
            assert_eq!(f.alerts.tired_percent, Some(80.0));
            assert_eq!(f.alerts.notify, Some(true));
            assert_eq!(f.data.claude_dirs, Some(Vec::new()));
            assert_eq!(f.data.providers, Some(["claude", "codex", "antigravity", "copilot", "cursor", "grok", "gemini", "windsurf", "jetbrains", "kiro", "openrouter", "deepseek", "kimi", "zai"].map(str::to_string).to_vec()));
        }
    }
}
