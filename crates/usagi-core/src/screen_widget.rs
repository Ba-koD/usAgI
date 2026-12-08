//! 화면 위젯: 다른 창 위에 항상 떠 있는 사용량 카드의 설정과 자리 계산.
//! 창과 그림은 플랫폼 앱이 맡음 (usagi-win/screen_widget.rs, usagi-mac/screen_widget.rs)

use crate::config::State;
use serde_json::{json, Value};

/// 화면 안 사각형. 왼쪽 위가 원점이고 y는 아래로 늘어남 (논리 단위: Windows는 96 DPI px, macOS는 pt)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// 모니터 하나
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    /// 모니터를 구분하는 이름 (Windows 장치 이름, macOS 디스플레이 번호)
    pub id: String,
    pub full: Rect,
    /// 작업 표시줄·메뉴 막대·Dock을 뺀 자리 (처음 뜰 자리를 정할 때만)
    pub work: Rect,
    pub primary: bool,
}

/// 옮겨 둔 자리: 모니터와 가장 가까운 모서리에서 떨어진 거리.
/// 카드 크기나 해상도가 바뀌어도 붙여 둔 모서리가 그대로임
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub screen: String,
    pub right: bool,
    pub bottom: bool,
    pub dx: f64,
    pub dy: f64,
}

/// 처음 뜰 때 오른쪽 아래 모서리에서 떨어진 거리
const MARGIN: f64 = 16.0;

impl Spot {
    /// 놓은 자리를 기억할 모양으로
    pub fn of(card: Rect, screen: &Screen) -> Spot {
        let s = screen.full;
        let card = inside(card, s);
        let (left, right) = (card.x - s.x, s.x + s.w - card.x - card.w);
        let (top, bottom) = (card.y - s.y, s.y + s.h - card.y - card.h);
        Spot { screen: screen.id.clone(), right: right < left, bottom: bottom < top, dx: left.min(right), dy: top.min(bottom) }
    }

    fn load(state: &State) -> Option<Spot> {
        let v = state.0.get("prefs")?.get("screenWidgetAt")?;
        let distance = |key: &str| v[key].as_f64().filter(|d| d.is_finite());
        Some(Spot { screen: v["screen"].as_str()?.into(), right: v["right"].as_bool()?, bottom: v["bottom"].as_bool()?, dx: distance("dx")?, dy: distance("dy")? })
    }

    pub(crate) fn json(&self) -> Value {
        json!({ "screen": self.screen, "right": self.right, "bottom": self.bottom, "dx": self.dx, "dy": self.dy })
    }
}

/// 화면 밖으로 나간 카드를 안으로 옮김 (화면보다 크면 왼쪽 위에 맞춤)
fn inside(card: Rect, s: Rect) -> Rect {
    Rect { x: card.x.min(s.x + s.w - card.w).max(s.x), y: card.y.min(s.y + s.h - card.h).max(s.y), ..card }
}

/// 카드를 놓을 자리와 그 모니터 번호. 옮겨 둔 모니터가 없으면 주 모니터의 오른쪽 아래 (저장된 자리는 그대로라 다시 연결하면 돌아감).
/// `size`는 모니터마다 다를 수 있어서(배율) 모니터를 정한 뒤에 물어봄
pub fn place(state: &State, screens: &[Screen], size: impl Fn(usize) -> (f64, f64)) -> Option<(usize, Rect)> {
    let spot = Spot::load(state).and_then(|spot| Some((screens.iter().position(|s| s.id == spot.screen)?, spot)));
    let Some((i, spot)) = spot else {
        let i = screens.iter().position(|s| s.primary).or((!screens.is_empty()).then_some(0))?;
        let ((w, h), work) = (size(i), screens[i].work);
        return Some((i, inside(Rect { x: work.x + work.w - MARGIN - w, y: work.y + work.h - MARGIN - h, w, h }, screens[i].full)));
    };
    let ((w, h), s) = (size(i), screens[i].full);
    let x = if spot.right { s.x + s.w - spot.dx - w } else { s.x + spot.dx };
    let y = if spot.bottom { s.y + s.h - spot.dy - h } else { s.y + spot.dy };
    Some((i, inside(Rect { x, y, w, h }, s)))
}

/// 화면 위젯을 켰는지 (기본 꺼짐)
pub fn enabled(state: &State) -> bool {
    state.pref_bool("screenWidget", false)
}

/// 크기 % (50..=200, 기본 100)
pub(crate) fn checked_size(value: f64) -> f64 {
    value.round().clamp(50.0, 200.0)
}

pub(crate) fn size_percent(state: &State) -> f64 {
    checked_size(state.pref_f64("screenWidgetSize").unwrap_or(100.0))
}

/// 크기 배율
pub fn zoom(state: &State) -> f64 {
    size_percent(state) / 100.0
}

/// 불투명도 % (10..=100, 기본 100)
pub(crate) fn opacity_percent(value: f64) -> f64 {
    value.round().clamp(10.0, 100.0)
}

pub fn opacity(state: &State) -> f64 {
    opacity_percent(state.pref_f64("screenWidgetOpacity").unwrap_or(100.0))
}

/// 카드 바탕색: 작업 표시줄·메뉴 막대 미리 보기와 같은 색 (글자 색 안내가 그대로 맞게)
pub fn background(light: bool) -> (u8, u8, u8) {
    if light { (238, 238, 238) } else { (32, 32, 32) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(id: &str, x: f64, primary: bool) -> Screen {
        Screen { id: id.into(), full: Rect { x, y: 0.0, w: 1920.0, h: 1080.0 }, work: Rect { x, y: 0.0, w: 1920.0, h: 1032.0 }, primary }
    }

    fn saved(spot: &Spot) -> State {
        let mut state = State(serde_json::Map::new());
        state.set_pref("screenWidgetAt", spot.json());
        state
    }

    #[test]
    fn starts_above_the_taskbar_at_the_bottom_right() {
        let screens = [screen("B", 1920.0, false), screen("A", 0.0, true)];
        let (i, r) = place(&State(serde_json::Map::new()), &screens, |_| (200.0, 100.0)).unwrap();
        assert_eq!((i, r.x, r.y), (1, 1920.0 - 216.0, 1032.0 - 116.0));
        assert_eq!(place(&State(serde_json::Map::new()), &[], |_| (200.0, 100.0)), None);
    }

    #[test]
    fn keeps_the_nearest_corner_when_the_size_changes() {
        let screens = [screen("A", 0.0, true), screen("B", 1920.0, false)];
        // B 모니터 오른쪽 위 모서리에서 10, 20
        let spot = Spot::of(Rect { x: 3840.0 - 210.0, y: 20.0, w: 200.0, h: 100.0 }, &screens[1]);
        assert_eq!((spot.right, spot.bottom, spot.dx, spot.dy), (true, false, 10.0, 20.0));
        for (w, h) in [(200.0, 100.0), (300.0, 180.0)] {
            assert_eq!(place(&saved(&spot), &screens, |_| (w, h)), Some((1, Rect { x: 3840.0 - 10.0 - w, y: 20.0, w, h })));
        }
        // 모니터를 빼면 주 모니터의 처음 자리
        assert_eq!(place(&saved(&spot), &screens[..1], |_| (200.0, 100.0)).unwrap().1.x, 1920.0 - 216.0);
    }

    #[test]
    fn never_leaves_the_screen() {
        let screens = [screen("A", 0.0, true)];
        let spot = Spot::of(Rect { x: -80.0, y: 1050.0, w: 200.0, h: 100.0 }, &screens[0]);
        assert_eq!((spot.dx, spot.dy, spot.right, spot.bottom), (0.0, 0.0, false, true));
        let far = Spot { dx: 5000.0, ..spot };
        assert_eq!(place(&saved(&far), &screens, |_| (200.0, 100.0)).unwrap().1.x, 1720.0);
    }
}
