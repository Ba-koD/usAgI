//! 작업 표시줄 위젯 — 알림 영역(^) 바로 왼쪽.
//!
//!   [토끼] [Claude 로고] 5시간 ▬▬▭▭ 22%  │ [OpenAI 로고] 주간 ▬▭▭▭ 8%
//!                       주간  ▬▭▭▭ 11%
//!
//! - Windows 11에는 deskband가 없으므로 작업 표시줄 위에 겹치는 투명 최상위 창.
//! - 작업 표시줄의 자식/소유 창으로 붙이지 않음: 다른 프로세스(explorer)와 입력 큐가 묶여
//!   한쪽이 멈추면 같이 멈출 수 있음. 대신 1초마다 + 전경 창 변경 때 위치/맨 위를 다시 맞춤.
//! - 기준점: TrayNotifyWnd(알림 영역, ^ 포함)의 왼쪽 끝. 모니터·DPI·작업 표시줄 재생성 모두 따라감.
//! - 자동 숨김으로 내려가 있거나 전체 화면 앱 중이면 숨김. 자리가 모자라면 좁은 모양 → 그래도 없으면 숨김.
//! - 로고에 마우스를 올리면 톱니바퀴로 바뀌고, 누르면 설정 창. 우클릭: 퍼센트 ↔ 남은 시간 (둘 다 보는 중이면 순서 바꾸기). 포커스는 가져가지 않음.
//! - 모두 볼 때는 어디든 더블클릭해도 설정 창.
//! - 하나씩 보기: 한 계정만 보이고 클릭하면 다음 계정 (위로 밀리며 바뀜). 마우스를 올리면 왼쪽에 계정 점.

use crate::win::{self, Align, FontSpec, Image, Rgb, TextRenderer};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use tiny_skia::{LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};
use usagi_core::screen_widget::Paper;
use usagi_core::animator::Pose;
use usagi_core::engine::ProviderId;
use usagi_core::motion::{self, Fade, Gear, Step};
use usagi_core::widget_graphs::{per_column, Pages};
use usagi_core::widget_look::{Look, Show};
use usagi_core::{logos, rabbit, texts};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// 논리 크기 (96 DPI 기준 px)
const PAD: f32 = 6.0;
/// 누른 자리에서 이만큼 안이면 손이 흔들린 것
const REST: f32 = 8.0;
const RABBIT_W: f32 = 30.0;
/// 칸 안에서 막대가 시작하는 위치 (로고·라벨 뒤)
const BAR_X: f32 = 72.0;
/// 막대 길이 설정의 최솟값과 최댓값 (논리 px)
const BAR_MIN: f32 = 20.0;
const BAR_MAX: f32 = 240.0;
/// 예전 고정 배치에서 막대 + 값 글자에 쓰던 너비 (칸 207 - 라벨 칸 42 - 간격 11 - 끝 2)
const OLD_BAR_SPAN: f32 = 152.0;

/// 막대 길이 기본값: 예전 고정 배치와 같은 길이 (가장 긴 시간 글자보다는 짧지 않게)
fn default_bar(widest: f32) -> f32 {
    (OLD_BAR_SPAN - widest).max(widest)
}

/// 설정 창에 보일 막대 길이 범위 (논리 px): (최소, 기본 = 예전 고정 길이, 최대). 언어별로 한 번만 잼
pub fn bar_range() -> (f32, f32, f32) {
    static CACHE: std::sync::Mutex<Option<(&'static str, (f32, f32, f32))>> = std::sync::Mutex::new(None);
    let lang = usagi_core::i18n::lang().code();
    if let Some((l, r)) = *CACHE.lock().unwrap_or_else(|e| e.into_inner()) {
        if l == lang {
            return r;
        }
    }
    let widest = Widget::new(std::ptr::null_mut(), std::ptr::null_mut(), false, true).widest_value(1.0, 1.0).0;
    let range = (BAR_MIN, default_bar(widest), BAR_MAX);
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((lang, range));
    range
}
/// 라벨 글자와 막대 사이 최소 간격 (라벨이 BAR_X보다 길 때만 막대가 뒤로 밀림)
const LABEL_GAP: f32 = 8.0;

/// 값 칸 너비를 정하는 가장 긴 글자들 (남은 시간 "n시간 n분" / "n일 n시간", 퍼센트). 언어마다 글자가 달라 그때 만듦
pub(crate) fn widest_values() -> [String; 3] {
    [texts::fmt_hm(23.0 * 3600.0 + 59.0 * 60.0), texts::fmt_hm(6.0 * 86400.0 + 23.0 * 3600.0), "100%".into()]
}
/// 막대와 값 글자 사이
const VALUE_GAP: f32 = 11.0;
/// 값 글자 크기. 둘 다 볼 때 뒤의 값은 작고 옅게, 앞의 값과 띄움
pub(crate) const VALUE_PX: f32 = 13.0;
pub(crate) const SECOND_PX: f32 = 11.0;
pub(crate) const SECOND_GAP: f32 = 7.0;
pub(crate) const SECOND_ALPHA: u8 = 200;
/// 3줄부터는 줄 사이가 좁아짐: 값 글자가 줄 간격의 이만큼
const DENSE_TEXT: f32 = 0.85;
/// 칸 = 로고 + 열(설정한 줄 수까지). 넘치는 그래프는 같은 칸 안의 다음 열로
const LOGO_COL: f32 = 30.0;
const COL_GAP: f32 = 18.0;
/// 좁은 모양(막대 없음): 로고 → 라벨 → 값. 간격은 넓은 모양과 같은 느낌으로
const COMPACT_LOGO: f32 = 25.0; // 로고 16 + 간격 9
const COMPACT_GAP: f32 = 8.0; // 라벨 → 값
const COMPACT_COL_GAP: f32 = 14.0; // 같은 칸의 열 사이
const COMPACT_DIVIDER: f32 = 15.0; // 칸 사이 (구분선 양쪽 7)

/// `rows`줄을 쌓을 때 i번째 줄의 가운데 (작업 표시줄 높이를 1로)
fn row_center(rows: usize, i: usize) -> f32 {
    match rows {
        0 | 1 => 0.5,
        2 => [0.31, 0.70][i.min(1)],
        _ => {
            let first = 0.5 / rows as f32 + 0.02;
            first + i as f32 * (1.0 - 2.0 * first) / (rows - 1) as f32
        }
    }
}

/// `rows`줄을 쌓을 때의 글자·막대 배율. 2줄까지는 보통 크기, 그보다 많으면 줄 간격에 맞춰 줄임
fn rows_zoom(rows: usize, height: f32) -> f32 {
    if rows < 3 {
        return 1.0;
    }
    ((row_center(rows, 1) - row_center(rows, 0)) * height * DENSE_TEXT / VALUE_PX).min(1.0)
}

/// 위젯 모양: 넓음(막대) → 좁음(라벨+값) → 아주 좁음(5h 7d 같은 짧은 라벨+값)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Fit {
    Full,
    Compact,
    Short,
}

/// 아주 좁을 때의 짧은 라벨 (저장된 그래프 이름 `Row::key`로 고름)
fn short_label(label: &str) -> String {
    usagi_core::texts::short_meter_label(label)
}

/// 넓은 모양에서 한 열의 라벨 칸 (막대 시작까지). 보통 BAR_X, 라벨이 길면(영어 "Weekly", "C/G 5시간") 그 열만 늘어남
fn label_span(label: f32) -> f32 {
    (BAR_X - LOGO_COL).max(label + LABEL_GAP)
}
const DIVIDER_W: f32 = 19.0;
/// 하나씩 볼 때 왼쪽 계정 점 칸
const PAGES_W: f32 = 11.0;
const MARGIN: f32 = 6.0;

/// 설정 창의 강조색
const FOCUS: Rgb = (74, 140, 250);
pub(crate) const BAR_COLORS: [Rgb; 3] = [(52, 199, 89), (255, 176, 32), (255, 69, 58)]; // 여유/주의/위험

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Right,
    Left,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// 저장된 그래프 이름 ("5시간", "주간", "Fable 주간"). 막대 값 기억·전환 애니메이션·짧은 라벨의 열쇠라 언어와 무관
    pub key: String,
    /// 화면에 보이는 라벨 (언어에 맞춘 이름)
    pub label: String,
    /// 표시할 값 ("15%", "2시간 13분", "–")
    pub value: String,
    /// 사용 비율 (0..1). 막대 색은 항상 이 값 기준
    pub ratio: f64,
    /// 사용량을 아는지. 모르면 막대를 채우지 않음 (남은 시간만 모를 때는 채움)
    pub known: bool,
    /// 막대·퍼센트를 남은 양 기준으로
    pub left: bool,
    /// 퍼센트 표시인지 (애니메이션 중 숫자를 다시 계산할지)
    pub percent: bool,
    /// 둘 다 볼 때 뒤에 붙는 값 (value가 퍼센트면 남은 시간, 남은 시간이면 퍼센트)
    pub second: Option<String>,
    /// 아주 좁을 때 남은 시간 대신 쓸 짧은 글자 (5h23m). 없으면 그대로
    pub short: Option<String>,
    /// 이 그래프만 따로 정한 모양과 글자 색. 없으면 계정(칸)과 같음
    pub own: Option<(Look, Option<Rgb>)>,
}

/// 한 줄에 보이는 값: 앞의 값, 둘 다 볼 때 뒤의 값
pub type Values = (String, Option<String>);
/// 전환 직전에 보이던 값 ((칸 번호, 그래프 key) → 값)
pub type OldValues = HashMap<(usize, String), Values>;

impl Row {
    fn shown(&self, short: bool) -> Values {
        let time = |text: &String| self.short.as_ref().filter(|_| short).unwrap_or(text).clone();
        if self.percent {
            (self.value.clone(), self.second.as_ref().map(time))
        } else {
            (time(&self.value), self.second.clone())
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub id: ProviderId,
    /// 계정 id (막대가 이어서 움직이도록 값을 기억하는 열쇠. 순서를 바꿔도 같은 계정이면 그 자리에서 이어짐)
    pub key: String,
    pub rows: Vec<Row>,
    /// 그래프 대신 보일 글자 (로그아웃된 계정: "로그인 필요"). 있으면 rows는 비어 있음
    pub note: Option<String>,
    /// 라벨·값 글자 색 (없으면 작업 표시줄 밝기에 맞춘 색). 막대·로고·안내 글자에는 쓰지 않음
    pub ink: Option<Rgb>,
    /// 표시 값(바뀌는 순간 값이 위로 빠지고 새 값이 아래에서 올라옴), 막대, 줄 수. 계정마다 다를 수 있음
    pub look: Look,
}

impl Section {
    pub fn look_of(&self, row: &Row) -> Look {
        row.own.map_or(self.look, |own| own.0)
    }

    pub fn ink_of(&self, row: &Row) -> Option<Rgb> {
        row.own.map_or(self.ink, |own| own.1)
    }

    /// 막대를 그리는 그래프가 있는지 (안내 글자만 있는 칸은 계정 설정대로)
    fn bars(&self) -> bool {
        if self.rows.is_empty() { self.look.bars } else { self.any_bar(&self.rows) }
    }

    fn any_bar(&self, rows: &[Row]) -> bool {
        rows.iter().any(|r| self.look_of(r).bars)
    }

    /// 위젯이 넓은 모양일 때 한 열의 모양: 막대를 모두 끈 열은 라벨과 값만
    fn fit(&self, column: &[Row], widget: Fit) -> Fit {
        if widget == Fit::Full && !self.any_bar(column) { Fit::Compact } else { widget }
    }

    /// 한 열에 넣을 그래프 수
    fn per_column(&self) -> usize {
        per_column(self.rows.len(), self.look.lines)
    }

    fn columns(&self) -> usize {
        self.rows.len().div_ceil(self.per_column()).max(1)
    }

    /// 가장 많이 쓴 그래프의 색 단계. 로그인 필요·연결 오류는 위험과 같은 색, 사용량을 모르면 None
    pub fn level(&self) -> Option<u8> {
        if self.note.is_some() {
            return Some(2);
        }
        self.rows.iter().filter(|r| r.known).map(|r| texts::level(r.ratio)).max()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Content {
    /// 작업 표시줄 위젯은 하나씩 볼 때 지금 계정만, 화면 위젯은 (카드 크기를 고정하려고) 모든 계정
    pub sections: Vec<Section>,
    /// 하나씩 볼 때의 계정 점
    pub pages: Option<Pages>,
    /// 화면 위젯에서 계정을 옆으로 놓음
    pub across: bool,
    pub rabbit: Option<Pose>,
    pub ink: Rgb,
}

impl Content {
    /// 막대를 그리는 계정이 있는지. 모두 끄면 자리가 넉넉해도 라벨과 값만 있는 모양
    pub fn bars(&self) -> bool {
        self.sections.iter().any(Section::bars)
    }

    /// 모양을 비교할 글자: 계정과 그래프, 줄 수, 막대, 글자 색, (`show`면) 표시 값. 사용량 숫자와 막대 길이는 뺌
    pub fn shape(&self, show: bool) -> String {
        let row = |s: &Section, r: &Row| {
            let look = s.look_of(r);
            format!("{}{}{:?}{:?}", r.key, look.bars, look.ink, show.then_some(look.show))
        };
        let section = |s: &Section| (s.key.clone(), s.note.clone(), s.look.lines, s.rows.iter().map(|r| row(s, r)).collect::<Vec<_>>());
        format!("{:?}", (self.across, self.pages.is_some(), self.sections.iter().map(section).collect::<Vec<_>>()))
    }
}

/// 그래프 하나의 너비 (논리 px). 표시 값이 같은 그래프끼리 같아서 막대 길이도 같음
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Cols {
    /// 값 글자 칸 (둘 다 볼 때는 두 값과 간격)
    value: f32,
    /// 뒤의 값 칸. 둘 다 볼 때가 아니면 0
    second: f32,
    /// 아주 좁은 모양의 값 칸과 뒤의 값 칸 (짧은 값 기준)
    short: f32,
    short_second: f32,
    /// 설정한 막대 길이. 막대를 그리지 않으면 0
    set: f32,
    /// 넓은 모양에서 라벨 뒤 너비 = 막대 + 간격 + 가장 긴 값. 퍼센트 ↔ 남은 시간을 바꿔도 위젯 너비는 그대로
    full: f32,
}

impl Cols {
    /// 남은 시간 표시에서 설정 길이, 퍼센트 표시에서는 그보다 김. `column`은 같은 열의 그래프들:
    /// 열 너비를 채우되, 막대 길이를 짧게 정한 그래프는 그 차이만큼 짧게. 정한 길이가 같으면 표시 값이 달라도 같은 길이
    fn bar(&self, column: &[Cols]) -> f32 {
        column.iter().filter(|c| c.set == self.set).map(|c| c.longest_bar(column)).fold(f32::MAX, f32::min)
    }

    fn longest_bar(&self, column: &[Cols]) -> f32 {
        let widest = |of: fn(&Cols) -> f32| column.iter().map(of).fold(0.0, f32::max);
        let room = |full: f32| full - VALUE_GAP - self.value - 2.0;
        (room(widest(|c| c.full)) - (widest(|c| c.set) - self.set)).max(room(self.full)).max(BAR_MIN)
    }
}

/// 값 표시 방식 전환 애니메이션
struct Switch {
    from: OldValues,
    start: std::time::Instant,
}

/// 계정을 넘기거나 모양을 바꾸는 중: 이전 그림과 그때의 자리
struct Turn {
    /// 계정을 넘길 때만 위로 밀림. 모양을 바꿀 때는 제자리에서 섞임
    slide: bool,
    img: Image,
    place: Place,
    start: std::time::Instant,
}

const SWITCH_SECS: f32 = 0.36;
/// 막대가 새 값으로 다가가는 시간 상수 (초)
const EASE_TAU: f64 = 0.2;

/// 막대 값 한 걸음. 가까우면 목표 값으로, 아주 큰 값(사용량 1e300 등)에서 한 걸음이 반올림으로 사라지면
/// 목표로 바로 (안 그러면 15 ms마다 다시 그리기를 멈추지 않음)
fn ease(cur: f64, target: f64, k: f64) -> f64 {
    let next = cur + (target - cur) * k;
    if (target - cur).abs() < 0.004 || next == cur || !next.is_finite() { target } else { next }
}
/// 값 칸 너비가 바뀔 때(퍼센트 ↔ 시간) 막대 길이가 따라가는 시간 상수 (초)
const COL_TAU: f64 = 0.09;

fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// 작업 표시줄 자리가 모자라 위젯이 줄어든 정도 (뒤로 갈수록 더 줄어듦)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Squeeze {
    /// 설정대로 보임 (꺼 두었거나 다른 이유로 안 보일 때도)
    #[default]
    None,
    /// 막대 없이 라벨과 값만
    NoBars,
    /// 짧은 라벨과 값만
    Short,
    /// 들어갈 자리가 없어 숨김
    Hidden,
}

/// 위젯을 놓을 자리를 찾은 결과
enum Spot {
    At(Place),
    /// 가장 좁은 모양도 들어가지 않음
    NoRoom,
    /// 보일 것이 없거나 작업 표시줄이 안 보임
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    scale: f32,
    fit: Fit,
    /// 창 너비 w 중 내용이 차지하는 너비와, 내용 왼쪽의 빈 자리
    need: i32,
    dx: i32,
}

pub struct Widget {
    pub hwnd: HWND,
    /// 이 위젯이 붙는 작업 표시줄 (주: Shell_TrayWnd, 보조: Shell_SecondaryTrayWnd)
    pub taskbar: HWND,
    /// 작업 표시줄의 자식 창인지. 자식이면 작업 표시줄과 함께 보이고 가려짐 (시작 메뉴를 열어도, 전체 화면 앱이 덮어도).
    /// 자식 창을 못 만들면 예전처럼 작업 표시줄 위에 띄운 "항상 위" 창
    pub child: bool,
    pub primary: bool,
    pub enabled: bool,
    pub side: Side,
    shown: bool,
    place: Option<Place>,
    /// 켜져 있는데 자리가 없어 숨긴 상태
    no_room: bool,
    content: Option<Content>,
    last_key: Option<u64>,
    text: TextRenderer,
    layout: Option<(u64, Image)>,
    rabbits: HashMap<(Pose, u32), Vec<u8>>,
    logos: HashMap<(ProviderId, u32), Vec<u8>>,
    /// 화면에 보이는 막대 비율 (목표값으로 부드럽게 다가감)
    eased: HashMap<String, f64>,
    easing: bool,
    last_tick: Option<std::time::Instant>,
    switch: Option<Switch>,
    turn: Option<Turn>,
    fade: Fade,
    gear: Gear,
    /// 하나씩 볼 때 마우스를 올린 동안만 보이는 계정 점
    dots: Fade,
    /// 로고마다 누를 수 있는 가로 범위 (창 안 좌표)
    logo_at: Vec<(i32, i32)>,
    /// 마지막으로 누른 자리 (화면 좌표). 계정을 넘기면 로고가 마우스 밑으로 올 수 있어서, 여기서 벗어나야 톱니바퀴로 바뀜
    rest: Option<(i32, i32)>,
    /// 칸·그래프마다의 너비 (`content.sections`와 그 `rows`와 같은 순서). 값 칸은 표시 값을 바꾸면 부드럽게 따라가고, 막대는 그만큼 줄고 늚
    cols: Vec<Vec<Cols>>,
    /// 작업 표시줄 높이 (논리 px). 줄이 많으면 글자를 이 높이에 맞춤
    height: f32,
    /// 칸·열마다 라벨 글자 너비 (보통 라벨, 짧은 라벨). 긴 라벨이 있는 열만 넓어지고 나머지 열에는 빈칸이 생기지 않음
    labels: Vec<Vec<(f32, f32)>>,
    /// 마지막으로 잰 배율과 언어(영어인지)
    measured: (f32, bool),
    /// 가장 긴 값 글자 너비 캐시: (배율, 영어인지, 글자 배율) → (값 하나의 너비, 둘 다 볼 때의 너비)
    widest: Vec<((f32, bool, f32), (f32, f32))>,
    /// 안내 글자(로그인 필요) 너비 (논리 px)
    note_w: f32,
    /// 설정 창 미리 보기에서 테두리로 표시할 계정("계정")이나 그래프("계정:라벨")
    focus: String,
}

fn hash_of<T: Hash>(v: &T) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

impl Widget {
    pub fn new(hwnd: HWND, taskbar: HWND, child: bool, primary: bool) -> Self {
        Self {
            hwnd,
            taskbar,
            child,
            primary,
            enabled: true,
            side: Side::Right,
            shown: false,
            place: None,
            no_room: false,
            content: None,
            last_key: None,
            text: TextRenderer::new(),
            layout: None,
            rabbits: HashMap::new(),
            logos: HashMap::new(),
            eased: HashMap::new(),
            easing: false,
            last_tick: None,
            switch: None,
            fade: Fade::default(),
            turn: None,
            gear: Gear::default(),
            dots: Fade::default(),
            logo_at: Vec::new(),
            rest: None,
            cols: Vec::new(),
            height: 48.0,
            labels: Vec::new(),
            measured: (0.0, false),
            widest: Vec::new(),
            note_w: 0.0,
            focus: String::new(),
        }
    }

    /// 칸의 글자 배율. 많이 쌓은 칸만 작아짐
    fn zoom(&self, s: &Section) -> f32 {
        rows_zoom(s.per_column(), self.height)
    }

    /// 지금 작업 표시줄 높이 (논리 px)
    fn taskbar_height(&self) -> f32 {
        let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(self.taskbar) } as f32;
        match win::window_rect(self.taskbar) {
            Some(r) if dpi > 0.0 && r.bottom > r.top => (r.bottom - r.top) as f32 * 96.0 / dpi,
            _ => self.height,
        }
    }

    /// 가장 긴 값 글자 너비: 값 하나, 둘 다 볼 때 (논리 px, 배율·언어·글자 배율별로 한 번만 잼)
    fn widest_value(&mut self, scale: f32, zoom: f32) -> (f32, f32) {
        let key = (scale, usagi_core::i18n::is_en(), zoom);
        if let Some(known) = self.widest.iter().find(|w| w.0 == key) {
            return known.1;
        }
        let samples = widest_values();
        let (value_px, second_px) = (VALUE_PX * zoom, SECOND_PX * zoom);
        let one = self.measure_col(samples.iter().map(String::as_str), value_px, scale).ceil();
        // 둘 다: 순서를 바꿔도 너비가 같게 두 순서 중 넓은 쪽
        let percents = ["100%".to_string(), texts::fmt_usage(1.0, false)];
        let mut pair = |first: &[String], second: &[String]| {
            self.measure_col(first.iter().map(String::as_str), value_px, scale) + SECOND_GAP + self.measure_col(second.iter().map(String::as_str), second_px, scale)
        };
        let both = pair(&percents, &samples[..2]).max(pair(&samples[..2], &percents)).ceil();
        if self.widest.len() > 16 {
            self.widest.clear();
        }
        self.widest.push((key, (one, both)));
        (one, both)
    }

    /// 그래프마다의 너비. 둘 다 볼 때는 막대를 줄이지 않고 뒤의 값만큼 열을 넓힘
    fn measure_cols(&mut self, content: &Content, scale: f32) -> Vec<Vec<Cols>> {
        let rows: Vec<(Look, f32, &Row)> = content.sections.iter().flat_map(|s| s.rows.iter().map(|r| (s.look_of(r), self.zoom(s), r)).collect::<Vec<_>>()).collect();
        let mut groups: Vec<(Show, Cols, (f32, f32))> = Vec::new();
        for (Look { show, .. }, ..) in &rows {
            if groups.iter().any(|g| g.0 == *show) {
                continue;
            }
            // 표시 값이 같은 그래프들의 값 중 가장 넓은 것
            let same: Vec<_> = rows.iter().filter(|r| r.0.show == *show).map(|r| (r.1, r.2)).collect();
            let values = |short| same.iter().map(|(zoom, r)| (*zoom, r.shown(short))).collect::<Vec<_>>();
            let (value, second) = self.measure_pairs(&values(false), scale);
            let (short, short_second) = self.measure_pairs(&values(true), scale);
            let widest = self.widest_value(scale, same.iter().map(|r| r.0).fold(0.0, f32::max));
            groups.push((*show, Cols { value, second, short, short_second, ..Cols::default() }, widest));
        }
        let cols = |look: Look| {
            let (_, cols, (one, both)) = groups.iter().find(|g| g.0 == look.show).copied().unwrap_or((look.show, Cols::default(), (0.0, 0.0)));
            if !look.bars {
                return Cols { full: cols.value + 2.0, ..cols };
            }
            let set = look.bar_px.map_or_else(|| default_bar(one), |px| px as f32).clamp(BAR_MIN, BAR_MAX);
            Cols { set, full: set + VALUE_GAP + if matches!(look.show, Show::Both { .. }) { both } else { one } + 2.0, ..cols }
        };
        content.sections.iter().map(|s| s.rows.iter().map(|r| cols(s.look_of(r))).collect()).collect()
    }

    /// 한 열의 라벨 글자 너비 (i번째 칸의 ci번째 열)
    fn label_w(&self, i: usize, ci: usize, fit: Fit) -> f32 {
        let (long, short) = self.labels.get(i).and_then(|s| s.get(ci)).copied().unwrap_or_default();
        if fit == Fit::Short { short } else { long }
    }

    /// 한 열의 너비: 라벨 + (막대) + 값. `cols`는 그 열의 그래프들
    fn column_w(&self, i: usize, ci: usize, cols: &[Cols], fit: Fit) -> f32 {
        let (label, widest) = (self.label_w(i, ci, fit), |of: fn(&Cols) -> f32| cols.iter().map(of).fold(0.0, f32::max));
        match fit {
            Fit::Full => label_span(label) + widest(|c| c.full),
            Fit::Compact => label + COMPACT_GAP + widest(|c| c.value),
            Fit::Short => label + COMPACT_GAP + widest(|c| c.short),
        }
    }

    /// 움직이는 중이면 true (그동안 앱이 틱을 촘촘하게)
    pub fn animating(&self) -> bool {
        self.easing || self.switch.is_some() || self.turn.is_some() || self.gear.moving() || self.dots.moving() || self.fade.moving()
    }

    /// 끈 위젯이 사라지는 중
    pub fn leaving(&self) -> bool {
        !self.enabled && self.shown
    }

    /// 사라지는 다음 장면. 다 사라지면 숨김
    pub fn leave(&mut self) {
        self.fade.tick();
        if self.fade.gone() {
            self.reposition();
        } else {
            self.paint();
        }
    }

    /// 마우스가 움직인 자리 (창 안 좌표), 위젯을 벗어났으면 None. 다시 그려야 하면 true
    pub fn hover(&mut self, at: Option<(i32, i32)>) -> bool {
        let Some(place) = self.place else { return false };
        let dots = at.is_some() && self.content.as_ref().is_some_and(|c| c.pages.is_some());
        let changed = dots != self.dots.is_on();
        self.dots.set(dots);
        let near = |(x, y): (i32, i32)| self.rest.is_some_and(|r| (place.x + x - r.0).abs().max((place.y + y - r.1).abs()) as f32 <= REST * place.scale);
        if !at.is_some_and(near) {
            self.rest = None;
        }
        let at = at.filter(|_| self.rest.is_none());
        self.gear.hover(at.and_then(|(x, _)| self.logo_at.iter().position(|(from, to)| (*from..*to).contains(&x)))) || changed
    }

    /// 마우스가 벗어나면 되돌릴 것이 있음
    pub fn hovered(&self) -> bool {
        self.gear.is_over() || self.dots.is_on()
    }

    /// 마우스를 올린 로고가 톱니바퀴로 바뀌어 있음
    pub fn on_gear(&self) -> bool {
        self.gear.is_over()
    }

    /// 톱니바퀴가 아닌 자리를 누름
    pub fn press(&mut self, (x, y): (i32, i32)) {
        self.rest = self.place.map(|p| (p.x + x, p.y + y));
    }

    /// 전환 진행도 0..1 (전환 중이 아니면 None)
    fn switch_progress(&self) -> Option<f32> {
        self.switch.as_ref().map(|s| (s.start.elapsed().as_secs_f32() / SWITCH_SECS).min(1.0))
    }

    fn width_for(&self, content: &Content, fit: Fit) -> f32 {
        let n = content.sections.len() as f32;
        let secs: f32 = content.sections.iter().enumerate().map(|(i, s)| self.sec_w(i, s, fit)).sum();
        let rabbit = if content.rabbit.is_some() { RABBIT_W } else { 0.0 };
        let divider = if fit == Fit::Full { DIVIDER_W } else { COMPACT_DIVIDER };
        let pages = if content.pages.is_some() { PAGES_W } else { 0.0 };
        PAD * 2.0 + pages + rabbit + secs + (n - 1.0).max(0.0) * divider
    }

    /// 칸·열마다 라벨 글자 너비 (보통, 짧은) — 논리 px
    fn measure_labels(&mut self, content: &Content, scale: f32) -> Vec<Vec<(f32, f32)>> {
        let zooms: Vec<f32> = content.sections.iter().map(|s| self.zoom(s)).collect();
        let mut column = |rows: &[Row], spec: FontSpec| {
            let (mut long, mut short) = (0.0f32, 0.0f32);
            for r in rows {
                long = long.max(self.text.measure(&r.label, spec).0 as f32 / scale);
                short = short.max(self.text.measure(&short_label(&r.key), spec).0 as f32 / scale);
            }
            (long.ceil(), short.ceil())
        };
        content.sections.iter().zip(zooms).map(|(s, zoom)| s.rows.chunks(s.per_column()).map(|rows| column(rows, label_font(scale * zoom))).collect()).collect()
    }

    /// 안내 글자 너비 (라벨과 같은 글꼴) — 논리 px
    fn measure_notes(&mut self, content: &Content, scale: f32) -> f32 {
        let spec = label_font(scale);
        let mut w = 0.0f32;
        for n in content.sections.iter().filter_map(|s| s.note.as_deref()) {
            w = w.max(self.text.measure(n, spec).0 as f32 / scale);
        }
        w.ceil()
    }

    /// 한 칸의 너비: 안내 글자 칸은 로고 + 글자, 나머지는 그래프 열
    fn sec_w(&self, i: usize, s: &Section, fit: Fit) -> f32 {
        let logo = if fit == Fit::Full { LOGO_COL } else { COMPACT_LOGO };
        if s.note.is_some() {
            return logo + self.note_w + 2.0;
        }
        let gap = if fit == Fit::Full { COL_GAP } else { COMPACT_COL_GAP };
        let columns = s.rows.chunks(s.per_column()).zip(self.cols[i].chunks(s.per_column())).enumerate();
        logo + columns.map(|(ci, (rows, cols))| self.column_w(i, ci, cols, s.fit(rows, fit))).sum::<f32>() + (s.columns() - 1) as f32 * gap
    }

    /// 자리가 모자라 얼마나 줄어들었는지 (설정 창 안내)
    pub fn squeeze(&self) -> Squeeze {
        match self.place {
            _ if !self.enabled => Squeeze::None,
            None if self.no_room => Squeeze::Hidden,
            Some(p) if p.fit == Fit::Short => Squeeze::Short,
            Some(p) if p.fit == Fit::Compact && self.content.as_ref().is_some_and(Content::bars) => Squeeze::NoBars,
            _ => Squeeze::None,
        }
    }

    /// 애니메이션 틱마다. 바뀐 게 있을 때만 다시 그림.
    pub fn update(&mut self, mut content: Content) {
        let scale = self.place.map(|p| p.scale).unwrap_or(1.0);
        let (height, measured) = (self.taskbar_height(), (scale, usagi_core::i18n::is_en()));
        if !self.animating() && height == self.height && self.content.as_ref() == Some(&content) && self.measured == measured {
            return;
        }
        (self.height, self.measured) = (height, measured);
        self.gear.tick();
        self.dots.tick();
        self.fade.tick();
        if let Some((old, place)) = self.content.take().zip(self.place) {
            let account = |c: &Content| c.pages.as_ref().and(c.sections.first()).map(|s| s.key.clone());
            let slide = account(&old).zip(account(&content)).is_some_and(|(a, b)| a != b);
            if slide || old.shape(false) != content.shape(false) {
                self.turn = Some(Turn { slide, img: self.draw_layout(&old, &place, None), place, start: std::time::Instant::now() });
            }
            self.content = Some(old);
        }
        if self.turn.as_ref().is_some_and(|t| motion::turn(t.start).is_none()) {
            self.turn = None;
        }
        // 막대·퍼센트가 새 값으로 부드럽게 차오르게 (처음 켤 때는 0에서). 틱 간격과 무관하게 시간 기준.
        let now = std::time::Instant::now();
        let dt = self.last_tick.map(|t| now.duration_since(t).as_secs_f64().min(0.25)).unwrap_or(0.066);
        self.last_tick = Some(now);
        let k = 1.0 - (-dt / EASE_TAU).exp();
        let mut easing = false;
        let mut shown_keys = std::collections::HashSet::new();
        // 계정을 넘길 때마다 0%부터 차오르지 않게 바로 지금 값으로
        let turned = content.pages.is_some() && self.content.is_some();
        for sec in content.sections.iter_mut() {
            for row in &mut sec.rows {
                let key = format!("{}:{}", sec.key, row.key);
                let target = row.ratio;
                let cur = self.eased.get(&key).copied().unwrap_or(if turned { target } else { 0.0 });
                let next = ease(cur, target, k);
                easing |= next != target;
                shown_keys.insert(key.clone());
                self.eased.insert(key, next);
                // 퍼센트 글자 자리 (둘 다 볼 때 남은 시간이 앞이면 뒤의 값)
                if let Some(text) = if row.percent { Some(&mut row.value) } else { row.second.as_mut() } {
                    // 차오르는 동안은 숫자, 다 쓴 값에 닿으면 "소진"
                    *text = if next == target { texts::fmt_usage(target, row.left) } else { texts::fmt_pct(if row.left { (1.0 - next).max(0.0) } else { next.min(1.0) }) };
                }
                row.ratio = next;
            }
        }
        // 지운 계정·꺼 둔 그래프의 이전 값은 버림 (오래 켜 둬도 쌓이지 않게)
        self.eased.retain(|key, _| shown_keys.contains(key));
        // 같은 그래프의 값 칸은 전에 보이던 너비에서 새 너비로 부드럽게 (막대는 그만큼만 줄고 늚)
        let mut cols = self.measure_cols(&content, scale);
        let old = || self.content.iter().flat_map(|c| &c.sections).zip(&self.cols);
        for (new, sec) in cols.iter_mut().zip(&content.sections) {
            let Some((was, widths)) = old().find(|(s, _)| s.key == sec.key) else { continue };
            for (new, row) in new.iter_mut().zip(&sec.rows) {
                let before = was.rows.iter().position(|r| r.key == row.key).map_or(new.value, |i| widths[i].value);
                if (new.value - before).abs() >= 0.3 {
                    new.value = before + (new.value - before) * (1.0 - (-dt / COL_TAU).exp()) as f32;
                    easing = true;
                }
            }
        }
        self.cols = cols;
        self.labels = self.measure_labels(&content, scale);
        self.note_w = self.measure_notes(&content, scale);
        // 좁은 모양은 글자 너비에, 넓은 모양은 막대 길이 설정에 맞추므로 너비가 바뀌면 창 크기도 다시
        let resize = self.place.is_some_and(|p| (self.width_for(&content, p.fit) * p.scale).round() as i32 != p.need || (self.turn.is_none() && p.w != p.need));
        self.easing = easing;
        // 표시 값이 바뀐 그래프는 직전 값을 기억해 두고 겹쳐 그림
        let short_now = self.place.is_some_and(|p| p.fit == Fit::Short);
        let from: OldValues = self
            .content
            .iter()
            .flat_map(|prev| prev.sections.iter().zip(&content.sections).enumerate())
            .filter(|(_, (old, new))| old.key == new.key)
            .flat_map(|(i, (old, new))| {
                let switched = move |r: &&Row| new.rows.iter().any(|n| n.key == r.key && new.look_of(n).show != old.look_of(r).show);
                old.rows.iter().filter(switched).map(move |r| ((i, r.key.clone()), r.shown(short_now)))
            })
            .collect();
        if !from.is_empty() {
            self.switch = Some(Switch { from, start: now });
        }
        if self.switch_progress().is_some_and(|t| t >= 1.0) {
            self.switch = None;
        }
        let structure_changed = self.content.as_ref().is_none_or(|c| {
            c.sections.len() != content.sections.len()
                || c.rabbit.is_some() != content.rabbit.is_some()
                || c.sections.iter().zip(&content.sections).any(|(a, b)| a.columns() != b.columns() || a.bars() != b.bars() || a.note != b.note)
        });
        self.content = Some(content);
        if structure_changed || resize {
            self.reposition();
        }
        self.paint();
    }

    pub fn reposition(&mut self) {
        let spot = match &self.content {
            Some(c) if self.enabled => self.compute_place(c),
            _ => Spot::Off,
        };
        self.no_room = matches!(spot, Spot::NoRoom);
        let Spot::At(place) = spot else {
            // 설정에서 끄면 서서히 사라진 뒤에 숨김 (leave)
            self.fade.set(false);
            if self.leaving() && !self.fade.gone() {
                return;
            }
            if self.shown {
                unsafe { ShowWindow(self.hwnd, SW_HIDE) };
                self.shown = false;
            }
            self.fade = Fade::default();
            self.place = None;
            return;
        };
        self.fade.set(true);
        let moved = Some(place) != self.place;
        self.place = Some(place);
        if moved {
            self.last_key = None;
        }
        // 1초마다 불려도, 자리가 그대로이고 이미 맨 위(자식 창)면 창을 건드리지 않음.
        // "항상 위" 창(자식 창을 못 만든 경우)은 다른 항상 위 창에 가려질 수 있어서 매번 맨 위로 다시 올림
        let on_top = self.child && unsafe { GetWindow(self.taskbar, GW_CHILD) } == self.hwnd;
        if moved || !self.shown || !on_top {
            unsafe {
                if self.child {
                    // 작업 표시줄 안 좌표로. 형제 창(작업 표시줄 버튼을 그리는 XAML 창 등) 맨 위에 둠
                    let mut at = POINT { x: place.x, y: place.y };
                    ScreenToClient(self.taskbar, &mut at);
                    SetWindowPos(self.hwnd, HWND_TOP, at.x, at.y, place.w, place.h, SWP_NOACTIVATE);
                } else {
                    SetWindowPos(self.hwnd, HWND_TOPMOST, place.x, place.y, place.w, place.h, SWP_NOACTIVATE);
                }
            }
        }
        // 내용이 바뀌면 update()가 그림. 여기서는 자리를 옮겼거나 처음 보일 때만
        if moved || !self.shown {
            self.paint();
        }
        if !self.shown {
            unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
            self.shown = true;
        }
    }

    fn compute_place(&self, content: &Content) -> Spot {
        if content.sections.is_empty() && content.rabbit.is_none() {
            return Spot::Off; // 등록한 계정이 없거나 모두 꺼 둠
        }
        let tb = self.taskbar;
        if tb.is_null() || unsafe { IsWindow(tb) } == 0 || unsafe { IsWindowVisible(tb) } == 0 {
            return Spot::Off;
        }
        let Some(r) = win::window_rect(tb) else { return Spot::Off };
        let (tb_w, tb_h) = (r.right - r.left, r.bottom - r.top);
        if tb_w < tb_h || tb_h <= 0 {
            return Spot::Off; // 세로 작업 표시줄은 지원 안 함
        }
        let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if unsafe { GetMonitorInfoW(MonitorFromWindow(tb, MONITOR_DEFAULTTONEAREST), &mut mi) } == 0 {
            return Spot::Off;
        }
        // 자식 창은 작업 표시줄과 같이 움직이고 같이 가려지므로 자동 숨김·전체 화면을 따로 판단하지 않음
        if !self.child {
            let mon = mi.rcMonitor;
            let visible_h = r.bottom.min(mon.bottom) - r.top.max(mon.top);
            if (visible_h as f32) < tb_h as f32 * 0.9 {
                return Spot::Off; // 자동 숨김으로 내려가 있음
            }
            if fullscreen_app(&mon, self.hwnd) {
                return Spot::Off;
            }
        }
        let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(tb) };
        let scale = if dpi > 0 { dpi } else { win::taskbar_dpi() } as f32 / 96.0;
        let px = |v: f32| (v * scale).round() as i32;
        let full_w = px(self.width_for(content, Fit::Full));
        let compact_w = px(self.width_for(content, Fit::Compact));
        let short_w = px(self.width_for(content, Fit::Short));
        let margin = px(MARGIN);

        let child = |class: &str| unsafe {
            win::window_rect(FindWindowExW(tb, std::ptr::null_mut(), win::wide(class).as_ptr(), std::ptr::null()))
        };
        // 앱 버튼 영역: 주 작업 표시줄은 ReBarWindow32, 보조 작업 표시줄은 WorkerW
        let tasks = child("ReBarWindow32").or_else(|| child("WorkerW")).filter(|t| t.right > t.left);
        let start = child("Start");
        let tasks_left = [tasks, start].iter().flatten().map(|r| r.left).min().unwrap_or(r.left);
        // Windows 11은 버튼을 XAML로 그려 예전 창 위치가 실제와 다를 수 있음 → UI 자동화로 읽은 실제 끝을 우선
        let uia = crate::uia::get(tb as isize);
        let tasks_right = uia
            .and_then(|e| e.buttons_right)
            .map(|x| x.max(tasks.map(|t| t.right).unwrap_or(x)))
            .or(tasks.map(|x| x.right))
            .unwrap_or(r.left);

        let fit = |lo: i32, hi: i32, from_right: bool| -> Spot {
            let avail = hi - lo;
            // 실제로 남는 자리에 맞춰: 막대(켜 둔 경우) → 라벨+값 → 짧은 라벨+값 → 숨김
            let (need, fit) = if content.bars() && avail >= full_w {
                (full_w, Fit::Full)
            } else if avail >= compact_w {
                (compact_w, Fit::Compact)
            } else if avail >= short_w {
                (short_w, Fit::Short)
            } else {
                return Spot::NoRoom;
            };
            // 계정을 넘기는 동안만 사라지는 쪽이 잘리지 않게 넓은 쪽에 맞추고, 다 넘기면 내용만큼 (보이는 곳만 눌리게)
            let w = self.turn.as_ref().map_or(need, |t| need.max(t.place.w.min(avail)));
            let (x, dx) = if from_right { (hi - w, w - need) } else { (lo, 0) };
            Spot::At(Place { x, y: r.top, w, h: tb_h, scale, fit, need, dx })
        };

        match self.side {
            Side::Left => {
                let mut lo = r.left + margin;
                let (centered, widgets) = win::taskbar_layout_flags();
                if self.primary && centered && widgets {
                    lo += px(170.0); // 왼쪽 끝 날씨(위젯) 버튼 자리
                }
                fit(lo, tasks_left - margin, false)
            }
            Side::Right => {
                let tray_left = if self.primary {
                    // 알림 영역(^ 포함)의 왼쪽 끝
                    child("TrayNotifyWnd").filter(|n| n.right > n.left).map(|n| n.left).unwrap_or(r.right - px(260.0))
                } else {
                    // 보조 작업 표시줄엔 알림 영역이 없고 오른쪽 끝에 시계·알림 종이 있음 (실제 위치를 알면 그걸로)
                    uia.and_then(|e| e.tray_left).filter(|&x| x > r.left && x < r.right).unwrap_or(r.right - px(124.0))
                };
                fit((tasks_right + margin).max(r.left), tray_left - margin, true)
            }
        }
    }

    fn paint(&mut self) {
        let (Some(place), Some(content)) = (self.place, self.content.as_ref()) else { return };
        let progress = self.switch_progress();
        let step = progress.map(|t| (t * 1000.0) as u32);
        let turn = self.turn.as_ref().and_then(|t| motion::turn(t.start));
        let opacity = (self.fade.level() * 255.0).round() as u8;
        let step = (step, turn.map(|s| (s.into.1 * 1000.0) as u32), self.gear.shown().map(|(i, t)| (i, (t * 1000.0) as u32)), (self.dots.level() * 1000.0) as u32);
        let col: Vec<i32> = self.cols.iter().flatten().map(|c| (c.value * 10.0) as i32).collect();
        let key = hash_of(&(format!("{:?}", content), place.w, place.h, place.fit, step, &col, opacity));
        if Some(key) == self.last_key {
            return;
        }
        let content = content.clone();
        // 글자/막대/로고 레이아웃은 토끼 프레임과 따로 캐시
        let layout_key = content.rabbit.map(|_| hash_of(&(format!("{:?}{:?}", content.sections, content.ink), place.w, place.h, place.fit, step, &col)));
        let mut img = match (&self.layout, layout_key) {
            (Some((cached, img)), Some(key)) if *cached == key => img.clone(),
            _ => {
                let from = self.switch.as_ref().map(|s| s.from.clone());
                let tr = from.as_ref().zip(progress);
                let mut img = self.draw_layout(&content, &place, tr);
                if let Some((turn, step)) = self.turn.as_ref().zip(turn) {
                    img = turned(turn, &img, &place, step, content.ink);
                }
                self.layout = layout_key.map(|key| (key, img.clone()));
                img
            }
        };
        if let Some(pose) = content.rabbit {
            let size = ((24.0 * place.scale).round() as u32).min(place.h as u32 - 2);
            if self.rabbits.len() > 400 {
                self.rabbits.clear();
            }
            let mask = self.rabbits.entry((pose, size)).or_insert_with(|| rabbit::render(&pose, size));
            let x = (PAD * place.scale).round() as i32 + ((RABBIT_W - 4.0) * place.scale - size as f32).max(0.0) as i32 / 2;
            img.blend_mask(x, (place.h - size as i32) / 2, mask, size, size, content.ink, 255);
        }
        // 자식 창은 위치를 SetWindowPos로만 정함 (여기서는 그림만 바꿈)
        win::blit_layered(self.hwnd, (!self.child).then_some((place.x, place.y)), &img, opacity);
        self.last_key = Some(key);
    }

    /// 값들 중 가장 넓은 글자 너비 (논리 px)
    fn measure_col<'a>(&mut self, values: impl Iterator<Item = &'a str>, size: f32, scale: f32) -> f32 {
        let px = (size * scale).round() as i32;
        values.map(|v| self.text.measure(v, value_font(v, px)).0 as f32 / scale).fold(0.0, f32::max)
    }

    /// 값 칸 너비 (두 값과 간격을 더한 전체, 뒤의 값만) — 논리 px. `values`는 (글자 배율, 값)
    fn measure_pairs(&mut self, values: &[(f32, Values)], scale: f32) -> (f32, f32) {
        let (mut first, mut second) = (0.0f32, 0.0f32);
        for (zoom, (a, b)) in values {
            first = first.max(self.measure_col([a.as_str()].into_iter(), VALUE_PX * zoom, scale));
            second = second.max(self.measure_col(b.as_deref().into_iter(), SECOND_PX * zoom, scale));
        }
        (if second > 0.0 { first + SECOND_GAP + second } else { first }, second)
    }

    /// 한 줄의 값: 앞의 값, 둘 다 볼 때는 오른쪽 끝에 뒤의 값 (칸 너비 second_col)
    #[allow(clippy::too_many_arguments)]
    fn draw_values(&mut self, img: &mut Image, right: i32, y: i32, (first, second): &Values, old: Option<&Values>, t: Option<f32>, second_col: f32, (scale, zoom): (f32, f32), ink: Rgb) {
        let px = |v: f32| (v * scale).round() as i32;
        let slide = 7.0 * scale;
        let first_right = if second_col > 0.0 { right - px(second_col + SECOND_GAP) } else { right };
        self.draw_value(img, first_right, y, first, old.map(|o| o.0.as_str()), t, px(VALUE_PX * zoom), ink, 255, slide);
        if let Some(second) = second {
            // 하나만 보다가 둘 다로 바꾸면 뒤의 값은 빈 자리에서 올라옴
            self.draw_value(img, right, y, second, old.map(|o| o.1.as_deref().unwrap_or("")), t, px(SECOND_PX * zoom), ink, SECOND_ALPHA, slide);
        }
    }

    /// 값 글자. 전환 중이면 이전 값은 위로 빠지며 흐려지고, 새 값은 아래에서 올라오며 또렷해짐.
    #[allow(clippy::too_many_arguments)]
    fn draw_value(&mut self, img: &mut Image, right: i32, y: i32, val: &str, old: Option<&str>, t: Option<f32>, px: i32, ink: Rgb, alpha: u8, slide: f32) {
        match (old, t) {
            (Some(old), Some(t)) if old != val => {
                // 나가는 값이 먼저 출발하고, 들어오는 값이 살짝 늦게 따라옴 (겹침 최소화)
                let out = ease_out_cubic(t / 0.55);
                let inn = ease_out_cubic((t - 0.18) / 0.82);
                let a_out = ((1.0 - out) * alpha as f32).round() as u8;
                let a_in = (inn * alpha as f32).round() as u8;
                if a_out > 0 {
                    self.text.draw(img, right, y - (out * slide).round() as i32, old, value_font(old, px), ink, a_out, Align::Right);
                }
                if a_in > 0 {
                    self.text.draw(img, right, y + ((1.0 - inn) * slide).round() as i32, val, value_font(val, px), ink, a_in, Align::Right);
                }
            }
            _ => {
                self.text.draw(img, right, y, val, value_font(val, px), ink, alpha, Align::Right);
            }
        }
    }

    fn draw_layout(&mut self, content: &Content, place: &Place, tr: Option<(&OldValues, f32)>) -> Image {
        let s = place.scale;
        let px = |v: f32| (v * s).round() as i32;
        let (from, t) = (tr.map(|x| x.0), tr.map(|x| x.1));
        let mut img = Image::new(place.w as u32, place.h as u32);
        // 알파 1: 눈에는 안 보이지만 마우스는 받도록
        img.fill(content.ink, 1);
        self.logo_at.clear();
        let h = place.h;
        let mut x = place.dx as f32 / s + PAD + if content.rabbit.is_some() { RABBIT_W } else { 0.0 };
        if let Some(pages) = &content.pages {
            let dots = pages.dots(3.0, 10.0, 4.0, h as f64 / s as f64 - 10.0);
            let total = dots.last().map_or(0.0, |d| d.0 + d.1) as f32;
            for (i, (at, len)) in dots.into_iter().enumerate().filter(|_| self.dots.level() > 0.0) {
                let ((level, alpha), w, len) = (pages.dot(i), px(3.0).max(2) as u32, px(len as f32).max(2) as u32);
                let color = level.map_or(content.ink, |level| BAR_COLORS[level as usize]);
                let mask = crate::screen_widget::rounded(w, len, w.min(len) as f32 / 2.0, 0.0);
                img.blend_mask(px(x), h / 2 + px(at as f32 - total / 2.0), &mask, w, len, color, (alpha * self.dots.level() * 255.0) as u8);
            }
            x += PAGES_W;
        }
        for (i, sec) in content.sections.iter().enumerate() {
            if i > 0 {
                // 칸 사이 구분선
                let divider = if place.fit == Fit::Full { DIVIDER_W } else { COMPACT_DIVIDER };
                let dx = x + divider / 2.0;
                let line = vec![255u8; (px(1.0).max(1) * (h / 2)) as usize];
                img.blend_mask(px(dx), h / 4, &line, px(1.0).max(1) as u32, (h / 2) as u32, content.ink, 50);
                x += divider;
            }
            let x0 = px(x);
            if self.focus == sec.key {
                outline(&mut img, (x0 - px(5.0), px(3.0)), (px(self.sec_w(i, sec, place.fit) + 10.0), h - px(6.0)), s);
            }
            let logo_size = if place.fit == Fit::Full { px(18.0) } else { px(16.0) } as u32;
            let (top, color) = ((h - logo_size as i32) / 2, logos::brand_color(sec.id).unwrap_or(content.ink));
            self.logo_at.push((x0 - px(5.0), x0 + logo_size as i32 + px(5.0)));
            if let Some((_, t)) = self.gear.shown().filter(|g| g.0 == i) {
                let [logo, gear] = logos::gear_turn(sec.id, logo_size, t);
                img.blend_mask(x0, top, &logo, logo_size, logo_size, color, 255);
                img.blend_mask(x0, top, &gear, logo_size, logo_size, content.ink, 235);
            } else {
                let logo = self.logos.entry((sec.id, logo_size)).or_insert_with(|| logos::render(sec.id, logo_size));
                img.blend_mask(x0, top, logo, logo_size, logo_size, color, 255);
            }
            // 로그아웃된 계정: 그래프 대신 "로그인 필요" (설정 창의 빨간 안내와 같은 색)
            if let Some(note) = &sec.note {
                let tx = x + if place.fit == Fit::Full { LOGO_COL } else { COMPACT_LOGO };
                self.text.draw(&mut img, px(tx), h / 2, note, label_font(s), BAR_COLORS[2], 255, Align::Left);
                x += self.sec_w(i, sec, place.fit);
                continue;
            }

            let (zoom, widths) = (self.zoom(sec), self.cols[i].clone());
            let label = label_font(s * zoom);
            // 설정한 줄 수씩 열로 나눔 (넘치면 같은 칸의 다음 열)
            let mut next = x + if place.fit == Fit::Full { LOGO_COL } else { COMPACT_LOGO };
            for (ci, (chunk, column)) in sec.rows.chunks(sec.per_column()).zip(widths.chunks(sec.per_column())).enumerate() {
                let ys: Vec<i32> = match chunk.len() {
                    1 => vec![h / 2],
                    n => (0..n).map(|row| (h as f32 * row_center(n, row)).round() as i32).collect(),
                };
                let fit = sec.fit(chunk, place.fit);
                let (cx, col_w) = (next, self.column_w(i, ci, column, fit));
                next += col_w + if place.fit == Fit::Full { COL_GAP } else { COMPACT_COL_GAP };
                let (full, short) = (fit == Fit::Full, fit == Fit::Short);
                let (bar_x, bar_h) = (px(cx + label_span(self.label_w(i, ci, fit))), px(5.0 * zoom).max(3));
                let right = px(cx + col_w - if full { 2.0 } else { 0.0 });
                for ((y, row), cols) in ys.iter().zip(chunk).zip(column) {
                    if self.focus.strip_prefix(&sec.key).and_then(|k| k.strip_prefix(':')) == Some(&row.key) {
                        // 줄 사이를 넘지 않게
                        let half = ((h as f32 * if chunk.len() < 2 { 0.5 } else { row_center(chunk.len(), 1) - row_center(chunk.len(), 0) }) / 2.0).min(13.0 * s) as i32;
                        outline(&mut img, (px(cx - 5.0), y - half), (px(col_w + 10.0), 2 * half), s);
                    }
                    let ink = sec.ink_of(row).unwrap_or(content.ink);
                    // 아주 좁으면 5h·7d 짧은 라벨
                    let text = if short { short_label(&row.key) } else { row.label.clone() };
                    self.text.draw(&mut img, px(cx), *y, &text, label, ink, 235, Align::Left);
                    if full && sec.look_of(row).bars {
                        let bar_w = px(cols.bar(column));
                        let track = bar_mask(bar_w as u32, bar_h as u32, bar_w as u32);
                        img.blend_mask(bar_x, y - bar_h / 2, &track, bar_w as u32, bar_h as u32, content.ink, 55);
                        // 남은 양 기준이면 막대가 줄어드는 방향 (색은 사용량 기준 그대로)
                        let shown = if row.left { (1.0 - row.ratio).max(0.0) } else { row.ratio };
                        if row.known && shown > 0.0 {
                            let fill_w = ((bar_w as f64 * shown.min(1.0)).round() as u32).max(bar_h as u32);
                            let fill = bar_mask(bar_w as u32, bar_h as u32, fill_w);
                            img.blend_mask(bar_x, y - bar_h / 2, &fill, bar_w as u32, bar_h as u32, BAR_COLORS[texts::level(row.ratio) as usize], 255);
                        }
                    }
                    let old = from.and_then(|f| f.get(&(i, row.key.clone())));
                    let second_col = if short { cols.short_second } else { cols.second };
                    self.draw_values(&mut img, right, *y, &row.shown(short), old, t, second_col, (s, zoom), ink);
                }
            }
            x += self.sec_w(i, sec, place.fit);
        }
        img
    }
}

/// 계정을 넘기는 한 장면: 점은 제자리에서, 로고와 그래프는 위로 밀리며 바뀜. 모양을 바꿀 때는 전체가 제자리에서 섞임
fn turned(old: &Turn, new: &Image, place: &Place, step: Step, ink: Rgb) -> Image {
    let mut img = Image::new(new.w, new.h);
    img.fill(ink, 1);
    for (src, from, (slide, alpha), dots) in [(&old.img, &old.place, step.out, 1.0 - step.into.1), (new, place, step.into, step.into.1)] {
        let x = from.x - place.x;
        if !old.slide {
            img.add(src, (x, 0), 0..src.w as i32, dots);
            continue;
        }
        let split = from.dx + ((PAD + PAGES_W) * from.scale).round() as i32;
        img.add(src, (x, 0), 0..split, dots);
        img.add(src, (x, (slide * motion::SLIDE * from.scale).round() as i32), split..src.w as i32, alpha);
    }
    img
}

/// 디자인 확인용: 창 없이 위젯 이미지를 그림
/// level: 0 넓음(막대), 1 좁음(라벨+값), 2 아주 좁음(짧은 라벨+값)
pub fn preview(content: &Content, scale: f32, height: i32, level: u8) -> Image {
    preview_switch(content, scale, height, level, None)
}

/// 디자인 확인용: 퍼센트 ↔ 남은 시간 전환의 한 장면 (from: (칸, 그래프 key) → 이전 값, t: 0..1)
pub fn preview_switch(content: &Content, scale: f32, height: i32, level: u8, tr: Option<(&OldValues, f32)>) -> Image {
    draw_preview(content, scale, height, level, tr, "")
}

fn draw_preview(content: &Content, scale: f32, height: i32, level: u8, tr: Option<(&OldValues, f32)>, focus: &str) -> Image {
    let mut w = Widget::new(std::ptr::null_mut(), std::ptr::null_mut(), false, true);
    w.focus = focus.into();
    w.height = height as f32 / scale;
    w.labels = w.measure_labels(content, scale);
    w.note_w = w.measure_notes(content, scale);
    w.cols = w.measure_cols(content, scale);
    if let Some((from, t)) = tr {
        for (i, s) in content.sections.iter().enumerate() {
            let old: Vec<_> = from.iter().filter(|((at, _), _)| *at == i).map(|(_, v)| (w.zoom(s), v.clone())).collect();
            let old = w.measure_pairs(&old, scale).0;
            for cols in &mut w.cols[i] {
                cols.value = old + (cols.value - old) * ease_out_cubic(t / 0.75);
            }
        }
    }
    let fit = match level {
        0 => Fit::Full,
        1 => Fit::Compact,
        _ => Fit::Short,
    };
    let width = (w.width_for(content, fit) * scale).round() as i32;
    let place = Place { x: 0, y: 0, w: width, h: height, scale, fit, need: width, dx: 0 };
    let mut img = w.draw_layout(content, &place, tr);
    if let Some(pose) = content.rabbit {
        let size = ((24.0 * scale).round() as u32).min(height as u32 - 2);
        let mask = rabbit::render(&pose, size);
        img.blend_mask((PAD * scale).round() as i32, (height - size as i32) / 2, &mask, size, size, content.ink, 255);
    }
    img
}

/// 설정 창에 보낼 위젯 미리 보기: 지금 설정대로 그린 그림을 배경 없이 프리멀티플라이드 RGBA(base64)로.
/// 작업 표시줄 색은 설정 창이 칠함 (위젯을 꺼 흐리게 보일 때 그림 배경이 겹쳐 진해지지 않게). {w, h, scale, light, rgba}
pub fn preview_json(content: &Content, scale: f32, light: bool, focus: &str) -> serde_json::Value {
    let height = (48.0 * scale).round() as i32;
    image_json(&draw_preview(content, scale, height, if content.bars() { 0 } else { 1 }, None, focus), scale, Paper::plain(light))
}

/// 설정 창 미리 보기에서 고른 계정·그래프의 테두리
pub(crate) fn outline(img: &mut Image, (x, y): (i32, i32), (w, h): (i32, i32), scale: f32) {
    let (w, h, line, radius) = (w.max(1) as u32, h.max(1) as u32, (1.5 * scale).max(1.0), 5.0 * scale);
    let mut ring = crate::screen_widget::rounded(w, h, radius, 0.0);
    let inside = crate::screen_widget::rounded(w, h, radius, line);
    ring.iter_mut().zip(inside).for_each(|(a, b)| *a = a.saturating_sub(b));
    img.blend_mask(x, y, &ring, w, h, FOCUS, 255);
}

/// `paper`는 위젯 바탕 (설정 창이 글자 색이 잘 보이는지 확인)
pub fn image_json(img: &Image, scale: f32, paper: Paper) -> serde_json::Value {
    let rgba: Vec<u8> = img.px.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    serde_json::json!({ "w": img.w, "h": img.h, "scale": scale, "light": paper.light, "back": paper.hex(), "rgba": usagi_core::b64::encode(&rgba) })
}

fn label_font(scale: f32) -> FontSpec {
    FontSpec { px: (12.0 * scale).round() as i32, weight: 700, face: "Malgun Gothic" }
}

/// 값 글꼴: 숫자·%는 Segoe UI, 한글이 섞인 남은 시간(6일 23시간)은 라벨과 같은 맑은 고딕 굵게
/// (Segoe UI로 그리면 한글만 가는 대체 글꼴로 나와 굵기가 섞여 보임)
pub(crate) fn value_font(text: &str, px: i32) -> FontSpec {
    if text.is_ascii() {
        FontSpec::value(px)
    } else {
        FontSpec { px, weight: 700, face: "Malgun Gothic" }
    }
}

/// 둥근 끝 막대 마스크 (w x h 캔버스에 왼쪽부터 fill_w 만큼)
pub(crate) fn bar_mask(w: u32, h: u32, fill_w: u32) -> Vec<u8> {
    let Some(mut pm) = Pixmap::new(w.max(1), h.max(1)) else { return vec![0; (w * h) as usize] };
    let r = h as f32 / 2.0;
    let mut pb = PathBuilder::new();
    pb.move_to(r, r);
    pb.line_to((fill_w as f32 - r).max(r + 0.01), r);
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.anti_alias = true;
        paint.set_color_rgba8(255, 255, 255, 255);
        let stroke = Stroke { width: h as f32, line_cap: LineCap::Round, ..Default::default() };
        pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
    pm.data().chunks_exact(4).map(|p| p[3]).collect()
}

/// 이 모니터에서 전체 화면 앱(영상·게임·발표)이 앞에 있는지.
///
/// `SHQueryUserNotificationState`의 QUNS_BUSY는 쓰지 않음: 화면 전체를 덮는 투명·클릭 통과 오버레이
/// (녹화·게임 오버레이, 데스크톱 펫, 원격 제어 테두리 등)만 떠 있어도 BUSY가 되고, 모니터 구분도 없어서
/// 모든 모니터의 위젯이 사라졌음. 그래서 앞 창이 이 모니터를 덮는지로 판단하고, 클릭 통과 창은 무시.
fn fullscreen_app(mon: &RECT, own: HWND) -> bool {
    let mut state: QUERY_USER_NOTIFICATION_STATE = 0;
    if unsafe { SHQueryUserNotificationState(&mut state) } == 0 && matches!(state, QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE) {
        return true;
    }
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_null() || fg == own {
        return false;
    }
    if matches!(win::class_name(fg).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
        return false;
    }
    let ex = unsafe { GetWindowLongPtrW(fg, GWL_EXSTYLE) } as u32;
    if ex & WS_EX_TRANSPARENT != 0 {
        return false; // 클릭 통과 오버레이
    }
    win::window_rect(fg).is_some_and(|r| r.left <= mon.left && r.top <= mon.top && r.right >= mon.right && r.bottom >= mon.bottom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_reaches_huge_and_ordinary_targets() {
        let k = 1.0 - (-0.015f64 / EASE_TAU).exp();
        for target in [0.5, 1.0, 7e13, 1e300, f64::MAX] {
            let mut cur = 0.0;
            let steps = (0..10_000).position(|_| {
                cur = ease(cur, target, k);
                cur == target
            });
            assert!(steps.is_some_and(|n| n < 1000), "{target}: {steps:?}");
        }
    }

    fn row(label: &str, value: &str, ratio: f64) -> Row {
        Row { key: label.into(), label: label.into(), value: value.into(), ratio, known: true, left: false, percent: false, second: None, short: None, own: None }
    }

    fn content(sections: Vec<Vec<Row>>) -> Content {
        let section = |(i, rows): (usize, Vec<Row>)| Section { id: ProviderId::Claude, key: format!("claude-{i}"), rows, note: None, ink: None, look: Look { show: Show::Time, ..Look::default() } };
        Content { sections: sections.into_iter().enumerate().map(section).collect(), pages: None, across: false, rabbit: None, ink: (255, 255, 255) }
    }

    /// 모든 계정의 모양을 바꾼 내용
    fn with(mut c: Content, change: impl Fn(&mut Look)) -> Content {
        c.sections.iter_mut().for_each(|s| change(&mut s.look));
        c
    }

    #[test]
    fn accounts_with_the_same_values_have_the_same_bars() {
        let percent = |value: &str| Row { percent: true, ..row("5시간", value, 0.5) };
        let mut c = content(vec![vec![row("5시간", "23시간 59분", 0.5)], vec![row("5시간", "5분", 0.5)], vec![percent("7%")], vec![percent("100%")], vec![row("5시간", "5분", 0.5)]]);
        c.sections[2].look.show = Show::Percent;
        c.sections[3].look.show = Show::Percent;
        c.sections[4].look.bar_px = Some(200.0);
        let mut w = Widget::new(std::ptr::null_mut(), std::ptr::null_mut(), false, true);
        let bars: Vec<f32> = w.measure_cols(&c, 1.0).iter().map(|s| s[0].bar(s)).collect();
        assert_eq!((bars[0], bars[2]), (bars[1], bars[3]));
        assert!(bars[2] > bars[0], "퍼센트는 글자가 짧은 만큼 막대가 김");
        assert!(bars[4] > 190.0 && bars[0] < 130.0, "막대 길이를 따로 정한 계정만");
    }

    #[test]
    fn an_account_can_drop_its_bars_or_stack_its_graphs_alone() {
        let graphs = || (0..4).map(|i| row(&format!("그래프{i}"), "2시간 13분", 0.5)).collect::<Vec<_>>();
        let width = |change: &dyn Fn(&mut Look)| {
            let mut c = content(vec![graphs(), graphs()]);
            change(&mut c.sections[1].look);
            preview(&c, 1.0, 48, 0).w
        };
        let same = width(&|_| {});
        assert!(width(&|l| l.bars = false) < same && width(&|l| l.lines = 4) < same && width(&|l| l.lines = 1) > same);
    }

    #[test]
    fn a_graph_can_look_different_from_the_rest_of_its_account() {
        let graphs = |own: Option<Look>| vec![row("5시간", "2시간 13분", 0.5), Row { own: own.map(|l| (l, None)), ..row("주간", "2시간 13분", 0.5) }];
        let look = Look { show: Show::Time, ..Look::default() };
        let mut w = Widget::new(std::ptr::null_mut(), std::ptr::null_mut(), false, true);
        let mut bars = |own: Look| { let cols = w.measure_cols(&content(vec![graphs(Some(own))]), 1.0).remove(0); (cols[0].bar(&cols), cols[1].bar(&cols)) };
        let same = bars(look);
        assert_eq!(same.0, same.1);
        let mixed = bars(Look { show: Show::Both { time_first: true }, ..look });
        assert_eq!(mixed.0, mixed.1, "표시 값이 달라도 같은 길이");
        let default = bar_range().1;
        let longer = bars(Look { bar_px: Some(default as f64 + 40.0), ..look });
        assert!((longer.1 - longer.0 - 40.0).abs() < 2.0, "정한 길이의 차이만큼: {longer:?}");
        let width = |sections| preview(&content(sections), 1.0, 48, 0).w;
        let (plain, none) = (width(vec![graphs(None)]), Look { bars: false, ..look });
        assert_eq!(width(vec![graphs(Some(none))]), plain, "같은 열에 막대가 있으면 너비는 그대로");
        let all_off = graphs(None).into_iter().map(|r| Row { own: Some((none, None)), ..r }).collect();
        assert!(width(vec![all_off]) < plain, "열의 막대를 모두 끄면 좁아짐");
    }

    #[test]
    fn a_logo_that_lands_under_a_resting_mouse_stays_a_logo() {
        let mut w = Widget::new(std::ptr::null_mut(), std::ptr::null_mut(), false, true);
        w.place = Some(Place { x: 100, y: 0, w: 300, h: 48, scale: 1.0, fit: Fit::Full, need: 300, dx: 0 });
        w.logo_at = vec![(12, 40)];
        assert!(w.hover(Some((20, 20))) && w.on_gear());
        assert!(w.hover(None) && !w.on_gear());
        // 계정을 넘기려고 누른 뒤 손이 흔들린 것
        w.press((20, 20));
        assert!(!w.hover(Some((23, 18))) && !w.on_gear());
        assert!(w.hover(Some((35, 20))) && w.on_gear(), "벗어났으면 톱니바퀴");
    }

    #[test]
    fn account_dots_show_only_under_the_mouse() {
        let mut w = Widget::new(std::ptr::null_mut(), std::ptr::null_mut(), false, true);
        let place = Place { x: 100, y: 0, w: 300, h: 48, scale: 1.0, fit: Fit::Full, need: 300, dx: 0 };
        w.place = Some(place);
        let mut c = content(vec![vec![row("5시간", "2시간 13분", 0.5)]]);
        w.content = Some(c.clone());
        assert!(!w.hover(Some((90, 20))) && !w.hovered(), "모두 볼 때는 점 없음");
        c.pages = Some(Pages { current: 0, name: String::new(), levels: vec![Some(1), Some(2)] });
        w.content = Some(c.clone());
        (w.labels, w.note_w, w.cols) = (w.measure_labels(&c, 1.0), w.measure_notes(&c, 1.0), w.measure_cols(&c, 1.0));
        let plain = w.draw_layout(&c, &place, None).px;
        assert!(w.hover(Some((90, 20))) && w.hovered() && w.animating() && !w.hover(Some((91, 20))));
        std::thread::sleep(std::time::Duration::from_millis(200));
        w.dots.tick();
        assert!(!w.animating() && w.draw_layout(&c, &place, None).px != plain);
        assert!(w.hover(None) && !w.hovered());
        std::thread::sleep(std::time::Duration::from_millis(200));
        w.dots.tick();
        assert!(w.draw_layout(&c, &place, None).px == plain);
    }

    #[test]
    fn a_long_label_widens_only_its_own_column() {
        let short = || vec![row("5시간", "2시간 13분", 0.5), row("주간", "6일 23시간", 0.5)];
        let long = || vec![row("Claude·GPT 5시간", "2시간 13분", 0.5), row("Claude·GPT 주간", "6일 23시간", 0.5)];
        let width = |sections, level| preview(&content(sections), 1.0, 48, level).w as i32;
        for level in [0u8, 1] {
            let (one, two, three) = (width(vec![short()], level), width(vec![short(), short()], level), width(vec![short(), short(), long()], level));
            let grown = width(vec![long()], level) - one;
            assert!(grown > 20, "긴 라벨은 자기 열을 넓힘 ({grown})");
            let plain = two + (two - one);
            assert!((three - plain - grown).abs() <= 2, "다른 열은 그대로: {three} = {plain} + {grown}");
        }
    }

    #[test]
    fn rows_never_touch_however_many_are_stacked() {
        for height in [30.0f32, 40.0, 48.0, 72.0] {
            for rows in 3..=usagi_core::widget_graphs::MAX_LINES {
                let pitch = (row_center(rows, 1) - row_center(rows, 0)) * height;
                assert!(VALUE_PX * rows_zoom(rows, height) < pitch, "{rows}줄 {height}px");
                assert!((row_center(rows, rows - 1) + row_center(rows, 0) - 1.0).abs() < 0.001, "위아래 여백이 같음");
            }
        }
        // 많이 쌓은 계정만 작아지고, 쌓을수록 위젯이 좁아짐
        let graphs = |n: usize| (0..n).map(|i| row(&format!("그래프{i}"), "2시간 13분", 0.5)).collect::<Vec<_>>();
        let width = |lines| preview(&with(content(vec![graphs(6), graphs(1)]), |l| l.lines = lines), 1.0, 48, 0).w;
        assert!(width(1) > width(2) && width(2) > width(3) && width(3) > width(6));
    }

    #[test]
    fn dots_take_the_same_room_whichever_account_is_shown() {
        let one = |pages| preview(&Content { pages, ..content(vec![vec![row("5시간", "2시간 13분", 0.5)]]) }, 1.0, 48, 0).w as f32;
        let paged = |current| one(Some(Pages { current, name: String::new(), levels: vec![Some(0), None, Some(2)] }));
        assert_eq!((paged(0) - one(None), paged(2)), (PAGES_W, paged(0)));
    }

    /// 화면 밖에 둔 작업 표시줄 모양 창
    fn far_taskbar(width: i32) -> HWND {
        let bar = unsafe {
            let (class, style) = (win::wide("STATIC"), WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE);
            CreateWindowExW(style, class.as_ptr(), std::ptr::null(), WS_POPUP, -30000, -30000, width, 48, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null())
        };
        assert!(!bar.is_null());
        unsafe { ShowWindow(bar, SW_SHOWNOACTIVATE) };
        bar
    }

    #[test]
    fn a_shorter_account_takes_only_its_own_width() {
        let bar = far_taskbar(3000);
        let mut w = Widget::new(std::ptr::null_mut(), bar, true, false);
        let mut show = |current: usize, graphs: usize| {
            let mut c = content(vec![(0..graphs).map(|i| row(&format!("그래프{i}"), "2시간 13분", 0.5)).collect()]);
            c.sections[0].key = format!("account-{current}");
            c.pages = Some(Pages { current, name: String::new(), levels: vec![Some(0); 2] });
            w.update(c);
            w.place.map(|p| (p.w, p.need, p.x + p.w)).unwrap()
        };
        let (long, _, right) = show(0, 4);
        let (held, short, _) = show(1, 1);
        assert!(short < long && held == long, "넘기는 동안은 사라지는 쪽이 잘리지 않게: {held} {short} {long}");
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(show(1, 1), (short, short, right), "다 넘기면 보이는 만큼만, 오른쪽 끝은 그대로");
        unsafe { DestroyWindow(bar) };
    }

    #[test]
    fn a_narrow_taskbar_reports_how_much_the_widget_shrank() {
        // 화면 밖에 둔 작업 표시줄 모양 창에서 폭만 바꿔 봄 (보조 작업 표시줄: 오른쪽 끝 시계 자리를 뺀 만큼이 위젯 자리)
        let bar = far_taskbar(900);
        let mut w = Widget::new(std::ptr::null_mut(), bar, true, false);
        let shown = content(vec![vec![row("5시간", "2시간 13분", 0.5), row("주간", "6일 23시간", 0.5)]]);
        let mut at = |width: f32, bars: bool| {
            let scale = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(bar) } as f32 / 96.0;
            unsafe { SetWindowPos(bar, std::ptr::null_mut(), -30000, -30000, (width * scale) as i32, (48.0 * scale) as i32, SWP_NOACTIVATE | SWP_NOZORDER) };
            w.update(with(shown.clone(), |l| l.bars = bars));
            w.reposition();
            w.squeeze()
        };
        assert_eq!(at(900.0, true), Squeeze::None);
        assert_eq!(at(336.0, true), Squeeze::NoBars);
        assert_eq!(at(336.0, false), Squeeze::None, "막대를 꺼 두었으면 줄어든 것이 아님");
        assert_eq!(at(160.0, true), Squeeze::Hidden);
        w.enabled = false;
        w.reposition();
        assert_eq!(w.squeeze(), Squeeze::None, "꺼 둔 위젯");
        unsafe { DestroyWindow(bar) };
    }

    #[test]
    fn bar_can_be_set_shorter_than_the_default() {
        let (min, default, max) = bar_range();
        assert!(min < default && default < max, "{min} {default} {max}");
        let shown = content(vec![vec![row("5시간", "2시간 13분", 0.5)]]);
        let width = |bar: Option<f32>| preview(&with(shown.clone(), |l| l.bar_px = bar.map(f64::from)), 1.0, 48, 0).w as f32;
        assert!((width(None) - width(Some(min)) - (default - min)).abs() <= 1.0, "줄인 만큼 위젯도 좁아짐");
        assert_eq!(width(Some(min)), width(Some(0.0)));
    }

    #[test]
    fn bar_is_filled_when_only_the_reset_time_is_unknown() {
        // 초록(여유) 막대 픽셀 수. 그림은 BGRA
        let green = |r: Row| {
            let (cr, cg, cb) = BAR_COLORS[0];
            preview(&content(vec![vec![r]]), 1.0, 48, 0).px.chunks_exact(4).filter(|p| p[..3] == [cb, cg, cr]).count()
        };
        assert!(green(row("5시간", "–", 0.4)) > 20, "사용량을 알면 채움");
        assert_eq!(green(Row { known: false, ..row("5시간", "–", 0.0) }), 0);
        assert_eq!(green(Row { known: false, left: true, ..row("5시간", "–", 0.0) }), 0, "모르는 값은 남은 양 기준이어도 비움");
    }
}
