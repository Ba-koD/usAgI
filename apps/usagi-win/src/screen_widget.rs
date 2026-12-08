//! 화면 위젯: 다른 창 위에 항상 떠 있는 사용량 카드.
//!
//!   ╭────────────────────────────╮
//!   │ [Claude] 5시간 ▬▬▭▭   62%  │
//!   │          주간  ▬▭▭▭   38%  │
//!   ├────────────────────────────┤
//!   │ [OpenAI] 5시간 ▬▬▭▭   47%  │
//!   ╰────────────────────────────╯
//!
//! - 작업 표시줄 위젯과 같은 사용량. 그래프·표시 값·글자 색·막대는 따로 정함 (usagi-core widget_graphs)
//! - 끌어서 이동, 톱니바퀴나 더블클릭: 설정 창, 우클릭: 표시 값 전환 (작업 표시줄 위젯과 같음). 포커스는 가져가지 않음
//! - 하나씩 보기: 한 계정만 보이고 클릭하면 다음 계정. 카드 크기는 가장 큰 계정에 맞춰 그대로라 이어서 눌러도 뒤의 창이 눌리지 않음
//! - 전체 화면 앱 위에도 보임 (끄기 전까지 항상 위). 설정 창을 쓰는 동안만 설정 창 바로 뒤로

use crate::widget::{self, Content, Show, BAR_COLORS, SECOND_ALPHA, SECOND_GAP, SECOND_PX, VALUE_PX};
use crate::win::{self, Align, FontSpec, Image, TextRenderer};
use std::hash::{DefaultHasher, Hash, Hasher};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};
use usagi_core::config::State;
use usagi_core::screen_widget::{self, Rect, Spot};
use usagi_core::{logos, texts};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// 논리 크기 (96 DPI, 보통 크기 기준 px)
const PAD_X: f32 = 10.0;
const PAD_Y: f32 = 7.0;
const ROW_H: f32 = 18.0;
const LOGO: f32 = 16.0;
const LOGO_GAP: f32 = 8.0;
const LABEL_GAP: f32 = 8.0;
const BAR_W: f32 = 60.0;
const BAR_H: f32 = 5.0;
const VALUE_GAP: f32 = 8.0;
/// 계정 사이 (가운데에 구분선)
const SECTION_GAP: f32 = 9.0;
const RADIUS: f32 = 9.0;
/// 하나씩 볼 때 아래쪽 계정 아이콘 줄 (위 여백 포함)
const ICONS_H: f32 = 22.0;
const ICON: f32 = 14.0;
const ICON_GAP: f32 = 14.0;
/// 지금 계정 바탕이 아이콘보다 넓은 만큼 (가로, 세로)
const ICON_PAD: (f32, f32) = (6.0, 3.0);
/// 설정 단추(톱니바퀴)를 누를 수 있는 자리가 그림보다 넓은 만큼
const GEAR_PAD: f32 = 5.0;
const NAME_GAP: f32 = 5.0;
const NAME_PX: f32 = 11.0;
const LABEL: FontSpec = FontSpec { px: 12, weight: 700, face: "Malgun Gothic" };

/// 끌기 시작할 때의 마우스와 창 위치
struct Drag {
    cursor: POINT,
    window: POINT,
    moved: bool,
    gear: bool,
}

/// 마우스를 놓았을 때 한 일
pub enum Release {
    Moved(Spot),
    Click,
    Settings,
}

pub struct ScreenWidget {
    pub hwnd: HWND,
    text: TextRenderer,
    /// 그려 둔 내용과 설정 (같으면 1초마다 불려도 아무것도 하지 않음). 자리를 다시 잡아야 하면 None
    drawn: Option<u64>,
    at: (i32, i32),
    size: (i32, i32),
    /// 설정 단추를 누를 수 있는 자리 (창 안 좌표)
    gear: RECT,
    shown: bool,
    drag: Option<Drag>,
    /// 바로 뒤에 놓일 설정 창. 없으면(null) 항상 위
    under: HWND,
}

impl ScreenWidget {
    pub fn new(hwnd: HWND) -> Self {
        Self { hwnd, text: TextRenderer::new(), drawn: None, at: (0, 0), size: (0, 0), gear: unsafe { std::mem::zeroed() }, shown: false, drag: None, under: std::ptr::null_mut() }
    }

    /// 내용·설정·모니터 구성에 맞춰 그리고 놓음. 바뀐 것이 없으면 아무것도 하지 않음.
    /// 끄는 동안에는 건드리지 않음 (놓을 때 다시 불림)
    pub fn update(&mut self, content: &Content, state: &State, bars: bool, opacity: f64, light: bool) {
        if self.drag.is_some() {
            return;
        }
        if content.sections.is_empty() {
            return self.hide();
        }
        let (zoom, opacity) = (screen_widget::zoom(state) as f32, (opacity / 100.0 * 255.0).round() as u8);
        let mut h = DefaultHasher::new();
        (format!("{content:?}"), bars, (zoom * 100.0) as u32, opacity, light, usagi_core::i18n::is_en()).hash(&mut h);
        let key = h.finish();
        if self.shown && self.drawn == Some(key) {
            return;
        }
        let screens = win::screens();
        let list: Vec<_> = screens.iter().map(|(s, _)| s.clone()).collect();
        // 자리는 96 DPI 단위로 계산하고 그 모니터의 배율로 되돌림
        let sizes: Vec<Layout> = screens.iter().map(|(_, dpi)| Layout::new(&mut self.text, content, bars, dpi * zoom)).collect();
        let Some((i, rect)) = screen_widget::place(state, &list, |i| (sizes[i].w as f64 / screens[i].1 as f64, sizes[i].h as f64 / screens[i].1 as f64)) else {
            return self.hide();
        };
        let dpi = screens[i].1 as f64;
        let (at, layout) = (((rect.x * dpi).round() as i32, (rect.y * dpi).round() as i32), &sizes[i]);
        let img = draw(&mut self.text, content, layout, light);
        win::blit_layered(self.hwnd, Some(at), &img, opacity);
        (self.drawn, self.at, self.size) = (Some(key), at, (layout.w, layout.h));
        let ((x, y), icon, pad) = (layout.gear, layout.px(ICON), layout.px(GEAR_PAD));
        self.gear = RECT { left: x - pad, top: y - pad, right: x + icon + pad, bottom: y + icon + pad };
        if !self.shown {
            self.shown = true;
            self.stack(SWP_SHOWWINDOW);
        }
    }

    /// 설정 창을 쓰는 동안에는 그 창(`settings`)을 가리지 않게 바로 뒤로. null이면 다시 항상 위
    pub fn set_under(&mut self, settings: HWND) {
        if settings != self.under {
            self.under = settings;
            if self.shown {
                self.stack(0);
            }
        }
    }

    fn stack(&self, flags: SET_WINDOW_POS_FLAGS) {
        let after = if self.under.is_null() { HWND_TOPMOST } else { self.under };
        unsafe { SetWindowPos(self.hwnd, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | flags) };
    }

    /// 창 안 좌표가 설정 단추인지
    pub fn over_gear(&self, (x, y): (i32, i32)) -> bool {
        let g = self.gear;
        (g.left..g.right).contains(&x) && (g.top..g.bottom).contains(&y)
    }

    /// 모니터 구성·배율이 바뀌었거나 저장된 자리를 지움: 다음 update 때 다시 놓음
    pub fn replace(&mut self) {
        self.drawn = None;
    }

    fn hide(&mut self) {
        if self.shown {
            unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            self.shown = false;
        }
    }

    // -------------------------------------------------------------- 끌기

    /// `at`은 누른 자리 (창 안 좌표)
    pub fn drag_start(&mut self, at: (i32, i32)) {
        let mut cursor = POINT { x: 0, y: 0 };
        unsafe {
            GetCursorPos(&mut cursor);
            SetCapture(self.hwnd);
        }
        self.drag = Some(Drag { cursor, window: POINT { x: self.at.0, y: self.at.1 }, moved: false, gear: self.over_gear(at) });
    }

    pub fn drag_move(&mut self) {
        let Some(drag) = &mut self.drag else { return };
        let mut cursor = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut cursor) };
        let (dx, dy) = (cursor.x - drag.cursor.x, cursor.y - drag.cursor.y);
        // 누르다 살짝 흔들린 것은 이동이 아님
        let slack = unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
        drag.moved |= dx.abs() > slack.0 || dy.abs() > slack.1;
        if drag.moved {
            self.at = (drag.window.x + dx, drag.window.y + dy);
            unsafe { SetWindowPos(self.hwnd, std::ptr::null_mut(), self.at.0, self.at.1, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
        }
    }

    /// 놓음: 옮겼으면 기억할 자리, 제자리에서 놓았으면 클릭. 다른 창이 마우스를 가져가 끊긴 것(`released`가 거짓)은 클릭이 아님
    pub fn drag_end(&mut self, released: bool) -> Option<Release> {
        let drag = self.drag.take()?;
        unsafe { ReleaseCapture() };
        if !drag.moved {
            return released.then_some(if drag.gear { Release::Settings } else { Release::Click });
        }
        self.drawn = None; // 화면 밖으로 나갔거나 배율이 다른 모니터면 다시 놓음
        let device = win::monitor_device_of(self.hwnd)?.0;
        let (screen, dpi) = win::screens().into_iter().find(|(s, _)| s.id == device)?;
        let px = |v: i32| v as f64 / dpi as f64;
        Some(Release::Moved(Spot::of(Rect { x: px(self.at.0), y: px(self.at.1), w: px(self.size.0), h: px(self.size.1) }, &screen)))
    }
}

/// 칸 너비와 전체 크기 (실제 px)
struct Layout {
    scale: f32,
    bars: bool,
    label: i32,
    /// 뒤의 값 칸 (둘 다 볼 때만)
    second: i32,
    /// 한 번에 보이는 줄 수 (하나씩 볼 때는 가장 긴 계정)
    rows: usize,
    w: i32,
    h: i32,
    /// 설정 단추의 왼쪽 위
    gear: (i32, i32),
}

impl Layout {
    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    fn new(text: &mut TextRenderer, content: &Content, bars: bool, scale: f32) -> Self {
        let px = |v: f32| (v * scale).round() as i32;
        let mut widest = |values: &[String], size: f32| values.iter().map(|v| text.measure(v, widget::value_font(v, px(size))).0).max().unwrap_or(0);
        // 값이 바뀌어도 카드 너비가 흔들리지 않게 가장 긴 글자 기준
        let percents = ["100%".to_string(), texts::fmt_usage(1.0, false)];
        let [hours, days, _] = widget::widest_values();
        let times = [hours, days];
        let (first, second) = match content.show {
            Show::Percent => (widest(&percents, VALUE_PX), 0),
            Show::Time => (widest(&times, VALUE_PX), 0),
            Show::Both { time_first: false } => (widest(&percents, VALUE_PX), widest(&times, SECOND_PX)),
            Show::Both { time_first: true } => (widest(&times, VALUE_PX), widest(&percents, SECOND_PX)),
        };
        let spec = FontSpec { px: px(LABEL.px as f32), ..LABEL };
        let mut measure = |t: &String| text.measure(t, spec).0;
        let label = content.sections.iter().flat_map(|s| &s.rows).map(|r| measure(&r.label)).max().unwrap_or(0);
        let note = content.sections.iter().filter_map(|s| s.note.as_ref()).map(&mut measure).max().unwrap_or(0);
        let graphs = if label == 0 {
            0
        } else {
            label + px(LABEL_GAP) + if bars { px(BAR_W) + px(VALUE_GAP) } else { 0 } + first + if second > 0 { px(SECOND_GAP) + second } else { 0 }
        };
        let lines = content.sections.iter().map(|s| s.rows.len().max(1));
        let (rows, gaps, icons) = match content.pages {
            Some(_) => (lines.max().unwrap_or(1), 0, px(ICONS_H)),
            // 설정 단추는 마지막 계정 로고 아래 빈자리에. 그래프가 하나뿐이면 자리가 없어 한 줄 더
            None => {
                let gear = if content.sections.last().is_some_and(|s| s.rows.len() > 1) { 0 } else { px(ROW_H) };
                (lines.sum(), content.sections.len().saturating_sub(1) as i32, gear)
            }
        };
        let w = 2 * px(PAD_X) + px(LOGO) + px(LOGO_GAP) + graphs.max(note);
        let h = 2 * px(PAD_Y) + rows as i32 * px(ROW_H) + gaps * px(SECTION_GAP) + icons;
        // 하나씩 볼 때는 아이콘 줄 오른쪽 끝
        let gear = match content.pages {
            Some(_) => (w - px(PAD_X) - px(ICON), h - px(PAD_Y) - px(ICON)),
            None => (px(PAD_X) + (px(LOGO) - px(ICON)) / 2, h - px(PAD_Y) - (px(ROW_H) + px(ICON)) / 2),
        };
        Layout {
            scale,
            bars,
            label,
            second,
            rows,
            w,
            h,
            gear,
        }
    }
}

/// 둥근 사각형 마스크. `inset`만큼 안쪽으로
pub(crate) fn rounded(w: u32, h: u32, radius: f32, inset: f32) -> Vec<u8> {
    let Some(mut pm) = Pixmap::new(w, h) else { return vec![0; (w * h) as usize] };
    let (l, t, r, b, c) = (inset, inset, w as f32 - inset, h as f32 - inset, radius - inset);
    // 원에 가까운 3차 곡선 모서리
    let k = c * 0.4477;
    let mut p = PathBuilder::new();
    p.move_to(l + c, t);
    p.line_to(r - c, t);
    p.cubic_to(r - k, t, r, t + k, r, t + c);
    p.line_to(r, b - c);
    p.cubic_to(r, b - k, r - k, b, r - c, b);
    p.line_to(l + c, b);
    p.cubic_to(l + k, b, l, b - k, l, b - c);
    p.line_to(l, t + c);
    p.cubic_to(l, t + k, l + k, t, l + c, t);
    p.close();
    if let Some(path) = p.finish() {
        let mut paint = Paint { anti_alias: true, ..Paint::default() };
        paint.set_color_rgba8(255, 255, 255, 255);
        pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
    pm.data().chunks_exact(4).map(|p| p[3]).collect()
}

/// `width`에 들어가게 끝을 줄인 글자
fn fit(text: &mut TextRenderer, full: &str, font: FontSpec, width: i32) -> String {
    let mut short = full.to_string();
    let mut shown = short.clone();
    while !short.is_empty() && text.measure(&shown, font).0 > width {
        short.pop();
        shown = format!("{}…", short.trim_end());
    }
    if short.is_empty() { short } else { shown }
}

fn draw(text: &mut TextRenderer, content: &Content, l: &Layout, light: bool) -> Image {
    let px = |v: f32| (v * l.scale).round() as i32;
    let (w, h) = (l.w as u32, l.h as u32);
    let mut img = Image::new(w, h);
    // 테두리: 바탕색에 글자색을 조금 섞은 카드 위에 1px 안쪽으로 바탕색 카드
    let bg = screen_widget::background(light);
    let mix = |a: u8, b: u8| ((a as u32 * 78 + b as u32 * 22) / 100) as u8;
    let edge = (mix(bg.0, content.ink.0), mix(bg.1, content.ink.1), mix(bg.2, content.ink.2));
    img.blend_mask(0, 0, &rounded(w, h, RADIUS * l.scale, 0.0), w, h, edge, 255);
    img.blend_mask(0, 0, &rounded(w, h, RADIUS * l.scale, px(1.0).max(1) as f32), w, h, bg, 255);

    let label_font = FontSpec { px: px(LABEL.px as f32), ..LABEL };
    let (left, right) = (px(PAD_X) + px(LOGO) + px(LOGO_GAP), l.w - px(PAD_X));
    let icon = px(ICON) as u32;
    img.blend_mask(l.gear.0, l.gear.1, &logos::gear(icon), icon, icon, content.ink, 120);
    let mut y = px(PAD_Y);
    let mut shown = &content.sections[..];
    if let Some(pages) = &content.pages {
        shown = &shown[pages.current..=pages.current];
        // 짧은 계정은 가운데에
        y += (l.rows - shown[0].rows.len().max(1)) as i32 * px(ROW_H) / 2;
        // 계정 아이콘 줄: 지금 계정은 옅은 바탕 위에 진하게. 다른 계정은 옅게, 50% 이상 썼으면 막대 색 점
        let font = FontSpec { px: px(NAME_PX), ..LABEL };
        let wanted = text.measure(&pages.name, font).0 as f32 / l.scale;
        // 오른쪽 끝의 설정 단추를 뺀 자리의 가운데에
        let room = l.w as f32 / l.scale - 2.0 * PAD_X - ICON - ICON_GAP;
        let (at, name, total) = pages.icons(ICON as f64, ICON_GAP as f64, NAME_GAP as f64, wanted as f64, room as f64);
        let top = l.h - px(PAD_Y) - px(ICON);
        for (i, sec) in content.sections.iter().enumerate() {
            let (x, current) = (px(PAD_X + (room - total as f32) / 2.0 + at[i] as f32), i == pages.current);
            let name = if current { fit(text, &pages.name, font, px(name as f32) + 1) } else { String::new() };
            if current {
                let label = if name.is_empty() { 0 } else { px(NAME_GAP) + text.measure(&name, font).0 };
                let (w, h) = ((px(2.0 * ICON_PAD.0) + icon as i32 + label) as u32, px(2.0 * ICON_PAD.1) as u32 + icon);
                img.blend_mask(x - px(ICON_PAD.0), top - px(ICON_PAD.1), &rounded(w, h, 6.0 * l.scale, 0.0), w, h, content.ink, 34);
            }
            img.blend_mask(x, top, &logos::render(sec.id, icon), icon, icon, logos::brand_color(sec.id).unwrap_or(content.ink), if current { 255 } else { 110 });
            if current {
                text.draw(&mut img, x + icon as i32 + px(NAME_GAP), top + icon as i32 / 2, &name, font, content.ink, 235, Align::Left);
            } else if let Some(level @ 1..) = pages.levels[i] {
                let dot = px(5.0).max(3) as u32;
                img.blend_mask(x + icon as i32 - px(2.0), top - px(2.0), &rounded(dot, dot, dot as f32 / 2.0, 0.0), dot, dot, BAR_COLORS[level as usize], 255);
            }
        }
    }
    for (i, sec) in shown.iter().enumerate() {
        if i > 0 {
            let line = px(1.0).max(1);
            let len = right - px(PAD_X);
            img.blend_mask(px(PAD_X), y + (px(SECTION_GAP) - line) / 2, &vec![255; (len * line) as usize], len as u32, line as u32, content.ink, 36);
            y += px(SECTION_GAP);
        }
        let row_h = px(ROW_H);
        // 로고는 첫 줄에 맞춤
        let logo = px(LOGO) as u32;
        img.blend_mask(px(PAD_X), y + (row_h - logo as i32) / 2, &logos::render(sec.id, logo), logo, logo, logos::brand_color(sec.id).unwrap_or(content.ink), 255);
        if let Some(note) = &sec.note {
            text.draw(&mut img, left, y + row_h / 2, note, label_font, BAR_COLORS[2], 255, Align::Left);
            y += row_h;
            continue;
        }
        let ink = sec.ink.unwrap_or(content.ink);
        for row in &sec.rows {
            let mid = y + row_h / 2;
            text.draw(&mut img, left, mid, &row.label, label_font, ink, 235, Align::Left);
            if l.bars {
                let (bw, bh, bx) = (px(BAR_W) as u32, px(BAR_H).max(4) as u32, left + l.label + px(LABEL_GAP));
                let top = mid - bh as i32 / 2;
                img.blend_mask(bx, top, &widget::bar_mask(bw, bh, bw), bw, bh, content.ink, 55);
                let shown = if row.left { (1.0 - row.ratio).max(0.0) } else { row.ratio };
                if row.known && shown > 0.0 {
                    let fill = ((bw as f64 * shown.min(1.0)).round() as u32).max(bh);
                    img.blend_mask(bx, top, &widget::bar_mask(bw, bh, fill), bw, bh, BAR_COLORS[texts::level(row.ratio) as usize], 255);
                }
            }
            let first_right = if l.second > 0 { right - l.second - px(SECOND_GAP) } else { right };
            text.draw(&mut img, first_right, mid, &row.value, widget::value_font(&row.value, px(VALUE_PX)), ink, 255, Align::Right);
            if let Some(second) = &row.second {
                text.draw(&mut img, right, mid, second, widget::value_font(second, px(SECOND_PX)), ink, SECOND_ALPHA, Align::Right);
            }
            y += row_h;
        }
    }
    img
}

/// 창 없이 카드 그림 (설정 창 미리 보기)
pub fn preview(content: &Content, bars: bool, scale: f32, light: bool) -> Image {
    let mut text = TextRenderer::new();
    let layout = Layout::new(&mut text, content, bars, scale);
    draw(&mut text, content, &layout, light)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widget::{Row, Section};
    use usagi_core::engine::ProviderId;

    fn content(value: &str, rows: usize, note: Option<&str>) -> Content {
        let row = Row { key: "5시간".into(), label: "5시간".into(), value: value.into(), ratio: 0.4, known: true, left: false, percent: false, second: None, short: None };
        let section = |rows, note: Option<&str>| Section { id: ProviderId::Claude, key: "c".into(), rows, note: note.map(Into::into), ink: None };
        let mut sections = vec![section(vec![row; rows], None)];
        sections.extend(note.map(|n| section(Vec::new(), Some(n))));
        Content { sections, pages: None, lines: 2, rabbit: None, ink: win::INK_ON_DARK, show: Show::Time }
    }

    #[test]
    fn card_width_stays_put_while_the_time_counts_down() {
        let size = |c: &Content| { let i = preview(c, true, 1.0, false); (i.w, i.h) };
        assert_eq!(size(&content("23시간 59분", 2, None)), size(&content("5분", 2, None)));
        let (two, three) = (size(&content("5분", 2, None)), size(&content("5분", 3, None)));
        assert_eq!((three.0, three.1 - two.1), (two.0, ROW_H as u32), "그래프마다 한 줄");
        assert!(size(&content("5분", 2, Some("로그인 필요"))).1 > two.1);
        assert!(preview(&content("5분", 2, None), false, 1.0, false).w < two.0, "막대를 끄면 좁아짐");
    }

    #[test]
    fn card_size_stays_put_while_turning_accounts() {
        let paged = |current| {
            let mut c = content("5분", 3, Some("로그인 필요"));
            c.pages = Some(usagi_core::widget_graphs::Pages { current, name: "아주 긴 계정 이름도 카드 너비는 그대로".into(), levels: vec![Some(0), Some(2)] });
            let img = preview(&c, true, 1.0, false);
            (img.w, img.h)
        };
        assert_eq!(paged(0), paged(1));
        assert!(paged(0).1 < preview(&content("5분", 3, Some("로그인 필요")), true, 1.0, false).h);
    }

    #[test]
    fn the_settings_button_stays_put_and_inside_the_card() {
        let mut text = TextRenderer::new();
        let mut gear = |c: &Content, scale| {
            let l = Layout::new(&mut text, c, true, scale);
            assert!(l.gear.0 >= 0 && l.gear.1 >= 0 && l.gear.0 + l.px(ICON) <= l.w && l.gear.1 + l.px(ICON) <= l.h);
            (l.gear, l.h)
        };
        let paged = |current| Content { pages: Some(usagi_core::widget_graphs::Pages { current, name: "긴 이름".into(), levels: vec![Some(0), Some(2)] }), ..content("5분", 3, Some("로그인 필요")) };
        assert_eq!(gear(&paged(0), 0.5), gear(&paged(1), 0.5), "계정을 넘겨도 같은 자리");
        // 모두 볼 때: 마지막 계정 로고 아래. 한 줄뿐이면 카드를 한 줄 늘림
        let (one, two, three) = (gear(&content("5분", 1, None), 1.0).1, gear(&content("5분", 2, None), 1.0).1, gear(&content("5분", 3, None), 1.0).1);
        assert_eq!((two - one, three - two), (0, ROW_H as i32));
    }

    #[test]
    fn card_corners_are_clear_and_the_inside_is_solid() {
        let img = preview(&content("5분", 1, None), true, 1.5, false);
        let alpha = |x: u32, y: u32| img.px[((y * img.w + x) * 4 + 3) as usize];
        assert_eq!((alpha(0, 0), alpha(img.w - 1, img.h - 1)), (0, 0));
        assert_eq!((alpha(img.w / 2, 0), alpha(img.w / 2, img.h / 2)), (255, 255));
    }
}
