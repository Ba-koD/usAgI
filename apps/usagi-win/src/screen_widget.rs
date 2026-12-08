//! 화면 위젯: 다른 창 위에 항상 떠 있는 사용량 카드.
//!
//!   ╭────────────────────────────╮
//!   │          5시간 ▬▬▭▭   62%  │
//!   │ [Claude] 주간  ▬▭▭▭   38%  │
//!   │          Fable ▭▭▭▭    3%  │
//!   ├────────────────────────────┤
//!   │ [OpenAI] 5시간 ▬▬▭▭   47%  │
//!   ╰────────────────────────────╯
//!
//! - 작업 표시줄 위젯과 같은 사용량. 그래프·표시 값·글자 색·막대는 따로 정함 (usagi-core widget_graphs)
//! - 끌어서 이동, 로고(마우스를 올리면 톱니바퀴): 설정 창, 우클릭: 표시 값 전환 (작업 표시줄 위젯과 같음). 포커스는 가져가지 않음
//! - 모두 볼 때는 어디든 더블클릭해도 설정 창
//! - 하나씩 보기: 한 계정만 보이고 클릭하면 다음 계정, 아래 아이콘을 클릭하면 그 계정 (로고는 제자리에서, 그래프는 옆으로 밀리며 바뀜). 카드 크기는 가장 큰 계정에 맞춰 그대로라 이어서 눌러도 뒤의 창이 눌리지 않음
//! - 전체 화면 앱 위에도 보임 (끄기 전까지 항상 위). 설정 창을 쓰는 동안만 설정 창 바로 뒤로

use crate::widget::{self, Content, BAR_COLORS, SECOND_ALPHA, SECOND_GAP, SECOND_PX, VALUE_PX};
use crate::win::{self, Align, FontSpec, Image, TextRenderer};
use std::hash::{DefaultHasher, Hash, Hasher};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};
use usagi_core::config::State;
use usagi_core::motion::{self, Fade, Gear, Step};
use usagi_core::screen_widget::{self, Block, Graph, Metrics, Rect, Slot, Spot, View};
use usagi_core::widget_look::Show;
use usagi_core::{logos, texts};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// 논리 크기 (96 DPI, 보통 크기 기준 px)
const PAD_X: f32 = 10.0;
const PAD_Y: f32 = 7.0;
const ROW_H: f32 = 18.0;
/// 줄 수와 상관없이 같은 크기. 한 줄짜리 계정은 로고 높이만큼 자리를 차지함
const LOGO: f32 = 36.0;
const LOGO_GAP: f32 = 8.0;
const LABEL_GAP: f32 = 8.0;
const BAR_W: f32 = 60.0;
const BAR_H: f32 = 5.0;
const VALUE_GAP: f32 = 8.0;
/// 계정 사이 (가운데에 구분선)
const SECTION_GAP: f32 = 9.0;
const ACROSS_GAP: f32 = 21.0;
/// 한 계정의 그래프를 여러 열로 나눌 때 열 사이
const COLUMN_GAP: f32 = 16.0;
const RADIUS: f32 = 9.0;
/// 하나씩 볼 때 아래쪽 계정 아이콘 줄 (위 여백 포함)
const ICONS_H: f32 = 22.0;
const ICON: f32 = 14.0;
const ICON_GAP: f32 = 14.0;
/// 지금 계정 바탕이 아이콘보다 넓은 만큼 (가로, 세로)
const ICON_PAD: (f32, f32) = (6.0, 3.0);
/// 로고와 아이콘을 누를 수 있는 자리가 그림보다 넓은 만큼
const ZONE_PAD: f32 = 5.0;
const NAME_GAP: f32 = 5.0;
const NAME_PX: f32 = 11.0;
const LABEL: FontSpec = FontSpec { px: 12, weight: 700, face: "Malgun Gothic" };

/// 카드에서 누르는 자리
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    Card,
    /// 계정 로고 (몇 번째로 보이는지): 설정 창
    Logo(usize),
    /// 하나씩 볼 때 아래쪽 계정 아이콘 (몇 번째 계정인지)
    Account(usize),
}

/// 끌기 시작할 때의 마우스와 창 위치
struct Drag {
    cursor: POINT,
    window: POINT,
    moved: bool,
}

/// 마우스를 놓았을 때 한 일
pub enum Release {
    Moved(Spot),
    Click(Zone),
}

pub struct ScreenWidget {
    pub hwnd: HWND,
    text: TextRenderer,
    /// 그려 둔 내용과 설정 (같으면 1초마다 불려도 아무것도 하지 않음). 자리를 다시 잡아야 하면 None
    drawn: Option<u64>,
    at: (i32, i32),
    size: (i32, i32),
    /// 단추와 아이콘을 누를 수 있는 자리 (창 안 좌표)
    zones: Vec<(RECT, Zone)>,
    shown: bool,
    drag: Option<Drag>,
    /// 누르는 중인 자리
    pressed: Zone,
    /// 하나씩 볼 때의 지금 계정과, 넘기는 중이면 나가는 계정과 시작한 때
    account: Option<String>,
    turn: Option<(String, std::time::Instant)>,
    gear: Gear,
    /// 마지막으로 그린 내용과, 모양(보기·줄 수·표시 값·그래프)을 바꾸는 중이면 이전 그림과 자리, 시작한 때
    last: Option<Content>,
    morph: Option<(Image, (i32, i32), std::time::Instant)>,
    fade: Fade,
    /// 설정에서 꺼서 사라지는 중
    leaving: bool,
    /// 바로 뒤에 놓일 설정 창. 없으면(null) 항상 위
    under: HWND,
}

impl ScreenWidget {
    pub fn new(hwnd: HWND) -> Self {
        Self { hwnd, text: TextRenderer::new(), drawn: None, at: (0, 0), size: (0, 0), zones: Vec::new(), shown: false, drag: None, pressed: Zone::Card, account: None, turn: None, gear: Gear::default(), last: None, morph: None, fade: Fade::default(), leaving: false, under: std::ptr::null_mut() }
    }

    /// 내용·설정·모니터 구성에 맞춰 그리고 놓음. 바뀐 것이 없으면 아무것도 하지 않음.
    /// 끄는 동안에는 건드리지 않음 (놓을 때 다시 불림)
    pub fn update(&mut self, content: &Content, state: &State, light: bool) {
        if self.drag.is_some() {
            return;
        }
        if content.sections.is_empty() {
            return self.hide();
        }
        self.gear.tick();
        self.fade.set(!self.leaving);
        self.fade.tick();
        let account = content.pages.as_ref().map(|p| content.sections[p.current].key.clone());
        if let (true, Some(old), Some(new)) = (self.shown, &self.account, &account) {
            if old != new {
                self.turn = Some((old.clone(), std::time::Instant::now()));
            }
        }
        self.account = account;
        let turn = self.turn.take().and_then(|(old, start)| Some((content.sections.iter().position(|s| s.key == old)?, motion::turn(start)?, (old, start))));
        let moving = Moving { turn: turn.as_ref().filter(|_| content.pages.is_some()).map(|t| (t.0, t.1)), gear: self.gear.shown() };
        self.turn = turn.map(|t| t.2);
        let (zoom, opacity) = (screen_widget::zoom(state) as f32, (screen_widget::opacity(state) / 100.0 * 255.0).round() as u8);
        let opacity = (opacity as f32 * self.fade.level()).round() as u8;
        let mut mix = self.morph.as_ref().and_then(|m| motion::turn(m.2)).map(|s| s.into.1);
        if mix.is_none() {
            self.morph = None;
        }
        let mut h = DefaultHasher::new();
        (format!("{content:?}{moving:?}{mix:?}"), (zoom * 100.0).round() as u32, opacity, light, usagi_core::i18n::is_en()).hash(&mut h);
        let key = h.finish();
        if self.shown && self.drawn == Some(key) {
            return;
        }
        let screens = win::screens();
        let list: Vec<_> = screens.iter().map(|(s, _)| s.clone()).collect();
        // 자리는 96 DPI 단위로 계산하고 그 모니터의 배율로 되돌림
        let sizes: Vec<Layout> = screens.iter().map(|(_, dpi)| Layout::new(&mut self.text, content, dpi * zoom)).collect();
        let Some((i, rect)) = screen_widget::place(state, &list, |i| (sizes[i].w as f64 / screens[i].1 as f64, sizes[i].h as f64 / screens[i].1 as f64)) else {
            return self.hide();
        };
        let dpi = screens[i].1 as f64;
        let (at, layout) = (((rect.x * dpi).round() as i32, (rect.y * dpi).round() as i32), &sizes[i]);
        if let Some(old) = self.last.take().filter(|old| self.shown && old.shape(true) != content.shape(true)) {
            let before = Layout::new(&mut self.text, &old, layout.scale);
            self.morph = Some((draw(&mut self.text, &old, &before, light, "", Moving::default()), self.at, std::time::Instant::now()));
            mix = Some(0.0);
        }
        self.last = Some(content.clone());
        let img = draw(&mut self.text, content, layout, light, "", moving);
        let (img, from) = match (&self.morph, mix) {
            (Some((old, was, _)), Some(mix)) => blended((old, *was), (&img, at), mix),
            _ => (img, at),
        };
        win::blit_layered(self.hwnd, Some(from), &img, opacity);
        (self.drawn, self.at, self.size) = (Some(key), at, (layout.w, layout.h));
        self.zones = layout.zones();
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

    /// 움직이는 중이면 true (그동안 앱이 틱을 촘촘하게)
    pub fn animating(&self) -> bool {
        self.drag.is_none() && (self.turn.is_some() || self.gear.moving() || self.morph.is_some() || self.fade.moving())
    }

    /// 설정에서 켜고 끔. 끄면 서서히 사라짐
    pub fn set_on(&mut self, on: bool) {
        self.leaving = !on;
        self.fade.set(on);
    }

    /// 꺼서 다 사라짐 (창을 없애도 됨)
    pub fn gone(&self) -> bool {
        self.leaving && (self.fade.gone() || !self.shown)
    }

    /// 하나씩 보는 중 (클릭하면 다음 계정)
    pub fn paged(&self) -> bool {
        self.account.is_some()
    }

    /// 마우스가 움직인 자리 (창 안 좌표), 카드를 벗어났으면 None. 다시 그려야 하면 true
    pub fn hover(&mut self, at: Option<(i32, i32)>) -> bool {
        let over = match at.map(|at| self.zone(at)) {
            Some(Zone::Logo(i)) => Some(i),
            _ => None,
        };
        self.drag.is_none() && self.gear.hover(over)
    }

    /// 로고에 마우스를 올려 톱니바퀴로 바뀌어 있음
    pub fn on_gear(&self) -> bool {
        self.gear.is_over()
    }

    /// 창 안 좌표가 어느 자리인지
    pub fn zone(&self, (x, y): (i32, i32)) -> Zone {
        self.zones.iter().find(|(r, _)| (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y)).map_or(Zone::Card, |z| z.1)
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
        (self.last, self.morph, self.fade) = (None, None, Fade::default());
    }

    // -------------------------------------------------------------- 끌기

    /// `at`은 누른 자리 (창 안 좌표)
    pub fn drag_start(&mut self, at: (i32, i32)) {
        // 모양이 바뀌는 짧은 동안은 창이 두 모양을 합친 크기라 누르지 않은 것으로 봄
        if self.morph.is_some() {
            return;
        }
        let mut cursor = POINT { x: 0, y: 0 };
        unsafe {
            GetCursorPos(&mut cursor);
            SetCapture(self.hwnd);
        }
        self.pressed = self.zone(at);
        self.drag = Some(Drag { cursor, window: POINT { x: self.at.0, y: self.at.1 }, moved: false });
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
            return released.then_some(Release::Click(self.pressed));
        }
        self.drawn = None; // 화면 밖으로 나갔거나 배율이 다른 모니터면 다시 놓음
        let device = win::monitor_device_of(self.hwnd)?.0;
        let (screen, dpi) = win::screens().into_iter().find(|(s, _)| s.id == device)?;
        let px = |v: i32| v as f64 / dpi as f64;
        Some(Release::Moved(Spot::of(Rect { x: px(self.at.0), y: px(self.at.1), w: px(self.size.0), h: px(self.size.1) }, &screen)))
    }
}

/// 모양을 바꾸는 한 장면: 이전 그림과 새 그림(각각 화면 위 자리)을 합친 크기에 `mix`(0..1)만큼 섞음
fn blended((old, a): (&Image, (i32, i32)), (new, b): (&Image, (i32, i32)), mix: f32) -> (Image, (i32, i32)) {
    let from = (a.0.min(b.0), a.1.min(b.1));
    let right = (a.0 + old.w as i32).max(b.0 + new.w as i32);
    let bottom = (a.1 + old.h as i32).max(b.1 + new.h as i32);
    let mut img = Image::new((right - from.0) as u32, (bottom - from.1) as u32);
    for (src, at, alpha) in [(old, a, 1.0 - mix), (new, b, mix)] {
        img.add(src, (at.0 - from.0, at.1 - from.1), 0..src.w as i32, alpha);
    }
    (img, from)
}

/// 칸 너비와 전체 크기 (실제 px)
struct Layout {
    scale: f32,
    view: View,
    w: i32,
    h: i32,
    /// 계정마다의 자리 (하나씩 볼 때는 계정을 넘겨도 로고가 같은 자리)
    slots: Vec<Slot>,
    /// 계정·그래프마다 둘 다 볼 때 뒤의 값 칸 너비
    seconds: Vec<Vec<i32>>,
    /// 하나씩 볼 때 아래쪽 아이콘마다 왼쪽 끝과 너비 (지금 계정은 이름까지)
    icons: Vec<(i32, i32)>,
    /// 자리에 맞춘 지금 계정 이름
    name: String,
}

impl Layout {
    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    /// 누를 수 있는 자리. 그림보다 넓게, 옆 아이콘과의 가운데까지
    fn zones(&self) -> Vec<(RECT, Zone)> {
        let (logo, icon, pad, edge) = (self.px(LOGO), self.px(ICON), self.px(ZONE_PAD), self.px(ICON_PAD.0));
        let logos = if self.view == View::One { 0..1 } else { 0..self.slots.len() };
        let mut zones: Vec<_> = logos.map(|i| (i, self.logo(i))).map(|(i, (x, y))| (RECT { left: x - pad, top: y - pad, right: x + logo + pad, bottom: y + logo + pad }, Zone::Logo(i))).collect();
        let top = self.icons_top();
        for (i, &(x, w)) in self.icons.iter().enumerate() {
            let left = if i == 0 { x - edge } else { (self.icons[i - 1].0 + self.icons[i - 1].1 + x) / 2 };
            let right = self.icons.get(i + 1).map_or(x + w + edge, |next| (x + w + next.0) / 2);
            zones.push((RECT { left, top: top - pad, right, bottom: top + icon + pad }, Zone::Account(i)));
        }
        zones
    }

    /// 로고의 왼쪽 위
    fn logo(&self, i: usize) -> (i32, i32) {
        let area = self.slots[i].area;
        (area.x as i32, (area.y + area.h / 2.0) as i32 - self.px(LOGO) / 2)
    }

    fn icons_top(&self) -> i32 {
        self.h - self.px(PAD_Y) - self.px(ICON)
    }

    fn new(text: &mut TextRenderer, content: &Content, scale: f32) -> Self {
        let px = |v: f32| (v * scale).round() as i32;
        let mut widest = |values: &[String], size: f32| values.iter().map(|v| text.measure(v, widget::value_font(v, px(size))).0).max().unwrap_or(0);
        // 값이 바뀌어도 카드 너비가 흔들리지 않게 가장 긴 글자 기준
        let percents = ["100%".to_string(), texts::fmt_usage(1.0, false)];
        let [hours, days, _] = widget::widest_values();
        let times = [hours, days];
        let mut value = |show| match show {
            Show::Percent => (widest(&percents, VALUE_PX), 0),
            Show::Time => (widest(&times, VALUE_PX), 0),
            Show::Both { time_first: false } => (widest(&percents, VALUE_PX), widest(&times, SECOND_PX)),
            Show::Both { time_first: true } => (widest(&times, VALUE_PX), widest(&percents, SECOND_PX)),
        };
        // 계정·그래프마다 (막대를 그리는지, 값 칸)
        let values: Vec<Vec<(bool, (i32, i32))>> = content.sections.iter().map(|s| s.rows.iter().map(|r| s.look_of(r)).map(|l| (l.bars, value(l.show))).collect()).collect();
        let spec = FontSpec { px: px(LABEL.px as f32), ..LABEL };
        let mut measure = |t: &String| text.measure(t, spec).0;
        let blocks: Vec<Block> = content.sections.iter().zip(&values).map(|(s, values)| Block {
            graphs: s.rows.iter().zip(values).map(|(r, (bar, (first, second)))| Graph {
                label: measure(&r.label) as f64,
                values: (px(LABEL_GAP) + first + if *second > 0 { px(SECOND_GAP) + second } else { 0 }) as f64,
                bar: *bar,
            }).collect(),
            lines: s.look.lines,
            note: s.note.as_ref().map_or(0, &mut measure) as f64,
        }).collect();
        let view = if content.pages.is_some() { View::One } else if content.across { View::Across } else { View::Down };
        let f = |v: f32| px(v) as f64;
        let m = Metrics { pad: (f(PAD_X), f(PAD_Y)), row: f(ROW_H), logo: f(LOGO), logo_gap: f(LOGO_GAP), section_gap: (f(ACROSS_GAP), f(SECTION_GAP)), column_gap: f(COLUMN_GAP), bar: (f(BAR_W), f(VALUE_GAP)), icons: f(ICONS_H) };
        let (w, h, slots) = screen_widget::arrange(&blocks, view, &m);
        let (w, h) = (w as i32, h as i32);
        let seconds = values.iter().map(|rows| rows.iter().map(|r| r.1.1).collect()).collect();
        let (mut row, mut name) = (Vec::new(), String::new());
        if let Some(pages) = &content.pages {
            let font = FontSpec { px: px(NAME_PX), ..LABEL };
            let wanted = text.measure(&pages.name, font).0 as f32 / scale;
            let room = w as f32 / scale - 2.0 * PAD_X;
            let (at, name_room, total) = pages.icons(ICON as f64, ICON_GAP as f64, NAME_GAP as f64, wanted as f64, room as f64);
            name = fit(text, &pages.name, font, px(name_room as f32) + 1);
            let label = if name.is_empty() { 0 } else { px(NAME_GAP) + text.measure(&name, font).0 };
            row = at.iter().enumerate().map(|(i, at)| (px(PAD_X + (room - total as f32) / 2.0 + *at as f32), px(ICON) + if i == pages.current { label } else { 0 })).collect();
        }
        Layout { scale, view, w, h, slots, seconds, icons: row, name }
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

/// 움직이는 중인 것: 나가는 계정과 전환 장면, 톱니바퀴로 바뀌는 로고 (몇 번째로 보이는지, 바뀐 정도)
#[derive(Clone, Copy, Debug, Default)]
struct Moving {
    turn: Option<(usize, Step)>,
    gear: Option<(usize, f32)>,
}

fn draw(text: &mut TextRenderer, content: &Content, l: &Layout, light: bool, focus: &str, moving: Moving) -> Image {
    let current = content.pages.as_ref().map(|p| p.current);
    let mut img = base(text, content, l, light, current, moving.gear);
    let (Some(to), Some((from, step))) = (current, moving.turn) else {
        for i in current.map_or(0..content.sections.len(), |i| i..i + 1) {
            graphs(text, &mut img, content, l, i, focus, (0.0, 1.0));
        }
        return img;
    };
    // 로고와 아이콘은 제자리에서 섞이고, 그래프는 누른 아이콘 쪽에서 밀려 들어옴
    let mut mixed = Image::new(img.w, img.h);
    mixed.add(&base(text, content, l, light, Some(from), moving.gear), (0, 0), 0..l.w, 1.0 - step.into.1);
    mixed.add(&img, (0, 0), 0..l.w, step.into.1);
    let way = if to > from { motion::SLIDE } else { -motion::SLIDE };
    for (i, (slide, alpha)) in [(from, step.out), (to, step.into)] {
        graphs(text, &mut mixed, content, l, i, focus, (slide * way, alpha));
    }
    mixed
}

/// 카드 바탕, 구분선, 로고, 아래 아이콘 줄. `current`는 하나씩 볼 때 보이는 계정
fn base(text: &mut TextRenderer, content: &Content, l: &Layout, light: bool, current: Option<usize>, gear: Option<(usize, f32)>) -> Image {
    let px = |v: f32| l.px(v);
    let (w, h) = (l.w as u32, l.h as u32);
    let mut img = Image::new(w, h);
    // 테두리: 바탕색에 글자색을 조금 섞은 카드 위에 1px 안쪽으로 바탕색 카드
    let bg = screen_widget::background(light);
    let mix = |a: u8, b: u8| ((a as u32 * 78 + b as u32 * 22) / 100) as u8;
    let edge = (mix(bg.0, content.ink.0), mix(bg.1, content.ink.1), mix(bg.2, content.ink.2));
    img.blend_mask(0, 0, &rounded(w, h, RADIUS * l.scale, 0.0), w, h, edge, 255);
    img.blend_mask(0, 0, &rounded(w, h, RADIUS * l.scale, px(1.0).max(1) as f32), w, h, bg, 255);

    for (at, i) in current.map_or(0..content.sections.len(), |i| i..i + 1).enumerate() {
        if at > 0 {
            let (line, area) = (px(1.0).max(1), l.slots[i].area);
            let (x, y, w, h) = match l.view {
                View::Across => (area.x as i32 - (px(ACROSS_GAP) + line) / 2, area.y as i32, line, area.h as i32),
                _ => (px(PAD_X), area.y as i32 - (px(SECTION_GAP) + line) / 2, l.w - 2 * px(PAD_X), line),
            };
            img.blend_mask(x, y, &vec![255; (w * h) as usize], w as u32, h as u32, content.ink, 36);
        }
        let (id, logo) = (content.sections[i].id, px(LOGO) as u32);
        let ((x, y), color) = (l.logo(i), logos::brand_color(id).unwrap_or(content.ink));
        let [mark, gear] = match gear.filter(|g| g.0 == at) {
            Some((_, t)) => logos::gear_turn(id, logo, t),
            None => [logos::render(id, logo), Vec::new()],
        };
        img.blend_mask(x, y, &mark, logo, logo, color, 255);
        if !gear.is_empty() {
            img.blend_mask(x, y, &gear, logo, logo, content.ink, 235);
        }
    }
    let (Some(pages), Some(current)) = (&content.pages, current) else { return img };
    // 계정 아이콘 줄: 지금 계정은 옅은 바탕 위에 진하게. 다른 계정은 옅게, 50% 이상 썼으면 막대 색 점
    let (font, top, icon) = (FontSpec { px: px(NAME_PX), ..LABEL }, l.icons_top(), px(ICON) as u32);
    for (i, sec) in content.sections.iter().enumerate() {
        let ((x, wide), current) = (l.icons[i], i == current);
        if current {
            let (w, h) = ((px(2.0 * ICON_PAD.0) + wide) as u32, px(2.0 * ICON_PAD.1) as u32 + icon);
            img.blend_mask(x - px(ICON_PAD.0), top - px(ICON_PAD.1), &rounded(w, h, 6.0 * l.scale, 0.0), w, h, content.ink, 34);
        }
        img.blend_mask(x, top, &logos::render(sec.id, icon), icon, icon, logos::brand_color(sec.id).unwrap_or(content.ink), if current { 255 } else { 110 });
        if current {
            text.draw(&mut img, x + icon as i32 + px(NAME_GAP), top + icon as i32 / 2, &l.name, font, content.ink, 235, Align::Left);
        } else if let Some(level @ 1..) = pages.levels[i] {
            let dot = px(5.0).max(3) as u32;
            img.blend_mask(x + icon as i32 - px(2.0), top - px(2.0), &rounded(dot, dot, dot as f32 / 2.0, 0.0), dot, dot, BAR_COLORS[level as usize], 255);
        }
    }
    img
}

/// 계정 하나의 그래프들. 계정을 넘기는 중이면 옆으로 밀린 거리(논리 px)와 진하기
fn graphs(text: &mut TextRenderer, img: &mut Image, content: &Content, l: &Layout, i: usize, focus: &str, (slide, alpha): (f32, f32)) {
    let px = |v: f32| l.px(v);
    let faded = |a: u8| (a as f32 * alpha).round() as u8;
    let (sec, slot, row_h) = (&content.sections[i], &l.slots[i], px(ROW_H));
    let label_font = FontSpec { px: px(LABEL.px as f32), ..LABEL };
    let frame = |img: &mut Image, (x, y): (f64, f64), right: f64, h: i32| widget::outline(img, (x as i32 - px(5.0), y as i32), ((right - x) as i32 + px(10.0), h), l.scale);
    if focus == sec.key {
        // 줄이 적으면 로고가 더 높음: 계정 자리 전체를 조금 띄워서
        frame(img, (slot.area.x, slot.area.y - px(3.0) as f64), slot.area.x + slot.area.w, slot.area.h as i32 + 2 * px(3.0));
    }
    if let Some(note) = &sec.note {
        text.draw(img, slot.left as i32 + px(slide), (slot.rows.0 as i32) + row_h / 2, note, label_font, BAR_COLORS[2], faded(255), Align::Left);
        return;
    }
    for ((row, cell), second_w) in sec.rows.iter().zip(&slot.cells).zip(&l.seconds[i]) {
        let ink = sec.ink_of(row).unwrap_or(content.ink);
        let (left, right, mid) = (cell.left as i32 + px(slide), cell.right as i32 + px(slide), cell.top as i32 + row_h / 2);
        if focus.strip_prefix(&sec.key).and_then(|k| k.strip_prefix(':')) == Some(&row.key) {
            frame(img, (cell.left, cell.top), cell.right, row_h);
        }
        text.draw(img, left, mid, &row.label, label_font, ink, faded(235), Align::Left);
        if cell.bar > 0.0 {
            let (bw, bh, bx) = (cell.bar as u32, px(BAR_H).max(4) as u32, left + cell.label as i32 + px(LABEL_GAP));
            let top = mid - bh as i32 / 2;
            img.blend_mask(bx, top, &widget::bar_mask(bw, bh, bw), bw, bh, content.ink, faded(55));
            let shown = if row.left { (1.0 - row.ratio).max(0.0) } else { row.ratio };
            if row.known && shown > 0.0 {
                let fill = ((bw as f64 * shown.min(1.0)).round() as u32).max(bh);
                img.blend_mask(bx, top, &widget::bar_mask(bw, bh, fill), bw, bh, BAR_COLORS[texts::level(row.ratio) as usize], faded(255));
            }
        }
        let first_right = if *second_w > 0 { right - second_w - px(SECOND_GAP) } else { right };
        text.draw(img, first_right, mid, &row.value, widget::value_font(&row.value, px(VALUE_PX)), ink, faded(255), Align::Right);
        if let Some(second) = &row.second {
            text.draw(img, right, mid, second, widget::value_font(second, px(SECOND_PX)), ink, faded(SECOND_ALPHA), Align::Right);
        }
    }
}

/// 창 없이 카드 그림 (설정 창 미리 보기). `focus`는 테두리로 표시할 계정("계정")이나 그래프("계정:라벨")
pub fn preview(content: &Content, scale: f32, light: bool, focus: &str) -> Image {
    let mut text = TextRenderer::new();
    let layout = Layout::new(&mut text, content, scale);
    draw(&mut text, content, &layout, light, focus, Moving::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widget::{Row, Section};
    use usagi_core::engine::ProviderId;
    use usagi_core::widget_look::Look;

    fn content(value: &str, rows: usize, note: Option<&str>) -> Content {
        let row = Row { key: "5시간".into(), label: "5시간".into(), value: value.into(), ratio: 0.4, known: true, left: false, percent: false, second: None, short: None, own: None };
        let section = |rows, note: Option<&str>| Section { id: ProviderId::Claude, key: "c".into(), rows, note: note.map(Into::into), ink: None, look: Look { show: Show::Time, lines: 6, ..Look::default() } };
        let mut sections = vec![section(vec![row; rows], None)];
        sections.extend(note.map(|n| section(Vec::new(), Some(n))));
        Content { sections, pages: None, across: false, rabbit: None, ink: win::INK_ON_DARK }
    }

    #[test]
    fn card_width_stays_put_while_the_time_counts_down() {
        let size = |c: &Content| { let i = preview(c, 1.0, false, ""); (i.w, i.h) };
        assert_eq!(size(&content("23시간 59분", 2, None)), size(&content("5분", 2, None)));
        let (two, three) = (size(&content("5분", 2, None)), size(&content("5분", 3, None)));
        assert_eq!((three.0, three.1 - two.1), (two.0, ROW_H as u32), "그래프마다 한 줄");
        assert!(size(&content("5분", 2, Some("로그인 필요"))).1 > two.1);
        let mut plain = content("5분", 2, None);
        plain.sections[0].look.bars = false;
        assert!(size(&plain).0 < two.0, "막대를 끄면 좁아짐");
    }

    #[test]
    fn card_size_stays_put_while_turning_accounts() {
        let paged = |current| {
            let mut c = content("5분", 3, Some("로그인 필요"));
            c.pages = Some(usagi_core::widget_graphs::Pages { current, name: "아주 긴 계정 이름도 카드 너비는 그대로".into(), levels: vec![Some(0), Some(2)] });
            let img = preview(&c, 1.0, false, "");
            (img.w, img.h)
        };
        assert_eq!(paged(0), paged(1));
        assert!(paged(0).1 < preview(&content("5분", 3, Some("로그인 필요")), 1.0, false, "").h);
    }

    #[test]
    fn the_logo_stays_put_and_inside_the_card() {
        let mut text = TextRenderer::new();
        let mut logos = |c: &Content, scale| {
            let l = Layout::new(&mut text, c, scale);
            let (half, tops) = (l.px(LOGO) / 2, (0..l.slots.len()).map(|i| l.logo(i).1));
            assert!(tops.clone().all(|y| y >= 0 && y + 2 * half <= l.h));
            tops.map(|y| y + half).collect::<Vec<_>>()
        };
        for scale in [0.5, 1.0, 1.25] {
            let one = logos(&Content { pages: Some(usagi_core::widget_graphs::Pages { current: 0, name: String::new(), levels: vec![Some(0), Some(2)] }), ..content("5분", 3, Some("로그인 필요")) }, scale);
            assert_eq!(one[0], one[1], "그래프 수가 다른 계정으로 넘겨도 같은 자리");
        }
        assert_eq!(logos(&content("5분", 3, Some("로그인 필요")), 1.0), [7 + 27, 7 + 54 + 9 + 18], "모두 볼 때는 계정마다 그래프들의 가운데. 한 줄이어도 로고가 들어감");
    }

    #[test]
    fn changing_shape_starts_on_the_old_card_and_ends_on_the_new_one() {
        let filled = |w, h, v| Image { w, h, px: vec![v; (w * h * 4) as usize] };
        let (old, new) = (filled(4, 2, 200), filled(2, 6, 100));
        let at = |img: &Image, x: u32, y: u32| img.px[((y * img.w + x) * 4) as usize];
        let (img, from) = blended((&old, (10, 10)), (&new, (12, 6)), 0.0);
        assert_eq!((img.w, img.h, from), (4, 6, (10, 6)));
        assert_eq!((at(&img, 0, 4), at(&img, 2, 0)), (200, 0));
        let img = blended((&old, (10, 10)), (&new, (12, 6)), 1.0).0;
        assert_eq!((at(&img, 0, 4), at(&img, 2, 0)), (0, 100));
    }

    #[test]
    fn turning_accounts_ends_on_the_new_one() {
        let mut c = content("5분", 2, Some("로그인 필요"));
        c.pages = Some(usagi_core::widget_graphs::Pages { current: 1, name: String::new(), levels: vec![Some(0), Some(2)] });
        let mut text = TextRenderer::new();
        let l = Layout::new(&mut text, &c, 1.0);
        let mut scene = |turn| draw(&mut text, &c, &l, false, "", Moving { turn, gear: None }).px;
        let still = scene(None);
        assert!(scene(Some((0, Step { out: (-1.0, 0.0), into: (0.0, 1.0) }))) == still);
        assert!(scene(Some((0, Step { out: (-0.5, 0.2), into: (0.5, 0.5) }))) != still);
    }

    #[test]
    fn each_account_icon_has_its_own_place_to_click() {
        let mut text = TextRenderer::new();
        for (accounts, current) in [(2usize, 0usize), (3, 1), (3, 2), (9, 4)] {
            let mut c = content("5분", 1, None);
            c.sections = vec![c.sections[0].clone(); accounts];
            c.pages = Some(usagi_core::widget_graphs::Pages { current, name: "업무".into(), levels: vec![Some(0); accounts] });
            let l = Layout::new(&mut text, &c, 1.0);
            let zones: Vec<_> = l.zones().into_iter().filter(|z| z.0.bottom > l.icons_top()).collect();
            assert!((l.icons[0].0 + l.icons[accounts - 1].0 + l.icons[accounts - 1].1 - l.w).abs() <= 2, "아이콘 줄은 카드 가운데");
            let hit = |x: i32| zones.iter().filter(|(r, _)| (r.left..r.right).contains(&x)).map(|z| z.1).collect::<Vec<_>>();
            for (i, (x, w)) in l.icons.iter().enumerate() {
                assert_eq!((hit(*x), hit(x + w - 1)), (vec![Zone::Account(i)], vec![Zone::Account(i)]), "아이콘 {i}");
            }
            assert_eq!(l.zones()[0].1, Zone::Logo(0));
        }
    }

    #[test]
    fn bars_fill_the_card_and_match_between_accounts_with_the_same_values() {
        let mut c = content("5분", 2, None);
        c.sections = vec![c.sections[0].clone(); 4];
        c.sections[1].look.show = Show::Both { time_first: false };
        c.sections[2].look.bars = false;
        let l = Layout::new(&mut TextRenderer::new(), &c, 1.0);
        let bars: Vec<i32> = l.slots.iter().map(|s| s.cells[0].bar as i32).collect();
        assert_eq!((bars[0], bars[1], bars[2]), (bars[3], BAR_W as i32, 0), "가장 넓은 계정이 카드 너비를 정함");
        assert!(bars[0] > bars[1]);
        c.sections[0].rows[1].own = Some((Look { bars: false, ..Look::default() }, None));
        let l = Layout::new(&mut TextRenderer::new(), &c, 1.0);
        assert_eq!((l.slots[0].cells[0].bar as i32, l.slots[0].cells[1].bar as i32), (bars[0], 0), "막대를 끈 그래프만");
        c.sections[0].rows[1].own = Some((Look { show: Show::Both { time_first: false }, ..Look::default() }, None));
        let l = Layout::new(&mut TextRenderer::new(), &c, 1.0);
        assert_eq!((l.slots[0].cells[0].bar as i32, l.slots[0].cells[1].bar as i32), (bars[1], bars[1]), "한 계정 안에서는 표시 값이 달라도 같은 길이");
    }

    #[test]
    fn card_corners_are_clear_and_the_inside_is_solid() {
        let img = preview(&content("5분", 1, None), 1.5, false, "");
        let alpha = |x: u32, y: u32| img.px[((y * img.w + x) * 4 + 3) as usize];
        assert_eq!((alpha(0, 0), alpha(img.w - 1, img.h - 1)), (0, 0));
        assert_eq!((alpha(img.w / 2, 0), alpha(img.w / 2, img.h / 2)), (255, 255));
    }
}
