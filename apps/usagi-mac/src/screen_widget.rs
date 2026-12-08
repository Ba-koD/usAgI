//! 화면 위젯: 다른 창 위에 항상 떠 있는 사용량 카드 (Windows의 화면 위젯과 같은 모양).
//!
//! - 메뉴 막대와 같은 사용량. 그래프·표시 값·글자 색·막대는 따로 정함 (usagi-core widget_graphs). 자리가 넉넉해서 라벨과 시간은 전체 이름으로
//! - 끌어서 이동, 톱니바퀴나 더블클릭: 설정 창, 우클릭: 표시 값 전환. 포커스는 가져가지 않음
//! - 하나씩 보기: 한 계정만 보이고 클릭하면 다음 계정. 카드 크기는 가장 큰 계정에 맞춰 그대로라 이어서 눌러도 뒤의 창이 눌리지 않음
//! - 모든 데스크탑과 전체 화면 앱 위에도 보임 (끄기 전까지 항상 위). 설정 창을 쓰는 동안만 설정 창 바로 뒤로

use crate::title::{bar, dot_color, gear, logo, measured, put, text_colors, Content, Ink, Layout, Mark, Size};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSEvent, NSFont, NSFontWeightMedium, NSFontWeightSemibold, NSImage, NSImageView, NSPanel, NSScreen,
    NSWindowCollectionBehavior, NSWindowOrderingMode, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
use std::cell::Cell;
use usagi_core::config::State;
use usagi_core::screen_widget::{self, Rect, Screen, Spot};
use usagi_core::texts;

// 크기 (pt, 보통 크기 기준). Windows 화면 위젯과 같은 값
const PAD_X: f64 = 10.0;
const PAD_Y: f64 = 7.0;
const ROW_H: f64 = 18.0;
const LOGO: f64 = 16.0;
const LOGO_GAP: f64 = 8.0;
const LABEL_GAP: f64 = 8.0;
const BAR_W: f64 = 60.0;
const VALUE_GAP: f64 = 8.0;
const SECOND_GAP: f64 = 7.0;
/// 계정 사이 (가운데에 구분선)
const SECTION_GAP: f64 = 9.0;
const RADIUS: f64 = 9.0;
/// 하나씩 볼 때 아래쪽 계정 아이콘 줄 (위 여백 포함)
const ICONS_H: f64 = 22.0;
const ICON: f64 = 14.0;
const ICON_GAP: f64 = 14.0;
/// 지금 계정 바탕이 아이콘보다 넓은 만큼 (가로, 세로)
const ICON_PAD: (f64, f64) = (6.0, 3.0);
/// 설정 단추(톱니바퀴)를 누를 수 있는 자리가 그림보다 넓은 만큼
const GEAR_PAD: f64 = 5.0;
const NAME_GAP: f64 = 5.0;
/// 메뉴 막대(24)와 Dock(20)보다 위, 메뉴(101)보다 아래 (NSStatusWindowLevel)
const LEVEL: isize = 25;

/// 카드에서 한 일
pub enum Action {
    Moved,
    Click,
    RightClick,
    DoubleClick,
    Gear,
}

/// 끌기 시작할 때의 마우스와 창 위치, 옮겼는지
type Drag = (CGPoint, CGPoint, bool);

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *mut NSArray<NSDictionary<NSString, AnyObject>>;
}

/// 앞에 있는 앱이 `pid`이면 그 앱의 맨 앞 창 번호
fn front_window(pid: u32) -> Option<isize> {
    let front = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    let front: i32 = unsafe { msg_send![&front, processIdentifier] };
    if front as u32 != pid {
        return None;
    }
    // 1 = 화면에 보이는 창만, 앞에서부터
    let windows = unsafe { Retained::from_raw(CGWindowListCopyWindowInfo(1, 0)) }?;
    let number = |w: &NSDictionary<NSString, AnyObject>, key: &str| w.objectForKey(&NSString::from_str(key)).and_then(|n| n.downcast::<NSNumber>().ok()).map(|n| n.integerValue());
    windows.iter().find(|w| number(w, "kCGWindowOwnerPID") == Some(pid as isize) && number(w, "kCGWindowLayer") == Some(0)).and_then(|w| number(&w, "kCGWindowNumber"))
}

struct Ivars {
    drag: Cell<Option<Drag>>,
    /// 하나씩 보는 중 (클릭하면 다음 계정)
    paged: Cell<bool>,
    /// 마지막으로 누른 시각 (초)
    pressed: Cell<f64>,
    /// 설정 단추를 누를 수 있는 자리 (왼쪽 아래가 원점), 거기를 눌렀는지
    gear: Cell<CGRect>,
    on_gear: Cell<bool>,
    act: Box<dyn Fn(Action)>,
}

define_class!(
    #[unsafe(super(NSImageView))]
    #[thread_kind = MainThreadOnly]
    #[name = "UsagiScreenWidgetView"]
    #[ivars = Ivars]
    struct CardView;

    impl CardView {
        // 다른 앱이 앞에 있어도 첫 클릭부터 받음
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            // 계정을 이어서 넘기는 클릭은 더블클릭보다 느림
            let since = event.timestamp() - self.ivars().pressed.replace(event.timestamp());
            let quick = since <= NSEvent::doubleClickInterval() * 0.6;
            let (at, gear) = (event.locationInWindow(), self.ivars().gear.get());
            let inside = |v: f64, from: f64, len: f64| (from..from + len).contains(&v);
            let on_gear = inside(at.x, gear.origin.x, gear.size.width) && inside(at.y, gear.origin.y, gear.size.height);
            self.ivars().on_gear.set(on_gear);
            if event.clickCount() == 2 && !on_gear && (quick || !self.ivars().paged.get()) {
                self.ivars().drag.set(None);
                (self.ivars().act)(Action::DoubleClick);
            } else if let Some(window) = self.window() {
                self.ivars().drag.set(Some((NSEvent::mouseLocation(), window.frame().origin, false)));
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, _event: &NSEvent) {
            let (Some((mouse, origin, moved)), Some(window)) = (self.ivars().drag.get(), self.window()) else { return };
            let now = NSEvent::mouseLocation();
            let (dx, dy) = (now.x - mouse.x, now.y - mouse.y);
            // 누르다 살짝 흔들린 것은 이동이 아님
            if moved || dx.abs() > 3.0 || dy.abs() > 3.0 {
                self.ivars().drag.set(Some((mouse, origin, true)));
                window.setFrameOrigin(CGPoint::new(origin.x + dx, origin.y + dy));
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            if let Some((_, _, moved)) = self.ivars().drag.take() {
                (self.ivars().act)(if moved { Action::Moved } else if self.ivars().on_gear.get() { Action::Gear } else { Action::Click });
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {
            (self.ivars().act)(Action::RightClick);
        }
    }
);

pub struct ScreenWidget {
    panel: Retained<NSPanel>,
    view: Retained<CardView>,
    /// 그려 둔 내용 (같으면 다시 그리지 않음)
    drawn: String,
    /// 바로 뒤에 놓일 설정 창 번호. 없으면 항상 위
    under: Option<isize>,
}

impl ScreenWidget {
    pub fn new(act: impl Fn(Action) + 'static) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1.0, 1.0));
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            frame,
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setLevel(LEVEL);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary | NSWindowCollectionBehavior::Stationary | NSWindowCollectionBehavior::IgnoresCycle,
        );
        panel.setHidesOnDeactivate(false);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        let view = CardView::alloc(mtm).set_ivars(Ivars { drag: Cell::new(None), paged: Cell::new(false), pressed: Cell::new(0.0), gear: Cell::new(CGRect::ZERO), on_gear: Cell::new(false), act: Box::new(act) });
        let view: Retained<CardView> = unsafe { msg_send![super(view), initWithFrame: frame] };
        panel.setContentView(Some(&view));
        Some(Self { panel, view, drawn: String::new(), under: None })
    }

    /// 내용·설정·모니터 구성에 맞춰 그리고 놓음. 끄는 동안에는 건드리지 않음 (놓을 때 다시 불림)
    pub fn update(&mut self, content: &Content, state: &State, opacity: f64, dark: bool) {
        if self.view.ivars().drag.get().is_some() {
            return;
        }
        self.view.ivars().paged.set(content.pages.is_some());
        if content.parts.is_empty() {
            self.panel.orderOut(None);
            self.drawn.clear();
            return;
        }
        let zoom = screen_widget::zoom(state);
        let drawn = format!("{}{zoom}{dark}{}", content.sig(), usagi_core::i18n::lang().code());
        if drawn != self.drawn {
            let (layout, size, gear) = layout(content, zoom, dark);
            let pad = GEAR_PAD * zoom;
            self.view.ivars().gear.set(CGRect::new(CGPoint::new(gear.x - pad, gear.y - pad), CGSize::new(ICON * zoom + 2.0 * pad, ICON * zoom + 2.0 * pad)));
            let draw = RcBlock::new(move |_: CGRect| {
                draw(&layout, size, zoom, dark);
                Bool::YES
            });
            self.view.setImage(Some(&NSImage::imageWithSize_flipped_drawingHandler(size, false, &draw)));
            self.panel.setContentSize(size);
            self.panel.invalidateShadow();
            self.drawn = drawn;
        }
        self.panel.setAlphaValue(opacity / 100.0);
        let size = self.panel.frame().size;
        let (screens, top) = screens(self.panel.mtm());
        if let Some((_, r)) = screen_widget::place(state, &screens, |_| (size.width, size.height)) {
            let origin = CGPoint::new(r.x, top - r.y - r.h);
            if origin != self.panel.frame().origin {
                self.panel.setFrameOrigin(origin);
            }
        }
        if !self.panel.isVisible() {
            self.stack();
        }
    }

    /// 설정 창(`settings`: 프로세스 번호)을 쓰는 동안에는 그 창을 가리지 않게 바로 뒤로. 다른 앱이 앞이면 다시 항상 위
    pub fn set_under(&mut self, settings: Option<u32>) {
        let under = settings.and_then(front_window);
        if under != self.under {
            self.under = under;
            if self.panel.isVisible() {
                self.stack();
            }
        }
    }

    fn stack(&self) {
        match self.under {
            Some(window) => {
                self.panel.setLevel(0);
                self.panel.orderWindow_relativeTo(NSWindowOrderingMode::Below, window);
            }
            None => {
                self.panel.setLevel(LEVEL);
                self.panel.orderFrontRegardless();
            }
        }
    }

    /// 지금 놓인 자리 (카드 가운데가 있는 모니터 기준)
    pub fn spot(&self) -> Option<Spot> {
        let (screens, top) = screens(self.panel.mtm());
        let f = self.panel.frame();
        let card = Rect { x: f.origin.x, y: top - f.origin.y - f.size.height, w: f.size.width, h: f.size.height };
        let (cx, cy) = (card.x + card.w / 2.0, card.y + card.h / 2.0);
        // 가운데가 어느 모니터에도 없으면 가장 가까운 모니터
        let distance = |s: &Screen| {
            let outside = |v: f64, from: f64, len: f64| (from - v).max(v - from - len).max(0.0);
            outside(cx, s.full.x, s.full.w).hypot(outside(cy, s.full.y, s.full.h))
        };
        screens.iter().min_by(|a, b| distance(a).total_cmp(&distance(b))).map(|s| Spot::of(card, s))
    }
}

impl Drop for ScreenWidget {
    fn drop(&mut self) {
        self.panel.orderOut(None);
        self.panel.close();
    }
}

/// 모니터 목록 (y가 아래로 늘어나는 좌표)과 좌표를 뒤집을 기준 높이 (첫 화면 = 메뉴 막대 기준 화면의 높이)
fn screens(mtm: MainThreadMarker) -> (Vec<Screen>, f64) {
    let all = NSScreen::screens(mtm);
    let top = all.iter().next().map_or(0.0, |s| s.frame().size.height);
    let rect = |r: CGRect| Rect { x: r.origin.x, y: top - r.origin.y - r.size.height, w: r.size.width, h: r.size.height };
    let list = all
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let number = s.deviceDescription().objectForKey(&NSString::from_str("NSScreenNumber")).and_then(|n| n.downcast::<NSNumber>().ok());
            Screen { id: number.map_or_else(String::new, |n| n.unsignedIntValue().to_string()), full: rect(s.frame()), work: rect(s.visibleFrame()), primary: i == 0 }
        })
        .collect();
    (list, top)
}

/// 계정마다 로고와 그래프 한 줄씩. 값 칸은 가장 긴 글자 기준이라 값이 바뀌어도 카드 너비가 그대로. (배치, 카드 크기, 설정 단추의 왼쪽 아래)
fn layout(Content { parts, pages }: &Content, zoom: f64, dark: bool) -> (Layout, CGSize, CGPoint) {
    let z = |v: f64| v * zoom;
    let size = Size { label: z(12.0), value: z(13.0), second: z(11.0), note: z(12.0), bar_w: z(BAR_W).round(), bar_h: z(5.0).round() };
    let ink = Ink::fixed(dark);
    let label_font = NSFont::systemFontOfSize_weight(size.label, unsafe { NSFontWeightMedium });
    let note_font = NSFont::systemFontOfSize_weight(size.note, unsafe { NSFontWeightMedium });
    let value_font = NSFont::monospacedDigitSystemFontOfSize_weight(size.value, unsafe { NSFontWeightSemibold });
    let second_font = NSFont::monospacedDigitSystemFontOfSize_weight(size.second, unsafe { NSFontWeightMedium });
    let width = |text: &str, font: &NSFont| measured(text, font, &ink.value).1;
    let widest = |texts: &[String], font: &NSFont| texts.iter().map(|t| width(t, font)).fold(0.0, f64::max).ceil();

    let items = || parts.iter().flat_map(|p| &p.items);
    let percents = ["100%".to_string(), texts::fmt_usage(1.0, false)];
    let times = [texts::fmt_hm(23.0 * 3600.0 + 59.0 * 60.0), texts::fmt_hm(6.0 * 86400.0 + 23.0 * 3600.0)];
    let time_first = items().any(|i| i.time_first);
    let (first, second) = if time_first { (&times, &percents) } else { (&percents, &times) };
    let first_w = widest(first, &value_font);
    let second_w = if items().any(|i| i.second.is_some()) { widest(second, &second_font) } else { 0.0 };
    let label_w = items().map(|i| width(&i.label, &label_font)).fold(0.0, f64::max).ceil();
    let note_w = parts.iter().filter_map(|p| p.note.as_deref()).map(|n| width(n, &note_font)).fold(0.0, f64::max).ceil();
    let bar_span = if items().any(|i| i.bar.is_some()) { size.bar_w + z(VALUE_GAP) } else { 0.0 };
    let second_span = if second_w > 0.0 { z(SECOND_GAP) + second_w } else { 0.0 };
    let graphs = if label_w > 0.0 { label_w + z(LABEL_GAP) + bar_span + first_w + second_span } else { 0.0 };

    let left = z(PAD_X + LOGO + LOGO_GAP);
    let lines = parts.iter().map(|p| p.items.len().max(1));
    // 하나씩 볼 때는 가장 긴 계정에 맞춘 높이
    let (rows, rest) = match pages {
        Some(_) => (lines.max().unwrap_or(1), ICONS_H),
        // 설정 단추는 마지막 계정 로고 아래 빈자리에. 그래프가 하나뿐이면 자리가 없어 한 줄 더
        None => (lines.sum(), (parts.len() - 1) as f64 * SECTION_GAP + if parts.last().is_some_and(|p| p.items.len() > 1) { 0.0 } else { ROW_H }),
    };
    let card = CGSize::new((left + graphs.max(note_w) + z(PAD_X)).ceil(), z(2.0 * PAD_Y + rows as f64 * ROW_H + rest).ceil());
    let right = card.width - z(PAD_X);
    let mut marks = Vec::new();
    // 하나씩 볼 때는 아이콘 줄 오른쪽 끝
    let gear_at = match pages {
        Some(_) => CGPoint::new(right - z(ICON), z(PAD_Y)),
        None => CGPoint::new(z(PAD_X + (LOGO - ICON) / 2.0), z(PAD_Y + (ROW_H - ICON) / 2.0)),
    };
    if let Some(img) = gear(dark, z(ICON)) {
        marks.push(Mark::Image(img, CGRect::new(gear_at, CGSize::new(z(ICON), z(ICON)))));
    }
    // 위에서 아래로 (좌표는 왼쪽 아래가 원점)
    let mut y = card.height - z(PAD_Y);
    let mut shown = &parts[..];
    if let Some(pages) = pages {
        shown = &shown[pages.current..=pages.current];
        // 짧은 계정은 가운데에
        y -= z((rows - shown[0].items.len().max(1)) as f64 * ROW_H / 2.0).round();
        // 계정 아이콘 줄: 지금 계정은 옅은 바탕 위에 진하게. 다른 계정은 옅게, 50% 이상 썼으면 막대 색 점
        let font = NSFont::systemFontOfSize_weight(z(11.0), unsafe { NSFontWeightMedium });
        // 오른쪽 끝의 설정 단추를 뺀 자리의 가운데에
        let room = right - z(PAD_X + ICON + ICON_GAP);
        let (at, name, total) = pages.icons(z(ICON), z(ICON_GAP), z(NAME_GAP), width(&pages.name, &font).ceil(), room);
        for (i, part) in parts.iter().enumerate() {
            let (x, current) = ((z(PAD_X) + (room - total) / 2.0 + at[i]).round(), i == pages.current);
            let mut shown = String::new();
            if current {
                // 자리가 모자라면 끝을 줄임
                let mut short = pages.name.clone();
                shown = short.clone();
                while !short.is_empty() && width(&shown, &font) > name + 0.5 {
                    short.pop();
                    shown = if short.is_empty() { String::new() } else { format!("{}…", short.trim_end()) };
                }
                let label = if shown.is_empty() { 0.0 } else { z(NAME_GAP) + width(&shown, &font) };
                let back = CGPoint::new(x - z(ICON_PAD.0), z(PAD_Y - ICON_PAD.1));
                marks.push(Mark::Dot(ink.value.colorWithAlphaComponent(0.13), CGRect::new(back, CGSize::new(z(ICON + 2.0 * ICON_PAD.0) + label, z(ICON + 2.0 * ICON_PAD.1)))));
            }
            if let Some(img) = logo(part.provider, dark, z(ICON), if current { 1.0 } else { 0.43 }) {
                marks.push(Mark::Image(img, CGRect::new(CGPoint::new(x, z(PAD_Y)), CGSize::new(z(ICON), z(ICON)))));
            }
            if current {
                if !shown.is_empty() {
                    put(&mut marks, measured(&shown, &font, &ink.value).0, &font, x + z(ICON + NAME_GAP), z(PAD_Y + ICON / 2.0));
                }
            } else if matches!(pages.levels[i], Some(1..)) {
                let dot = CGPoint::new(x + z(ICON - 2.0), z(PAD_Y + ICON - 3.0));
                marks.push(Mark::Dot(dot_color(pages, i, &ink), CGRect::new(dot, CGSize::new(z(5.0), z(5.0)))));
            }
        }
    }
    for (i, part) in shown.iter().enumerate() {
        if i > 0 {
            let line = CGPoint::new(z(PAD_X), (y - z(SECTION_GAP) / 2.0).round());
            marks.push(Mark::Rule(NSColor::colorWithWhite_alpha(if dark { 1.0 } else { 0.0 }, 0.14), CGRect::new(line, CGSize::new(right - z(PAD_X), 1.0))));
            y -= z(SECTION_GAP);
        }
        // 로고는 첫 줄에 맞춤
        if let Some(img) = logo(part.provider, dark, z(LOGO), 1.0) {
            marks.push(Mark::Image(img, CGRect::new(CGPoint::new(z(PAD_X), y - z(ROW_H + LOGO) / 2.0), CGSize::new(z(LOGO), z(LOGO)))));
        }
        if let Some(note) = &part.note {
            put(&mut marks, measured(note, &note_font, &ink.alert).0, &note_font, left, y - z(ROW_H) / 2.0);
            y -= z(ROW_H);
            continue;
        }
        let (dim, strong) = text_colors(part, &ink);
        for item in &part.items {
            let mid = y - z(ROW_H) / 2.0;
            put(&mut marks, measured(&item.label, &label_font, &dim).0, &label_font, left, mid);
            if let Some(img) = item.bar.and_then(|b| bar(b, &size, dark)) {
                let at = CGPoint::new(left + label_w + z(LABEL_GAP), ((mid - size.bar_h / 2.0) * 2.0).round() / 2.0);
                marks.push(Mark::Image(img, CGRect::new(at, CGSize::new(size.bar_w, size.bar_h))));
            }
            let (value, w) = measured(&item.value, &value_font, &strong);
            put(&mut marks, value, &value_font, right - second_span - w, mid);
            if let Some(second) = &item.second {
                let (second, w) = measured(second, &second_font, &dim);
                put(&mut marks, second, &second_font, right - w, mid);
            }
            y -= z(ROW_H);
        }
    }
    (Layout { marks, width: card.width }, card, gear_at)
}

/// 둥근 바탕과 테두리 위에 내용
fn draw(layout: &Layout, size: CGSize, zoom: f64, dark: bool) {
    let (r, g, b) = screen_widget::background(!dark);
    let rect = CGRect::new(CGPoint::new(0.5, 0.5), CGSize::new(size.width - 1.0, size.height - 1.0));
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, RADIUS * zoom, RADIUS * zoom);
    NSColor::colorWithSRGBRed_green_blue_alpha(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0, 1.0).setFill();
    path.fill();
    NSColor::colorWithWhite_alpha(if dark { 1.0 } else { 0.0 }, 0.2).setStroke();
    path.stroke();
    layout.draw(0.0, 0.0);
}

/// 창 없이 카드 그림 (설정 창 미리 보기)
pub fn preview(content: &Content, zoom: f64, dark: bool) -> Option<crate::title::Preview> {
    let (layout, size, _) = layout(content, zoom, dark);
    crate::title::rasterize(size, None, || draw(&layout, size, zoom, dark))
}
