//! 화면 위젯: 다른 창 위에 항상 떠 있는 사용량 카드 (Windows의 화면 위젯과 같은 모양).
//!
//! - 메뉴 막대와 같은 사용량. 그래프·표시 값·글자 색·막대는 따로 정함 (usagi-core widget_graphs). 자리가 넉넉해서 라벨과 시간은 전체 이름으로
//! - 끌어서 이동, 로고(마우스를 올리면 톱니바퀴): 설정 창, 우클릭: 표시 값 전환. 포커스는 가져가지 않음
//! - 모두 볼 때는 어디든 더블클릭해도 설정 창
//! - 하나씩 보기: 한 계정만 보이고 클릭하면 다음 계정, 아래 아이콘을 클릭하면 그 계정 (로고는 제자리에서, 그래프는 옆으로 밀리며 바뀜). 카드 크기는 가장 큰 계정에 맞춰 그대로라 이어서 눌러도 뒤의 창이 눌리지 않음
//! - 모든 데스크탑과 전체 화면 앱 위에도 보임 (끄기 전까지 항상 위). 설정 창을 쓰는 동안만 설정 창 바로 뒤로

use crate::title::{bar, faded, faded_at, gear_turn, level_color, logo, measured, put, text_colors, Content, Ink, Item, Layout, Mark, Size};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSCompositingOperation, NSEvent, NSFont, NSFontWeightMedium, NSFontWeightSemibold, NSImage, NSImageView, NSPanel, NSScreen,
    NSTrackingArea, NSTrackingAreaOptions, NSWindowCollectionBehavior, NSWindowOrderingMode, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;
use usagi_core::config::State;
use usagi_core::motion::{self, Fade, Gear, Step};
use usagi_core::screen_widget::{self, Block, Graph, Metrics, Rect, Screen, Spot, View};
use usagi_core::texts;
use usagi_core::widget_look::Show;

// 크기 (pt, 보통 크기 기준). Windows 화면 위젯과 같은 값
const PAD_X: f64 = 10.0;
const PAD_Y: f64 = 7.0;
const ROW_H: f64 = 18.0;
/// 줄 수와 상관없이 같은 크기. 한 줄짜리 계정은 로고 높이만큼 자리를 차지함
const LOGO: f64 = 36.0;
const LOGO_GAP: f64 = 8.0;
const LABEL_GAP: f64 = 8.0;
const BAR_W: f64 = 60.0;
const VALUE_GAP: f64 = 8.0;
const SECOND_GAP: f64 = 7.0;
/// 계정 사이 (가운데에 구분선)
const SECTION_GAP: f64 = 9.0;
const ACROSS_GAP: f64 = 21.0;
/// 한 계정의 그래프를 여러 열로 나눌 때 열 사이
const COLUMN_GAP: f64 = 16.0;
const RADIUS: f64 = 9.0;
/// 하나씩 볼 때 아래쪽 계정 아이콘 줄 (위 여백 포함)
const ICONS_H: f64 = 22.0;
const ICON: f64 = 14.0;
const ICON_GAP: f64 = 14.0;
/// 지금 계정 바탕이 아이콘보다 넓은 만큼 (가로, 세로)
const ICON_PAD: (f64, f64) = (6.0, 3.0);
/// 로고와 아이콘을 누를 수 있는 자리가 그림보다 넓은 만큼
const ZONE_PAD: f64 = 5.0;
const NAME_GAP: f64 = 5.0;
/// 메뉴 막대(24)와 Dock(20)보다 위, 메뉴(101)보다 아래 (NSStatusWindowLevel)
const LEVEL: isize = 25;

/// 카드에서 한 일
pub enum Action {
    Moved,
    Click,
    RightClick,
    /// 로고 클릭, 모두 볼 때 더블클릭
    Settings,
    /// 마우스를 올린 로고 (몇 번째로 보이는지)
    Hover(Option<usize>),
    /// 하나씩 볼 때 아래쪽 아이콘 클릭 (몇 번째 계정인지)
    Account(usize),
}

/// 카드에서 누르는 자리
#[derive(Clone, Copy, PartialEq)]
enum Zone {
    Card,
    Logo(usize),
    Account(usize),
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
    /// 모양이 바뀌는 중 (창이 두 모양을 합친 크기라 누르지 않은 것으로 봄)
    busy: Cell<bool>,
    /// 로고와 아이콘을 누를 수 있는 자리 (왼쪽 아래가 원점), 누르는 중인 자리, 마우스를 올린 로고
    zones: RefCell<Vec<(CGRect, Zone)>>,
    zone: Cell<Zone>,
    over: Cell<Option<usize>>,
    act: Box<dyn Fn(Action)>,
}

impl Ivars {
    fn zone_at(&self, at: CGPoint) -> Zone {
        let inside = |v: f64, from: f64, len: f64| (from..from + len).contains(&v);
        self.zones.borrow().iter().find(|(r, _)| inside(at.x, r.origin.x, r.size.width) && inside(at.y, r.origin.y, r.size.height)).map_or(Zone::Card, |z| z.1)
    }

    fn hover(&self, over: Option<usize>) {
        if self.over.replace(over) != over {
            (self.act)(Action::Hover(over));
        }
    }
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
            if self.ivars().busy.get() {
                return;
            }
            let zone = self.ivars().zone_at(event.locationInWindow());
            self.ivars().zone.set(zone);
            // 하나씩 볼 때는 이어서 누른 것도 다음 계정
            if event.clickCount() == 2 && zone == Zone::Card && !self.ivars().paged.get() {
                self.ivars().drag.set(None);
                (self.ivars().act)(Action::Settings);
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
                (self.ivars().act)(match self.ivars().zone.get() {
                    _ if moved => Action::Moved,
                    Zone::Card => Action::Click,
                    Zone::Logo(_) => Action::Settings,
                    Zone::Account(i) => Action::Account(i),
                });
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {}

        // 메뉴 막대와 Windows 위젯처럼 놓을 때
        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, _event: &NSEvent) {
            (self.ivars().act)(Action::RightClick);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let zone = self.ivars().zone_at(event.locationInWindow());
            self.ivars().hover(if let Zone::Logo(i) = zone { Some(i) } else { None });
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hover(None);
        }
    }
);

/// 그린 카드: 배치, 화면 위 자리, 크기 배율, 모양
#[derive(Clone)]
struct Card {
    layout: Rc<Layout>,
    frame: CGRect,
    zoom: f64,
    shape: String,
}

pub struct ScreenWidget {
    panel: Retained<NSPanel>,
    view: Retained<CardView>,
    /// 그려 둔 내용 (같으면 다시 그리지 않음)
    drawn: String,
    /// 하나씩 볼 때의 지금 계정과, 넘기는 중이면 나가는 계정과 시작한 때
    account: Option<String>,
    turn: Option<(String, Instant)>,
    gear: Gear,
    /// 지금 보이는 카드
    now: Option<Card>,
    /// 모양(보기·줄 수·표시 값·그래프)을 바꾸는 중이면 이전 카드와 시작한 때
    morph: Option<(Card, Instant)>,
    fade: Fade,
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
        let view = CardView::alloc(mtm).set_ivars(Ivars { drag: Cell::new(None), paged: Cell::new(false), busy: Cell::new(false), zones: RefCell::new(Vec::new()), zone: Cell::new(Zone::Card), over: Cell::new(None), act: Box::new(act) });
        let view: Retained<CardView> = unsafe { msg_send![super(view), initWithFrame: frame] };
        // 다른 앱이 앞에 있어도 마우스가 로고 위에 있는지 앎
        let options = NSTrackingAreaOptions::MouseMoved | NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe { NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), frame, options, Some(&view), None) };
        view.addTrackingArea(&area);
        panel.setContentView(Some(&view));
        Some(Self { panel, view, drawn: String::new(), account: None, turn: None, gear: Gear::default(), now: None, morph: None, fade: Fade::default(), under: None })
    }

    /// 내용·설정·모니터 구성에 맞춰 그리고 놓음. 끄는 동안에는 건드리지 않음 (놓을 때 다시 불림)
    pub fn update(&mut self, content: &Content, state: &State, dark: bool) {
        if self.view.ivars().drag.get().is_some() {
            return;
        }
        self.view.ivars().paged.set(content.pages.is_some());
        if content.parts.is_empty() {
            self.panel.orderOut(None);
            self.drawn.clear();
            (self.now, self.morph, self.fade) = (None, None, Fade::default());
            return;
        }
        self.gear.tick();
        self.fade.set(true);
        self.fade.tick();
        let account = content.pages.as_ref().map(|p| content.parts[p.current].id.clone());
        if let (Some(old), Some(new)) = (&self.account, &account) {
            if old != new {
                self.turn = Some((old.clone(), Instant::now()));
            }
        }
        self.account = account;
        let current = content.pages.as_ref().map(|p| p.current);
        let turn = self.turn.take().and_then(|(old, start)| Some((content.parts.iter().position(|p| p.id == old)?, motion::turn(start)?, (old, start)))).filter(|_| current.is_some());
        let step = turn.as_ref().map(|t| (t.0, t.1));
        self.turn = turn.map(|t| t.2);
        let zoom = screen_widget::zoom(state);
        let mut mix = self.morph.as_ref().and_then(|m| motion::turn(m.1)).map(|s| s.into.1);
        if mix.is_none() {
            self.morph = None;
        }
        let drawn = format!("{}{zoom}{dark}{}{step:?}{:?}{mix:?}", content.sig(), usagi_core::i18n::lang().code(), self.gear.shown());
        let (screens, top) = screens(self.panel.mtm());
        let place = |size: CGSize| screen_widget::place(state, &screens, |_| (size.width, size.height)).map(|(_, r)| CGPoint::new(r.x, top - r.y - r.h));
        if drawn != self.drawn {
            let (new, size, zones) = layout(content, zoom, dark, "", current, self.gear.shown());
            self.view.ivars().zones.replace(zones);
            let new = Rc::new(new);
            let shape = content.shape();
            if let Some(old) = self.now.take().filter(|old| old.shape != shape && self.panel.isVisible()) {
                self.morph = Some((old, Instant::now()));
                mix = Some(0.0);
            }
            let card = Card { layout: new.clone(), frame: CGRect::new(place(size).unwrap_or(self.panel.frame().origin), size), zoom, shape };
            self.now = Some(card.clone());
            let morph = self.morph.as_ref().zip(mix).map(|((old, _), mix)| (old.clone(), card.clone(), mix));
            let frame = morph.as_ref().map_or(card.frame, |(old, card, _)| union(old.frame, card.frame));
            let size = card.frame.size;
            // 누른 아이콘 쪽에서 밀려 들어옴
            let turn = step.map(|(from, step)| (Rc::new(layout(content, zoom, dark, "", Some(from), self.gear.shown()).0), step, if current > Some(from) { 1.0 } else { -1.0 }));
            let draw = RcBlock::new(move |_: CGRect| {
                if let Some((old, new, mix)) = &morph {
                    for (card, alpha) in [(old, 1.0 - mix), (new, *mix)] {
                        let at = CGPoint::new(card.frame.origin.x - frame.origin.x, card.frame.origin.y - frame.origin.y);
                        let (card, size) = (card.clone(), card.frame.size);
                        faded_at(at, size, alpha, NSCompositingOperation::PlusLighter, move || draw(&card.layout, size, card.zoom, dark));
                    }
                    return Bool::YES;
                }
                match &turn {
                    Some((old, step, way)) => draw_turn(old, &new, size, (zoom, dark), *step, way * motion::SLIDE as f64 * zoom),
                    None => draw(&new, size, zoom, dark),
                }
                Bool::YES
            });
            self.view.setImage(Some(&NSImage::imageWithSize_flipped_drawingHandler(frame.size, false, &draw)));
            if self.panel.frame().size != frame.size || self.view.ivars().busy.get() {
                self.panel.setFrame_display(frame, true);
                self.panel.invalidateShadow();
            }
            self.view.ivars().busy.set(self.morph.is_some());
            self.drawn = drawn;
        }
        self.show_alpha(state);
        if self.morph.is_none() {
            if let Some(origin) = place(self.panel.frame().size).filter(|origin| *origin != self.panel.frame().origin) {
                self.panel.setFrameOrigin(origin);
            }
            if let Some(now) = &mut self.now {
                now.frame = self.panel.frame();
            }
        }
        if !self.panel.isVisible() {
            self.stack();
        }
    }

    fn show_alpha(&self, state: &State) {
        self.panel.setAlphaValue(screen_widget::opacity(state) / 100.0 * self.fade.level() as f64);
    }

    /// 설정에서 꺼서 사라지는 다음 장면. 다 사라졌으면 true
    pub fn leave(&mut self, state: &State) -> bool {
        self.fade.set(false);
        self.fade.tick();
        self.show_alpha(state);
        self.fade.gone()
    }

    /// 움직이는 중이면 true (끄는 동안에는 멈춤)
    pub fn animating(&self) -> bool {
        self.view.ivars().drag.get().is_none() && (self.turn.is_some() || self.gear.moving() || self.morph.is_some() || self.fade.moving())
    }

    /// 마우스를 올린 로고
    pub fn hover(&mut self, over: Option<usize>) {
        self.gear.hover(over);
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

/// 두 사각형을 모두 담는 사각형
fn union(a: CGRect, b: CGRect) -> CGRect {
    let (x, y) = (a.origin.x.min(b.origin.x), a.origin.y.min(b.origin.y));
    let far = |r: CGRect| (r.origin.x + r.size.width, r.origin.y + r.size.height);
    CGRect::new(CGPoint::new(x, y), CGSize::new(far(a).0.max(far(b).0) - x, far(a).1.max(far(b).1) - y))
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

/// 계정마다 로고와 그래프들. 값 칸은 가장 긴 글자 기준이라 값이 바뀌어도 카드 너비가 그대로. (배치, 카드 크기, 누를 수 있는 자리)
/// `current`는 하나씩 볼 때 보이는 계정, `gear`는 톱니바퀴로 바뀌는 로고 (몇 번째로 보이는지, 바뀐 정도)
fn layout(Content { parts, pages, across }: &Content, zoom: f64, dark: bool, focus: &str, current: Option<usize>, gear: Option<(usize, f32)>) -> (Layout, CGSize, Vec<(CGRect, Zone)>) {
    let z = |v: f64| v * zoom;
    let size = Size { label: z(12.0), value: z(13.0), second: z(11.0), note: z(12.0), bar_w: z(BAR_W).round(), bar_h: z(5.0).round() };
    let ink = Ink::fixed(dark);
    let label_font = NSFont::systemFontOfSize_weight(size.label, unsafe { NSFontWeightMedium });
    let note_font = NSFont::systemFontOfSize_weight(size.note, unsafe { NSFontWeightMedium });
    let value_font = NSFont::monospacedDigitSystemFontOfSize_weight(size.value, unsafe { NSFontWeightSemibold });
    let second_font = NSFont::monospacedDigitSystemFontOfSize_weight(size.second, unsafe { NSFontWeightMedium });
    let width = |text: &str, font: &NSFont| measured(text, font, &ink.value).1;
    let widest = |texts: &[String], font: &NSFont| texts.iter().map(|t| width(t, font)).fold(0.0, f64::max).ceil();

    let percents = ["100%".to_string(), texts::fmt_usage(1.0, false)];
    let times = [texts::fmt_hm(23.0 * 3600.0 + 59.0 * 60.0), texts::fmt_hm(6.0 * 86400.0 + 23.0 * 3600.0)];
    // 그래프의 값 칸 너비: 앞의 값, 간격을 더한 뒤의 값 (둘 다 볼 때만)
    let values = |item: &Item| {
        let (first, second) = if item.show.time_first() { (&times, &percents) } else { (&percents, &times) };
        (widest(first, &value_font), if matches!(item.show, Show::Both { .. }) { z(SECOND_GAP) + widest(second, &second_font) } else { 0.0 })
    };
    let blocks: Vec<Block> = parts.iter().map(|p| Block {
        graphs: p.items.iter().map(|i| (i, values(i))).map(|(i, v)| Graph { label: width(&i.label, &label_font).ceil(), values: z(LABEL_GAP) + v.0 + v.1, bar: i.bar.is_some() }).collect(),
        lines: p.lines,
        note: p.note.as_deref().map_or(0.0, |n| width(n, &note_font).ceil()),
    }).collect();
    let view = if pages.is_some() { View::One } else if *across { View::Across } else { View::Down };
    let m = Metrics { pad: (z(PAD_X), z(PAD_Y)), row: z(ROW_H), logo: z(LOGO), logo_gap: z(LOGO_GAP), section_gap: (z(ACROSS_GAP), z(SECTION_GAP)), column_gap: z(COLUMN_GAP), bar: (size.bar_w, z(VALUE_GAP)), icons: z(ICONS_H) };
    let (w, h, slots) = screen_widget::arrange(&blocks, view, &m);
    let card = CGSize::new(w.ceil(), h.ceil());
    let right = card.width - z(PAD_X);
    let mut marks = Vec::new();
    // 누를 수 있는 자리는 그림보다 넓게
    let area = |from: f64, to: f64, y: f64, h: f64| CGRect::new(CGPoint::new(from, y - z(ZONE_PAD)), CGSize::new(to - from, h + 2.0 * z(ZONE_PAD)));
    let mut zones = Vec::new();
    // 자리는 왼쪽 위, 그림은 왼쪽 아래가 원점
    let up = |y: f64| card.height - y;
    // 로고는 그래프들의 가운데 (하나씩 볼 때는 계정을 넘겨도 같은 자리)
    let shown = current.map_or(0..parts.len(), |i| i..i + 1);
    for (i, (part, slot)) in parts[shown.clone()].iter().zip(&slots[shown.clone()]).enumerate() {
        let a = slot.area;
        if i > 0 {
            let line = match view {
                View::Across => CGRect::new(CGPoint::new((a.x - z(ACROSS_GAP) / 2.0).round(), up(a.y + a.h)), CGSize::new(1.0, a.h)),
                _ => CGRect::new(CGPoint::new(z(PAD_X), (up(a.y) + z(SECTION_GAP) / 2.0).round()), CGSize::new(right - z(PAD_X), 1.0)),
            };
            marks.push(Mark::Rule(NSColor::colorWithWhite_alpha(if dark { 1.0 } else { 0.0 }, 0.14), line));
        }
        let at = CGRect::new(CGPoint::new(a.x, ((up(a.y + a.h / 2.0) - z(LOGO) / 2.0) * 2.0).round() / 2.0), CGSize::new(z(LOGO), z(LOGO)));
        zones.push((area(a.x - z(ZONE_PAD), a.x + z(LOGO + ZONE_PAD), at.origin.y, z(LOGO)), Zone::Logo(i)));
        let images = match gear.filter(|g| g.0 == i) {
            Some((_, t)) => gear_turn(part.provider, dark, z(LOGO), t),
            None => [logo(part.provider, dark, z(LOGO), 1.0), None],
        };
        marks.extend(images.into_iter().flatten().map(|img| Mark::Image(img, at)));
    }
    if let (Some(pages), Some(now)) = (pages, current) {
        // 계정 아이콘 줄: 지금 계정은 옅은 바탕 위에 진하게. 다른 계정은 옅게, 50% 이상 썼으면 막대 색 점
        let font = NSFont::systemFontOfSize_weight(z(11.0), unsafe { NSFontWeightMedium });
        let room = right - z(PAD_X);
        let (at, name, total) = pages.icons(z(ICON), z(ICON_GAP), z(NAME_GAP), width(&pages.name, &font).ceil(), room);
        let mut ends = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            let (x, current) = ((z(PAD_X) + (room - total) / 2.0 + at[i]).round(), i == now);
            let mut shown = String::new();
            ends.push((x, x + z(ICON)));
            if current {
                // 자리가 모자라면 끝을 줄임
                let mut short = pages.name.clone();
                shown = short.clone();
                while !short.is_empty() && width(&shown, &font) > name + 0.5 {
                    short.pop();
                    shown = if short.is_empty() { String::new() } else { format!("{}…", short.trim_end()) };
                }
                let label = if shown.is_empty() { 0.0 } else { z(NAME_GAP) + width(&shown, &font) };
                ends[i].1 += label;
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
            } else if let Some(level @ 1..) = pages.levels[i] {
                let dot = CGPoint::new(x + z(ICON - 2.0), z(PAD_Y + ICON - 3.0));
                marks.push(Mark::Dot(level_color(level, 1.0), CGRect::new(dot, CGSize::new(z(5.0), z(5.0)))));
            }
        }
        // 옆 아이콘과의 가운데까지
        for (i, (from, to)) in ends.iter().enumerate() {
            let from = if i == 0 { from - z(ICON_PAD.0) } else { (ends[i - 1].1 + from) / 2.0 };
            let to = ends.get(i + 1).map_or(to + z(ICON_PAD.0), |next| (to + next.0) / 2.0);
            zones.push((area(from, to, z(PAD_Y), z(ICON)), Zone::Account(i)));
        }
    }
    let fixed = marks.len();
    for (part, slot) in parts[shown.clone()].iter().zip(&slots[shown]) {
        // 고른 계정·그래프의 테두리
        let around = |from: f64, to: f64, top: f64, h: f64| Mark::Outline(CGRect::new(CGPoint::new(from - z(5.0), up(top + h)), CGSize::new(to - from + z(10.0), h)));
        if focus == part.id {
            // 줄이 적으면 로고가 더 높음: 계정 자리 전체를 조금 띄워서
            let a = slot.area;
            marks.push(around(a.x, a.x + a.w, a.y - z(3.0), a.h + z(6.0)));
        }
        if let Some(note) = &part.note {
            put(&mut marks, measured(note, &note_font, &ink.alert).0, &note_font, slot.left, up(slot.rows.0 + z(ROW_H) / 2.0));
            continue;
        }
        for (item, cell) in part.items.iter().zip(&slot.cells) {
            let ((dim, strong), values) = (text_colors(item, &ink), values(item));
            let size = Size { bar_w: cell.bar, ..size };
            let mid = up(cell.top + z(ROW_H) / 2.0);
            if part.holds(item, focus) {
                marks.push(around(cell.left, cell.right, cell.top, z(ROW_H)));
            }
            put(&mut marks, measured(&item.label, &label_font, &dim).0, &label_font, cell.left, mid);
            if let Some(img) = item.bar.and_then(|b| bar(b, &size, dark)) {
                let at = CGPoint::new(cell.left + cell.label + z(LABEL_GAP), ((mid - size.bar_h / 2.0) * 2.0).round() / 2.0);
                marks.push(Mark::Image(img, CGRect::new(at, CGSize::new(size.bar_w, size.bar_h))));
            }
            let (value, w) = measured(&item.value, &value_font, &strong);
            put(&mut marks, value, &value_font, cell.right - values.1 - w, mid);
            if let Some(second) = &item.second {
                let (second, w) = measured(second, &second_font, &dim);
                put(&mut marks, second, &second_font, cell.right - w, mid);
            }
        }
    }
    (Layout { marks, width: card.width, fixed, logos: Vec::new() }, card, zones)
}

/// 계정을 넘기는 한 장면: 로고와 아이콘은 제자리에서 섞이고, 그래프는 `slide`만큼 옆으로 밀리며 바뀜
fn draw_turn(old: &Rc<Layout>, new: &Rc<Layout>, size: CGSize, (zoom, dark): (f64, bool), step: Step, slide: f64) {
    draw_base(old, size, zoom, dark);
    let base = new.clone();
    faded(size, step.into.1, NSCompositingOperation::SourceOver, move || draw_base(&base, size, zoom, dark));
    for (layout, (at, alpha)) in [(old, step.out), (new, step.into)] {
        let (layout, dx) = (layout.clone(), at as f64 * slide);
        faded(size, alpha, NSCompositingOperation::SourceOver, move || layout.draw_part(layout.fixed..layout.marks.len(), dx, 0.0));
    }
}

fn draw(layout: &Layout, size: CGSize, zoom: f64, dark: bool) {
    draw_base(layout, size, zoom, dark);
    layout.draw_part(layout.fixed..layout.marks.len(), 0.0, 0.0);
}

/// 둥근 바탕과 테두리 위에 로고와 아이콘
fn draw_base(layout: &Layout, size: CGSize, zoom: f64, dark: bool) {
    let (r, g, b) = screen_widget::background(!dark);
    let rect = CGRect::new(CGPoint::new(0.5, 0.5), CGSize::new(size.width - 1.0, size.height - 1.0));
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, RADIUS * zoom, RADIUS * zoom);
    NSColor::colorWithSRGBRed_green_blue_alpha(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0, 1.0).setFill();
    path.fill();
    NSColor::colorWithWhite_alpha(if dark { 1.0 } else { 0.0 }, 0.2).setStroke();
    path.stroke();
    layout.draw_part(0..layout.fixed, 0.0, 0.0);
}

/// 창 없이 카드 그림 (설정 창 미리 보기). `focus`는 테두리로 표시할 계정("계정")이나 그래프("계정:라벨")
pub fn preview(content: &Content, zoom: f64, dark: bool, focus: &str) -> Option<crate::title::Preview> {
    let (layout, size, _) = layout(content, zoom, dark, focus, content.pages.as_ref().map(|p| p.current), None);
    crate::title::rasterize(size, None, || draw(&layout, size, zoom, dark))
}

/// 디자인 확인용: `from`번째 계정에서 넘어오는 한 장면과 톱니바퀴로 바뀌는 로고
#[cfg(debug_assertions)]
pub fn preview_turn(content: &Content, from: usize, dark: bool, step: Step, gear: f32) -> Option<crate::title::Preview> {
    let current = content.pages.as_ref().map(|p| p.current);
    let (new, size, _) = layout(content, 1.0, dark, "-", current, Some((0, gear)));
    let (old, new) = (Rc::new(layout(content, 1.0, dark, "-", Some(from), Some((0, gear))).0), Rc::new(new));
    crate::title::rasterize(size, None, || draw_turn(&old, &new, size, (1.0, dark), step, motion::SLIDE as f64))
}
