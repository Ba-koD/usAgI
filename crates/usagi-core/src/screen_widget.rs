//! 화면 위젯: 다른 창 위에 항상 떠 있는 사용량 카드의 설정과 자리 계산.
//! 창과 그림은 플랫폼 앱이 맡음 (usagi-win/screen_widget.rs, usagi-mac/screen_widget.rs)

use crate::config::State;
use serde_json::{json, Value};
use std::time::Duration;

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
    /// 하나씩 볼 때 같은 가장자리에서 아이콘 줄 가운데까지의 거리. 계정마다 카드 너비가 달라도 아이콘은 제자리 (모두 볼 때 놓은 자리면 None)
    pub mid: Option<f64>,
}

/// 카드 크기. `narrow`는 하나씩 볼 때 가장 좁은 계정의 카드 너비
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub w: f64,
    pub h: f64,
    pub narrow: Option<f64>,
}

/// 카드를 놓을 모니터 번호와 자리, 카드 왼쪽 끝에서 아이콘 줄 가운데까지의 거리
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub screen: usize,
    pub card: Rect,
    pub middle: f64,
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
        Spot { screen: screen.id.clone(), right: right < left, bottom: bottom < top, dx: left.min(right), dy: top.min(bottom), mid: None }
    }

    /// 하나씩 볼 때 놓은 자리. `middle`은 카드 왼쪽 끝에서 아이콘 줄 가운데까지, `narrow`는 가장 좁은 계정의 카드 너비.
    /// 가장자리에 걸려 아이콘 줄이 가운데가 아니던 카드는 그 가장자리에 그대로 있을 때만 아이콘 자리를 지키고, 떼어 놓으면 카드 가운데로
    pub fn paged(card: Rect, middle: f64, narrow: f64, screen: &Screen) -> Spot {
        let (spot, s) = (Spot::of(card, screen), screen.full);
        let mid = |middle: f64| spot.dx + if spot.right { card.w - middle } else { middle };
        let kept = Spot { mid: Some(mid(middle)), ..spot.clone() };
        if (kept.centered(s, card.w, narrow).0 - inside(card, s).x).abs() < 0.75 {
            return kept;
        }
        Spot { mid: Some(mid(card.w / 2.0)), ..spot }
    }

    /// 하나씩 볼 때 너비 `w`인 카드의 왼쪽 끝과, 거기서 아이콘 줄 가운데까지의 거리. 아이콘 줄에서 양쪽으로 똑같이 늘어나고,
    /// 화면 가장자리에 걸리면 반대쪽으로만 늘어나 아이콘은 그대로. 가장 좁은 계정은 언제나 아이콘이 카드 가운데
    fn centered(&self, s: Rect, w: f64, narrow: f64) -> (f64, f64) {
        let gap = self.dx.min(MARGIN);
        let mid = self.mid.unwrap_or(self.dx + narrow / 2.0).max(gap + narrow / 2.0).min((s.w - narrow / 2.0).max(0.0));
        let near = (mid - w / 2.0).max(gap).min(s.w - w).max(0.0);
        if self.right { (s.x + s.w - near - w, w - (mid - near)) } else { (s.x + near, mid - near) }
    }

    /// 모두 볼 때 놓은 자리에 아이콘 줄의 자리를 정해 둠 (뒤로는 막대 길이나 크기를 바꿔도 아이콘이 제자리). 이미 정해졌거나 옮긴 적이 없으면 None
    pub fn pinned(state: &State, narrow: f64) -> Option<Spot> {
        Spot::load(state).filter(|spot| spot.mid.is_none()).map(|spot| Spot { mid: Some(spot.dx + narrow / 2.0), ..spot })
    }

    fn load(state: &State) -> Option<Spot> {
        let v = state.0.get("prefs")?.get("screenWidgetAt")?;
        let distance = |key: &str| v[key].as_f64().filter(|d| d.is_finite());
        Some(Spot { screen: v["screen"].as_str()?.into(), right: v["right"].as_bool()?, bottom: v["bottom"].as_bool()?, dx: distance("dx")?, dy: distance("dy")?, mid: distance("mid") })
    }

    pub(crate) fn json(&self) -> Value {
        json!({ "screen": self.screen, "right": self.right, "bottom": self.bottom, "dx": self.dx, "dy": self.dy, "mid": self.mid })
    }
}

/// 화면 밖으로 나간 카드를 안으로 옮김 (화면보다 크면 왼쪽 위에 맞춤)
fn inside(card: Rect, s: Rect) -> Rect {
    Rect { x: card.x.min(s.x + s.w - card.w).max(s.x), y: card.y.min(s.y + s.h - card.h).max(s.y), ..card }
}

/// 카드를 놓을 자리. 옮겨 둔 모니터가 없으면 주 모니터의 오른쪽 아래 (저장된 자리는 그대로라 다시 연결하면 돌아감).
/// `size`는 모니터마다 다를 수 있어서(배율) 모니터를 정한 뒤에 물어봄
pub fn place(state: &State, screens: &[Screen], size: impl Fn(usize) -> Size) -> Option<Place> {
    let spot = Spot::load(state).and_then(|spot| {
        let i = screens.iter().position(|s| s.id == spot.screen)?;
        Some((i, spot, screens[i].full))
    });
    let (i, spot, s) = match spot {
        Some(spot) => spot,
        None => {
            let i = screens.iter().position(|s| s.primary).or((!screens.is_empty()).then_some(0))?;
            (i, Spot { screen: String::new(), right: true, bottom: true, dx: MARGIN, dy: MARGIN, mid: None }, screens[i].work)
        }
    };
    let Size { w, h, narrow } = size(i);
    let (x, middle) = match narrow {
        Some(narrow) => spot.centered(s, w, narrow),
        None => (if spot.right { s.x + s.w - spot.dx - w } else { s.x + spot.dx }, w / 2.0),
    };
    let y = if spot.bottom { s.y + s.h - spot.dy - h } else { s.y + spot.dy };
    Some(Place { screen: i, card: inside(Rect { x, y, w, h }, screens[i].full), middle })
}

/// 화면 위젯을 켰는지 (기본 꺼짐)
pub fn enabled(state: &State) -> bool {
    state.pref_bool("screenWidget", false)
}

/// 잠갔는지: 마우스가 카드를 지나 뒤에 있는 창으로 감 (기본 꺼짐)
pub fn locked(state: &State) -> bool {
    state.pref_bool("screenWidgetLock", false)
}

/// 설정 창을 쓰는 동안 카드를 옮길 자리
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stack {
    /// 설정 창 바로 뒤
    Behind,
    /// 항상 위인 창을 뺀 맨 앞
    Front,
}

/// 앞에 있는 앱이 바뀐 뒤 설정 창이 올라오기를 기다리는 시간
pub const SETTLE: Duration = Duration::from_millis(500);

/// 설정 창(`settings`)이 앞에 있을 때 카드를 어디로 옮길지, 제자리면 None. `windows`는 항상 위가 아닌 창을 앞에서부터.
/// 앞에 있는 앱이 바뀐 뒤에 설정 창이 올라오기도 해서, 그때 설정 창 바로 뒤로 가면 다른 창에 모두 가려짐.
/// 아직 올라오지 않았으면 맨 앞에서 기다리고(곧 설정 창이 그 앞으로 옴), 기다릴 만큼 기다렸으면(`late`) 바로 뒤로
pub fn stack(windows: &[isize], card: isize, settings: isize, late: bool) -> Option<Stack> {
    let at = |w: isize| windows.iter().position(|x| *x == w);
    if late || windows.iter().find(|w| **w != card) == Some(&settings) {
        let behind = at(settings).map(|i| i + 1);
        return (behind.is_none() || at(card) != behind).then_some(Stack::Behind);
    }
    (at(card) != Some(0)).then_some(Stack::Front)
}

/// 크기 % (50부터, 기본 100). 위쪽은 모니터를 채우고도 남는 값이고, 그리는 크기는 모니터까지 (`fitted`).
/// 모서리를 끌 때 부드럽게 바뀌도록 소수 한 자리
pub(crate) fn checked_size(value: f64) -> f64 {
    ((value * 10.0).round() / 10.0).clamp(50.0, 3000.0)
}

pub(crate) fn size_percent(state: &State) -> f64 {
    checked_size(state.pref_f64("screenWidgetSize").unwrap_or(100.0))
}

/// 크기 배율
pub fn zoom(state: &State) -> f64 {
    size_percent(state) / 100.0
}

/// 배율 `zoom`으로 그린 카드가 모니터보다 크면 들어가는 배율로 다시 그림 → 그린 것과 그 배율.
/// `draw`는 배율로 그린 것과 크기, `room`은 모니터 크기 (같은 단위)
pub fn fitted<T>(zoom: f64, room: (f64, f64), mut draw: impl FnMut(f64) -> (T, (f64, f64))) -> (T, f64) {
    let (mut zoom, mut drawn) = (zoom, draw(zoom));
    // 글자 크기는 정수라 배율에 꼭 비례하지 않음: 넘친 만큼 줄이기를 몇 번까지
    for _ in 0..4 {
        let (w, h) = drawn.1;
        let k = (room.0 / w).min(room.1 / h);
        if k >= 1.0 || !k.is_finite() {
            break;
        }
        zoom *= k * 0.995;
        drawn = draw(zoom);
    }
    (drawn.0, zoom)
}

/// 카드의 모서리
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Corner {
    pub right: bool,
    pub bottom: bool,
}

impl Corner {
    /// 카드 안의 점 (`x`, `y`)가 크기를 바꾸는 모서리인지. `reach`는 잡는 자리의 길이, `radius`는 모서리 둥글기 (둥근 바깥쪽은 카드가 아니라 그만큼 더 안쪽까지)
    pub fn at((x, y): (f64, f64), (w, h): (f64, f64), reach: f64, radius: f64) -> Option<Corner> {
        let reach = (reach + radius * 0.3).min(w.min(h) / 3.0);
        let (right, bottom) = (x > w / 2.0, y > h / 2.0);
        let near = |v: f64, size: f64, end: bool| if end { size - v } else { v } < reach;
        (near(x, w, right) && near(y, h, bottom)).then_some(Corner { right, bottom })
    }

    /// 모서리를 (`dx`, `dy`)만큼 끈 크기 %. `card`는 크기가 `percent`일 때의 자리. 비율과 맞은편 모서리는 그대로, `screen` 안에서만 커짐
    pub fn pulled(self, percent: f64, card: Rect, (dx, dy): (f64, f64), screen: Rect) -> f64 {
        let (dx, dy) = (if self.right { dx } else { -dx }, if self.bottom { dy } else { -dy });
        // 마우스에서 가장 가까운 대각선 위의 점
        let k = ((card.w + dx) * card.w + (card.h + dy) * card.h) / (card.w * card.w + card.h * card.h);
        let wide = if self.right { screen.x + screen.w - card.x } else { card.x + card.w - screen.x };
        let tall = if self.bottom { screen.y + screen.h - card.y } else { card.y + card.h - screen.y };
        checked_size(percent * k.min((wide / card.w).min(tall / card.h).max(1.0)))
    }

    /// `card`의 크기를 (`w`, `h`)로 바꾼 자리 (맞은편 모서리는 그대로)
    pub fn resized(self, card: Rect, (w, h): (f64, f64)) -> Rect {
        Rect { x: if self.right { card.x } else { card.x + card.w - w }, y: if self.bottom { card.y } else { card.y + card.h - h }, w, h }
    }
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

/// 카드 바탕
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Paper {
    /// 밝은 바탕에 맞춘 글자 (어두운 글자)
    pub light: bool,
    /// 바탕색. 투명이면 None
    pub color: Option<(u8, u8, u8)>,
}

impl Paper {
    /// 기본 바탕
    pub fn plain(light: bool) -> Paper {
        Paper { light, color: Some(background(light)) }
    }

    /// "#RRGGBB". 투명이면 None
    pub fn hex(&self) -> Option<String> {
        self.color.map(|(r, g, b)| format!("#{r:02X}{g:02X}{b:02X}"))
    }
}

/// 바탕 색 설정값: auto(OS 라이트·다크 모드) | light | dark | clear(투명) | #RRGGBB. 잘못된 값은 None
pub(crate) fn back_value(text: &str) -> Option<String> {
    match text {
        "auto" | "light" | "dark" | "clear" => Some(text.into()),
        _ => crate::ui::ink_value(text).filter(|v| v.starts_with('#')),
    }
}

pub(crate) fn back(state: &State) -> String {
    back_value(&state.pref_str("screenWidgetBack", "auto")).unwrap_or_else(|| "auto".into())
}

/// 바탕 색 설정대로의 바탕. `light`는 작업 표시줄·메뉴 막대가 밝은지 (자동과 투명이 따름)
pub fn paper(state: &State, light: bool) -> Paper {
    let back = back(state);
    match (back.as_str(), crate::ui::ink_rgb(&back)) {
        // 직접 정한 색은 흰 글자와 검은 글자 중 더 잘 보이는 쪽
        (_, Some(color)) => Paper { light: crate::ui::contrast(color, (0, 0, 0)) > crate::ui::contrast(color, (255, 255, 255)), color: Some(color) },
        ("clear", _) => Paper { light, color: None },
        ("light", _) => Paper::plain(true),
        ("dark", _) => Paper::plain(false),
        _ => Paper::plain(light),
    }
}

/// 카드에 계정을 놓는 방법
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum View {
    /// 위아래로 모두
    #[default]
    Down,
    /// 옆으로 모두
    Across,
    /// 하나씩 (지금 계정 번호)
    One(usize),
}

/// 카드의 막대 길이: 가장 짧게, 기본, 가장 길게
pub const BAR: (f64, f64, f64) = (20.0, 60.0, 400.0);

/// 정한 막대 길이. 정하지 않았으면 기본
pub fn bar_length(px: Option<f64>) -> f64 {
    px.unwrap_or(BAR.1).clamp(BAR.0, BAR.2)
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
    /// 막대와 값 사이
    pub bar_gap: f64,
    /// 하나씩 볼 때 아래쪽 아이콘 줄의 너비와 높이
    pub icons: (f64, f64),
}

/// 그래프 하나가 쓰는 너비
#[derive(Clone, Copy, Debug)]
pub struct Graph {
    pub label: f64,
    /// 라벨과 막대를 뺀 나머지 (값과 그 앞의 간격)
    pub values: f64,
    /// 막대 길이. 막대를 그리지 않으면 0
    pub bar: f64,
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

/// 계정들을 카드에 놓음 → 카드 너비, 높이, 계정마다의 자리 (왼쪽 위가 원점).
/// 하나씩 볼 때 너비는 지금 계정에 맞추고, 높이는 가장 높은 계정에 맞춰 로고와 아이콘 줄의 높이가 그대로
pub fn arrange(blocks: &[Block], view: View, m: &Metrics) -> (f64, f64, Vec<Slot>) {
    let per: Vec<usize> = blocks.iter().map(|b| crate::widget_graphs::per_column(b.graphs.len(), b.lines)).collect();
    // 위아래로 놓을 때는 같은 순서의 열끼리 너비를 맞춤
    let share = |columns: Vec<Vec<f64>>| -> Vec<Vec<f64>> {
        if view != View::Down {
            return columns;
        }
        let widest = |c: usize| columns.iter().filter_map(|w| w.get(c)).fold(0.0, |a: f64, b| a.max(*b));
        columns.iter().map(|w| (0..w.len()).map(widest).collect()).collect()
    };
    let columns = |i: usize| blocks[i].graphs.chunks(per[i]);
    let labels = share((0..blocks.len()).map(|i| columns(i).map(|c| c.iter().fold(0.0, |a: f64, g| a.max(g.label))).collect()).collect());
    let need = |g: &Graph, label: f64| label + g.values + if g.bar > 0.0 { g.bar + m.bar_gap } else { 0.0 };
    let widths = share((0..blocks.len()).map(|i| match blocks[i].graphs.is_empty() {
        true => vec![blocks[i].note],
        false => columns(i).zip(&labels[i]).map(|(c, label)| c.iter().fold(0.0, |a: f64, g| a.max(need(g, *label)))).collect(),
    }).collect());
    let span = |w: &[f64]| w.iter().sum::<f64>() + (w.len() - 1) as f64 * m.column_gap;
    let widest = widths.iter().map(|w| span(w)).fold(0.0, f64::max);
    let tall: Vec<f64> = blocks.iter().zip(&per).map(|(b, per)| (b.graphs.len().min(*per).max(1) as f64 * m.row).max(m.logo)).collect();
    let tallest = tall.iter().copied().fold(0.0, f64::max);
    let (mut x, mut y, mut slots) = (m.pad.0, m.pad.1, Vec::new());
    for (i, block) in blocks.iter().enumerate() {
        let left = x + m.logo + m.logo_gap;
        let inner = match view {
            View::Down => widest,
            View::Across => span(&widths[i]),
            View::One(_) => span(&widths[i]).max(m.icons.0 - m.logo - m.logo_gap),
        };
        let area = Rect { x, y, w: left - x + inner, h: if view == View::Down { tall[i] } else { tallest } };
        let top = |rows: usize| area.y + ((area.h - rows as f64 * m.row) / 2.0).floor();
        let mut cells = Vec::new();
        let mut at = left;
        for (c, graphs) in columns(i).enumerate() {
            let first = top(graphs.len());
            cells.extend(graphs.iter().enumerate().map(|(n, g)| Cell { left: at, right: at + widths[i][c], top: first + n as f64 * m.row, label: labels[i][c], bar: g.bar }));
            at += widths[i][c] + m.column_gap;
        }
        let rows = block.graphs.len().min(per[i]).max(1);
        slots.push(Slot { area, left, rows: (top(rows), rows as f64 * m.row), cells });
        match view {
            View::Down => y += area.h + m.section_gap.1,
            View::Across => x += area.w + m.section_gap.0,
            View::One(_) => {}
        }
    }
    let (end, icons) = match view {
        View::One(current) => (slots.get(current), m.icons.1),
        _ => (slots.last(), 0.0),
    };
    let end = end.map_or(Rect::default(), |s| s.area);
    (end.x + end.w + m.pad.0, end.y + end.h + m.pad.1 + icons, slots)
}

/// 하나씩 볼 때 가장 좁은 계정의 카드 너비 (`arrange`의 자리로)
pub fn narrowest(slots: &[Slot], view: View, m: &Metrics) -> Option<f64> {
    matches!(view, View::One(_)).then(|| slots.iter().map(|s| s.area.w).fold(f64::MAX, f64::min) + 2.0 * m.pad.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: Metrics = Metrics { pad: (10.0, 7.0), row: 18.0, logo: 36.0, logo_gap: 8.0, section_gap: (21.0, 9.0), column_gap: 16.0, bar_gap: 8.0, icons: (100.0, 22.0) };

    /// 라벨 너비마다 그래프 하나 (값 50)
    fn block(labels: &[f64], lines: usize) -> Block {
        Block { graphs: labels.iter().map(|label| Graph { label: *label, values: 50.0, bar: 60.0 }).collect(), lines, note: 0.0 }
    }

    #[test]
    fn the_card_stays_right_behind_the_settings_window() {
        const CARD: isize = 1;
        const SETTINGS: isize = 2;
        let go = |windows: &[isize], late| stack(windows, CARD, SETTINGS, late);
        // 항상 위였던 카드는 목록에 없음
        assert_eq!(go(&[SETTINGS, 7, 8], false), Some(Stack::Behind));
        assert_eq!(go(&[SETTINGS, CARD, 7, 8], false), None);
        // 설정 창이 아직 다른 창 뒤: 맨 앞에서 기다리면 설정 창이 그 앞으로 옴
        assert_eq!(go(&[7, SETTINGS, 8], false), Some(Stack::Front));
        assert_eq!(go(&[CARD, 7, SETTINGS, 8], false), None);
        assert_eq!(go(&[7, SETTINGS, CARD, 8], false), Some(Stack::Front));
        // 다른 창에 가려졌거나 설정 창을 가리면 다시 바로 뒤로
        assert_eq!(go(&[SETTINGS, 7, 8, CARD], false), Some(Stack::Behind));
        assert_eq!(go(&[CARD, SETTINGS, 7], false), Some(Stack::Behind));
        // 계속 앞에 있는 다른 창은 기다리지 않음
        assert_eq!(go(&[CARD, 7, SETTINGS], true), Some(Stack::Behind));
        assert_eq!(go(&[7, SETTINGS, CARD], true), None);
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
    fn one_at_a_time_fits_the_width_and_keeps_the_logo_still() {
        let out = Block { note: 30.0, lines: 2, ..Block::default() };
        let blocks = [block(&[30.0; 4], 2), block(&[40.0], 2), out];
        let cards = [0, 1, 2].map(|i| arrange(&blocks, View::One(i), &M));
        let h = 7.0 + 36.0 + 22.0 + 7.0;
        assert_eq!(cards.each_ref().map(|c| (c.0, c.1)), [(10.0 + 44.0 + 2.0 * 148.0 + 16.0 + 10.0, h), (10.0 + 44.0 + 158.0 + 10.0, h), (10.0 + 100.0 + 10.0, h)], "짧은 안내 글자만 있어도 아이콘 줄은 들어감");
        let slots = &cards[0].2;
        assert!(slots.iter().all(|s| (s.area.x, s.area.y, s.area.h) == (10.0, 7.0, 36.0)), "로고는 같은 자리");
        assert_eq!((slots[1].cells[0].bar, slots[2].rows), (60.0, (16.0, 18.0)), "막대는 정한 길이 그대로");
    }

    #[test]
    fn bars_keep_the_length_they_were_given() {
        let mut b = block(&[30.0, 30.0, 30.0], 6);
        (b.graphs[1].bar, b.graphs[2].bar) = (120.0, 0.0);
        let (w, _, slots) = arrange(&[b, block(&[90.0], 6)], View::Down, &M);
        assert_eq!(slots[0].cells.iter().map(|c| c.bar).collect::<Vec<_>>(), [60.0, 120.0, 0.0]);
        assert_eq!((slots[1].cells[0].bar, w), (60.0, 10.0 + 44.0 + 90.0 + 50.0 + 120.0 + 8.0 + 10.0));
        assert_eq!([None, Some(5.0), Some(90.0), Some(900.0)].map(bar_length), [60.0, 20.0, 90.0, 400.0]);
    }

    /// 모두 볼 때의 크기
    fn all(w: f64, h: f64) -> impl Fn(usize) -> Size {
        move |_| Size { w, h, narrow: None }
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
        let p = place(&State(serde_json::Map::new()), &screens, all(200.0, 100.0)).unwrap();
        assert_eq!((p.screen, p.card.x, p.card.y), (1, 1920.0 - 216.0, 1032.0 - 116.0));
        assert_eq!(place(&State(serde_json::Map::new()), &[], all(200.0, 100.0)), None);
    }

    #[test]
    fn keeps_the_nearest_corner_when_the_size_changes() {
        let screens = [screen("A", 0.0, true), screen("B", 1920.0, false)];
        // B 모니터 오른쪽 위 모서리에서 10, 20
        let spot = Spot::of(Rect { x: 3840.0 - 210.0, y: 20.0, w: 200.0, h: 100.0 }, &screens[1]);
        assert_eq!((spot.right, spot.bottom, spot.dx, spot.dy), (true, false, 10.0, 20.0));
        for (w, h) in [(200.0, 100.0), (300.0, 180.0)] {
            assert_eq!(place(&saved(&spot), &screens, all(w, h)), Some(Place { screen: 1, card: Rect { x: 3840.0 - 10.0 - w, y: 20.0, w, h }, middle: w / 2.0 }));
        }
        // 모니터를 빼면 주 모니터의 처음 자리
        assert_eq!(place(&saved(&spot), &screens[..1], all(200.0, 100.0)).unwrap().card.x, 1920.0 - 216.0);
    }

    #[test]
    fn icons_stay_put_while_accounts_of_different_widths_take_turns() {
        let (screens, empty) = ([screen("A", 0.0, true)], State(serde_json::Map::new()));
        // 너비 `w`인 계정을 보일 때 카드의 양 끝과 화면 위 아이콘 줄 가운데
        let at = |state: &State, w: f64, narrow: f64| {
            let p = place(state, &screens, |_| Size { w, h: 100.0, narrow: Some(narrow) }).unwrap();
            (p.card.x, p.card.x + w, p.card.x + p.middle)
        };
        let drop = |x: f64, w: f64, middle: f64| saved(&Spot::paged(Rect { x, y: 300.0, w, h: 100.0 }, middle, 200.0, &screens[0]));
        // 넓은 곳에서는 양쪽으로 똑같이. 어느 계정을 보다가 옮겼어도
        for (x, w) in [(900.0, 200.0), (800.0, 400.0), (300.0, 200.0), (200.0, 400.0)] {
            let (state, mid) = (drop(x, w, w / 2.0), x + w / 2.0);
            assert_eq!([200.0, 300.0, 400.0].map(|w| at(&state, w, 200.0)), [200.0, 300.0, 400.0].map(|w| (mid - w / 2.0, mid + w / 2.0, mid)));
            assert_eq!(at(&state, 260.0, 260.0), (mid - 130.0, mid + 130.0, mid), "막대나 크기를 늘려도");
        }
        // 처음 자리(오른쪽 아래)와 왼쪽 끝: 넓은 계정은 안쪽으로만 늘어나고 아이콘은 그대로
        assert_eq!((at(&empty, 200.0, 200.0), at(&empty, 400.0, 200.0)), ((1704.0, 1904.0, 1804.0), (1504.0, 1904.0, 1804.0)));
        assert_eq!((at(&drop(5.0, 200.0, 100.0), 200.0, 200.0), at(&drop(5.0, 200.0, 100.0), 400.0, 200.0)), ((5.0, 205.0, 105.0), (5.0, 405.0, 105.0)));
        assert_eq!(at(&empty, 260.0, 260.0), (1644.0, 1904.0, 1774.0), "가장 좁은 계정은 언제나 아이콘이 가운데");
        // 가장자리를 따라 옮기면 그대로, 떼어 놓으면 놓은 자리에서 아이콘만 가운데로
        assert_eq!(at(&drop(1504.0, 400.0, 300.0), 400.0, 200.0), (1504.0, 1904.0, 1804.0));
        assert_eq!(at(&drop(1510.0, 400.0, 300.0), 400.0, 200.0), (1510.0, 1910.0, 1810.0));
        assert_eq!(at(&drop(1300.0, 400.0, 300.0), 400.0, 200.0), (1300.0, 1700.0, 1500.0));
        for x in [0.0, 3.0, 40.0, 700.0, 1400.0, 1512.0, 1520.0] {
            assert_eq!(at(&drop(x, 400.0, 200.0), 400.0, 200.0), (x, x + 400.0, x + 200.0), "놓은 카드는 움직이지 않음");
        }
        assert_eq!(at(&drop(1000.0, 200.0, 100.0), 1900.0, 200.0).0, 4.0, "화면만큼 넓어도 화면 안");
    }

    #[test]
    fn a_card_placed_with_all_accounts_gets_an_icon_place_once() {
        let screens = [screen("A", 0.0, true)];
        let spot = Spot::of(Rect { x: 1000.0, y: 300.0, w: 500.0, h: 100.0 }, &screens[0]);
        let pinned = Spot::pinned(&saved(&spot), 200.0).unwrap();
        assert_eq!((pinned.mid, pinned.dx), (Some(520.0), 420.0));
        assert_eq!((Spot::pinned(&saved(&pinned), 300.0), Spot::pinned(&State(serde_json::Map::new()), 200.0)), (None, None));
        assert_eq!(place(&saved(&pinned), &screens, all(500.0, 100.0)).unwrap().card.x, 1000.0, "다시 모두 보면 원래 자리");
    }

    #[test]
    fn a_pulled_corner_keeps_the_shape_and_the_opposite_corner() {
        let (card, screen) = (Rect { x: 1000.0, y: 500.0, w: 200.0, h: 100.0 }, screen("A", 0.0, true).full);
        let [tl, tr, bl, br] = [(false, false), (true, false), (false, true), (true, true)].map(|(right, bottom)| Corner { right, bottom });
        // 네 모서리 모두 바깥으로 끌면 커지고 안으로 끌면 작아짐
        for (corner, x, y) in [(tl, -1.0, -1.0), (tr, 1.0, -1.0), (bl, -1.0, 1.0), (br, 1.0, 1.0)] {
            assert_eq!(corner.pulled(100.0, card, (200.0 * x, 100.0 * y), screen), 200.0);
            assert_eq!(corner.pulled(100.0, card, (-50.0 * x, -25.0 * y), screen), 75.0);
            assert_eq!(corner.pulled(100.0, card, (-900.0 * x, -900.0 * y), screen), 50.0, "가장 작은 크기");
        }
        assert_eq!(br.pulled(100.0, card, (10.0, -20.0), screen), 100.0, "대각선을 가로질러 끌면 그대로");
        assert_eq!(br.pulled(100.0, card, (5000.0, 5000.0), screen), 460.0, "오른쪽 끝까지");
        assert_eq!(tl.pulled(100.0, card, (-5000.0, -5000.0), screen), 600.0, "왼쪽 위 끝까지");
        assert_eq!(tl.resized(card, (400.0, 200.0)), Rect { x: 800.0, y: 400.0, w: 400.0, h: 200.0 });
        assert_eq!(br.resized(card, (400.0, 200.0)), Rect { w: 400.0, h: 200.0, ..card });
        // 화면 밖에 걸친 카드를 잡아도 줄어들지 않음
        assert_eq!(br.pulled(100.0, Rect { x: 1850.0, ..card }, (0.0, 0.0), screen), 100.0);
    }

    #[test]
    fn corners_are_grabbed_inside_the_rounded_card() {
        let at = |x: f64, y: f64| Corner::at((x, y), (300.0, 120.0), 10.0, 9.0);
        assert_eq!((at(3.0, 3.0), at(298.0, 4.0)), (Some(Corner { right: false, bottom: false }), Some(Corner { right: true, bottom: false })));
        assert_eq!((at(3.0, 60.0), at(150.0, 3.0), at(20.0, 20.0)), (None, None, None));
        // 크게 늘리면 모서리도 크게 둥글어져 잡는 자리가 안쪽까지
        assert!(Corner::at((30.0, 30.0), (3000.0, 1200.0), 10.0, 90.0).is_some());
        assert!(Corner::at((30.0, 8.0), (60.0, 24.0), 10.0, 5.0).is_none(), "작은 카드도 가운데는 이동");
    }

    #[test]
    fn a_card_bigger_than_the_monitor_is_drawn_to_fit() {
        let draw = |zoom: f64| (zoom, ((200.0 * zoom).ceil(), (100.0 * zoom).ceil()));
        assert_eq!(fitted(3.0, (1920.0, 1080.0), draw), (3.0, 3.0));
        let (drawn, zoom) = fitted(30.0, (1920.0, 1080.0), draw);
        assert!(drawn == zoom && (9.4..=9.6).contains(&zoom), "{zoom}");
        assert_eq!(checked_size(99999.0), 3000.0);
    }

    #[test]
    fn the_background_follows_the_system_until_chosen() {
        let paper = |back: &str, light| paper(&State(json!({"prefs": {"screenWidgetBack": back}}).as_object().cloned().unwrap()), light);
        for light in [false, true] {
            assert_eq!((paper("auto", light), paper("gold", light)), (Paper::plain(light), Paper::plain(light)));
            assert_eq!((paper("light", light), paper("dark", light)), (Paper::plain(true), Paper::plain(false)));
            assert_eq!(paper("clear", light), Paper { light, color: None });
            assert_eq!(paper("#1F3A68", light), Paper { light: false, color: Some((0x1F, 0x3A, 0x68)) }, "짙은 색에는 흰 글자");
            assert!(paper("#FFD60A", light).light, "밝은 색에는 검은 글자");
        }
        assert_eq!((back_value("1f3a68"), back_value("plain"), back_value("gold")), (Some("#1F3A68".into()), None, None));
    }

    #[test]
    fn never_leaves_the_screen() {
        let screens = [screen("A", 0.0, true)];
        let spot = Spot::of(Rect { x: -80.0, y: 1050.0, w: 200.0, h: 100.0 }, &screens[0]);
        assert_eq!((spot.dx, spot.dy, spot.right, spot.bottom), (0.0, 0.0, false, true));
        let far = Spot { dx: 5000.0, ..spot };
        assert_eq!(place(&saved(&far), &screens, all(200.0, 100.0)).unwrap().card.x, 1720.0);
        assert_eq!(place(&saved(&far), &screens, |_| Size { w: 200.0, h: 100.0, narrow: Some(200.0) }).unwrap().card.x, 1720.0);
    }
}
