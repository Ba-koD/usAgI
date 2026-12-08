//! 메뉴 막대 항목을 누르면 여는 메뉴.
//!
//! 메뉴를 메뉴 막대 항목에 붙여 열면(tray-icon의 방식) AppKit이 메뉴를 항목 너비만큼 늘림.
//! 사용량 글자가 길면 메뉴도 그만큼 길어져서, 누른 자리 아래에 정해진 너비로 직접 띄움.

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSEvent, NSMenu};
use objc2_foundation::NSPoint;
use tray_icon::menu::{ContextMenu, Menu};
use tray_icon::TrayIcon;

/// 메뉴 너비 (pt). 항목 글자가 바뀌어도(퍼센트 ↔ 남은 시간, 언어) 같은 너비
const WIDTH: f64 = 220.0;

/// 화면 위젯 우클릭: 마우스 자리에 같은 메뉴
pub fn show_at_mouse(menu: &Menu) {
    // muda가 만든 NSMenu. `menu`가 이 함수 동안 살아 있으므로 항목도 그대로임
    let Some(ns_menu) = (unsafe { Retained::retain(menu.ns_menu().cast::<NSMenu>()) }) else { return };
    ns_menu.setMinimumWidth(WIDTH);
    ns_menu.popUpMenuPositioningItem_atLocation_inView(None, NSEvent::mouseLocation(), None);
}

/// 누른 자리(`click_x`: 누른 순간의 화면 가로 위치) 아래에 메뉴를 띄우고 닫힐 때까지 기다림.
/// tao 콜백 안에서 부름: 메뉴가 열린 동안 오는 이벤트는 tao가 쌓아 뒀다가 닫힌 뒤에 넘김
pub fn show(tray: &TrayIcon, menu: &Menu, click_x: f64) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(button) = tray.ns_status_item().and_then(|item| item.button(mtm)) else { return };
    let Some(window) = button.window() else { return };
    // muda가 만든 NSMenu. `menu`가 이 함수 동안 살아 있으므로 항목도 그대로임
    let Some(ns_menu) = (unsafe { Retained::retain(menu.ns_menu().cast::<NSMenu>()) }) else { return };
    if ns_menu.numberOfItems() == 0 {
        return;
    }
    ns_menu.setMinimumWidth(WIDTH);
    // 위치는 화면 좌표: 가로는 누른 자리(항목 안으로 제한: 같은 화면의 항목 아래), 세로는 메뉴 막대 바로 아래.
    // 화면 밖으로 나가면 AppKit이 옮김
    let frame = window.frame();
    let x = click_x.clamp(frame.origin.x, frame.origin.x + frame.size.width);
    let at = NSPoint::new(x, frame.origin.y);
    // 열린 동안 항목 강조: 이렇게 띄운 메뉴에는 시스템 강조(highlight)가 보이지 않는 macOS가 있어 그림에 직접 깔고,
    // 시스템 강조가 보이는 macOS에서 겹치지 않게 끔 (tray-icon이 누를 때 켬)
    let original = button.image();
    if let Some(image) = &original {
        button.setImage(Some(&crate::title::highlighted(image)));
    }
    button.highlight(false);
    ns_menu.popUpMenuPositioningItem_atLocation_inView(None, at, None);
    button.setImage(original.as_deref());
    button.highlight(false);
}
