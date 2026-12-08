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

/// 모든 계정을 옆으로 놓는지
pub fn across(state: &State) -> bool {
    state.pref_str("screenWidgetView", "all") == "across"
}

/// 카드 바탕색: 작업 표시줄·메뉴 막대 미리 보기와 같은 색 (글자 색 안내가 그대로 맞게)
pub fn background(light: bool) -> (u8, u8, u8) {
    if light { (238, 238, 238) } else { (32, 32, 32) }
}

/// 카드에 계정을 놓는 방법
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum View {
    /// 위아래로 모두
    #[default]
    Down,
    /// 옆으로 모두
    Across,
    /// 하나씩
    One,
}

/// 카드의 간격과 크기 (그리는 단위: Windows는 실제 px, macOS는 pt)
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub pad: (f64, f64),
    pub row: f64,
    pub logo: f64,
    pub logo_gap: f64,
    /// 계정 사이: 옆으로 놓을 때, 위아래로 놓을 때
    pub section_gap: (f64, f64),
    /// 한 계정의 그래프를 여러 열로 나눌 때 열 사이
    pub column_gap: f64,
    /// 가장 짧은 막대와, 막대와 값 사이
    pub bar: (f64, f64),
    /// 하나씩 볼 때 아래쪽 아이콘 줄
    pub icons: f64,
}

/// 그래프 하나가 쓰는 너비
#[derive(Clone, Copy, Debug)]
pub struct Graph {
    pub label: f64,
    /// 라벨과 막대를 뺀 나머지 (값과 그 앞의 간격)
    pub values: f64,
    pub bar: bool,
}

/// 계정 하나: 그래프들과 쌓는 줄 수. 그래프 대신 안내 글자를 보이면 그 너비
#[derive(Clone, Debug, Default)]
pub struct Block {
    pub graphs: Vec<Graph>,
    pub lines: usize,
    pub note: f64,
}

/// 그래프 한 줄의 자리. 라벨 칸 너비와 막대 길이 (막대를 그리지 않으면 0)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub label: f64,
    pub bar: f64,
}

/// 계정 하나의 자리. 로고는 `area`의 왼쪽 끝부터, 세로로는 가운데
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub area: Rect,
    /// 그래프(안내 글자)가 시작하는 곳
    pub left: f64,
    /// 그래프들의 위쪽 끝과 높이
    pub rows: (f64, f64),
    pub cells: Vec<Cell>,
}

/// 계정들을 카드에 놓음 → 카드 너비, 높이, 계정마다의 자리 (왼쪽 위가 원점)
pub fn arrange(blocks: &[Block], view: View, m: &Metrics) -> (f64, f64, Vec<Slot>) {
    let per: Vec<usize> = blocks.iter().map(|b| crate::widget_graphs::per_column(b.graphs.len(), b.lines)).collect();
    // 위아래로 놓을 때는 같은 순서의 열끼리 너비를 맞춤
    let share = |columns: Vec<Vec<f64>>| -> Vec<Vec<f64>> {
        if view == View::Across {
            return columns;
        }
        let widest = |c: usize| columns.iter().filter_map(|w| w.get(c)).fold(0.0, |a: f64, b| a.max(*b));
        columns.iter().map(|w| (0..w.len()).map(widest).collect()).collect()
    };
    let columns = |i: usize| blocks[i].graphs.chunks(per[i]);
    let labels = share((0..blocks.len()).map(|i| columns(i).map(|c| c.iter().fold(0.0, |a: f64, g| a.max(g.label))).collect()).collect());
    let need = |g: &Graph, label: f64| label + g.values + if g.bar { m.bar.0 + m.bar.1 } else { 0.0 };
    let mut widths = share((0..blocks.len()).map(|i| match blocks[i].graphs.is_empty() {
        true => vec![blocks[i].note],
        false => columns(i).zip(&labels[i]).map(|(c, label)| c.iter().fold(0.0, |a: f64, g| a.max(need(g, *label)))).collect(),
    }).collect());
    let span = |w: &[f64]| w.iter().sum::<f64>() + (w.len() - 1) as f64 * m.column_gap;
    let widest = widths.iter().map(|w| span(w)).fold(0.0, f64::max);
    if view == View::One {
        // 열이 적은 계정도 카드를 채움
        for w in &mut widths {
            let (more, n) = (widest - span(w), w.len() as f64);
            w.iter_mut().for_each(|w| *w += (more / n).floor());
        }
    }
    let tall: Vec<f64> = blocks.iter().zip(&per).map(|(b, per)| (b.graphs.len().min(*per).max(1) as f64 * m.row).max(m.logo)).collect();
    let tallest = tall.iter().copied().fold(0.0, f64::max);
    let (mut x, mut y, mut slots) = (m.pad.0, m.pad.1, Vec::new());
    for (i, block) in blocks.iter().enumerate() {
        let left = x + m.logo + m.logo_gap;
        let inner = if view == View::Across { span(&widths[i]) } else { widest };
        let area = Rect { x, y, w: left - x + inner, h: if view == View::Down { tall[i] } else { tallest } };
        let top = |rows: usize| area.y + ((area.h - rows as f64 * m.row) / 2.0).floor();
        // 막대는 남는 자리를 모두 채움. 한 계정 안에서는 표시 값이 달라도 같은 길이
        let room = |g: &Graph, c: usize| (widths[i][c] - labels[i][c] - g.values - m.bar.1).max(1.0).floor();
        let bar = block.graphs.iter().enumerate().filter(|(_, g)| g.bar).map(|(n, g)| room(g, n / per[i])).fold(f64::MAX, f64::min);
        let mut cells = Vec::new();
        let mut at = left;
        for (c, graphs) in columns(i).enumerate() {
            let first = top(graphs.len());
            cells.extend(graphs.iter().enumerate().map(|(n, g)| Cell { left: at, right: at + widths[i][c], top: first + n as f64 * m.row, label: labels[i][c], bar: if g.bar { bar } else { 0.0 } }));
            at += widths[i][c] + m.column_gap;
        }
        let rows = block.graphs.len().min(per[i]).max(1);
        slots.push(Slot { area, left, rows: (top(rows), rows as f64 * m.row), cells });
        match view {
            View::Down => y += area.h + m.section_gap.1,
            View::Across => x += area.w + m.section_gap.0,
            View::One => {}
        }
    }
    let end = slots.last().map_or(Rect::default(), |s| s.area);
    (end.x + end.w + m.pad.0, end.y + end.h + m.pad.1 + if view == View::One { m.icons } else { 0.0 }, slots)
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: Metrics = Metrics { pad: (10.0, 7.0), row: 18.0, logo: 36.0, logo_gap: 8.0, section_gap: (21.0, 9.0), column_gap: 16.0, bar: (60.0, 8.0), icons: 22.0 };

    /// 라벨 너비마다 그래프 하나 (값 50)
    fn block(labels: &[f64], lines: usize) -> Block {
        Block { graphs: labels.iter().map(|label| Graph { label: *label, values: 50.0, bar: true }).collect(), lines, note: 0.0 }
    }

    #[test]
    fn accounts_stack_with_the_same_columns() {
        let (w, h, slots) = arrange(&[block(&[30.0, 40.0, 20.0], 6), block(&[20.0], 6)], View::Down, &M);
        assert_eq!((w, h), (10.0 + 44.0 + 158.0 + 10.0, 7.0 + 54.0 + 9.0 + 36.0 + 7.0));
        assert_eq!(slots[1].area, Rect { x: 10.0, y: 70.0, w: 202.0, h: 36.0 }, "그래프가 하나여도 로고 높이만큼");
        assert_eq!(slots[1].cells, [Cell { left: 54.0, right: 212.0, top: 79.0, label: 40.0, bar: 60.0 }], "라벨 칸과 막대 길이가 윗 계정과 같음");
        assert_eq!(slots[0].cells.iter().map(|c| c.top).collect::<Vec<_>>(), [7.0, 25.0, 43.0]);
    }

    #[test]
    fn accounts_side_by_side_keep_their_own_width() {
        let (w, h, slots) = arrange(&[block(&[30.0, 30.0, 40.0], 2), block(&[20.0], 2)], View::Across, &M);
        assert_eq!(h, 7.0 + 36.0 + 7.0);
        // 2줄에 그래프 셋: 두 개와 하나로 두 열, 혼자인 그래프는 가운데
        assert_eq!(slots[0].cells.iter().map(|c| (c.left, c.right, c.top)).collect::<Vec<_>>(), [(54.0, 202.0, 7.0), (54.0, 202.0, 25.0), (218.0, 376.0, 16.0)]);
        assert_eq!(slots[1].area, Rect { x: 376.0 + 21.0, y: 7.0, w: 44.0 + 138.0, h: 36.0 });
        assert_eq!(w, 376.0 + 21.0 + 182.0 + 10.0);
    }

    #[test]
    fn one_at_a_time_keeps_the_card_and_logo_still() {
        let out = Block { note: 70.0, lines: 2, ..Block::default() };
        let (w, h, slots) = arrange(&[block(&[30.0; 4], 2), block(&[30.0], 2), out], View::One, &M);
        assert_eq!((w, h), (10.0 + 44.0 + 2.0 * 148.0 + 16.0 + 10.0, 7.0 + 36.0 + 22.0 + 7.0));
        assert!(slots.iter().all(|s| s.area == slots[0].area));
        assert_eq!((slots[1].cells[0].right, slots[2].rows), (w - 10.0, (16.0, 18.0)), "열이 적은 계정도 카드를 채움");
    }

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
