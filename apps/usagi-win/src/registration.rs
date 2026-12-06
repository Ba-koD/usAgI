//! 앱이 뜰 때 하는 등록 정리: 시작 메뉴 바로 가기, 로그인할 때 실행.
//!
//! 셸·작업 스케줄러 COM은 한 번만 써도 그 DLL과 힙이 프로세스가 끝날 때까지 남음 (본체 대기 메모리 약 +1 MB).
//! 그래서 작업 표시줄 좌표(uia)처럼 짧게 실행되는 usagi.exe의 별도 모드에서 처리하고, 본체는 끝나기만 기다림.

use crate::{autostart, toast};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use usagi_core::config;

pub const HELPER_ARG: &str = "--refresh-registration";

/// 앱이 뜬 뒤 백그라운드에서 한 번. 도우미를 띄우지 못하거나 도우미가 실패하면 본체에서 처리
pub fn refresh() {
    let _ = std::thread::Builder::new().name("usagi-registration".into()).spawn(|| {
        if !run_in_helper() {
            run();
        }
        autostart::forget();
    });
}

fn run_in_helper() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    Command::new(exe)
        .arg(HELPER_ARG)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .status()
        .is_ok_and(|status| status.success())
}

/// 등록 정리 본문 (도우미 프로세스). 테스트 빌드는 실제 앱의 등록을 건드리지 않음
pub fn run() {
    if cfg!(feature = "mock") {
        return;
    }
    // 바로 가기·작업 설명은 설정한 언어로
    config::State::load().apply_locale();
    // 개발 빌드는 시작 메뉴를 건드리지 않음 (로그인할 때 실행은 등록 이름이 따로라 그대로 처리)
    if !config::DEV_BUILD {
        refresh_shortcut();
    }
    autostart::refresh();
}

/// 가리키는 exe가 없어진 바로 가기는 지우고, 설치형이 고정 위치에서 실행될 때만 시작 메뉴 바로 가기
/// (포터블은 흔적을 남기지 않음, 내려받기·임시 폴더의 exe는 등록하지 않음)
fn refresh_shortcut() {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    toast::remove_stale_shortcut();
    if !config::is_portable() && usagi_core::location::current().is_none() {
        if let Ok(exe) = std::env::current_exe() {
            let _ = toast::ensure_shortcut(&exe);
        }
    }
    if initialized {
        unsafe { CoUninitialize() };
    }
}
