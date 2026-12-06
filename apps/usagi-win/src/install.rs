//! 설치 위치로 옮기기: 내려받기·임시 폴더에서 실행 중인 usagi.exe를 %LOCALAPPDATA%\Programs\usAgI
//! (scripts/install-windows.ps1과 같은 위치)로 복사하고 그 사본으로 다시 시작합니다.
//!
//! 내려받기·임시 폴더의 exe 경로로는 시작 시 실행·시작 메뉴 바로 가기·Claude Code 실시간 연결을 등록하지 않으므로
//! (usagi_core::location), 설정 창에서 이유를 보여 주고 이 단추를 제공합니다. 데이터는 그대로 %APPDATA%\usAgI.
//!
//! 이어받기 ([`take_over`]): 설치 위치 사본이 예전 사본의 시작 시 실행 등록을 넘겨받고, 내려받기 폴더의 예전 exe는
//! 휴지통으로 옮긴 뒤 그 자리에 설치 위치 사본을 가리키는 바로 가기를 둠. 옮긴 뒤에도 예전 사본이 남아
//! 로그인 때 먼저 뜨거나 따로 업데이트되던 문제를 막음. 이미 설치 위치 사본이 있는데 내려받기 사본을 실행하면
//! 설치 위치 사본으로 넘기고 끝냄 ([`hand_off`], 설치 위치 사본이 더 오래됐으면 먼저 바꿈).

use std::path::{Path, PathBuf};
use std::process::Command;

/// 설치 위치 사본의 이어받기 실행: `--installed <예전 pid> <예전 exe> [--autostart]`
pub const ARG: &str = "--installed";

fn dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        // 개발 빌드는 실제 설치본을 바꾸거나 넘겨받지 않게 다른 폴더
        .map(|dir| dir.join("Programs").join(if usagi_core::config::DEV_BUILD { "usAgI-dev" } else { "usAgI" }))
}

/// 설치 위치의 usagi.exe
fn target() -> Option<PathBuf> {
    dir().map(|dir| dir.join("usagi.exe"))
}

/// 이 exe가 설치 위치 사본인지
pub fn is_installed(exe: &Path) -> bool {
    target().is_some_and(|target| crate::autostart::same_file(exe, &target))
}

/// 설치 위치 사본(`installed` 버전)으로 넘기는 방법. None이면 넘기지 않음 (버전을 읽지 못함), Some(true)면 먼저 이 exe를
/// 설치 위치에 덮어씀 (설치 위치 사본이 더 오래됨: 등록이 예전 사본을 가리켜 한 번도 실행되지 않아 업데이트되지 못한 경우)
fn hand_off_plan(mine: &str, installed: Option<&str>) -> Option<bool> {
    use usagi_core::version::is_newer;
    let installed = installed?;
    if installed == mine || is_newer(installed, mine) {
        Some(false)
    } else if is_newer(mine, installed) {
        Some(true)
    } else {
        None
    }
}

/// 내려받기·임시 폴더 사본이 뜰 때: 설치 위치에 usAgI가 있으면(전에 옮긴 적이 있으면) 그 사본을 이어받기로 띄우고 true
/// (호출한 쪽은 바로 끝냄). 설치 위치 사본이 더 오래됐으면 먼저 이 exe로 바꿈. 실행 중이라 바꾸지 못하면 넘기지 않음.
/// 포터블 사본과 설치 위치 사본 자신은 넘기지 않음
pub fn hand_off(autostart: bool) -> bool {
    if cfg!(feature = "mock") || available().is_none() {
        return false;
    }
    let (Ok(me), Some(installed)) = (std::env::current_exe(), target()) else { return false };
    if !installed.is_file() || crate::autostart::same_file(&me, &installed) {
        return false;
    }
    let version = crate::win::exe_product(&installed).filter(|(name, _)| name == "usAgI").map(|(_, version)| version);
    let Some(copy_first) = hand_off_plan(usagi_core::VERSION, version.as_deref()) else { return false };
    if copy_first && copy_self(&me).is_err() {
        return false;
    }
    spawn_take_over(&installed, &me, autostart).is_ok()
}

/// 설치 위치 사본을 이어받기로 띄움: `--installed <지금 pid> <지금 exe> [--autostart]`
fn spawn_take_over(installed: &Path, me: &Path, autostart: bool) -> std::io::Result<()> {
    let mut command = Command::new(installed);
    command.arg(ARG).arg(std::process::id().to_string()).arg(me);
    if autostart {
        command.arg(crate::autostart::ARG);
    }
    if let Some(dir) = installed.parent() {
        command.current_dir(dir);
    }
    command.spawn().map(|_| ())
}

/// 예전 exe 자리에 둘 바로 가기 (`usagi.exe` → `usagi.lnk`, 탐색기에는 같은 아이콘의 "usagi"로 보임)
fn shortcut_for(old: &Path) -> PathBuf {
    old.with_extension("lnk")
}

/// 설치 위치 사본의 이어받기 (`--installed`, 예전 프로세스가 끝난 뒤):
/// 1. 예전 사본을 가리키는 시작 시 실행 등록을 이 exe로 옮김
/// 2. 예전 exe가 내려받기 폴더의 usAgI면 휴지통으로 옮기고(업데이트 잔여물 포함) 그 자리에 이 exe 바로 가기.
///    임시 폴더는 곧 지워지는 곳이라 그대로 둠. 휴지통 이동이 실패하면(아직 실행 중 등) 파일과 바로 가기 모두 그대로
pub fn take_over(old: &Path) {
    if cfg!(feature = "mock") || usagi_core::config::is_portable() {
        return;
    }
    let Ok(me) = std::env::current_exe() else { return };
    if !is_installed(&me) {
        return;
    }
    crate::autostart::adopt_transient();
    let downloads = usagi_core::location::transient(old) == Some(usagi_core::location::Transient::Downloads);
    let ours = old.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        && !crate::autostart::same_file(old, &me)
        && crate::win::exe_product(old).is_some_and(|(name, _)| name == "usAgI");
    if !downloads || !ours {
        return;
    }
    // 휴지통·바로 가기는 셸 COM (앱 창을 만들기 전이라 여기서 초기화하고 끝나면 해제)
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    if crate::win::recycle(old) {
        // 그 옆의 업데이트 잔여물(.new·.old)도 함께
        for leftover in crate::updater::leftovers(old).iter().filter(|path| path.is_file()) {
            crate::win::recycle(leftover);
        }
        let _ = crate::toast::write_shortcut(&shortcut_for(old), &me, None);
    }
    if initialized {
        unsafe { CoUninitialize() };
    }
}

/// 옮길 수 있으면 설치 위치. 포터블 사본은 data 폴더째 옮겨야 하므로 제외
pub fn available() -> Option<PathBuf> {
    if usagi_core::config::is_portable() || usagi_core::location::current().is_none() {
        return None;
    }
    dir()
}

fn failed(error: impl std::fmt::Display) -> String {
    usagi_core::tr!(
        format!("설치 위치로 옮기기 실패 ({error}). 설치 위치의 usAgI가 실행 중이면 끝낸 뒤 다시 시도"),
        format!("Couldn't move usAgI to the install folder ({error}). If usAgI is running from there, quit it and try again")
    )
}

/// `exe`를 설치 위치의 usagi.exe로 복사. 설치 위치 사본이 실행 중이면 바꿔 넣지 못해 실패
fn copy_self(exe: &Path) -> Result<PathBuf, String> {
    let dir = available().ok_or_else(|| failed(usagi_core::tr!("옮길 수 없는 실행 위치", "not available for this copy")))?;
    std::fs::create_dir_all(&dir).map_err(failed)?;
    let target = dir.join("usagi.exe");
    // 임의 이름으로 새로 만든 파일에 복사한 뒤 바꿔 넣음: 복사가 중간에 끊겨도 기존 설치본이 깨지지 않음
    let staged = tempfile::Builder::new().prefix(".install-").suffix(".tmp").tempfile_in(&dir).map_err(failed)?.into_temp_path();
    std::fs::copy(exe, &staged).map_err(failed)?;
    staged.persist(&target).map_err(|error| failed(error.error))?;
    Ok(target)
}

/// 복사하고 새 사본을 띄움. 성공하면 호출한 쪽이 지금 프로세스를 끝내야 함 (새 사본은 끝나길 기다렸다가 이어받음)
pub fn copy_and_restart() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(failed)?;
    let target = copy_self(&exe)?;
    spawn_take_over(&target, &exe, false).map_err(failed)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hands_off_and_first_replaces_an_older_installed_copy() {
        assert_eq!(hand_off_plan("0.6.5", Some("0.6.5")), Some(false));
        assert_eq!(hand_off_plan("0.6.4", Some("0.6.5")), Some(false));
        assert_eq!(hand_off_plan("0.6.5", Some("0.6.4")), Some(true), "한 번도 실행되지 않아 업데이트되지 못한 설치 위치 사본은 먼저 바꿈");
        assert_eq!(hand_off_plan("0.6.5", Some("알 수 없음")), None, "버전을 읽지 못하면 넘기지 않음");
        assert_eq!(hand_off_plan("0.6.5", None), None);
    }

    #[test]
    fn the_old_copy_becomes_a_shortcut_with_the_same_name() {
        let old = Path::new(r"C:\Users\me\Downloads\usagi (1).exe");
        assert_eq!(shortcut_for(old), PathBuf::from(r"C:\Users\me\Downloads\usagi (1).lnk"));
    }
}
