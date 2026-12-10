//! macOS 자동 업데이트 (GitHub Releases).
//!
//! 1. 확인: `api.github.com/repos/<저장소>/releases/latest`의 태그를 지금 버전과 비교
//!    (베타 포함이면 최근 릴리스 목록에서 가장 새 버전)
//! 2. 받기: `usAgI-mac.zip`을 받아 릴리스 본문 또는 기존 첨부의 체크섬과 서명으로 검증 후 임시 폴더에 풀기
//!    (앱이 직접 쓴 파일이라 격리 표시가 없고, 적용할 때도 한 번 더 지움)
//! 3. 적용: 지금 `.app`을 `.app.old`로 비켜 두고 새 `.app`을 그 자리에 놓은 뒤, 잠깐 뒤에 새 앱을 열고 종료
//!
//! 통신(네트워크 설정의 프록시·PAC 포함)과 검증은 코어의 [`usagi_core::update`].
//! Homebrew로 설치했으면 brew가 버전을 관리하므로 스스로 바꾸지 않고 `brew upgrade`를 안내해요.

use std::io::Seek;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub use usagi_core::update::{Release, REPO};

const ASSET: &str = "usAgI-mac.zip";

/// Homebrew로 설치했을 때의 업데이트 명령 (스스로 바꾸지 않음, 안내 문장은 코어가 언어에 맞춰 만듦)
pub const BREW_HINT: &str = "brew upgrade --cask usagi";

/// Homebrew로 설치한 앱인지 (그러면 brew upgrade로)
pub fn installed_by_brew() -> bool {
    let Some(bundle) = current_app().and_then(|path| path.canonicalize().ok()) else { return false };
    ["/opt/homebrew/Caskroom/usagi", "/usr/local/Caskroom/usagi"]
        .iter().any(|path| bundle.starts_with(path) || brew_has_bundle(Path::new(path), &bundle))
}

fn brew_has_bundle(cask: &Path, bundle: &Path) -> bool {
    let default_target = Path::new("/Applications/usAgI.app");
    if bundle == default_target && cask.join(".metadata").join(usagi_core::VERSION).is_dir() {
        return true;
    }
    bundle.file_name().and_then(|name| {
        cask.join(usagi_core::VERSION).join(name).canonicalize().ok()
    }).is_some_and(|installed| installed == bundle)
}

/// 최신 릴리스 확인. 지금보다 새 버전이면 Some. beta: 베타(미리보기) 릴리스도 받음
pub fn check(beta: bool) -> Result<Option<Release>, String> {
    usagi_core::update::check_with(ASSET, beta)
}

/// 지금 실행 중인 .app 묶음
pub fn current_app() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let bundle = exe.parent()?.parent()?.parent()?;
    bundle.extension().is_some_and(|e| e == "app").then(|| bundle.to_path_buf())
}

/// 받아서 검증하고 임시 폴더에 푼 새 .app 경로.
/// 폴더는 매번 새로 만드는 무작위 이름의 이 사용자 전용 폴더(0700)라, 검증한 뒤 압축을 풀고 적용하기 전까지
/// 다른 사용자가 파일을 바꿔 끼울 수 없음 (TMPDIR이 공유 폴더여도). 실패하면 폴더째 지움
pub fn download(rel: &Release) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;
    // tempfile은 권한을 따로 주지 않으면 0777에서 umask만 뺀 권한(보통 0755)으로 만듦
    let dir = tempfile::Builder::new()
        .prefix(&format!("usagi-update-{}-", rel.version))
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|e| e.to_string())?;
    let zip = dir.path().join(ASSET);
    let mut file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&zip).map_err(|e| e.to_string())?;
    usagi_core::update::download(rel, &mut file)?;
    file.rewind().map_err(|e| e.to_string())?;
    rel.verify_asset(&file, ASSET, usagi_core::update::fetch_text)?;
    drop(file);
    let ok = Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(&zip).arg(dir.path()).status().map_err(|e| e.to_string())?;
    let app = dir.path().join("usAgI.app");
    if !ok.success() || !["usAgI", "usagi-settings"].iter().all(|name| app.join("Contents/MacOS").join(name).is_file()) {
        return Err(usagi_core::tr!("받은 압축 파일에 usAgI.app 없음", "usAgI.app not found in the downloaded archive").into());
    }
    let _ = std::fs::remove_file(zip);
    let staged = match stage_native_app(&app) {
        Some(native) => {
            let _ = std::fs::remove_dir_all(app);
            native
        }
        None => app,
    };
    // 적용할 때까지 남겨 둠 (적용은 설정 창이 닫힌 뒤일 수 있음)
    let _ = dir.keep();
    Ok(staged)
}

fn stage_native_app(app: &Path) -> Option<PathBuf> {
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x86_64" };
    let native = app.parent()?.join("native/usAgI.app");
    // Thin a copy of the checked archive contents. The original remains
    // available if a host tool can't preserve its Mach-O signatures.
    let copied = Command::new("/usr/bin/ditto").args(["--arch", arch])
        .arg(app).arg(&native).output().ok()?.status.success();
    if !copied {
        return None;
    }
    Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"])
        .arg(&native).output().ok()?.status.success().then_some(native)
}

/// 지난 업데이트의 잔여물: 바꾸기 전 앱(`.app.old`)과, 새 버전이 열리지 않아 되돌릴 때 비켜 둔 앱(`.app.failed`)
fn leftovers(app: &Path) -> [PathBuf; 2] {
    [app.with_extension("app.old"), app.with_extension("app.failed")]
}

/// 앱이 뜬 뒤 잔여물 정리를 미루는 시간. 업데이트 스크립트는 새 앱을 열지 못하면 새 앱을 `.app.failed`로 비키고
/// `.app.old`를 제자리로 되돌리므로, 그 처리가 끝난 뒤에 지움
pub const LEFTOVER_DELAY: Duration = Duration::from_secs(60);

/// 실행 중인 실행 파일 (장치, inode): 묶음이 옮겨져도 같아서, 옮겨진 자기 자신을 잔여물로 지우지 않게 앱이 뜰 때 기억
pub fn running_binary() -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(std::env::current_exe().ok()?).ok()?;
    Some((meta.dev(), meta.ino()))
}

/// 앱이 뜬 뒤 (중복 실행 확인을 지난 하나뿐인 프로세스에서, [`LEFTOVER_DELAY`] 뒤): 지난 업데이트의 잔여물을 지움.
/// 새 버전이 떴으니 예전 앱은 필요 없음 (예전 버전은 GitHub 릴리스에 있음). 지우지 못하면 다음 실행 때 다시
pub fn remove_leftovers(running: Option<(u64, u64)>) {
    let Some(app) = current_app() else { return };
    for leftover in leftovers(&app) {
        if removable(&leftover, running) {
            let _ = std::fs::remove_dir_all(&leftover);
        }
    }
}

/// usAgI 앱 묶음이고, 지금 실행 중인 앱이 아니고(`running`을 모르면 지우지 않음), 포터블 데이터가 들어 있지 않을 때만
/// (데이터를 옮기지 못해 아직 예전 앱 안에서 쓰는 경우 등). 링크는 따라가지 않음
fn removable(bundle: &Path, running: Option<(u64, u64)>) -> bool {
    use std::os::unix::fs::MetadataExt;
    bundle.symlink_metadata().is_ok_and(|meta| meta.is_dir())
        && bundle.join("Contents/MacOS/usAgI").metadata().is_ok_and(|meta| {
            meta.is_file() && running.is_some_and(|me| me != (meta.dev(), meta.ino()))
        })
        && bundle.join("Contents/MacOS/data").symlink_metadata().is_err()
        && !usagi_core::config::portable_dir().is_some_and(|dir| dir.starts_with(bundle))
}

/// 새 .app으로 바꾸고 다시 시작 (성공하면 호출한 쪽이 종료해야 함)
pub fn apply(staged: &Path) -> Result<(), String> {
    let app = current_app().ok_or(usagi_core::tr!("앱 묶음(.app) 밖에서 실행 중이라 교체 불가", "Can't replace the app: not running from an .app bundle"))?;
    let old = app.with_extension("app.old");
    if usagi_core::config::portable_dir().is_some_and(|dir| dir.starts_with(&app) || dir.starts_with(&old)) {
        return Err(usagi_core::tr!(
            "포터블 데이터를 앱 밖으로 옮기지 못해 업데이트를 중단했습니다. 앱 폴더의 쓰기 권한이나 옆의 .data 폴더를 확인하세요.",
            "The update was stopped because portable data could not be moved outside the app. Check folder permissions or the .data folder next to the app."
        ).into());
    }
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(&app, &old).map_err(|e| usagi_core::tr!(format!("업데이트 적용 실패 (폴더 권한 확인 필요): {e}"), format!("Couldn't apply the update (check folder permissions): {e}")))?;
    // 다른 디스크일 수 있어 rename 대신 ditto로 복사
    let ok = Command::new("/usr/bin/ditto").arg(staged).arg(&app).status().map(|s| s.success()).unwrap_or(false);
    if !ok {
        let _ = std::fs::remove_dir_all(&app);
        let _ = std::fs::rename(&old, &app);
        return Err(usagi_core::tr!("새 버전 복사 실패", "Couldn't copy the new version").into());
    }
    let _ = Command::new("/usr/bin/xattr").args(["-dr", "com.apple.quarantine"]).arg(&app).status();
    // Keep the previous app available after launch. Restore it if Launch Services rejects the replacement.
    let script = r#"while kill -0 "$3" 2>/dev/null; do sleep 0.2; done
if ! /usr/bin/open -n "$1"; then
    /bin/mv "$1" "$1.failed" && /bin/mv "$2" "$1" && /usr/bin/open -n "$1"
fi"#;
    match Command::new("/bin/sh").args(["-c", script, "usagi-update"])
        .arg(&app).arg(&old).arg(std::process::id().to_string()).spawn() {
        Ok(_) => Ok(()),
        Err(error) => {
            std::fs::remove_dir_all(&app).and_then(|()| std::fs::rename(&old, &app))
                .map_err(|rollback| format!("{error}: {rollback}"))?;
            Err(usagi_core::tr!(format!("다시 시작 실패: {error}"), format!("Couldn't restart: {error}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leftovers_sit_next_to_the_app() {
        assert_eq!(
            leftovers(Path::new("/Applications/usAgI.app")),
            [PathBuf::from("/Applications/usAgI.app.old"), PathBuf::from("/Applications/usAgI.app.failed")]
        );
    }

    #[test]
    fn removes_only_app_bundles_without_portable_data() {
        use std::os::unix::fs::MetadataExt;
        let me = running_binary();
        assert!(me.is_some());
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("usAgI.app.old");
        let macos = old.join("Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        assert!(!removable(&old, me), "usAgI 실행 파일이 없으면 다른 것일 수 있어 그대로");
        std::fs::write(macos.join("usAgI"), b"").unwrap();
        assert!(removable(&old, me));
        assert!(!removable(&old, None), "실행 중인 앱을 모르면 그대로");
        let exe = std::fs::metadata(macos.join("usAgI")).unwrap();
        assert!(!removable(&old, Some((exe.dev(), exe.ino()))), "옮겨진 실행 중인 앱 자신이면 그대로");
        std::fs::create_dir(macos.join("data")).unwrap();
        assert!(!removable(&old, me), "포터블 데이터가 남아 있으면 그대로");
        std::fs::remove_dir(macos.join("data")).unwrap();
        let link = root.path().join("usAgI.app.failed");
        std::os::unix::fs::symlink(&old, &link).unwrap();
        assert!(!removable(&link, me), "링크는 따라가지 않음");
        assert!(!removable(&root.path().join("missing.app.old"), me));
    }
}
