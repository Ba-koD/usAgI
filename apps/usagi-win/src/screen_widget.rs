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
//! - 모서리를 끌면 가로세로 비율 그대로 크기가 바뀜 (모니터 크기까지)
//! - 바탕이 투명하면 글자와 막대만 그리고, 테두리는 마우스를 올릴 때만
//! - 끌어서 이동, 로고(마우스를 올리면 톱니바퀴): 설정 창, 우클릭: 표시 값 전환 (작업 표시줄 위젯과 같음). 포커스는 가져가지 않음
//! - 모두 볼 때는 어디든 더블클릭해도 설정 창
//! - 하나씩 보기: 한 계정만 보이고 클릭하면 다음 계정, 아래 아이콘을 클릭하면 그 계정 (로고는 제자리에서, 그래프는 옆으로 밀리며 바뀜). 카드 너비는 계정마다 다르지만 아이콘 줄에서 양쪽으로 늘어나 아이콘은 제자리이고, 마우스를 움직이지 않고 이어서 누르면 카드가 좁아졌어도 같은 동작이고 뒤의 창이 눌리지 않음
//! - 잠그면 마우스를 받지 않음 (클릭과 끌기는 뒤에 있는 창으로)
//! - 전체 화면 앱 위에도 보임 (끄기 전까지 항상 위). 설정 창을 쓰는 동안만 설정 창 바로 뒤로

use crate::widget::{self, Content, BAR_COLORS, SECOND_ALPHA, SECOND_GAP, SECOND_PX, VALUE_PX};
use crate::win::{self, Align, FontSpec, Image, TextRenderer};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};
use usagi_core::config::State;
use usagi_core::motion::{self, Fade, Gear, Step};
use usagi_core::screen_widget::{self, Block, Corner, Graph, Metrics, Paper, Rect, Size, Slot, Spot, Stack, View};
use usagi_core::widget_look::{Look, Show};
use usagi_core::{logos, texts};
use usagi_core::widget_graphs::Pages;
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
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
/// 크기를 바꾸는 모서리의 길이 (크기 설정과 상관없이)
const CORNER: f64 = 10.0;
const NAME_GAP: f32 = 5.0;
const NAME_PX: f32 = 11.0;
/// 좁은 카드에서도 이름에 남겨 두는 너비
const NAME_ROOM: f32 = 90.0;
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
    stretch: Option<Stretch>,
}

/// 모서리를 끌어 크기를 바꾸는 중: 잡았을 때의 크기(%)와 자리, 그 모니터와 배율 (실제 px)
#[derive(Clone, Copy)]
struct Stretch {
    corner: Corner,
    percent: f64,
    card: Rect,
    /// 카드 왼쪽 끝에서 아이콘 줄 가운데까지
    middle: f64,
    screen: Rect,
    dpi: f64,
}

/// 마우스를 놓았을 때 한 일
pub enum Release {
    Moved(Spot),
    /// 크기(%)와 그때의 자리
    Resized(Spot, f64),
    Click(Zone),
}

pub struct ScreenWidget {
    pub hwnd: HWND,
    text: TextRenderer,
    /// 그려 둔 내용과 설정 (같으면 1초마다 불려도 아무것도 하지 않음). 자리를 다시 잡아야 하면 None
    drawn: Option<u64>,
    /// 화면 위 카드의 자리와 크기, 그린 크기(%). 창은 카드보다 클 수 있음 (`inset`은 창 안에서 카드가 시작하는 곳)
    at: (i32, i32),
    size: (i32, i32),
    percent: f64,
    inset: (i32, i32),
    /// 하나씩 볼 때 카드 왼쪽 끝에서 아이콘 줄 가운데까지와, 가장 좁은 계정의 카드 너비
    middle: i32,
    narrow: Option<f64>,
    /// 아이콘 줄의 자리를 정해 둘 놓인 자리 (앱이 가져가 저장)
    pin: Option<Spot>,
    /// 단추와 아이콘을 누를 수 있는 자리 (창 안 좌표)
    zones: Vec<(RECT, Zone)>,
    shown: bool,
    drag: Option<Drag>,
    /// 누르는 중인 자리
    pressed: Zone,
    /// 계정을 넘긴 클릭의 마우스 위치와 누른 자리. 마우스가 그대로면 카드 너비가 바뀌어도 같은 자리를 누른 것으로 봄
    repeat: Option<(POINT, Zone)>,
    paper: Paper,
    /// 설정한 불투명도 (0..=255)
    opacity: u8,
    /// 투명한 바탕에 마우스를 올리면 나타나는 테두리
    edge: Fade,
    /// 하나씩 볼 때의 지금 계정과, 넘기는 중이면 나가는 계정과 시작한 때
    account: Option<String>,
    turn: Option<(String, Instant)>,
    gear: Gear,
    /// 마지막으로 그린 내용과, 모양(보기·줄 수·표시 값·그래프)을 바꾸는 중이면 이전 그림과 자리, 시작한 때
    last: Option<Content>,
    morph: Option<(Image, (i32, i32), Instant)>,
    fade: Fade,
    /// 설정에서 꺼서 사라지는 중
    leaving: bool,
    /// 바로 뒤에 놓일 설정 창. 없으면(null) 항상 위
    under: HWND,
    under_since: Instant,
}

/// 항상 위가 아닌 보이는 창, 앞에서부터. 도구 창은 카드(`card`)만
fn normal_windows(card: HWND) -> Vec<isize> {
    unsafe extern "system" fn each(hwnd: HWND, list: LPARAM) -> BOOL {
        let (card, list) = &mut *(list as *mut (HWND, Vec<isize>));
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if IsWindowVisible(hwnd) == 0 || ex & WS_EX_TOPMOST != 0 || (ex & WS_EX_TOOLWINDOW != 0 && hwnd != *card) {
            return 1;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&mut cloaked as *mut u32).cast(), 4) < 0 || cloaked == 0 {
            list.push(hwnd as isize);
        }
        1
    }
    let mut found = (card, Vec::new());
    unsafe { EnumWindows(Some(each), &mut found as *mut (HWND, Vec<isize>) as LPARAM) };
    found.1
}

impl ScreenWidget {
    pub fn new(hwnd: HWND) -> Self {
        Self { hwnd, text: TextRenderer::new(), drawn: None, at: (0, 0), size: (0, 0), percent: 100.0, inset: (0, 0), middle: 0, narrow: None, pin: None, zones: Vec::new(), shown: false, drag: None, pressed: Zone::Card, repeat: None, paper: Paper::plain(false), opacity: 255, edge: Fade::default(), account: None, turn: None, gear: Gear::default(), last: None, morph: None, fade: Fade::default(), leaving: false, under: std::ptr::null_mut(), under_since: Instant::now() }
    }

    /// 내용·설정·모니터 구성에 맞춰 그리고 놓음. 바뀐 것이 없으면 아무것도 하지 않음.
    /// 끄는 동안에는 건드리지 않음 (놓을 때 다시 불림)
    pub fn update(&mut self, content: &Content, state: &State, paper: Paper) {
        if self.drag.is_some() {
            return;
        }
        if content.sections.is_empty() {
            return self.hide();
        }
        self.gear.tick();
        self.fade.set(!self.leaving);
        self.fade.tick();
        self.edge.tick();
        let account = content.pages.as_ref().map(|p| content.sections[p.current].key.clone());
        if let (true, Some(old), Some(new)) = (self.shown, &self.account, &account) {
            if old != new {
                self.turn = Some((old.clone(), Instant::now()));
            }
        }
        self.account = account;
        let turn = self.turn.take().and_then(|(old, start)| Some((content.sections.iter().position(|s| s.key == old)?, motion::turn(start)?, (old, start))));
        let moving = Moving { turn: turn.as_ref().filter(|_| content.pages.is_some()).map(|t| (t.0, t.1)), gear: self.gear.shown() };
        self.turn = turn.map(|t| t.2);
        let zoom = screen_widget::zoom(state);
        (self.paper, self.opacity) = (paper, (screen_widget::opacity(state) / 100.0 * 255.0).round() as u8);
        let (skin, opacity) = (self.skin(), self.faded_opacity());
        let mut mix = self.morph.as_ref().and_then(|m| motion::turn(m.2)).map(|s| s.into.1);
        if mix.is_none() {
            self.morph = None;
        }
        let mut h = DefaultHasher::new();
        (format!("{content:?}{moving:?}{mix:?}{skin:?}"), self.repeat.map(|r| (r.0.x, r.0.y)), (zoom * 1000.0).round() as u32, opacity, usagi_core::i18n::is_en()).hash(&mut h);
        let key = h.finish();
        if self.shown && self.drawn == Some(key) {
            return;
        }
        let screens = win::screens();
        let list: Vec<_> = screens.iter().map(|(s, _)| s.clone()).collect();
        // 자리는 96 DPI 단위로 계산하고 그 모니터의 배율로 되돌림. 모니터보다 큰 카드는 모니터에 맞춤
        let mut sizes: Vec<(Layout, f64, i32)> = screens
            .iter()
            .map(|(s, dpi)| {
                let (layout, zoom) = screen_widget::fitted(zoom, (s.full.w, s.full.h), |zoom| {
                    let l = Layout::new(&mut self.text, content, dpi * zoom as f32);
                    let size = ((l.w as f32 / dpi) as f64, (l.h as f32 / dpi) as f64);
                    (l, size)
                });
                // 계정을 넘기는 중이면 너비도 바뀌는 중
                let w = moving.turn.map_or(layout.w, |(from, step)| layout.turning_width(from, step));
                (layout, zoom, w)
            })
            .collect();
        let place = screen_widget::place(state, &list, |i| {
            let ((layout, _, w), dpi) = (&sizes[i], screens[i].1 as f64);
            Size { w: *w as f64 / dpi, h: layout.h as f64 / dpi, narrow: layout.narrow.map(|n| n / dpi) }
        });
        let Some(screen_widget::Place { screen: i, card: rect, middle }) = place else {
            return self.hide();
        };
        let dpi = screens[i].1 as f64;
        let (layout, zoom, width) = &mut sizes[i];
        let (at, middle) = (((rect.x * dpi).round() as i32, (rect.y * dpi).round() as i32), (middle * dpi).round() as i32);
        layout.slide_icons(middle);
        self.pin = layout.narrow.and_then(|narrow| Spot::pinned(state, narrow / dpi));
        if let Some(old) = self.last.take().filter(|old| self.shown && old.shape(true) != content.shape(true)) {
            let mut before = Layout::new(&mut self.text, &old, layout.scale);
            if before.w == self.size.0 {
                before.slide_icons(self.middle);
            }
            self.morph = Some((skin.on(draw(&mut self.text, &old, &before, "", Moving::default()), old.ink, layout.scale), self.at, Instant::now()));
            mix = Some(0.0);
        }
        self.last = Some(content.clone());
        let img = skin.on(draw(&mut self.text, content, layout, "", moving), content.ink, layout.scale);
        let (img, from) = match (&self.morph, mix) {
            (Some((old, was, _)), Some(mix)) => blended((old, *was), (&img, at), mix),
            _ => (img, at),
        };
        // 이어서 누를 자리가 카드 밖으로 나갔으면 그 둘레도 눌리게
        let (img, from) = match self.repeat {
            Some((p, _)) => with_spot(img, from, p, skin.least()),
            None => (img, from),
        };
        win::blit_layered(self.hwnd, Some(from), &img, opacity);
        (self.drawn, self.at, self.size, self.percent, self.inset) = (Some(key), at, (*width, layout.h), *zoom * 100.0, (at.0 - from.0, at.1 - from.1));
        (self.middle, self.narrow) = (middle, layout.narrow);
        self.zones = layout.zones();
        if !self.shown {
            self.shown = true;
            self.stack(SWP_SHOWWINDOW);
        }
    }

    /// 저장할 자리 (하나씩 보기로 바꾼 뒤 한 번)
    pub fn take_pin(&mut self) -> Option<Spot> {
        self.pin.take()
    }

    /// 설정 창을 쓰는 동안에는 그 창(`settings`)을 가리지 않게 바로 뒤로. null이면 다시 항상 위
    pub fn set_under(&mut self, settings: HWND) {
        if settings != self.under {
            (self.under, self.under_since) = (settings, Instant::now());
            if self.shown {
                self.stack(0);
            }
        }
    }

    /// 설정 창 바로 뒤가 아니게 됐으면 다시 맞춤
    pub fn settle(&self) {
        if self.shown && !self.under.is_null() {
            self.stack(0);
        }
    }

    fn stack(&self, flags: SET_WINDOW_POS_FLAGS) {
        let put = |after| unsafe { SetWindowPos(self.hwnd, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | flags) };
        if self.under.is_null() {
            put(HWND_TOPMOST);
            return;
        }
        match screen_widget::stack(&normal_windows(self.hwnd), self.hwnd as isize, self.under as isize, self.under_since.elapsed() > screen_widget::SETTLE) {
            Some(Stack::Behind) => {
                put(self.under);
            }
            // 앞에 있지 않은 앱은 HWND_TOP으로 올라올 수 없음
            Some(Stack::Front) => {
                put(HWND_TOPMOST);
                put(HWND_NOTOPMOST);
            }
            None => {}
        }
    }

    /// 움직이는 중이면 true (그동안 앱이 틱을 촘촘하게)
    pub fn animating(&self) -> bool {
        self.drag.is_none() && (self.turn.is_some() || self.gear.moving() || self.morph.is_some() || self.fade.moving() || self.edge.moving())
    }

    /// 설정에서 켜고 끔. 끄면 서서히 사라짐
    pub fn set_on(&mut self, on: bool) {
        self.leaving = !on;
        self.fade.set(on);
    }

    /// 잠그면 마우스가 카드를 지나 뒤에 있는 창으로 감
    pub fn set_locked(&mut self, on: bool) {
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let through = WS_EX_TRANSPARENT as isize;
            if (style & through != 0) == on {
                return;
            }
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, if on { style | through } else { style & !through });
        }
        // 잡고 있던 것과 마우스를 올린 모양도 되돌림
        if self.drag.take().is_some() {
            unsafe { ReleaseCapture() };
        }
        self.hover(None);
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
        if self.drag.is_some() {
            return false;
        }
        let moved = (at.is_none() || !self.still()) && self.repeat.take().is_some();
        let over = match at.map(|at| self.zone(at)) {
            Some(Zone::Logo(i)) => Some(i),
            _ => None,
        };
        let edge = at.is_some() && self.paper.color.is_none();
        let lit = edge != self.edge.is_on();
        self.edge.set(edge);
        self.gear.hover(over) || lit || moved
    }

    /// 계정을 넘긴 뒤 마우스가 그대로인지
    fn still(&self) -> bool {
        self.repeat.is_some_and(|(p, _)| {
            let (now, slack) = (cursor(), slack());
            (now.x - p.x).abs() <= slack.0 && (now.y - p.y).abs() <= slack.1
        })
    }

    /// 크기를 바꾸는 모서리 위면 그 마우스 모양
    pub fn resize_cursor(&self) -> Option<windows_sys::core::PCWSTR> {
        let p = cursor();
        let corner = self.corner((p.x - self.at.0, p.y - self.at.1))?;
        Some(if corner.right == corner.bottom { IDC_SIZENWSE } else { IDC_SIZENESW })
    }

    /// 카드 안 좌표가 크기를 바꾸는 모서리인지
    fn corner(&self, (x, y): (i32, i32)) -> Option<Corner> {
        if self.still() || self.morph.is_some() || self.turn.is_some() {
            return None;
        }
        let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(self.hwnd) }.max(96) as f64 / 96.0;
        Corner::at((x as f64, y as f64), (self.size.0 as f64, self.size.1 as f64), CORNER * dpi, RADIUS as f64 * self.percent / 100.0 * dpi)
    }

    fn skin(&self) -> Skin {
        Skin { paper: self.paper, edge: self.edge.level(), opacity: self.opacity }
    }

    /// 나타나거나 사라지는 중이면 그만큼 흐린 불투명도
    fn faded_opacity(&self) -> u8 {
        (self.opacity as f32 * self.fade.level()).round() as u8
    }

    /// 창 안 좌표가 어느 자리인지
    pub fn zone(&self, (x, y): (i32, i32)) -> Zone {
        if let Some((_, zone)) = self.repeat.filter(|_| self.still()) {
            return zone;
        }
        let (x, y) = (x - self.inset.0, y - self.inset.1);
        if self.corner((x, y)).is_some() {
            return Zone::Card;
        }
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
        (self.last, self.morph, self.fade, self.edge, self.repeat) = (None, None, Fade::default(), Fade::default(), None);
    }

    // -------------------------------------------------------------- 끌기

    /// `at`은 누른 자리 (창 안 좌표)
    pub fn drag_start(&mut self, at: (i32, i32)) {
        // 모양이 바뀌는 짧은 동안은 창이 두 모양을 합친 크기라 누르지 않은 것으로 봄
        if self.morph.is_some() {
            return;
        }
        unsafe { SetCapture(self.hwnd) };
        self.pressed = self.zone(at);
        let stretch = self.corner((at.0 - self.inset.0, at.1 - self.inset.1)).and_then(|corner| {
            let device = win::monitor_device_of(self.hwnd)?.0;
            let (screen, dpi) = win::screens().into_iter().find(|(s, _)| s.id == device)?;
            let (full, dpi) = (screen.full, dpi as f64);
            Some(Stretch { corner, percent: self.percent, card: self.rect(1.0), middle: self.middle as f64, screen: Rect { x: full.x * dpi, y: full.y * dpi, w: full.w * dpi, h: full.h * dpi }, dpi })
        });
        self.drag = Some(Drag { cursor: cursor(), window: POINT { x: self.at.0, y: self.at.1 }, moved: false, stretch });
    }

    /// 카드의 자리 (`dpi`로 나눈 단위)
    fn rect(&self, dpi: f64) -> Rect {
        let px = |v: i32| v as f64 / dpi;
        Rect { x: px(self.at.0), y: px(self.at.1), w: px(self.size.0), h: px(self.size.1) }
    }

    pub fn drag_move(&mut self) {
        let Some(drag) = &mut self.drag else { return };
        let (now, slack) = (cursor(), slack());
        let (dx, dy) = (now.x - drag.cursor.x, now.y - drag.cursor.y);
        // 누르다 살짝 흔들린 것은 이동이 아님
        drag.moved |= dx.abs() > slack.0 || dy.abs() > slack.1;
        if !drag.moved {
            return;
        }
        if let Some(s) = drag.stretch {
            return self.resize(s, (dx as f64, dy as f64));
        }
        self.at = (drag.window.x + dx, drag.window.y + dy);
        unsafe { SetWindowPos(self.hwnd, std::ptr::null_mut(), self.at.0 - self.inset.0, self.at.1 - self.inset.1, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
    }

    /// 모서리를 끄는 동안: 마지막 내용을 새 크기로 다시 그림
    fn resize(&mut self, s: Stretch, by: (f64, f64)) {
        let percent = s.corner.pulled(s.percent, s.card, by, s.screen);
        if percent == self.percent {
            return;
        }
        let Some(content) = self.last.take() else { return };
        self.text.trim();
        self.edge.tick();
        let mut layout = Layout::new(&mut self.text, &content, (s.dpi as f32) * (percent / 100.0) as f32);
        let middle = (s.middle / s.card.w * layout.w as f64).round() as i32;
        layout.slide_icons(middle);
        (self.middle, self.narrow) = (middle, layout.narrow);
        let at = s.corner.resized(s.card, (layout.w as f64, layout.h as f64));
        let img = self.skin().on(draw(&mut self.text, &content, &layout, "", Moving::default()), content.ink, layout.scale);
        (self.at, self.size, self.percent, self.inset) = ((at.x.round() as i32, at.y.round() as i32), (layout.w, layout.h), percent, (0, 0));
        win::blit_layered(self.hwnd, Some(self.at), &img, self.faded_opacity());
        (self.zones, self.last) = (layout.zones(), Some(content));
    }

    /// 놓음: 옮겼으면 기억할 자리, 제자리에서 놓았으면 클릭. 다른 창이 마우스를 가져가 끊긴 것(`released`가 거짓)은 클릭이 아님
    pub fn drag_end(&mut self, released: bool) -> Option<Release> {
        let drag = self.drag.take()?;
        unsafe { ReleaseCapture() };
        if !drag.moved {
            self.repeat = Some((cursor(), self.pressed)).filter(|(_, zone)| released && self.paged() && !matches!(zone, Zone::Logo(_)));
            return released.then_some(Release::Click(self.pressed));
        }
        self.repeat = None;
        self.drawn = None; // 화면 밖으로 나갔거나 배율이 다른 모니터면 다시 놓음
        let device = win::monitor_device_of(self.hwnd)?.0;
        let (screen, dpi) = win::screens().into_iter().find(|(s, _)| s.id == device)?;
        let (card, dpi) = (self.rect(dpi as f64), dpi as f64);
        let spot = match self.narrow {
            Some(narrow) => Spot::paged(card, self.middle as f64 / dpi, narrow / dpi, &screen),
            None => Spot::of(card, &screen),
        };
        Some(if drag.stretch.is_some() { Release::Resized(spot, self.percent) } else { Release::Moved(spot) })
    }
}

#[cfg(not(test))]
fn cursor() -> POINT {
    let mut p = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut p) };
    p
}

#[cfg(test)]
use tests::cursor;

/// 제자리로 보는 마우스의 흔들림
fn slack() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) }
}

/// 카드 그림에 마우스 `p` 둘레를 더함 (보이지 않지만 눌리게 `alpha`만큼만). 카드 안이면 그대로
fn with_spot(img: Image, (x, y): (i32, i32), p: POINT, alpha: u8) -> (Image, (i32, i32)) {
    let (sx, sy) = slack();
    let (l, t, r, b) = (p.x - sx, p.y - sy, p.x + sx + 1, p.y + sy + 1);
    let (right, bottom) = (x + img.w as i32, y + img.h as i32);
    if l >= x && t >= y && r <= right && b <= bottom {
        return (img, (x, y));
    }
    let from = (l.min(x), t.min(y));
    let mut all = Image::new((r.max(right) - from.0) as u32, (b.max(bottom) - from.1) as u32);
    let (w, h) = ((r - l) as u32, (b - t) as u32);
    all.blend_mask(l - from.0, t - from.1, &vec![255; (w * h) as usize], w, h, (0, 0, 0), alpha);
    all.add(&img, (x - from.0, y - from.1), 0..img.w as i32, 1.0);
    (all, from)
}

/// 카드 바탕: 색과, 투명할 때 테두리의 진하기(0..1). `opacity`는 카드 전체의 불투명도
#[derive(Clone, Copy, Debug)]
struct Skin {
    paper: Paper,
    edge: f32,
    opacity: u8,
}

impl Skin {
    /// 보이지 않지만 마우스는 잡히는 알파 (카드의 불투명도를 곱해도 0이 되지 않게)
    fn least(&self) -> u8 {
        255u8.div_ceil(self.opacity.max(1))
    }

    /// 내용 그림을 바탕 위에 얹음
    fn on(&self, marks: Image, ink: win::Rgb, scale: f32) -> Image {
        let (w, h) = (marks.w, marks.h);
        let (outer, inner) = (rounded(w, h, RADIUS * scale, 0.0), rounded(w, h, RADIUS * scale, scale.round().max(1.0)));
        let mut img = Image::new(w, h);
        if let Some(bg) = self.paper.color {
            // 테두리: 바탕색에 글자색을 조금 섞은 카드 위에 1px 안쪽으로 바탕색 카드
            let mix = |a: u8, b: u8| ((a as u32 * 78 + b as u32 * 22) / 100) as u8;
            img.blend_mask(0, 0, &outer, w, h, (mix(bg.0, ink.0), mix(bg.1, ink.1), mix(bg.2, ink.2)), 255);
            img.blend_mask(0, 0, &inner, w, h, bg, 255);
        } else {
            img.blend_mask(0, 0, &outer, w, h, ink, self.least());
            if self.edge > 0.0 {
                let ring: Vec<u8> = outer.iter().zip(&inner).map(|(o, i)| o.saturating_sub(*i)).collect();
                img.blend_mask(0, 0, &ring, w, h, ink, (150.0 * self.edge) as u8);
            }
        }
        img.over(&marks);
        img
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
    /// 카드 왼쪽 끝에서 아이콘 줄 가운데까지 (보통은 카드 가운데)와, 하나씩 볼 때 가장 좁은 계정의 카드 너비
    middle: i32,
    narrow: Option<f64>,
    /// 자리에 맞춘 지금 계정 이름
    name: String,
}

impl Layout {
    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    /// 아이콘 줄의 가운데를 카드 왼쪽 끝에서 `middle`만큼으로
    fn slide_icons(&mut self, middle: i32) {
        let by = middle - std::mem::replace(&mut self.middle, middle);
        self.icons.iter_mut().for_each(|i| i.0 += by);
    }

    /// 누를 수 있는 자리. 그림보다 넓게, 옆 아이콘과의 가운데까지
    fn zones(&self) -> Vec<(RECT, Zone)> {
        let (logo, icon, pad, edge) = (self.px(LOGO), self.px(ICON), self.px(ZONE_PAD), self.px(ICON_PAD.0));
        let logos = if matches!(self.view, View::One(_)) { 0..1 } else { 0..self.slots.len() };
        let mut zones: Vec<_> = logos.map(|i| (i, self.logo(i))).map(|(i, (x, y))| (RECT { left: x - pad, top: y - pad, right: x + logo + pad, bottom: y + logo + pad }, Zone::Logo(i))).collect();
        let top = self.icons_top();
        for (i, &(x, w)) in self.icons.iter().enumerate() {
            let left = if i == 0 { x - edge } else { (self.icons[i - 1].0 + self.icons[i - 1].1 + x) / 2 };
            let right = self.icons.get(i + 1).map_or(x + w + edge, |next| (x + w + next.0) / 2);
            zones.push((RECT { left, top: top - pad, right, bottom: top + icon + pad }, Zone::Account(i)));
        }
        zones
    }

    /// `from`번째 계정에서 넘기는 중의 카드 너비
    fn turning_width(&self, from: usize, step: Step) -> i32 {
        let View::One(to) = self.view else { return self.w };
        let more = self.slots.get(from).map_or(0.0, |s| s.area.w - self.slots[to].area.w);
        self.w + (more * (1.0 - step.into.1 as f64)).round() as i32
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
        // 계정·그래프마다 (막대 길이, 값 칸)
        let bar = |l: Look| if l.bars { px(screen_widget::bar_length(l.bar_px) as f32) } else { 0 };
        let values: Vec<Vec<(i32, (i32, i32))>> = content.sections.iter().map(|s| s.rows.iter().map(|r| s.look_of(r)).map(|l| (bar(l), value(l.show))).collect()).collect();
        let spec = FontSpec { px: px(LABEL.px as f32), ..LABEL };
        let mut measure = |t: &String| text.measure(t, spec).0;
        let blocks: Vec<Block> = content.sections.iter().zip(&values).map(|(s, values)| Block {
            graphs: s.rows.iter().zip(values).map(|(r, (bar, (first, second)))| Graph {
                label: measure(&r.label) as f64,
                values: (px(LABEL_GAP) + first + if *second > 0 { px(SECOND_GAP) + second } else { 0 }) as f64,
                bar: *bar as f64,
            }).collect(),
            lines: s.look.lines,
            note: s.note.as_ref().map_or(0, &mut measure) as f64,
        }).collect();
        let view = match &content.pages {
            Some(pages) => View::One(pages.current),
            None if content.across => View::Across,
            None => View::Down,
        };
        // 하나씩 볼 때 아래 아이콘 줄이 들어갈 너비 (이름이 길면 줄여서)
        let name_font = FontSpec { px: px(NAME_PX), ..LABEL };
        let named = content.pages.as_ref().filter(|p| !p.name.is_empty()).map_or(0.0, |p| text.measure(&p.name, name_font).0 as f32 / scale);
        let icons = content.sections.len() as f32 * (ICON + ICON_GAP) - ICON_GAP + if named > 0.0 { NAME_GAP + named.clamp(2.0 * ICON, NAME_ROOM) } else { 0.0 };
        let f = |v: f32| px(v) as f64;
        let m = Metrics { pad: (f(PAD_X), f(PAD_Y)), row: f(ROW_H), logo: f(LOGO), logo_gap: f(LOGO_GAP), section_gap: (f(ACROSS_GAP), f(SECTION_GAP)), column_gap: f(COLUMN_GAP), bar_gap: f(VALUE_GAP), icons: (f(icons), f(ICONS_H)) };
        let (w, h, slots) = screen_widget::arrange(&blocks, view, &m);
        let narrow = screen_widget::narrowest(&slots, view, &m);
        let (w, h) = (w as i32, h as i32);
        let seconds = values.iter().map(|rows| rows.iter().map(|r| r.1.1).collect()).collect();
        let (mut row, mut name) = (Vec::new(), String::new());
        if let Some(pages) = &content.pages {
            let room = w as f32 / scale - 2.0 * PAD_X;
            let (at, name_room, total) = pages.icons(ICON as f64, ICON_GAP as f64, NAME_GAP as f64, named as f64, room as f64);
            name = fit(text, &pages.name, name_font, px(name_room as f32) + 1);
            let label = if name.is_empty() { 0 } else { px(NAME_GAP) + text.measure(&name, name_font).0 };
            row = at.iter().enumerate().map(|(i, at)| (px(PAD_X + (room - total as f32) / 2.0 + *at as f32), px(ICON) + if i == pages.current { label } else { 0 })).collect();
        }
        Layout { scale, view, w, h, slots, seconds, icons: row, middle: w / 2, narrow, name }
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

/// 카드 내용 (바탕은 `Skin`이 그림)
fn draw(text: &mut TextRenderer, content: &Content, l: &Layout, focus: &str, moving: Moving) -> Image {
    let (Some(pages), Some((from, step))) = (&content.pages, moving.turn) else {
        let mut img = Image::new(l.w as u32, l.h as u32);
        logo_marks(&mut img, content, l, moving.gear);
        icon_row(text, &mut img, content, l);
        for i in content.pages.as_ref().map_or(0..content.sections.len(), |p| p.current..p.current + 1) {
            graphs(text, &mut img, content, l, i, focus, (0.0, 1.0));
        }
        return img;
    };
    // 로고는 카드 왼쪽에서, 아이콘 줄은 제자리에서 섞이고, 그래프는 누른 아이콘 쪽에서 밀려 들어옴
    let (to, width) = (pages.current, l.turning_width(from, step));
    let old = Content { pages: Some(Pages { current: from, ..pages.clone() }), ..content.clone() };
    let mut before = Layout::new(text, &old, l.scale);
    before.slide_icons(l.middle);
    let mut mixed = Image::new(width as u32, l.h as u32);
    for (content, l, alpha) in [(&old, &before, 1.0 - step.into.1), (content, l, step.into.1)] {
        let mut fixed = Image::new(width as u32, l.h as u32);
        logo_marks(&mut fixed, content, l, moving.gear);
        icon_row(text, &mut fixed, content, l);
        mixed.add(&fixed, (0, 0), 0..width, alpha);
    }
    let way = if to > from { motion::SLIDE } else { -motion::SLIDE };
    for (i, (slide, alpha)) in [(from, step.out), (to, step.into)] {
        graphs(text, &mut mixed, content, l, i, focus, (slide * way, alpha));
    }
    mixed
}

/// 구분선과 로고
fn logo_marks(img: &mut Image, content: &Content, l: &Layout, gear: Option<(usize, f32)>) {
    let px = |v: f32| l.px(v);
    for (at, i) in content.pages.as_ref().map_or(0..content.sections.len(), |p| p.current..p.current + 1).enumerate() {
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
}

/// 하나씩 볼 때 아래 계정 아이콘 줄
fn icon_row(text: &mut TextRenderer, img: &mut Image, content: &Content, l: &Layout) {
    let px = |v: f32| l.px(v);
    let Some(pages) = &content.pages else { return };
    // 지금 계정은 옅은 바탕 위에 진하게. 다른 계정은 옅게, 50% 이상 썼으면 막대 색 점
    let (font, top, icon) = (FontSpec { px: px(NAME_PX), ..LABEL }, l.icons_top(), px(ICON) as u32);
    for (i, sec) in content.sections.iter().enumerate() {
        let ((x, wide), current) = (l.icons[i], i == pages.current);
        if current {
            let (w, h) = ((px(2.0 * ICON_PAD.0) + wide) as u32, px(2.0 * ICON_PAD.1) as u32 + icon);
            img.blend_mask(x - px(ICON_PAD.0), top - px(ICON_PAD.1), &rounded(w, h, 6.0 * l.scale, 0.0), w, h, content.ink, 34);
        }
        img.blend_mask(x, top, &logos::render(sec.id, icon), icon, icon, logos::brand_color(sec.id).unwrap_or(content.ink), if current { 255 } else { 110 });
        if current {
            text.draw(img, x + icon as i32 + px(NAME_GAP), top + icon as i32 / 2, &l.name, font, content.ink, 235, Align::Left);
        } else if let Some(level @ 1..) = pages.levels[i] {
            let dot = px(5.0).max(3) as u32;
            img.blend_mask(x + icon as i32 - px(2.0), top - px(2.0), &rounded(dot, dot, dot as f32 / 2.0, 0.0), dot, dot, BAR_COLORS[level as usize], 255);
        }
    }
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
pub fn preview(content: &Content, scale: f32, paper: Paper, focus: &str) -> Image {
    let mut text = TextRenderer::new();
    let layout = Layout::new(&mut text, content, scale);
    Skin { paper, edge: 0.0, opacity: 255 }.on(draw(&mut text, content, &layout, focus, Moving::default()), content.ink, scale)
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

    thread_local!(static CURSOR: std::cell::Cell<POINT> = const { std::cell::Cell::new(POINT { x: 0, y: 0 }) });

    /// 테스트에서는 실제 마우스 대신 정해 준 자리
    pub fn cursor() -> POINT {
        CURSOR.get()
    }

    /// 창 없이 카드 하나를 (500, 300)에 놓고 마우스를 옮겨 봄
    fn card(c: &Content, state: &State) -> ScreenWidget {
        let mut w = ScreenWidget::new(std::ptr::null_mut());
        w.fade.set(true);
        w.update(c, state, Paper::plain(false));
        w
    }

    /// 화면 위 (x, y)로 마우스를 옮기고, 창 안 좌표를 돌려줌
    fn move_to(w: &ScreenWidget, (x, y): (i32, i32)) -> (i32, i32) {
        CURSOR.set(POINT { x, y });
        (x - w.at.0 + w.inset.0, y - w.at.1 + w.inset.1)
    }

    fn spot(dx: f64, dy: f64, right: bool) -> State {
        let screen = win::screens().into_iter().find(|(s, _)| s.primary).unwrap().0;
        let mut state = State(serde_json::Map::new());
        state.set_pref("screenWidgetAt", serde_json::json!({ "screen": screen.id, "right": right, "bottom": false, "dx": dx, "dy": dy }));
        state
    }

    fn pref(s: &Spot) -> serde_json::Value {
        serde_json::json!({ "screen": s.screen, "right": s.right, "bottom": s.bottom, "dx": s.dx, "dy": s.dy, "mid": s.mid })
    }

    #[test]
    fn pulling_a_corner_resizes_the_card_and_keeps_the_opposite_corner() {
        let (c, mut state) = (content("5분", 2, None), spot(300.0, 200.0, false));
        let mut w = card(&c, &state);
        let (at, size) = (w.at, w.size);
        // 왼쪽 위를 바깥으로: 오른쪽 아래가 그대로
        let p = move_to(&w, (at.0 + 3, at.1 + 3));
        assert_eq!((w.zone(p), w.resize_cursor()), (Zone::Card, Some(IDC_SIZENWSE)));
        w.drag_start(p);
        for step in 1..=4 {
            move_to(&w, (at.0 + 3 - size.0 * step / 8, at.1 + 3 - size.1 * step / 8));
            w.drag_move();
        }
        assert!((w.percent - 150.0).abs() < 1.0, "{}", w.percent);
        let corner = |at: (i32, i32), size: (i32, i32)| (at.0 + size.0, at.1 + size.1);
        assert_eq!(corner(w.at, w.size), corner(at, size));
        let (near, was) = (w.size.0 as f64 / w.size.1 as f64, size.0 as f64 / size.1 as f64);
        assert!((near / was - 1.0).abs() < 0.04, "비율은 그대로 {near} {was}");
        let Some(Release::Resized(spot, percent)) = w.drag_end(true) else { panic!("크기 바꾸기") };
        // 저장한 값으로 다시 그려도 그 자리 그 크기
        let drawn = (w.at, w.size);
        state.set_pref("screenWidgetAt", pref(&spot));
        state.set_pref("screenWidgetSize", serde_json::json!(percent));
        w.update(&c, &state, Paper::plain(false));
        assert_eq!((w.at, w.size), drawn);
        // 가운데를 끌면 이동
        let p = move_to(&w, (w.at.0 + w.size.0 / 2, w.at.1 + w.size.1 / 2));
        assert_eq!(w.resize_cursor(), None);
        w.drag_start(p);
        move_to(&w, (w.at.0 + w.size.0 / 2 + 40, w.at.1 + w.size.1 / 2));
        w.drag_move();
        assert!(matches!(w.drag_end(true), Some(Release::Moved(_))) && w.at.0 == drawn.0.0 + 40 && w.size == drawn.1);
    }

    #[test]
    fn clicking_on_without_moving_the_mouse_keeps_turning_accounts() {
        let mut c = content("5분", 3, Some("로그인 필요"));
        c.sections[1].key = "d".into();
        let pages = |current| Some(Pages { current, name: String::new(), levels: vec![Some(0), Some(2)] });
        c.pages = pages(0);
        // 좁은 계정으로 넘기면 아이콘 줄은 그대로이고 양쪽이 줄어듦
        let state = spot(100.0, 200.0, true);
        let mut w = card(&c, &state);
        let wide = (w.at, w.size);
        let press = |w: &mut ScreenWidget, p| { w.drag_start(p); matches!(w.drag_end(true), Some(Release::Click(Zone::Card))) };
        let (here, icons) = ((wide.0.0 + 18, wide.0.1 + 4), w.at.0 + w.middle);
        let p = move_to(&w, here);
        assert!(press(&mut w, p));
        c.pages = pages(1);
        w.account = Some("d".into()); // 넘기는 움직임 없이
        w.update(&c, &state, Paper::plain(false));
        assert!(w.at.0 > here.0 + 8 && w.at.0 + w.size.0 < wide.0.0 + wide.1.0, "누른 자리가 카드 밖");
        assert!((w.at.0 + w.middle - icons).abs() <= 1 && (w.middle - w.size.0 / 2).abs() <= 1, "아이콘 줄은 제자리");
        assert_eq!(w.at.0 - w.inset.0, here.0 - slack().0, "창은 누른 자리까지");
        let p = move_to(&w, here);
        assert!(!w.hover(Some(p)) && press(&mut w, p), "이어서 누르면 다시 다음 계정");
        // 마우스를 움직이면 카드만 남음
        let p = move_to(&w, (here.0 + 20, here.1));
        assert!(w.hover(Some(p)) && w.repeat.is_none());
        w.update(&c, &state, Paper::plain(false));
        assert_eq!(w.inset, (0, 0));
    }

    #[test]
    fn a_wide_account_at_the_edge_keeps_the_icons_where_they_were() {
        let mut c = content("5분", 3, Some("로그인 필요"));
        let pages = |current| Some(Pages { current, name: String::new(), levels: vec![Some(0), Some(2)] });
        // 화면 위 아이콘들의 왼쪽 끝
        let icons = |w: &ScreenWidget| w.zones.iter().filter(|z| matches!(z.1, Zone::Account(_))).map(|z| z.0.left + w.at.0).collect::<Vec<_>>();
        let mut at = |state: &State, current| {
            c.pages = pages(current);
            card(&c, state)
        };
        let near = |a: &[i32], b: &[i32]| a.len() == 2 && a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 1);
        let state = spot(5.0, 200.0, true);
        let (wide, narrow) = (at(&state, 0), at(&state, 1));
        assert!(near(&icons(&wide), &icons(&narrow)), "{:?} {:?}", icons(&wide), icons(&narrow));
        assert!((wide.at.0 + wide.size.0 - narrow.at.0 - narrow.size.0).abs() <= 1 && wide.middle > wide.size.0 / 2 + 8, "안쪽으로만 늘어남");
        // 하나씩 보기로 바꾼 뒤 한 번 정해 두면, 막대를 늘려도 아이콘은 제자리
        let mut free = spot(300.0, 200.0, true);
        let mut w = at(&free, 0);
        free.set_pref("screenWidgetAt", pref(&w.take_pin().unwrap()));
        let before = icons(&at(&free, 0));
        assert!(near(&before, &icons(&w)) && at(&free, 0).take_pin().is_none());
        c.sections[0].look.bar_px = Some(140.0);
        c.pages = pages(0);
        let longer = card(&c, &free);
        assert!(longer.size.0 > w.size.0 && near(&before, &icons(&longer)));
    }

    #[test]
    fn card_width_stays_put_while_the_time_counts_down() {
        let size = |c: &Content| { let i = preview(c, 1.0, Paper::plain(false), ""); (i.w, i.h) };
        assert_eq!(size(&content("23시간 59분", 2, None)), size(&content("5분", 2, None)));
        let (two, three) = (size(&content("5분", 2, None)), size(&content("5분", 3, None)));
        assert_eq!((three.0, three.1 - two.1), (two.0, ROW_H as u32), "그래프마다 한 줄");
        assert!(size(&content("5분", 2, Some("로그인 필요"))).1 > two.1);
        let mut plain = content("5분", 2, None);
        plain.sections[0].look.bars = false;
        assert!(size(&plain).0 < two.0, "막대를 끄면 좁아짐");
    }

    #[test]
    fn the_card_fits_the_account_it_shows() {
        let mut c = content("5분", 3, Some("로그인 필요"));
        let all = preview(&c, 1.0, Paper::plain(false), "");
        let mut paged = |current, name: &str| {
            c.pages = Some(Pages { current, name: name.into(), levels: vec![Some(0), Some(2)] });
            let img = preview(&c, 1.0, Paper::plain(false), "");
            (img.w, img.h)
        };
        let (graphs, note) = (paged(0, ""), paged(1, ""));
        assert!(graphs.0 == all.w && note.0 < graphs.0, "너비는 지금 계정에 맞춤");
        assert!(graphs.1 == note.1 && graphs.1 < all.h, "높이는 그대로");
        let named = paged(1, "아주 긴 계정 이름도 카드를 끝없이 늘리지 않음");
        assert!(named.0 > 0 && named.0 as f32 <= 2.0 * PAD_X + 2.0 * ICON + ICON_GAP + NAME_GAP + NAME_ROOM + 1.0);
        // 넘기는 중에는 이전 너비에서 새 너비로
        c.pages = Some(Pages { current: 1, name: String::new(), levels: vec![Some(0), Some(2)] });
        let l = Layout::new(&mut TextRenderer::new(), &c, 1.0);
        let width = |t: f32| l.turning_width(0, motion::step(t)) as u32;
        assert_eq!((width(0.0), width(1.0)), (graphs.0, note.0));
        assert!((note.0 + 1..graphs.0).contains(&width(0.3)));
    }

    #[test]
    fn a_click_that_made_the_card_narrower_still_lands_on_it() {
        let card = Image { w: 100, h: 40, px: vec![200; 100 * 40 * 4] };
        let alpha = |img: &Image, x: i32, y: i32| img.px[((y as u32 * img.w + x as u32) * 4 + 3) as usize];
        let (img, from) = with_spot(card.clone(), (500, 300), POINT { x: 550, y: 320 }, 2);
        assert_eq!((img.w, img.h, from), (100, 40, (500, 300)), "카드 안이면 그대로");
        let (img, from) = with_spot(card, (500, 300), POINT { x: 450, y: 320 }, 2);
        assert_eq!((from.1, img.h), (300, 40));
        assert_eq!((alpha(&img, 450 - from.0, 20), alpha(&img, 475 - from.0, 20), alpha(&img, 505 - from.0, 20)), (2, 0, 200), "누른 자리 둘레만 눌리고 그 사이는 뒤의 창");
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
            let one = logos(&Content { pages: Some(Pages { current: 0, name: String::new(), levels: vec![Some(0), Some(2)] }), ..content("5분", 3, Some("로그인 필요")) }, scale);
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
        c.pages = Some(Pages { current: 1, name: String::new(), levels: vec![Some(0), Some(2)] });
        let mut text = TextRenderer::new();
        let l = Layout::new(&mut text, &c, 1.0);
        let mut scene = |turn| draw(&mut text, &c, &l, "", Moving { turn, gear: None }).px;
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
            c.pages = Some(Pages { current, name: "업무".into(), levels: vec![Some(0); accounts] });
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
    fn bars_keep_the_length_set_for_them() {
        let mut c = content("5분", 2, None);
        c.sections = vec![c.sections[0].clone(); 4];
        c.sections[1].look.show = Show::Both { time_first: false };
        c.sections[2].look.bars = false;
        c.sections[3].look.bar_px = Some(140.0);
        c.sections[0].rows[1].own = Some((Look { bar_px: Some(30.0), ..Look::default() }, None));
        let l = Layout::new(&mut TextRenderer::new(), &c, 1.5);
        let bars: Vec<i32> = l.slots.iter().flat_map(|s| s.cells.iter().map(|c| c.bar as i32)).collect();
        assert_eq!(bars, [90, 45, 90, 90, 0, 0, 210, 210]);
    }

    #[test]
    fn a_clear_card_hides_its_edge_but_can_still_be_grabbed() {
        let c = content("5분", 1, None);
        let mut text = TextRenderer::new();
        let l = Layout::new(&mut text, &c, 1.0);
        for opacity in [255u8, 128, 26] {
            let mut card = |edge| Skin { paper: Paper { light: false, color: None }, edge, opacity }.on(draw(&mut text, &c, &l, "", Moving::default()), c.ink, 1.0);
            let alpha = |img: &Image, x: u32, y: u32| img.px[((y * img.w + x) * 4 + 3) as usize] as u32 * opacity as u32 / 255;
            let (still, over) = (card(0.0), card(1.0));
            let (x, y) = (still.w / 2, 2);
            assert_eq!((alpha(&still, x, y), alpha(&still, 0, 0)), (1, 0), "보이지 않을 만큼만 채움");
            assert!(alpha(&still, x, 0) <= 1 && alpha(&over, x, 0) > 3 * alpha(&still, x, 0), "테두리는 마우스를 올릴 때만");
        }
    }

    #[test]
    fn card_corners_are_clear_and_the_inside_is_solid() {
        let img = preview(&content("5분", 1, None), 1.5, Paper::plain(false), "");
        let alpha = |x: u32, y: u32| img.px[((y * img.w + x) * 4 + 3) as usize];
        assert_eq!((alpha(0, 0), alpha(img.w - 1, img.h - 1)), (0, 0));
        assert_eq!((alpha(img.w / 2, 0), alpha(img.w / 2, img.h / 2)), (255, 255));
    }
}
