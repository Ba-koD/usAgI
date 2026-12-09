//! 메뉴 막대 그림: 계정마다 로고 옆에 그래프. 줄 수는 설정 → 위젯 → 메뉴 막대에서 고름
//!
//! ```text
//! 2줄: [로고] 5h ▬▬ 53%  │  [로고] 5h ▬▬ 47%
//!             7d ▬▬ 64%  │         7d ▬▬ 12%
//! 1줄: [로고] 5h ▬▬ 53%  7d ▬▬ 64%  │  [로고] 5h ▬▬ 47%  7d ▬▬ 12%
//! 둘 다 보기: [로고] 5h ▬▬ 53% 2h14m (뒤의 값은 작고 옅게)
//! ```
//!
//! 메뉴 막대 버튼에는 그리는 함수를 단 이미지를 넣음: AppKit이 그릴 때마다 불러서
//! 글자가 시스템 색(메뉴 막대 밝기에 맞춤)으로, 화면 배율에 맞게 또렷이 그려짐.
//! 설정 창 미리 보기는 같은 배치를 정해진 색으로 비트맵에 그림.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{AllocAnyThread, MainThreadMarker, Message};
use objc2_app_kit::{
    NSAppearanceCustomization, NSAttributedStringNSExtendedStringDrawing, NSAttributedStringNSStringDrawing, NSBezierPath,
    NSBitmapImageRep, NSCellImagePosition, NSColor, NSDeviceRGBColorSpace, NSFont, NSFontAttributeName, NSFontWeightMedium,
    NSFontWeightSemibold, NSForegroundColorAttributeName, NSGraphicsContext, NSImage, NSStringDrawingOptions,
    NSCompositingOperation,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSAttributedString, NSDictionary, NSObjectProtocol, NSString, NSUserDefaults};
use tiny_skia::{Color, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};
use tray_icon::TrayIcon;
use usagi_core::engine::ProviderId;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use usagi_core::logos;
use usagi_core::motion::Step;
use usagi_core::widget_graphs::{per_column, Pages};
use usagi_core::widget_look::Show;

/// 메뉴 막대나 화면 위젯에 보일 내용
pub struct Content {
    /// 메뉴 막대는 하나씩 볼 때 지금 계정만, 화면 위젯은 (카드 높이를 고정하려고) 모든 계정
    pub parts: Vec<Part>,
    /// 하나씩 볼 때의 계정 점
    pub pages: Option<Pages>,
    /// 화면 위젯에서 계정을 옆으로 놓음
    pub across: bool,
}

impl Content {
    /// 보이는 내용이 바뀌었는지 비교할 글자
    pub fn sig(&self) -> String {
        self.parts.iter().map(Part::sig).collect::<Vec<_>>().join("|") + &format!("{:?}{}", self.pages, self.across)
    }

    /// 모양을 비교할 글자: 계정과 그래프, 줄 수, 막대, 글자 색, 표시 값. 사용량 숫자와 막대 길이는 뺌
    pub fn shape(&self) -> String {
        let item = |i: &Item| (i.key.clone(), i.show, i.ink, i.bar.is_some());
        let part = |p: &Part| format!("{:?}", (&p.id, &p.note, p.lines, p.items.iter().map(item).collect::<Vec<_>>()));
        format!("{}{}{}", self.across, self.pages.is_some(), self.parts.iter().map(part).collect::<String>())
    }
}

/// 계정 하나의 칸
pub struct Part {
    pub provider: ProviderId,
    pub items: Vec<Item>,
    /// 그래프 대신 보일 글자 (로그아웃된 계정: "로그인 필요")
    pub note: Option<String>,
    /// 계정 id와, 가장 많이 쓴 그래프의 색 단계 (로그인 필요·연결 오류는 위험, 사용량을 모르면 None). 하나씩 볼 때 씀
    pub id: String,
    pub level: Option<u8>,
    /// 줄 수. 계정마다 다를 수 있음
    pub lines: usize,
}

impl Part {
    /// `focus`("계정:라벨")가 이 그래프인지
    pub fn holds(&self, item: &Item, focus: &str) -> bool {
        focus.strip_prefix(&self.id).and_then(|k| k.strip_prefix(':')) == Some(&item.key)
    }

    fn sig(&self) -> String {
        format!("{:?}{:?}{:?}{}", self.provider, self.items, self.note, self.lines)
    }
}

/// 그래프 하나: 라벨, 막대 (막대 표시를 끄면 없음), 값, 둘 다 볼 때 뒤에 붙는 값
#[derive(Debug)]
pub struct Item {
    /// 저장된 그래프 이름 (설정 창 미리 보기에서 고른 그래프를 찾을 때)
    pub key: String,
    pub show: Show,
    /// 글자 색 (없으면 메뉴 막대 밝기에 맞춤). 막대·로고·알림 글자에는 쓰지 않음
    pub ink: Option<(u8, u8, u8)>,
    pub label: String,
    pub bar: Option<Bar>,
    pub value: String,
    pub second: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    /// 채운 비율 0..1 (남은 양 기준이면 남은 비율)
    pub fill: f64,
    /// 색 단계 (texts::level): 0 여유, 1 주의, 2 위험
    pub level: u8,
    /// 정한 막대 길이 (pt, 없으면 메뉴 막대는 줄 수에 맞는 길이, 화면 위젯은 screen_widget::BAR의 기본 길이)
    pub len: Option<f64>,
}

impl Bar {
    fn width(&self, size: &Size) -> f64 {
        self.len.map_or(size.bar_w, |px| px.clamp(BAR_MIN, BAR_MAX))
    }
}

/// 설정 창의 강조색
const FOCUS: (u8, u8, u8) = (74, 140, 250);
/// 막대 색: Windows 위젯과 같은 여유/주의/위험
const BAR_COLORS: [(u8, u8, u8); 3] = [(52, 199, 89), (255, 176, 32), (255, 69, 58)];
/// 그림 높이 (pt)
const HEIGHT: f64 = 22.0;
/// 크기 (pt): 로고, 계정 사이 세로선 높이
const LOGO: f64 = 14.0;
const RULE_H: f64 = 16.0;
/// 간격 (pt): 로고 → 라벨, 라벨 → 막대 → 값, 값 → 뒤의 값, 1줄의 그래프 사이, 2줄 묶음 사이 (그래프가 셋 이상), 계정과 세로선 사이
const GAP_LOGO: f64 = 4.0;
const GAP_CELL: f64 = 3.0;
const GAP_SECOND: f64 = 4.0;
const GAP_ITEM: f64 = 6.0;
/// 1줄에서 둘 다 볼 때의 그래프 사이 (뒤의 값이 다음 그래프 라벨과 붙어 보이지 않게)
const GAP_ITEM_BOTH: f64 = 11.0;
const GAP_COLUMN: f64 = 8.0;
const GAP_PART: f64 = 7.0;
/// 하나씩 볼 때 왼쪽 계정 점 칸 (점 너비 3 + 간격)
const PAGES_W: f64 = 8.0;
/// 위젯을 껐을 때의 토끼 아이콘 (pt)
const RABBIT: f64 = 18.0;
/// 계정이 없을 때 보이는 이름 글자 크기 (pt)
const NAME_PT: f64 = 13.0;

/// 설정에서 고를 수 있는 막대 길이 (pt)
const BAR_MIN: f64 = 10.0;
const BAR_MAX: f64 = 120.0;

/// 막대 길이의 최소, 기본, 최대 (pt). 기본은 줄 수에 따라 다름
pub fn bar_range(lines: usize) -> (f64, f64, f64) {
    (BAR_MIN, if lines == 1 { ONE_ROW.bar_w } else { TWO_ROWS.bar_w }, BAR_MAX)
}

/// 줄 수마다 다른 크기 (pt): 라벨·값·뒤의 값·로그인 필요 글자, 막대
pub struct Size {
    pub label: f64,
    pub value: f64,
    pub second: f64,
    pub note: f64,
    pub bar_w: f64,
    pub bar_h: f64,
}

/// 1줄: 메뉴 막대 높이를 한 줄이 다 씀
const ONE_ROW: Size = Size { label: 11.0, value: 13.0, second: 11.0, note: 11.0, bar_w: 24.0, bar_h: 4.0 };
/// 2줄: 두 줄이 붙어 보이지 않게 작게 (줄 사이 약 4pt)
const TWO_ROWS: Size = Size { label: 8.0, value: 9.5, second: 8.5, note: 10.0, bar_w: 20.0, bar_h: 3.0 };

/// 줄 가운데 사이 (pt): 2줄 11, 3줄 7, 4줄 5.5 …
/// 막대(2줄 3pt, 3줄 2pt)의 위아래 끝이 1배율·2배율 모두 픽셀 경계에 놓이는 값 (어긋나면 막대가 위아래로 번짐)
fn row_gap(rows: usize) -> f64 {
    (HEIGHT / rows as f64 * 2.0).floor() / 2.0
}

/// 한 열에 `rows`개를 쌓은 계정의 크기. 3줄부터는 줄 간격에 맞춰 작아지고, 덜 쌓은 계정은 2줄 크기 그대로
fn stacked(rows: usize) -> Size {
    if rows < 3 {
        return TWO_ROWS;
    }
    let k = row_gap(rows) / 7.0;
    Size { label: 6.5 * k, value: 7.5 * k, second: 7.0 * k, note: 10.0, bar_w: 20.0, bar_h: (4.0 * k).round() / 2.0 }
}
/// 미리 보기 그림: 메뉴 막대 높이, 좌우 여백 (pt), 배율
const STRIP_H: f64 = 24.0;
const STRIP_PAD: f64 = 10.0;
const SCALE: f64 = 2.0;

/// 위젯 라벨 → 메뉴 막대용 짧은 라벨 (Windows 위젯의 아주 좁은 모양과 같음)
pub fn short_label(label: &str) -> String {
    usagi_core::texts::short_meter_label(label)
}

/// 글자 색. 메뉴 막대는 시스템 색 (막대 밝기에 맞춰 바뀜), 미리 보기 그림은 정해진 색.
/// 설정에서 계정 글자 색을 골랐으면 라벨·값은 그 색
pub struct Ink {
    pub label: Retained<NSColor>,
    pub value: Retained<NSColor>,
    divider: Retained<NSColor>,
    /// 로그인 필요 (Windows 위젯·설정 창과 같은 빨강)
    pub alert: Retained<NSColor>,
}

impl Ink {
    fn system() -> Self {
        Ink {
            label: NSColor::secondaryLabelColor(),
            value: NSColor::labelColor(),
            divider: NSColor::tertiaryLabelColor(),
            alert: NSColor::systemRedColor(),
        }
    }

    /// 시스템 색과 같은 밝기 (어두우면 흰색, 밝으면 검은색에 투명도)
    pub fn fixed(dark: bool) -> Self {
        let w = if dark { 1.0 } else { 0.0 };
        Ink {
            label: NSColor::colorWithWhite_alpha(w, if dark { 0.55 } else { 0.5 }),
            value: NSColor::colorWithWhite_alpha(w, 0.85),
            divider: NSColor::colorWithWhite_alpha(w, 0.25),
            alert: NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 69.0 / 255.0, 58.0 / 255.0, 1.0),
        }
    }
}

/// 고른 글자 색: 라벨과 뒤의 값은 같은 색을 옅게
const DIM_ALPHA: f64 = 0.8;

pub fn text_colors(item: &Item, ink: &Ink) -> (Retained<NSColor>, Retained<NSColor>) {
    let Some((r, g, b)) = item.ink else { return (ink.label.clone(), ink.value.clone()) };
    let color = |alpha| NSColor::colorWithSRGBRed_green_blue_alpha(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0, alpha);
    (color(DIM_ALPHA), color(1.0))
}

fn styled(text: &str, font: &NSFont, color: &NSColor) -> Retained<NSAttributedString> {
    let keys: [&NSString; 2] = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let vals: [&AnyObject; 2] = [font.as_ref(), color.as_ref()];
    let dict = NSDictionary::from_slices(&keys, &vals);
    unsafe { NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &NSString::from_str(text), Some(&dict)) }
}

/// 그림(미리 곱한 RGBA) → NSImage (크기는 pt)
fn image(pm: &Pixmap, w: f64, h: f64) -> Option<Retained<NSImage>> {
    let pixel_width = pm.width() as isize;
    let rep = rgba_bitmap(pixel_width, pm.height() as isize, pixel_width * 4)?;
    let bitmap = rep.bitmapData();
    if bitmap.is_null() {
        return None;
    }
    // Both the pixmap and this packed AppKit bitmap use premultiplied RGBA.
    let pixels = pm.data();
    unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), bitmap, pixels.len()) };
    let size = CGSize::new(w, h);
    rep.setSize(size);
    let img = NSImage::initWithSize(NSImage::alloc(), size);
    img.addRepresentation(&rep);
    Some(img)
}

thread_local! {
    /// 만든 로고 그림 (위젯을 다시 그릴 때마다 같은 그림을 다시 만들지 않게). 크기를 바꾸는 동안에도 몇 개만 둠
    static LOGOS: RefCell<Vec<(LogoKey, Retained<NSImage>)>> = const { RefCell::new(Vec::new()) };
    /// 잰 글자 크기: 글자와 글꼴(같은 글꼴은 같은 값) → 크기. 한 번 재는 데 0.1 ms쯤 들고 위젯을 그릴 때마다 수십 번 잼
    static SIZES: RefCell<HashMap<(String, usize), CGSize>> = RefCell::new(HashMap::new());
}
/// 공급자, 다크, 크기(pt), 진하기
type LogoKey = (ProviderId, bool, u64, u64);
const LOGOS_MAX: usize = 16;
const SIZES_MAX: usize = 512;

/// 공급자 로고 (Claude는 브랜드 색, OpenAI는 메뉴 막대 글자색). `alpha`는 진한 정도
pub fn logo(provider: ProviderId, dark: bool, pt: f64, alpha: f64) -> Option<Retained<NSImage>> {
    let key = (provider, dark, pt.to_bits(), alpha.to_bits());
    if let Some(img) = LOGOS.with_borrow(|kept| kept.iter().find(|(k, _)| *k == key).map(|(_, img)| img.clone())) {
        return Some(img);
    }
    let img = masked(|px| logos::render(provider, px), logos::brand_color(provider), dark, pt, alpha)?;
    LOGOS.with_borrow_mut(|kept| {
        if kept.len() >= LOGOS_MAX {
            kept.remove(0);
        }
        kept.push((key, img.clone()));
    });
    Some(img)
}

/// 로고가 톱니바퀴로 바뀌는 한 장면 (`t` 0..1): 로고와 톱니바퀴
pub fn gear_turn(provider: ProviderId, dark: bool, pt: f64, t: f32) -> [Option<Retained<NSImage>>; 2] {
    let part = |i: usize, color| masked(|px| logos::gear_turn(provider, px, t)[i].clone(), color, dark, pt, 1.0);
    [part(0, logos::brand_color(provider)), part(1, None)]
}

fn masked(mask: impl Fn(u32) -> Vec<u8>, color: Option<(u8, u8, u8)>, dark: bool, pt: f64, alpha: f64) -> Option<Retained<NSImage>> {
    let px = (pt * SCALE).round() as u32;
    let mask = mask(px);
    let (r, g, b) = color.unwrap_or(if dark { (245, 245, 245) } else { (25, 25, 25) });
    let mut rgba = Vec::with_capacity((px * px * 4) as usize);
    for a in mask.into_iter().map(|a| (a as f64 * alpha) as u8) {
        let a32 = a as u32;
        rgba.extend_from_slice(&[(r as u32 * a32 / 255) as u8, (g as u32 * a32 / 255) as u8, (b as u32 * a32 / 255) as u8, a]);
    }
    let pm = Pixmap::from_vec(rgba, tiny_skia::IntSize::from_wh(px, px)?)?;
    image(&pm, pt, pt)
}

/// 둥근 막대 그림 (바탕 + 채운 만큼 단계 색), 크기는 pt
pub fn bar(b: Bar, size: &Size, dark: bool) -> Option<Retained<NSImage>> {
    let (w, h) = ((size.bar_w * SCALE) as u32, (size.bar_h * SCALE) as u32);
    let mut pm = Pixmap::new(w, h)?;
    let r = h as f32 / 2.0;
    let stroke = Stroke { width: h as f32, line_cap: LineCap::Round, ..Stroke::default() };
    let mut line = |end: f32, color: Color| {
        let mut pb = PathBuilder::new();
        pb.move_to(r, r);
        pb.line_to(end.max(r + 0.01), r);
        if let Some(path) = pb.finish() {
            let mut paint = Paint::default();
            paint.set_color(color);
            paint.anti_alias = true;
            pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    };
    line(w as f32 - r, if dark { Color::from_rgba8(255, 255, 255, 70) } else { Color::from_rgba8(0, 0, 0, 55) });
    if b.fill > 0.0 {
        let fill_w = ((w as f64 * b.fill.min(1.0)).round() as f32).max(h as f32);
        let (cr, cg, cb) = BAR_COLORS[b.level.min(2) as usize];
        line(fill_w - r, Color::from_rgba8(cr, cg, cb, 255));
    }
    image(&pm, size.bar_w, size.bar_h)
}

/// 그릴 것 하나 (pt, 그림 왼쪽 아래가 0,0)
pub enum Mark {
    /// 글자: 기준선의 왼쪽 끝
    Text(Text, CGPoint),
    Image(Retained<NSImage>, CGRect),
    /// 하나씩 볼 때의 계정 점과 지금 계정 바탕 (끝이 둥근 막대)
    Dot(Retained<NSColor>, CGRect),
    /// 계정 사이 세로선
    Rule(Retained<NSColor>, CGRect),
    /// 설정 창 미리 보기에서 고른 계정·그래프의 테두리
    Outline(CGRect),
}

/// 그림 전체의 배치 (메뉴 막대 그림의 높이는 HEIGHT)
pub struct Layout {
    pub marks: Vec<Mark>,
    pub width: f64,
    /// 앞에서부터 이만큼은 계정을 넘길 때 제자리에 있는 것 (메뉴 막대의 점, 화면 위젯의 로고와 아이콘)
    pub fixed: usize,
    /// 메뉴 막대에서 계정 로고마다의 왼쪽 끝
    pub logos: Vec<f64>,
}

impl Layout {
    /// 지금 그래픽 맥락에 그림 (뒤집히지 않은 좌표, 왼쪽 아래를 dx, dy로 옮겨서)
    pub fn draw(&self, dx: f64, dy: f64) {
        self.draw_part(0..self.marks.len(), dx, dy);
    }

    pub fn draw_part(&self, part: Range<usize>, dx: f64, dy: f64) {
        let at = |r: &CGRect| CGRect::new(CGPoint::new(r.origin.x + dx, r.origin.y + dy), r.size);
        for mark in &self.marks[part] {
            match mark {
                // 줄 원점 옵션 없이 그리면 사각형의 원점이 기준선
                Mark::Text(t, p) => t.s.drawWithRect_options_context(at(&CGRect::new(*p, t.size)), NSStringDrawingOptions::empty(), None),
                Mark::Image(img, r) => img.drawInRect(at(r)),
                Mark::Dot(color, r) => {
                    color.setFill();
                    let radius = r.size.width.min(r.size.height) / 2.0;
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(at(r), radius, radius).fill();
                }
                Mark::Outline(r) => {
                    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(at(r), 4.0, 4.0);
                    path.setLineWidth(1.5);
                    let (r, g, b) = FOCUS;
                    NSColor::colorWithSRGBRed_green_blue_alpha(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0, 1.0).setStroke();
                    path.stroke();
                }
                Mark::Rule(color, r) => {
                    color.setFill();
                    NSBezierPath::fillRect(at(r));
                }
            }
        }
    }
}

/// `draw`가 그리는 것을 한 장으로 묶어 `alpha`만큼 흐리게 얹음
pub fn faded(size: CGSize, alpha: f32, operation: NSCompositingOperation, draw: impl Fn() + 'static) {
    faded_at(CGPoint::new(0.0, 0.0), size, alpha, operation, draw);
}

pub fn faded_at(at: CGPoint, size: CGSize, alpha: f32, operation: NSCompositingOperation, draw: impl Fn() + 'static) {
    let draw = RcBlock::new(move |_: CGRect| {
        draw();
        Bool::YES
    });
    let all = CGRect::new(CGPoint::new(0.0, 0.0), size);
    NSImage::imageWithSize_flipped_drawingHandler(size, false, &draw).drawInRect_fromRect_operation_fraction(CGRect::new(at, size), all, operation, alpha as f64);
}

/// 글자를 놓음: 대문자 높이의 가운데를 `center` 높이에 맞춤
pub fn put(marks: &mut Vec<Mark>, text: Text, font: &NSFont, x: f64, center: f64) {
    marks.push(Mark::Text(text, CGPoint::new(x, center - font.capHeight() / 2.0)));
}

/// 그릴 글자와 그 크기
pub struct Text {
    s: Retained<NSAttributedString>,
    size: CGSize,
}

/// 글자를 꾸미고 잼 (같은 글자·글꼴은 처음 한 번만 잼). 반환: 글자, 너비
pub fn measured(text: &str, font: &NSFont, color: &NSColor) -> (Text, f64) {
    let s = styled(text, font, color);
    // 시스템 글꼴은 같은 글꼴이면 같은 값을 줌 (고정폭 숫자 글꼴과 일반 글꼴은 이름이 같아도 다름)
    let key = (text.to_owned(), font.hash());
    let size = SIZES.with_borrow_mut(|sizes| {
        if let Some(size) = sizes.get(&key) {
            return *size;
        }
        let size = s.size();
        if sizes.len() >= SIZES_MAX {
            sizes.clear();
        }
        sizes.insert(key, size);
        size
    });
    (Text { s, size }, size.width)
}

/// 막대 색 단계의 색
pub fn level_color(level: u8, alpha: f64) -> Retained<NSColor> {
    let (r, g, b) = BAR_COLORS[level as usize];
    NSColor::colorWithSRGBRed_green_blue_alpha(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0, alpha)
}

/// 계정마다: 로고, 그래프(라벨 · 막대 · 값). 계정 사이는 세로선
/// - 1줄: 그래프를 옆으로 이어 붙임
/// - 2줄부터: 그래프를 그만큼씩 위아래로 (값과 뒤의 값은 각각 오른쪽 맞춤)
/// - 하나씩 보기: 맨 왼쪽에 계정 점을 위에서 아래로 (진하기 `dots`: 마우스를 올린 동안만 보임)
///
/// `focus`는 테두리로 표시할 계정("계정")이나 그래프("계정:라벨"), `gear`는 톱니바퀴로 바뀌는 로고 (몇 번째로 보이는지, 바뀐 정도)
fn layout(Content { parts, pages, .. }: &Content, dark: bool, ink: &Ink, focus: &str, gear: Option<(usize, f32)>, dots: f32) -> Layout {
    let mut logos = Vec::new();
    let mid = HEIGHT / 2.0;
    let mut marks = Vec::new();
    let mut x = 0.0;
    if let Some(pages) = pages {
        let at = pages.dots(3.0, 7.0, 2.0, HEIGHT - 4.0);
        let top = mid + at.last().map_or(0.0, |d| d.0 + d.1) / 2.0;
        for (i, (at, len)) in at.into_iter().enumerate().filter(|_| dots > 0.0) {
            let (level, alpha) = pages.dot(i);
            let alpha = (alpha * dots) as f64;
            let color = level.map_or_else(|| ink.value.colorWithAlphaComponent(alpha), |level| level_color(level, alpha));
            marks.push(Mark::Dot(color, CGRect::new(CGPoint::new(x, top - at - len), CGSize::new(3.0, len))));
        }
        x += PAGES_W;
    }
    let fixed = marks.len();
    for (i, part) in parts.iter().enumerate() {
        let lines = part.lines;
        let per = per_column(part.items.len(), lines);
        let size = &if lines == 1 { ONE_ROW } else { stacked(per) };
        let sized_bar = |item: &Item| {
            let b = item.bar?;
            let w = b.width(size);
            Some((bar(b, &Size { bar_w: w, ..*size }, dark)?, w))
        };
        let label_font = NSFont::systemFontOfSize_weight(size.label, unsafe { NSFontWeightMedium });
        let value_font = NSFont::monospacedDigitSystemFontOfSize_weight(size.value, unsafe { NSFontWeightSemibold });
        let second_font = NSFont::monospacedDigitSystemFontOfSize_weight(size.second, unsafe { NSFontWeightMedium });
        let note_font = NSFont::systemFontOfSize_weight(size.note, unsafe { NSFontWeightMedium });
        if i > 0 {
            x += GAP_PART;
            marks.push(Mark::Rule(ink.divider.clone(), CGRect::new(CGPoint::new(x, mid - RULE_H / 2.0), CGSize::new(1.0, RULE_H))));
            x += 1.0 + GAP_PART;
        }
        let part_x = x;
        let mark = match gear.filter(|g| g.0 == i) {
            Some((_, t)) => gear_turn(part.provider, dark, LOGO, t),
            None => [logo(part.provider, dark, LOGO, 1.0), None],
        };
        marks.extend(mark.into_iter().flatten().map(|img| Mark::Image(img, CGRect::new(CGPoint::new(x, mid - LOGO / 2.0), CGSize::new(LOGO, LOGO)))));
        logos.push(x);
        x += LOGO + GAP_LOGO;
        if let Some(note) = &part.note {
            let (s, w) = measured(note, &note_font, &ink.alert);
            put(&mut marks, s, &note_font, x, mid);
            x += w;
            if focus == part.id {
                marks.push(around(part_x, x, mid, HEIGHT));
            }
            continue;
        }
        if lines == 1 {
            for (j, item) in part.items.iter().enumerate() {
                let (dim, strong) = text_colors(item, ink);
                if j > 0 {
                    x += if part.items[j - 1].second.is_some() { GAP_ITEM_BOTH } else { GAP_ITEM };
                }
                let item_x = x;
                let (label, w) = measured(&item.label, &label_font, &dim);
                put(&mut marks, label, &label_font, x, mid);
                x += w + GAP_CELL;
                if let Some((img, w)) = sized_bar(item) {
                    marks.push(Mark::Image(img, CGRect::new(CGPoint::new(x, mid - size.bar_h / 2.0), CGSize::new(w, size.bar_h))));
                    x += w + GAP_CELL;
                }
                let (value, w) = measured(&item.value, &value_font, &strong);
                put(&mut marks, value, &value_font, x, mid);
                x += w;
                if let Some(second) = &item.second {
                    let (second, w) = measured(second, &second_font, &dim);
                    x += GAP_SECOND;
                    put(&mut marks, second, &second_font, x, mid);
                    x += w;
                }
                if part.holds(item, focus) {
                    marks.push(around(item_x, x, mid, HEIGHT - 4.0));
                }
            }
            if focus == part.id {
                marks.push(around(part_x, x, mid, HEIGHT));
            }
            continue;
        }
        for (c, column) in part.items.chunks(per).enumerate() {
            if c > 0 {
                x += GAP_COLUMN;
            }
            let column_x = x;
            // 하나만 남으면 가운데 한 줄
            let n = column.len();
            let rows: Vec<f64> = (0..n).map(|i| mid + row_gap(n) * ((n - 1) as f64 / 2.0 - i as f64)).collect();
            let labels: Vec<_> = column.iter().map(|it| measured(&it.label, &label_font, &text_colors(it, ink).0)).collect();
            let values: Vec<_> = column.iter().map(|it| measured(&it.value, &value_font, &text_colors(it, ink).1)).collect();
            let label_w = labels.iter().map(|l| l.1).fold(0.0, f64::max);
            let value_w = values.iter().map(|v| v.1).fold(0.0, f64::max);
            let seconds: Vec<_> = column.iter().map(|it| it.second.as_ref().map(|s| measured(s, &second_font, &text_colors(it, ink).0))).collect();
            let second_w = seconds.iter().flatten().map(|s| s.1).fold(0.0, f64::max);
            let bar_x = x + label_w + GAP_CELL;
            // 막대 길이가 다르면 가장 긴 막대 뒤에 값을 맞춤
            let value_x = column.iter().filter_map(|it| it.bar).map(|b| bar_x + b.width(size) + GAP_CELL).fold(bar_x, f64::max);
            for ((item, (label, _)), ((value, w), &y)) in column.iter().zip(labels).zip(values.into_iter().zip(&rows)) {
                put(&mut marks, label, &label_font, x, y);
                if let Some((img, w)) = sized_bar(item) {
                    marks.push(Mark::Image(img, CGRect::new(CGPoint::new(bar_x, ((y - size.bar_h / 2.0) * 2.0).round() / 2.0), CGSize::new(w, size.bar_h))));
                }
                put(&mut marks, value, &value_font, value_x + value_w - w, y);
            }
            x = value_x + value_w;
            if second_w > 0.0 {
                x += GAP_SECOND + second_w;
                for (second, &y) in seconds.into_iter().zip(&rows) {
                    if let Some((second, w)) = second {
                        put(&mut marks, second, &second_font, x - w, y);
                    }
                }
            }
            if let Some(i) = column.iter().position(|it| part.holds(it, focus)) {
                marks.push(around(column_x, x, rows[i], row_gap(n).min(HEIGHT - 4.0)));
            }
        }
        if focus == part.id {
            marks.push(around(part_x, x, mid, HEIGHT));
        }
    }
    if parts.is_empty() {
        // 계정이 없을 때: 눌러서 설정을 열 수 있게 이름을 보여 줌
        let name_font = NSFont::systemFontOfSize_weight(NAME_PT, unsafe { NSFontWeightSemibold });
        let (s, w) = measured("usAgI", &name_font, &ink.value);
        put(&mut marks, s, &name_font, 0.0, mid);
        x = w;
    }
    Layout { marks, width: x.ceil(), fixed, logos }
}

/// `from`부터 `to`까지를 감싸는 테두리 (가운데 높이 `mid`)
fn around(from: f64, to: f64, mid: f64, height: f64) -> Mark {
    Mark::Outline(CGRect::new(CGPoint::new(from - 3.0, mid - height / 2.0), CGSize::new(to - from + 6.0, height)))
}

/// 메뉴 막대 그림의 배치 (글자는 시스템 색)
pub fn menubar(content: &Content, dark: bool, gear: Option<(usize, f32)>, dots: f32) -> Rc<Layout> {
    Rc::new(layout(content, dark, &Ink::system(), "", gear, dots))
}

/// 메뉴 막대 위젯을 껐을 때: 토끼 아이콘만 (Windows 알림 영역 아이콘과 같은 역할)
pub fn rabbit(dark: bool) -> Rc<Layout> {
    let mask = |px| usagi_core::rabbit::icon_rgba(px, [255; 3]).chunks_exact(4).map(|p| p[3]).collect();
    let rect = CGRect::new(CGPoint::new(0.0, (HEIGHT - RABBIT) / 2.0), CGSize::new(RABBIT, RABBIT));
    Rc::new(Layout { marks: masked(mask, None, dark, RABBIT, 1.0).map(|img| Mark::Image(img, rect)).into_iter().collect(), width: RABBIT, fixed: 0, logos: Vec::new() })
}

/// 화면 가로 위치 `x`가 몇 번째 로고 위인지
pub fn logo_under(tray: &TrayIcon, layout: &Layout, x: f64) -> Option<usize> {
    let button = tray.ns_status_item()?.button(MainThreadMarker::new()?)?;
    // 그림은 버튼 가운데에 놓임
    let x = x - button.window()?.frame().origin.x - (button.frame().size.width - layout.width) / 2.0;
    layout.logos.iter().position(|at| (at - 3.0..at + LOGO + 3.0).contains(&x))
}

/// 계정을 넘길 때 메뉴 막대에서 밀리는 거리 (pt)
const SLIDE: f64 = 7.0;

/// 계정을 넘기는 한 장면: 점은 제자리에서, 로고와 그래프는 위로 밀리며 바뀜. 모양을 바꿀 때(`slide` 없이)는 제자리에서 섞임. 메뉴 막대 항목은 오른쪽 끝이 그대로라 오른쪽에 맞춤
fn draw_turn(old: &Rc<Layout>, new: &Rc<Layout>, step: Step, slides: bool) {
    let size = CGSize::new(new.width, HEIGHT);
    for (layout, (slide, alpha), dots) in [(old, step.out, 1.0 - step.into.1), (new, step.into, step.into.1)] {
        let (dx, dy, all) = (new.width - layout.width, if slides { -slide as f64 * SLIDE } else { 0.0 }, layout.marks.len());
        let alpha = if slides { alpha } else { dots };
        for (part, dy, alpha) in [(0..layout.fixed, 0.0, dots), (layout.fixed..all, dy, alpha)] {
            let layout = layout.clone();
            faded(size, alpha, NSCompositingOperation::PlusLighter, move || layout.draw_part(part.clone(), dx, dy));
        }
    }
}

/// 메뉴 막대 버튼에 그림을 넣음 (글자는 비움). `turn`은 계정을 넘기거나 모양을 바꾸는 중일 때 이전 그림과 전환 장면, 밀리는지
pub fn apply(tray: &TrayIcon, layout: &Rc<Layout>, turn: Option<(Rc<Layout>, Step, bool)>) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(item) = tray.ns_status_item() else { return };
    let Some(button) = item.button(mtm) else { return };
    let (layout, size) = (layout.clone(), CGSize::new(layout.width, HEIGHT));
    // AppKit이 메뉴 막대의 모양(밝기)으로 그릴 때마다 부름 → 시스템 색이 그때 정해짐
    let draw = RcBlock::new(move |_: CGRect| {
        match &turn {
            Some((old, step, slides)) => draw_turn(old, &layout, *step, *slides),
            None => layout.draw(0.0, 0.0),
        }
        Bool::YES
    });
    let img = NSImage::imageWithSize_flipped_drawingHandler(size, false, &draw);
    button.setAttributedTitle(&NSAttributedString::new());
    button.setImagePosition(NSCellImagePosition::ImageOnly);
    button.setImage(Some(&img));
    // tray-icon's mouse view must follow AppKit's new button width.
    let _ = tray.set_tooltip(Some("usAgI"));
}

/// 메뉴가 열린 동안의 강조 배경 (둥근 사각형, 메뉴 막대 글자색을 옅게: 밝기에 맞춰 바뀜)
const HIGHLIGHT_RADIUS: f64 = 5.0;
const HIGHLIGHT_ALPHA: f64 = 0.16;

fn draw_highlight(rect: CGRect) {
    NSColor::labelColor().colorWithAlphaComponent(HIGHLIGHT_ALPHA).setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, HIGHLIGHT_RADIUS, HIGHLIGHT_RADIUS).fill();
}

/// 메뉴 막대 그림 뒤에 강조 배경을 깐 그림 (메뉴가 열린 동안 popup.rs가 잠깐 바꿔 넣음)
pub fn highlighted(image: &NSImage) -> Retained<NSImage> {
    let original = image.retain();
    let draw = RcBlock::new(move |rect: CGRect| {
        draw_highlight(rect);
        original.drawInRect(rect);
        Bool::YES
    });
    NSImage::imageWithSize_flipped_drawingHandler(image.size(), false, &draw)
}

/// 설정 창 미리 보기 그림 (실제 픽셀 크기, RGBA). 띠 색은 설정 창의 미리 보기 띠와 같음
pub struct Preview {
    pub w: u32,
    pub h: u32,
    pub scale: f64,
    pub rgba: Vec<u8>,
}

fn rgba_bitmap(w: isize, h: isize, stride: isize) -> Option<Retained<NSBitmapImageRep>> {
    unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            w,
            h,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            stride,
            0,
        )
    }
}

pub fn preview(content: &Content, dark: bool, focus: &str) -> Option<Preview> {
    MainThreadMarker::new()?;
    let layout = layout(content, dark, &Ink::fixed(dark), focus, None, 0.0);
    let size = CGSize::new((layout.width + 2.0 * STRIP_PAD).ceil(), STRIP_H);
    rasterize(size, Some(if dark { [32, 32, 32] } else { [238, 238, 238] }), || layout.draw(STRIP_PAD, (STRIP_H - HEIGHT) / 2.0))
}

/// 디자인 확인용: 계정 전환의 한 장면
#[cfg(debug_assertions)]
pub fn preview_turn(old: &Content, new: &Content, dark: bool, step: Step) -> Option<Preview> {
    let [old, new] = [old, new].map(|c| Rc::new(layout(c, dark, &Ink::fixed(dark), "-", None, 1.0)));
    rasterize(CGSize::new(new.width, HEIGHT), Some([32, 32, 32]), || draw_turn(&old, &new, step, true))
}

/// `draw`가 그리는 것을 바탕색 `bg` 위에 얹은 비트맵 (2배율). 바탕색이 없으면 투명한 채로 (미리 곱한 알파)
pub fn rasterize(size: CGSize, bg: Option<[u32; 3]>, draw: impl Fn()) -> Option<Preview> {
    let (w, h) = ((size.width * SCALE) as isize, (size.height * SCALE) as isize);
    let rep = rgba_bitmap(w, h, 0)?;
    rep.setSize(size);
    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    draw();
    ctx.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();

    // 투명 바탕에 그린 글자(미리 곱한 알파)를 띠 색 위에 얹음
    let data = rep.bitmapData();
    if data.is_null() {
        return None;
    }
    let stride = rep.bytesPerRow() as usize;
    let (w, h) = (rep.pixelsWide() as usize, rep.pixelsHigh() as usize);
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = unsafe { std::slice::from_raw_parts(data.add(y * stride), w * 4) };
        let Some(bg) = bg else {
            rgba.extend_from_slice(row);
            continue;
        };
        for px in row.chunks_exact(4) {
            let inv = 255 - px[3] as u32;
            for c in 0..3 {
                rgba.push((px[c] as u32 + bg[c] * inv / 255).min(255) as u8);
            }
            rgba.push(255);
        }
    }
    Some(Preview { w: w as u32, h: h as u32, scale: SCALE, rgba })
}

/// 시스템이 다크 모드인지 (버튼 모양은 화면에 붙기 전엔 밝게 나올 수 있어서 같이 봄)
fn system_dark() -> bool {
    NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str("AppleInterfaceStyle"))
        .is_some_and(|s| s.to_string().eq_ignore_ascii_case("dark"))
}

/// 메뉴 막대 항목의 눌림 표시 끄기. tray-icon은 오른쪽 버튼을 누를 때 켜기만 하고 끄지 않음
pub fn unhighlight(tray: &TrayIcon) {
    if let Some(button) = MainThreadMarker::new().and_then(|mtm| tray.ns_status_item().and_then(|i| i.button(mtm))) {
        button.highlight(false);
    }
}

/// 지금 메뉴 막대가 어두운지 (로고 색을 바꿀 때)
pub fn is_dark(tray: &TrayIcon) -> bool {
    system_dark()
        || MainThreadMarker::new()
            .and_then(|mtm| tray.ns_status_item().and_then(|i| i.button(mtm)))
            .is_some_and(|b| b.effectiveAppearance().name().to_string().contains("Dark"))
}
