//! 화면 위젯: 다른 창 위에 항상 떠 있는 사용량 카드 (Windows의 화면 위젯과 같은 모양).
//!
//! - 메뉴 막대와 같은 사용량. 그래프·표시 값·글자 색·막대는 따로 정함 (usagi-core widget_graphs). 자리가 넉넉해서 라벨과 시간은 전체 이름으로
//! - 모서리를 끌면 가로세로 비율 그대로 크기가 바뀜 (모니터 크기까지)
//! - 잠그면 마우스를 받지 않음 (클릭과 끌기는 뒤에 있는 창으로)
//! - 바탕이 투명하면 글자·막대·로고만 보이고, 테두리는 마우스를 올릴 때만
//! - 끌어서 이동, 로고(마우스를 올리면 톱니바퀴): 설정 창, 우클릭: 표시 값 전환. 포커스는 가져가지 않음
//! - 모두 볼 때는 어디든 더블클릭해도 설정 창
//! - 하나씩 보기: 한 계정만 보이고 클릭하면 다음 계정, 아래 아이콘을 클릭하면 그 계정 (로고는 제자리에서, 그래프는 옆으로 밀리며 바뀜). 카드 너비는 계정마다 다르지만, 마우스를 움직이지 않고 이어서 누르면 카드가 좁아졌어도 같은 동작이고 뒤의 창이 눌리지 않음
//! - 모든 데스크탑과 전체 화면 앱 위에도 보임 (끄기 전까지 항상 위). 설정 창을 쓰는 동안만 설정 창 바로 뒤로

use crate::title::{bar, faded, faded_at, gear_turn, level_color, logo, measured, put, text_colors, Content, Ink, Item, Layout, Mark, Size};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, define_class, msg_send, sel, AllocAnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSCompositingOperation, NSCursor, NSEvent, NSFont, NSFontWeightMedium, NSFontWeightSemibold, NSImage, NSImageView, NSPanel, NSScreen,
    NSTrackingArea, NSTrackingAreaOptions, NSWindowCollectionBehavior, NSWindowOrderingMode, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void, CStr};
use std::rc::Rc;
use std::time::Instant;
use usagi_core::config::State;
use usagi_core::motion::{self, Fade, Gear, Step};
use usagi_core::screen_widget::{self, Block, Corner, Graph, Metrics, Paper, Place, Rect, Screen, Size as CardSize, Spot, Stack, View};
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
/// 좁은 카드에서도 이름에 남겨 두는 너비
const NAME_ROOM: f64 = 90.0;
/// 크기를 바꾸는 모서리의 길이 (크기 설정과 상관없이)
const CORNER: f64 = 10.0;
/// 제자리로 보는 마우스의 흔들림
const SLACK: f64 = 3.0;
/// 메뉴 막대(24)와 Dock(20)보다 위, 메뉴(101)보다 아래 (NSStatusWindowLevel)
const LEVEL: isize = 25;

/// 카드에서 한 일
pub enum Action {
    Moved,
    /// 모서리를 끄는 중, 다 끌고 놓음
    Stretch,
    Stretched,
    Click,
    RightClick,
    /// 로고 클릭, 모두 볼 때 더블클릭
    Settings,
    /// 마우스를 올린 로고 (몇 번째로 보이는지)와, 마우스가 카드 위에 있는지
    Hover(Option<usize>, bool),
    /// 하나씩 볼 때 아래쪽 아이콘 클릭 (몇 번째 계정인지)
    Account(usize),
}

/// 카드에서 누르는 자리
#[derive(Clone, Copy, Debug, PartialEq)]
enum Zone {
    Card,
    Logo(usize),
    Account(usize),
}

/// 끌기 시작할 때의 마우스와 창 위치, 옮겼는지, 크기를 바꾸는 모서리
#[derive(Clone, Copy)]
struct Drag {
    mouse: CGPoint,
    origin: CGPoint,
    moved: bool,
    corner: Option<Corner>,
}

/// 모서리를 잡았을 때의 크기(%)와 자리, 그 모니터
#[derive(Clone, Copy)]
struct Pull {
    percent: f64,
    card: Rect,
    /// 카드 왼쪽 끝에서 아이콘 줄 가운데까지
    middle: f64,
    screen: Rect,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *mut NSArray<NSDictionary<NSString, AnyObject>>;
}

/// 항상 위가 아닌 보이는 창의 앱과 번호, 앞에서부터
fn normal_windows() -> Vec<(isize, isize)> {
    // 1 = 화면에 보이는 창만
    let Some(windows) = (unsafe { Retained::from_raw(CGWindowListCopyWindowInfo(1, 0)) }) else { return Vec::new() };
    let number = |w: &NSDictionary<NSString, AnyObject>, key: &str| w.objectForKey(&NSString::from_str(key)).and_then(|n| n.downcast::<NSNumber>().ok()).map(|n| n.integerValue());
    windows.iter().filter(|w| number(w, "kCGWindowLayer") == Some(0)).filter_map(|w| number(&w, "kCGWindowOwnerPID").zip(number(&w, "kCGWindowNumber"))).collect()
}

/// 앞에 있는 앱이 `pid`이면 그 앱의 맨 앞 창 번호
fn front_window(pid: u32) -> Option<isize> {
    let front = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    let front: i32 = unsafe { msg_send![&front, processIdentifier] };
    if front as u32 != pid {
        return None;
    }
    normal_windows().into_iter().find(|w| w.0 == pid as isize).map(|w| w.1)
}

/// 다른 앱이 앞에 있을 때도 마우스 모양을 바꿀 수 있게 함. 공개된 방법이 없어 없는 시스템에서는 그냥 넘어감 (카드 크기는 그래도 바뀜)
fn allow_cursor_in_background() {
    extern "C" {
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    let find = |name: &CStr| unsafe { dlsym(-2isize as *mut c_void, name.as_ptr()) };
    let (connection, set) = (find(c"CGSMainConnectionID"), find(c"CGSSetConnectionProperty"));
    if connection.is_null() || set.is_null() {
        return;
    }
    unsafe {
        let connection: extern "C" fn() -> i32 = std::mem::transmute(connection);
        let set: extern "C" fn(i32, i32, &NSString, &NSNumber) -> i32 = std::mem::transmute(set);
        let id = connection();
        set(id, id, &NSString::from_str("SetsCursorInBackground"), &NSNumber::numberWithBool(true));
    }
}

/// 모서리의 대각선 크기 조절 마우스 모양
fn resize_cursor(corner: Corner) -> Option<Retained<NSCursor>> {
    let class = NSCursor::class();
    if class.class_method(sel!(frameResizeCursorFromPosition:inDirections:)).is_some() {
        // NSCursorFrameResizePosition: 위 1, 왼쪽 2, 아래 4, 오른쪽 8. 방향은 안팎 모두 (3)
        let position = if corner.bottom { 4usize } else { 1 } | if corner.right { 8 } else { 2 };
        return unsafe { msg_send![class, frameResizeCursorFromPosition: position, inDirections: 3usize] };
    }
    // macOS 14까지
    let sel = if corner.right == corner.bottom { sel!(_windowResizeNorthWestSouthEastCursor) } else { sel!(_windowResizeNorthEastSouthWestCursor) };
    class.class_method(sel)?;
    unsafe { msg_send![class, performSelector: sel] }
}

struct Ivars {
    drag: Cell<Option<Drag>>,
    /// 하나씩 보는 중 (클릭하면 다음 계정)
    paged: Cell<bool>,
    /// 모양이 바뀌는 중 (창이 두 모양을 합친 크기라 누르지 않은 것으로 봄)
    busy: Cell<bool>,
    /// 계정을 넘기는 중 (카드 너비가 바뀌는 동안에는 모서리를 잡지 않음)
    turning: Cell<bool>,
    /// 창 안에서 카드의 자리와 모서리 둥글기. 창은 이어서 누를 자리만큼 카드보다 클 수 있음
    card: Cell<CGRect>,
    radius: Cell<f64>,
    /// 로고와 아이콘을 누를 수 있는 자리 (카드의 왼쪽 아래가 원점), 누르는 중인 자리, 마우스를 올린 로고와 카드 위인지
    zones: RefCell<Vec<(CGRect, Zone)>>,
    zone: Cell<Zone>,
    over: Cell<(Option<usize>, bool)>,
    /// 계정을 넘긴 클릭의 마우스 위치와 누른 자리. 마우스가 그대로면 카드 너비가 바뀌어도 같은 자리를 누른 것으로 봄
    repeat: Cell<Option<(CGPoint, Zone)>>,
    /// 크기 조절 마우스 모양을 보이는 중
    resizing: Cell<bool>,
    /// 잠근 카드는 누르거나 마우스를 올려도 그대로
    locked: Cell<bool>,
    act: Box<dyn Fn(Action)>,
}

impl Ivars {
    fn new(act: impl Fn(Action) + 'static) -> Self {
        Self {
            drag: Cell::new(None),
            paged: Cell::new(false),
            busy: Cell::new(false),
            turning: Cell::new(false),
            card: Cell::new(CGRect::ZERO),
            radius: Cell::new(RADIUS),
            zones: RefCell::new(Vec::new()),
            zone: Cell::new(Zone::Card),
            over: Cell::new((None, false)),
            repeat: Cell::new(None),
            resizing: Cell::new(false),
            locked: Cell::new(false),
            act: Box::new(act),
        }
    }

    /// 계정을 넘긴 뒤 마우스가 그대로면 누른 자리
    fn repeated(&self) -> Option<Zone> {
        let now = NSEvent::mouseLocation();
        self.repeat.get().filter(|(p, _)| (now.x - p.x).abs() <= SLACK && (now.y - p.y).abs() <= SLACK).map(|r| r.1)
    }

    /// 창 안의 점이 크기를 바꾸는 모서리인지
    fn corner_at(&self, at: CGPoint) -> Option<Corner> {
        if self.busy.get() || self.turning.get() || self.repeated().is_some() {
            return None;
        }
        let card = self.card.get();
        Corner::at((at.x - card.origin.x, card.size.height - (at.y - card.origin.y)), (card.size.width, card.size.height), CORNER, self.radius.get())
    }

    /// 창 안의 점이 어느 자리인지
    fn zone_at(&self, at: CGPoint) -> Zone {
        if let Some(zone) = self.repeated() {
            return zone;
        }
        if self.corner_at(at).is_some() {
            return Zone::Card;
        }
        let (x, y) = (at.x - self.card.get().origin.x, at.y - self.card.get().origin.y);
        let inside = |v: f64, from: f64, len: f64| (from..from + len).contains(&v);
        self.zones.borrow().iter().find(|(r, _)| inside(x, r.origin.x, r.size.width) && inside(y, r.origin.y, r.size.height)).map_or(Zone::Card, |z| z.1)
    }

    /// 마우스가 움직인 자리 (창 안 좌표), 카드를 벗어났으면 None
    fn hover(&self, at: Option<CGPoint>) {
        if self.drag.get().is_some() || self.locked.get() {
            return;
        }
        // 창이 카드보다 클 때 카드 밖은 벗어난 것
        let card = self.card.get();
        let on_card = |at: &CGPoint| (0.0..card.size.width).contains(&(at.x - card.origin.x)) && (0.0..card.size.height).contains(&(at.y - card.origin.y));
        let at = at.filter(|at| on_card(at) || self.repeated().is_some());
        let dropped = (at.is_none() || self.repeated().is_none()) && self.repeat.take().is_some();
        let cursor = at.and_then(|at| self.corner_at(at)).and_then(resize_cursor);
        // 다른 앱이 정한 모양을 덮지 않게, 바꿨던 것만 되돌림
        if self.resizing.replace(cursor.is_some()) && cursor.is_none() {
            NSCursor::arrowCursor().set();
        }
        if let Some(cursor) = cursor {
            cursor.set();
        }
        let logo = match at.map(|at| self.zone_at(at)) {
            Some(Zone::Logo(i)) => Some(i),
            _ => None,
        };
        let over = (logo, at.is_some());
        if self.over.replace(over) != over || dropped {
            (self.act)(Action::Hover(over.0, over.1));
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

        // 설정 창 뒤에 있는 카드를 눌러도 앞으로 나오지 않게 (mouseDown에서 막음)
        #[unsafe(method(shouldDelayWindowOrderingForEvent:))]
        fn should_delay_window_ordering(&self, _event: &NSEvent) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            unsafe {
                let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
                let _: () = msg_send![&app, preventWindowOrdering];
            }
            if self.ivars().busy.get() || self.ivars().locked.get() {
                return;
            }
            let zone = self.ivars().zone_at(event.locationInWindow());
            self.ivars().zone.set(zone);
            // 하나씩 볼 때는 이어서 누른 것도 다음 계정
            if event.clickCount() == 2 && zone == Zone::Card && !self.ivars().paged.get() {
                self.ivars().drag.set(None);
                (self.ivars().act)(Action::Settings);
            } else if let Some(window) = self.window() {
                let corner = self.ivars().corner_at(event.locationInWindow());
                self.ivars().drag.set(Some(Drag { mouse: NSEvent::mouseLocation(), origin: window.frame().origin, moved: false, corner }));
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, _event: &NSEvent) {
            let (Some(drag), Some(window)) = (self.ivars().drag.get(), self.window()) else { return };
            let now = NSEvent::mouseLocation();
            let (dx, dy) = (now.x - drag.mouse.x, now.y - drag.mouse.y);
            // 누르다 살짝 흔들린 것은 이동이 아님
            if drag.moved || dx.abs() > SLACK || dy.abs() > SLACK {
                self.ivars().drag.set(Some(Drag { moved: true, ..drag }));
                match drag.corner {
                    Some(_) => (self.ivars().act)(Action::Stretch),
                    None => window.setFrameOrigin(CGPoint::new(drag.origin.x + dx, drag.origin.y + dy)),
                }
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let Some(drag) = self.ivars().drag.take() else { return };
            let zone = self.ivars().zone.get();
            let turns = !drag.moved && self.ivars().paged.get() && !matches!(zone, Zone::Logo(_));
            self.ivars().repeat.set(turns.then(|| (NSEvent::mouseLocation(), zone)));
            (self.ivars().act)(match zone {
                _ if drag.moved && drag.corner.is_some() => Action::Stretched,
                _ if drag.moved => Action::Moved,
                Zone::Card => Action::Click,
                Zone::Logo(_) => Action::Settings,
                Zone::Account(i) => Action::Account(i),
            });
            // 크기를 바꾸다 카드 밖에서 놓았으면 바로 벗어난 것으로
            self.ivars().hover(Some(event.locationInWindow()));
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
            self.ivars().hover(Some(event.locationInWindow()));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hover(None);
        }
    }
);

/// 지금 맥락에 그리는 일 (왼쪽 아래가 원점)
type Draw = Rc<dyn Fn()>;

/// 그린 카드: 바탕까지 그리는 일, 화면 위 자리, 모양
#[derive(Clone)]
struct Card {
    draw: Draw,
    frame: CGRect,
    shape: String,
}

pub struct ScreenWidget {
    panel: Retained<NSPanel>,
    view: Retained<CardView>,
    /// 마우스가 카드 위에 있는지 알려 주는 영역 (잠그면 뗌)
    area: Retained<NSTrackingArea>,
    /// 그려 둔 내용 (같으면 다시 그리지 않음)
    drawn: String,
    /// 그린 크기 (%)와, 모서리를 끄는 중이면 잡았을 때의 크기와 자리
    percent: f64,
    pull: Option<Pull>,
    /// 하나씩 볼 때 카드 왼쪽 끝에서 아이콘 줄 가운데까지와, 가장 좁은 계정의 카드 너비
    middle: f64,
    narrow: Option<f64>,
    /// 아이콘 줄의 자리를 정해 둘 놓인 자리 (앱이 가져가 저장)
    pin: Option<Spot>,
    paper: Paper,
    opacity: f64,
    /// 투명한 바탕에 마우스를 올리면 나타나는 테두리
    edge: Fade,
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
    under_since: Instant,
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
        let view = CardView::alloc(mtm).set_ivars(Ivars::new(act));
        let view: Retained<CardView> = unsafe { msg_send![super(view), initWithFrame: frame] };
        // 다른 앱이 앞에 있어도 마우스가 로고 위에 있는지 앎
        let options = NSTrackingAreaOptions::MouseMoved | NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe { NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), frame, options, Some(&view), None) };
        view.addTrackingArea(&area);
        panel.setContentView(Some(&view));
        allow_cursor_in_background();
        Some(Self { panel, view, area, drawn: String::new(), percent: 100.0, pull: None, middle: 0.0, narrow: None, pin: None, paper: Paper::plain(false), opacity: 1.0, edge: Fade::default(), account: None, turn: None, gear: Gear::default(), now: None, morph: None, fade: Fade::default(), under: None, under_since: Instant::now() })
    }

    /// 내용·설정·모니터 구성에 맞춰 그리고 놓음. 끄는 동안에는 건드리지 않음 (놓을 때 다시 불림)
    pub fn update(&mut self, content: &Content, state: &State, paper: Paper) {
        self.lock(screen_widget::locked(state));
        if self.view.ivars().drag.get().is_some() || self.pull.is_some() {
            return;
        }
        self.view.ivars().paged.set(content.pages.is_some());
        if content.parts.is_empty() {
            self.panel.orderOut(None);
            self.drawn.clear();
            (self.now, self.morph, self.fade, self.edge) = (None, None, Fade::default(), Fade::default());
            self.view.ivars().repeat.set(None);
            return;
        }
        self.gear.tick();
        self.fade.set(true);
        self.fade.tick();
        self.edge.tick();
        let repeat = self.view.ivars().repeat.get();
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
        self.view.ivars().turning.set(self.turn.is_some());
        let zoom = screen_widget::zoom(state);
        self.opacity = screen_widget::opacity(state) / 100.0;
        let mut mix = self.morph.as_ref().and_then(|m| motion::turn(m.1)).map(|s| s.into.1);
        if mix.is_none() {
            self.morph = None;
        }
        let (screens, top) = screens(self.panel.mtm());
        let place = |size: CGSize, narrow| screen_widget::place(state, &screens, |_| CardSize { w: size.width, h: size.height, narrow });
        // 카드를 놓을 모니터의 크기
        let room = place(CGSize::new(1.0, 1.0), None).map(|p| (screens[p.screen].full.w, screens[p.screen].full.h));
        let drawn = format!("{}{zoom}{paper:?}{}{step:?}{:?}{mix:?}{:?}{repeat:?}{room:?}{}", content.sig(), usagi_core::i18n::lang().code(), self.gear.shown(), self.edge.level(), self.opacity);
        // 카드의 왼쪽 아래와, 거기서 아이콘 줄 가운데까지의 거리
        let origin = |size: CGSize, narrow| place(size, narrow).map(|Place { card: r, middle, .. }| (CGPoint::new(r.x, top - r.y - r.h), middle));
        if drawn != self.drawn {
            let solid = paper.color.is_some();
            let mut reshaped = std::mem::replace(&mut self.paper, paper).color.is_some() != solid;
            self.panel.setHasShadow(solid);
            // 모니터보다 큰 카드는 모니터에 맞춤
            let (face, zoom) = screen_widget::fitted(zoom, room.unwrap_or((f64::MAX, f64::MAX)), |zoom| {
                let face = Face::new(content, zoom, paper.light, "", current, self.gear.shown());
                let size = (face.size.width, face.size.height);
                (face, size)
            });
            let face = Rc::new(face);
            let narrow = face.narrow;
            let middle = |size: CGSize| origin(size, narrow).map_or(size.width / 2.0, |o| o.1);
            let (marks, size) = match step {
                // 누른 아이콘 쪽에서 밀려 들어옴
                Some((from, step)) => {
                    let old = Rc::new(Face::new(content, zoom, paper.light, "", Some(from), self.gear.shown()));
                    turning(&old, &face, step, if current > Some(from) { 1.0 } else { -1.0 } * motion::SLIDE as f64 * zoom, middle)
                }
                None => (face.clone().whole(middle(face.size)), face.size),
            };
            (self.middle, self.narrow) = (middle(size), narrow);
            self.pin = narrow.and_then(|narrow| Spot::pinned(state, narrow));
            let shape = content.shape();
            if let Some(old) = self.now.take().filter(|old| old.shape != shape && self.panel.isVisible()) {
                self.morph = Some((old, Instant::now()));
                mix = Some(0.0);
            }
            let frame = CGRect::new(origin(size, narrow).map_or(self.card_frame().origin, |o| o.0), size);
            let skin = Skin { paper, edge: self.edge.level(), opacity: self.opacity };
            let card = Card { draw: skin.on(size, zoom, marks), frame, shape };
            self.now = Some(card.clone());
            // 이어서 누를 자리가 카드 밖으로 나갔으면 그 둘레까지
            let spot = repeat.map(|(p, _)| CGRect::new(CGPoint::new(p.x - SLACK, p.y - SLACK), CGSize::new(2.0 * SLACK, 2.0 * SLACK))).filter(|spot| union(frame, *spot) != frame);
            let mut scene: Vec<(Card, f32)> = match self.morph.as_ref().zip(mix) {
                Some(((old, _), mix)) => vec![(old.clone(), 1.0 - mix), (card, mix)],
                None => vec![(card, 1.0)],
            };
            scene.extend(spot.map(|frame| (Card { draw: Rc::new(move || skin.faint(&NSBezierPath::bezierPathWithRect(CGRect::new(CGPoint::new(0.0, 0.0), frame.size)))), frame, shape: String::new() }, 1.0)));
            self.percent = zoom * 100.0;
            reshaped |= self.view.ivars().busy.replace(self.morph.is_some());
            self.present(&face, frame, scene, reshaped);
            self.drawn = drawn;
        }
        self.show_alpha(state);
        if let Some(at) = self.now.as_ref().filter(|_| self.morph.is_none()).and_then(|now| origin(now.frame.size, self.narrow)).map(|o| o.0) {
            if at != self.card_frame().origin {
                let inset = self.view.ivars().card.get().origin;
                self.panel.setFrameOrigin(CGPoint::new(at.x - inset.x, at.y - inset.y));
            }
            if let Some(now) = &mut self.now {
                now.frame.origin = at;
            }
        }
        if !self.panel.isVisible() {
            self.stack();
        }
    }

    /// 창에 `scene`(그릴 카드와 진하기)을 올림. `frame`은 화면 위 카드의 자리
    fn present(&self, face: &Face, frame: CGRect, scene: Vec<(Card, f32)>, reshaped: bool) {
        let window = scene.iter().fold(frame, |all, (card, _)| union(all, card.frame));
        let from = move |at: CGPoint| CGPoint::new(at.x - window.origin.x, at.y - window.origin.y);
        let ivars = self.view.ivars();
        ivars.card.set(CGRect::new(from(frame.origin), frame.size));
        ivars.radius.set(RADIUS * self.percent / 100.0);
        ivars.zones.replace(face.zones_at(self.middle));
        let draw = RcBlock::new(move |_: CGRect| {
            match &scene[..] {
                [(card, _)] => (card.draw)(),
                cards => {
                    for (card, alpha) in cards {
                        let draw = card.draw.clone();
                        faded_at(from(card.frame.origin), card.frame.size, *alpha, NSCompositingOperation::PlusLighter, move || draw());
                    }
                }
            }
            Bool::YES
        });
        self.view.setImage(Some(&NSImage::imageWithSize_flipped_drawingHandler(window.size, false, &draw)));
        if reshaped || self.panel.frame().size != window.size || self.pull.is_some() {
            self.panel.setFrame_display(window, true);
            self.panel.invalidateShadow();
        } else if self.panel.frame().origin != window.origin {
            self.panel.setFrameOrigin(window.origin);
        }
    }

    /// 화면 위 카드의 자리
    fn card_frame(&self) -> CGRect {
        let (window, card) = (self.panel.frame().origin, self.view.ivars().card.get());
        CGRect::new(CGPoint::new(window.x + card.origin.x, window.y + card.origin.y), card.size)
    }

    /// 모서리를 끄는 동안: 내용을 새 크기로 다시 그림. 맞은편 모서리는 제자리
    pub fn stretch(&mut self, content: &Content) {
        let Some((drag, corner)) = self.view.ivars().drag.get().and_then(|drag| Some((drag, drag.corner?))) else { return };
        let (screens, top) = screens(self.panel.mtm());
        let card = flipped(self.card_frame(), top);
        let Some(screen) = nearest(&screens, card) else { return };
        let pull = *self.pull.get_or_insert(Pull { percent: self.percent, card, middle: self.middle, screen: screen.full });
        let mouse = NSEvent::mouseLocation();
        let percent = corner.pulled(pull.percent, pull.card, (mouse.x - drag.mouse.x, drag.mouse.y - mouse.y), pull.screen);
        if percent == self.percent || content.parts.is_empty() {
            return;
        }
        self.percent = percent;
        self.edge.tick();
        let zoom = percent / 100.0;
        let face = Rc::new(Face::new(content, zoom, self.paper.light, "", content.pages.as_ref().map(|p| p.current), None));
        (self.middle, self.narrow) = ((pull.middle / pull.card.w * face.size.width).round(), face.narrow);
        let r = corner.resized(pull.card, (face.size.width, face.size.height));
        let frame = CGRect::new(CGPoint::new(r.x, top - r.y - r.h), face.size);
        let skin = Skin { paper: self.paper, edge: self.edge.level(), opacity: self.opacity };
        let card = Card { draw: skin.on(face.size, zoom, face.clone().whole(self.middle)), frame, shape: content.shape() };
        self.now = Some(card.clone());
        self.present(&face, frame, vec![(card, 1.0)], false);
    }

    /// 다 끌고 놓음: 저장할 자리와 크기(%)
    pub fn stretched(&mut self) -> Option<(Spot, f64)> {
        self.pull.take()?;
        self.drawn.clear();
        Some((self.spot()?, self.percent))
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
        self.view.ivars().drag.get().is_none() && (self.turn.is_some() || self.gear.moving() || self.morph.is_some() || self.fade.moving() || self.edge.moving())
    }

    /// 마우스를 올린 로고와, 마우스가 카드 위에 있는지
    pub fn hover(&mut self, logo: Option<usize>, over: bool) {
        self.gear.hover(logo);
        self.edge.set(over && self.paper.color.is_none());
    }

    /// 설정 창(`settings`: 프로세스 번호)을 쓰는 동안에는 그 창을 가리지 않게 바로 뒤로. 다른 앱이 앞이면 다시 항상 위. 반환: 바뀌었는지
    pub fn set_under(&mut self, settings: Option<u32>) -> bool {
        let under = settings.and_then(front_window);
        let changed = under != self.under;
        if changed {
            (self.under, self.under_since) = (under, Instant::now());
            if self.panel.isVisible() {
                self.stack();
            }
        }
        changed
    }

    /// 설정 창 바로 뒤가 아니게 됐으면 다시 맞춤
    pub fn settle(&self) {
        if self.under.is_some() && self.panel.isVisible() {
            self.stack();
        }
    }

    fn stack(&self) {
        let Some(window) = self.under else {
            self.panel.setLevel(LEVEL);
            self.panel.orderFrontRegardless();
            return;
        };
        let windows: Vec<isize> = normal_windows().into_iter().map(|w| w.1).collect();
        match screen_widget::stack(&windows, self.panel.windowNumber(), window, self.under_since.elapsed() > screen_widget::SETTLE) {
            Some(Stack::Behind) => {
                self.panel.setLevel(0);
                self.panel.orderWindow_relativeTo(NSWindowOrderingMode::Below, window);
            }
            Some(Stack::Front) => {
                self.panel.setLevel(0);
                self.panel.orderFrontRegardless();
            }
            None => {}
        }
    }

    /// 지금 놓인 자리 (카드 가운데가 있는 모니터 기준)
    pub fn spot(&self) -> Option<Spot> {
        let (screens, top) = screens(self.panel.mtm());
        let card = flipped(self.card_frame(), top);
        nearest(&screens, card).map(|s| match self.narrow {
            Some(narrow) => Spot::paged(card, self.middle, narrow, s),
            None => Spot::of(card, s),
        })
    }

    /// 저장할 자리 (하나씩 보기로 바꾼 뒤 한 번)
    pub fn take_pin(&mut self) -> Option<Spot> {
        self.pin.take()
    }

    /// 잠그면 마우스가 카드를 지나 뒤에 있는 창으로 감. 잡고 있던 것과 마우스를 올린 모양도 되돌림
    fn lock(&mut self, on: bool) {
        let ivars = self.view.ivars();
        if ivars.locked.replace(on) == on {
            return;
        }
        self.panel.setIgnoresMouseEvents(on);
        // 마우스를 지나 보내는 창에도 올린 것은 계속 알려 줌
        if on {
            self.view.removeTrackingArea(&self.area);
        } else {
            self.view.addTrackingArea(&self.area);
        }
        ivars.drag.set(None);
        ivars.repeat.set(None);
        ivars.over.set((None, false));
        if ivars.resizing.replace(false) {
            NSCursor::arrowCursor().set();
        }
        self.pull = None;
        self.hover(None, false);
    }
}

/// y가 아래로 늘어나는 좌표로
fn flipped(r: CGRect, top: f64) -> Rect {
    Rect { x: r.origin.x, y: top - r.origin.y - r.size.height, w: r.size.width, h: r.size.height }
}

/// 카드 가운데가 있는 모니터. 어느 모니터에도 없으면 가장 가까운 모니터
fn nearest(screens: &[Screen], card: Rect) -> Option<&Screen> {
    let (cx, cy) = (card.x + card.w / 2.0, card.y + card.h / 2.0);
    let distance = |s: &Screen| {
        let outside = |v: f64, from: f64, len: f64| (from - v).max(v - from - len).max(0.0);
        outside(cx, s.full.x, s.full.w).hypot(outside(cy, s.full.y, s.full.h))
    };
    screens.iter().min_by(|a, b| distance(a).total_cmp(&distance(b)))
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
    let list = all
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let number = s.deviceDescription().objectForKey(&NSString::from_str("NSScreenNumber")).and_then(|n| n.downcast::<NSNumber>().ok());
            Screen { id: number.map_or_else(String::new, |n| n.unsignedIntValue().to_string()), full: flipped(s.frame(), top), work: flipped(s.visibleFrame(), top), primary: i == 0 }
        })
        .collect();
    (list, top)
}

/// 카드 내용: 배치와 크기, 누를 수 있는 자리. 배치의 앞에서부터 `icons`까지는 구분선과 로고, `layout.fixed`까지는 아래 아이콘 줄, 나머지는 그래프
struct Face {
    layout: Layout,
    icons: usize,
    size: CGSize,
    /// 하나씩 볼 때 가장 좁은 계정의 카드 너비
    narrow: Option<f64>,
    zones: Vec<(CGRect, Zone)>,
}

impl Face {
    /// 아이콘 줄의 가운데를 카드 왼쪽 끝에서 `middle`만큼으로 옮기는 거리
    fn shift(&self, middle: f64) -> f64 {
        (middle - self.size.width / 2.0).round()
    }

    /// 내용 전체를 그리는 일
    fn whole(self: Rc<Self>, middle: f64) -> Draw {
        Rc::new(move || {
            self.layout.draw_part(0..self.icons, 0.0, 0.0);
            self.layout.draw_part(self.icons..self.layout.fixed, self.shift(middle), 0.0);
            self.layout.draw_part(self.layout.fixed..self.layout.marks.len(), 0.0, 0.0);
        })
    }

    /// 누를 수 있는 자리
    fn zones_at(&self, middle: f64) -> Vec<(CGRect, Zone)> {
        let moved = |(r, zone): &(CGRect, Zone)| match zone {
            Zone::Account(_) => (CGRect::new(CGPoint::new(r.origin.x + self.shift(middle), r.origin.y), r.size), *zone),
            _ => (*r, *zone),
        };
        self.zones.iter().map(moved).collect()
    }

    /// 계정마다 로고와 그래프들. 값 칸은 가장 긴 글자 기준이라 값이 바뀌어도 카드 너비가 그대로.
    /// `light`는 밝은 바탕에 맞춘 글자, `current`는 하나씩 볼 때 보이는 계정, `gear`는 톱니바퀴로 바뀌는 로고 (몇 번째로 보이는지, 바뀐 정도)
    fn new(Content { parts, pages, across }: &Content, zoom: f64, light: bool, focus: &str, current: Option<usize>, gear: Option<(usize, f32)>) -> Face {
        let dark = !light;
        let z = |v: f64| v * zoom;
        let size = Size { label: z(12.0), value: z(13.0), second: z(11.0), note: z(12.0), bar_w: 0.0, bar_h: z(5.0).round() };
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
            graphs: p.items.iter().map(|i| (i, values(i))).map(|(i, v)| Graph { label: width(&i.label, &label_font).ceil(), values: z(LABEL_GAP) + v.0 + v.1, bar: i.bar.map_or(0.0, |b| z(screen_widget::bar_length(b.len)).round()) }).collect(),
            lines: p.lines,
            note: p.note.as_deref().map_or(0.0, |n| width(n, &note_font).ceil()),
        }).collect();
        let view = match current {
            Some(current) => View::One(current),
            None if *across => View::Across,
            None => View::Down,
        };
        // 하나씩 볼 때 아래 아이콘 줄이 들어갈 너비 (이름이 길면 줄여서)
        let name_font = NSFont::systemFontOfSize_weight(z(11.0), unsafe { NSFontWeightMedium });
        let named = pages.as_ref().filter(|p| !p.name.is_empty()).map_or(0.0, |p| width(&p.name, &name_font).ceil());
        let icons_w = z(parts.len() as f64 * (ICON + ICON_GAP) - ICON_GAP) + if named > 0.0 { z(NAME_GAP) + named.clamp(z(2.0 * ICON), z(NAME_ROOM)) } else { 0.0 };
        let m = Metrics { pad: (z(PAD_X), z(PAD_Y)), row: z(ROW_H), logo: z(LOGO), logo_gap: z(LOGO_GAP), section_gap: (z(ACROSS_GAP), z(SECTION_GAP)), column_gap: z(COLUMN_GAP), bar_gap: z(VALUE_GAP), icons: (icons_w, z(ICONS_H)) };
        let (w, h, slots) = screen_widget::arrange(&blocks, view, &m);
        let (card, narrow) = (CGSize::new(w.ceil(), h.ceil()), screen_widget::narrowest(&slots, view, &m).map(f64::ceil));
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
        let icons = marks.len();
        if let (Some(pages), Some(now)) = (pages, current) {
            // 계정 아이콘 줄: 지금 계정은 옅은 바탕 위에 진하게. 다른 계정은 옅게, 50% 이상 썼으면 막대 색 점
            let font = name_font;
            let room = right - z(PAD_X);
            let (at, name, total) = pages.icons(z(ICON), z(ICON_GAP), z(NAME_GAP), named, room);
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
        Face { layout: Layout { marks, width: card.width, fixed, logos: Vec::new() }, icons, size: card, narrow, zones }
    }
}

/// 계정을 넘기는 한 장면과 그때의 카드 크기: 로고는 카드 왼쪽에서, 아이콘 줄은 제자리(`middle`: 카드 크기마다 왼쪽 끝에서의 거리)에서 섞이고, 그래프는 `slide`만큼 옆으로 밀리며 바뀜
fn turning(old: &Rc<Face>, new: &Rc<Face>, step: Step, slide: f64, middle: impl Fn(CGSize) -> f64) -> (Draw, CGSize) {
    let t = step.into.1 as f64;
    let size = CGSize::new((old.size.width * (1.0 - t) + new.size.width * t).round(), new.size.height);
    let (old, new, middle) = (old.clone(), new.clone(), middle(size));
    let draw = move || {
        // 바탕 위에 더하지 않게 한 장에 섞은 뒤 얹음
        let mixed = [(old.clone(), 1.0 - step.into.1), (new.clone(), step.into.1)];
        faded(size, 1.0, NSCompositingOperation::SourceOver, move || {
            for (face, alpha) in &mixed {
                let (face, alpha) = (face.clone(), *alpha);
                faded(size, alpha, NSCompositingOperation::PlusLighter, move || {
                    face.layout.draw_part(0..face.icons, 0.0, 0.0);
                    face.layout.draw_part(face.icons..face.layout.fixed, face.shift(middle), 0.0);
                });
            }
        });
        for (face, (at, alpha)) in [(&old, step.out), (&new, step.into)] {
            let (face, dx) = (face.clone(), at as f64 * slide);
            faded(size, alpha, NSCompositingOperation::SourceOver, move || face.layout.draw_part(face.layout.fixed..face.layout.marks.len(), dx, 0.0));
        }
    };
    (Rc::new(draw), size)
}

/// 카드 바탕: 색과, 투명할 때 테두리의 진하기 (0..1), 카드의 불투명도 (0..1)
#[derive(Clone, Copy)]
struct Skin {
    paper: Paper,
    edge: f32,
    opacity: f64,
}

impl Skin {
    /// 보이지 않지만 마우스는 잡히게 채움 (카드의 불투명도를 곱해도 사라지지 않게)
    fn faint(&self, path: &NSBezierPath) {
        NSColor::colorWithWhite_alpha(if self.paper.light { 1.0 } else { 0.0 }, (0.005 / self.opacity.max(0.01)).min(1.0)).setFill();
        path.fill();
    }

    /// 내용(`marks`)을 둥근 바탕 위에 얹어 그리는 일
    fn on(self, size: CGSize, zoom: f64, marks: Draw) -> Draw {
        let path = move || {
            let rect = CGRect::new(CGPoint::new(0.5, 0.5), CGSize::new(size.width - 1.0, size.height - 1.0));
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, RADIUS * zoom, RADIUS * zoom)
        };
        let ink = move |alpha: f32| NSColor::colorWithWhite_alpha(if self.paper.light { 0.0 } else { 1.0 }, alpha as f64);
        if let Some((r, g, b)) = self.paper.color {
            return Rc::new(move || {
                let path = path();
                NSColor::colorWithSRGBRed_green_blue_alpha(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0, 1.0).setFill();
                path.fill();
                ink(0.2).setStroke();
                path.stroke();
                marks();
            });
        }
        Rc::new(move || {
            let path = path();
            self.faint(&path);
            if self.edge > 0.0 {
                ink(0.6 * self.edge).setStroke();
                path.stroke();
            }
            marks();
        })
    }
}

/// 창 없이 카드 그림 (설정 창 미리 보기). `focus`는 테두리로 표시할 계정("계정")이나 그래프("계정:라벨")
pub fn preview(content: &Content, zoom: f64, paper: Paper, focus: &str) -> Option<crate::title::Preview> {
    let face = Rc::new(Face::new(content, zoom, paper.light, focus, content.pages.as_ref().map(|p| p.current), None));
    let size = face.size;
    let card = Skin { paper, edge: 0.0, opacity: 1.0 }.on(size, zoom, face.whole(size.width / 2.0));
    crate::title::rasterize(size, None, || card())
}

/// 디자인 확인용: `from`번째 계정에서 넘어오는 한 장면, 톱니바퀴로 바뀌는 로고, 마우스를 올린 테두리
#[cfg(debug_assertions)]
pub fn preview_turn(content: &Content, from: usize, paper: Paper, step: Step, gear: f32, edge: f32) -> Option<crate::title::Preview> {
    let face = |current| Rc::new(Face::new(content, 1.0, paper.light, "-", current, Some((0, gear))));
    let (marks, size) = turning(&face(content.pages.as_ref().map(|_| from)), &face(content.pages.as_ref().map(|p| p.current)), step, motion::SLIDE as f64, |size| size.width / 2.0);
    let card = Skin { paper, edge, opacity: 1.0 }.on(size, 1.0, marks);
    crate::title::rasterize(size, None, || card())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::title::{Bar, Part};
    use usagi_core::engine::ProviderId;
    use usagi_core::widget_graphs::Pages;

    /// 그래프 `bars`개(막대 길이)를 보이는 계정과 로그인이 필요한 계정
    fn content(bars: &[Option<f64>], current: Option<usize>, name: &str) -> Content {
        let item = |len: &Option<f64>| Item { key: "5시간".into(), show: Show::Percent, ink: None, label: "5시간".into(), bar: Some(Bar { fill: 0.4, level: 0, len: *len }), value: "40%".into(), second: None };
        let part = |id: &str, items: Vec<Item>, note: Option<&str>| Part { provider: ProviderId::Claude, items, note: note.map(Into::into), id: id.into(), level: Some(0), lines: 6 };
        Content {
            parts: vec![part("a", bars.iter().map(item).collect(), None), part("b", Vec::new(), Some("로그인 필요"))],
            pages: current.map(|current| Pages { current, name: name.into(), levels: vec![Some(0), Some(2)] }),
            across: false,
        }
    }

    fn face(c: &Content) -> Face {
        Face::new(c, 1.0, false, "", c.pages.as_ref().map(|p| p.current), None)
    }

    #[test]
    fn a_locked_card_ignores_the_mouse_over_it() {
        let hovers = Rc::new(Cell::new(0));
        let count = hovers.clone();
        let card = Ivars::new(move |_| count.set(count.get() + 1));
        card.card.set(CGRect::new(CGPoint::ZERO, CGSize::new(200.0, 100.0)));
        let middle = Some(CGPoint::new(100.0, 50.0));
        card.locked.set(true);
        card.hover(middle);
        assert_eq!((hovers.get(), card.over.get()), (0, (None, false)));
        card.locked.set(false);
        card.hover(middle);
        assert_eq!((hovers.get(), card.over.get()), (1, (None, true)));
    }

    #[test]
    fn the_card_fits_the_account_it_shows() {
        let size = |current, name| face(&content(&[None; 3], Some(current), name)).size;
        let (graphs, note) = (size(0, ""), size(1, ""));
        assert!(note.width < graphs.width && note.height == graphs.height, "너비는 지금 계정에 맞추고 높이는 그대로");
        assert!(size(1, "아주 긴 계정 이름도 카드를 끝없이 늘리지 않음").width <= 2.0 * PAD_X + 2.0 * ICON + ICON_GAP + NAME_GAP + NAME_ROOM + 1.0);
        // 넘기는 중에는 이전 너비에서 새 너비로
        let (old, new) = (Rc::new(face(&content(&[None; 3], Some(0), ""))), Rc::new(face(&content(&[None; 3], Some(1), ""))));
        let width = |t| turning(&old, &new, motion::step(t), 0.0, |size| size.width / 2.0).1.width;
        assert_eq!((width(0.0), width(1.0)), (graphs.width, note.width));
        assert!(width(0.3) > note.width && width(0.3) < graphs.width);
    }

    #[test]
    fn icons_can_sit_off_the_middle_of_a_wide_card() {
        let f = face(&content(&[None; 3], Some(0), ""));
        let icons = |middle| f.zones_at(middle).iter().map(|z| z.0.origin.x).collect::<Vec<_>>();
        let (middle, moved) = (icons(f.size.width / 2.0), icons(f.size.width / 2.0 + 30.0));
        assert_eq!(moved.iter().zip(&middle).map(|(a, b)| a - b).collect::<Vec<_>>(), [0.0, 30.0, 30.0], "로고는 그대로");
        assert!(f.narrow.unwrap() < f.size.width && face(&content(&[None; 3], Some(1), "")).size.width == f.narrow.unwrap());
        assert_eq!(face(&content(&[None; 3], None, "")).narrow, None);
    }

    #[test]
    fn bars_keep_the_length_set_for_them() {
        let width = |len| face(&content(&[len], None, "")).size.width;
        assert_eq!((width(Some(60.0)), width(Some(140.0))), (width(None), width(None) + 80.0));
    }

    #[test]
    fn a_clear_card_hides_its_edge_but_can_still_be_grabbed() {
        let c = content(&[None], None, "");
        let clear = Paper { light: false, color: None };
        // 가운데 세로줄의 `y`번째 점과 왼쪽 위 모서리의 알파 (두 배로 그린 그림)
        let alpha = |paper, edge, opacity: f64, y: usize| {
            let face = Rc::new(face(&c));
            let size = face.size;
            let card = Skin { paper, edge, opacity }.on(size, 1.0, face.whole(size.width / 2.0));
            let shot = crate::title::rasterize(size, None, || card()).unwrap();
            let w = shot.w as usize;
            (shot.rgba[(y * w + w / 2) * 4 + 3] as f64 * opacity, shot.rgba[3])
        };
        for opacity in [1.0, 0.5, 0.1] {
            let (still, corner) = alpha(clear, 0.0, opacity, 8);
            assert!((0.9..2.0).contains(&still) && corner == 0, "보이지 않을 만큼만 채움: {still}");
            assert!(alpha(clear, 0.0, opacity, 1).0 < 2.0 && alpha(clear, 1.0, opacity, 1).0 > 60.0 * opacity, "테두리는 마우스를 올릴 때만");
        }
        assert_eq!(alpha(Paper::plain(false), 0.0, 1.0, 8), (255.0, 0));
    }

    #[test]
    fn corners_have_a_diagonal_cursor() {
        allow_cursor_in_background();
        for (right, bottom) in [(false, false), (false, true), (true, false), (true, true)] {
            assert!(resize_cursor(Corner { right, bottom }).is_some());
        }
    }
}
