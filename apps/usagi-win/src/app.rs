//! usAgI Windows 앱: 숨은 호스트 창(타이머·트레이 콜백) + 작업 표시줄 위젯(모니터별) + 설정 창.
//!
//! 모든 창이 하나의 WndProc을 쓰고, 상태는 GUI 스레드의 `APP`에 있습니다.
//! 메뉴처럼 메시지 루프를 도는 호출 중에는 APP이 빌려져 있으므로
//! 그 사이 들어온 메시지는 기본 처리로 넘어갑니다 (타이머/스냅숏은 곧 다시 옴).

use crate::screen_widget::{Release as CardRelease, ScreenWidget, Zone};
use crate::settings::{self, SettingsWindow, WM_IPC};
use crate::tray::{Tray, WM_TRAY};
use crate::widget::{Content, Row, Section, Side, Squeeze, Widget};
use crate::win::{self, wide, Rgb};
use serde_json::json;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;
use usagi_core::animator::{Animator, Pose};
use usagi_core::config;
use usagi_core::controller::{Controller, Effect, HostInfo, Platform};
use usagi_core::engine::{Engine, Snapshot};
use usagi_core::texts::{self, ValueMode};
use usagi_core::ui::TextInk;
use usagi_core::update::Release;
use usagi_core::widget_graphs::{self, account_shown, graph_shown, Shown, Target};
use usagi_core::widget_look::{self, Look, Show};
use usagi_core::{rabbit, time};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Ole::OleInitialize;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// 테스트 빌드(mock)는 이름을 따로 써서 실제 usAgI와 같이 떠 있어도 서로 찾거나 막지 않음
#[cfg(not(feature = "mock"))]
const HOST_CLASS: &str = "usAgIHost";
#[cfg(not(feature = "mock"))]
const WIDGET_CLASS: &str = "usAgIWidget";
#[cfg(not(feature = "mock"))]
const INSTANCE_LOCK: &str = "Local\\usAgI-app";
#[cfg(feature = "mock")]
const HOST_CLASS: &str = "usAgIMockHost";
#[cfg(feature = "mock")]
const WIDGET_CLASS: &str = "usAgIMockWidget";
#[cfg(feature = "mock")]
const INSTANCE_LOCK: &str = "Local\\usAgI-mock";

const WM_SNAPSHOT: u32 = WM_APP + 10;
const WM_FOREGROUND: u32 = WM_APP + 12;
pub const WM_SHOW_SETTINGS: u32 = WM_APP + 13;
const WM_UPDATE: u32 = WM_APP + 14;

const TIMER_ANIM: usize = 10;
const TIMER_PLACE: usize = 11;
const TIMER_RECHECK: usize = 12;
const TIMER_RETRY_ADD: usize = 13;
const TIMER_STACK: usize = 14;
const FAST_FRAME_MS: u32 = 15;


static HOST: AtomicIsize = AtomicIsize::new(0);
static LATEST: Mutex<Option<Snapshot>> = Mutex::new(None);
/// 업데이트 백그라운드 작업 결과 (WM_UPDATE로 알림)
static UPDATE_EVENTS: Mutex<Vec<UpdateEvent>> = Mutex::new(Vec::new());

enum UpdateEvent {
    Checked(Result<Option<Release>, String>, bool),
    Downloaded(Release, Result<std::path::PathBuf, String>, bool),
}

fn post_update(host: isize, ev: UpdateEvent) {
    if let Ok(mut g) = UPDATE_EVENTS.lock() {
        g.push(ev);
    }
    unsafe { PostMessageW(host as HWND, WM_UPDATE, 0, 0) };
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn hash_of<T: Hash>(v: &T) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

struct App {
    host: HWND,
    tray: Tray,
    widgets: Vec<Widget>,
    /// 다른 창 위에 떠 있는 카드 (켰을 때만)
    screen: Option<ScreenWidget>,
    settings: Option<SettingsWindow>,
    /// 사용량·계정·로그인·업데이트·설정 화면 처리 (macOS와 같은 usagi-core 코드)
    ctl: Controller,
    anim: Animator,
    ink: Rgb,
    icon_size: u32,
    taskbar_created: u32,
    hook: HWINEVENTHOOK,
    taskbar_layout_hook: HWINEVENTHOOK,
    frame_ms: u32,
    last_control_tick: f64,
    /// 위젯 내용을 다시 계산해야 함 (사용량·설정이 바뀜). 아니면 1초에 한 번만.
    widget_dirty: bool,
    last_widget: f64,
    /// 설정 창에 마지막으로 보낸 위젯 미리 보기 (같으면 다시 보내지 않음). 0 = 보낸 적 없음
    preview_sent: std::cell::Cell<u64>,
    /// 설정 창에 마지막으로 보낸 위젯 자리 부족 상태
    squeeze_sent: std::cell::Cell<(Squeeze, bool)>,
}

impl App {
    // -------------------------------------------------------------- 설정값

    /// 그래프별 기준 (따로 정하지 않았으면 전체 기준)
    fn meter_left(&self, key: &str) -> bool {
        usagi_core::ui::meter_left(self.ctl.state(), key)
    }

    fn widget_on(&self) -> bool {
        self.ctl.state().pref_bool("widget", true)
    }

    fn side(&self) -> Side {
        if self.ctl.state().pref_str("side", "right") == "left" {
            Side::Left
        } else {
            Side::Right
        }
    }

    // -------------------------------------------------------------- 위젯 (모니터별)

    /// 설정한 모니터의 작업 표시줄마다 위젯 하나. 모니터가 빠지면 주 모니터로.
    fn sync_widgets(&mut self) {
        let bars = win::taskbars();
        let on = usagi_core::monitors::shown(&usagi_core::monitors::pref(self.ctl.state()), &bars.iter().map(|b| (b.device.as_str(), b.primary)).collect::<Vec<_>>());
        let targets: Vec<&win::Taskbar> = bars.iter().zip(on).filter(|(_, on)| *on).map(|(b, _)| b).collect();
        // 더는 대상이 아닌 위젯 정리. 자식 창은 탐색기가 다시 시작되면 옛 작업 표시줄과 함께 없어지므로 새로 만듦
        // (없어진 창의 번호가 다른 창에 다시 쓰였을 수 있어서 우리 위젯 창인지까지 확인)
        let own = |hwnd: HWND| unsafe { IsWindow(hwnd) } != 0 && win::class_name(hwnd) == WIDGET_CLASS;
        self.widgets.retain(|w| {
            let alive = own(w.hwnd);
            let keep = alive && targets.iter().any(|t| t.hwnd == w.taskbar);
            if !keep && alive {
                unsafe { DestroyWindow(w.hwnd) };
            }
            keep
        });
        for t in targets {
            if !self.widgets.iter().any(|w| w.taskbar == t.hwnd) {
                if let Some((hwnd, child)) = create_widget_window(t.hwnd) {
                    self.widgets.push(Widget::new(hwnd, t.hwnd, child, t.primary));
                    self.widget_dirty = true;
                }
            }
        }
        let (on, side) = (self.widget_on(), self.side());
        for w in &mut self.widgets {
            w.enabled = on;
            w.side = side;
            w.reposition();
        }
        // 왼쪽 배치는 시작 버튼 앞의 공간만 사용.
        let lookup = if on && matches!(side, Side::Right) {
            self.widgets.iter().map(|w| w.taskbar as isize).collect()
        } else {
            Vec::new()
        };
        crate::uia::set_taskbars(lookup);
        self.push_squeeze();
    }

    /// 화면 위젯을 켜고 끔
    fn sync_screen_widget(&mut self) {
        let on = usagi_core::screen_widget::enabled(self.ctl.state());
        // 끄면 서서히 사라진 뒤 tick에서 창을 없앰
        if on && self.screen.is_none() {
            let hwnd = create_popup("usAgI screen widget");
            self.screen = (!hwnd.is_null()).then(|| ScreenWidget::new(hwnd));
            self.widget_dirty = true;
        }
        if let Some(w) = &mut self.screen {
            w.set_on(on);
            w.set_locked(usagi_core::screen_widget::locked(self.ctl.state()));
            w.replace();
        }
        self.sync_card_stack();
    }

    /// 앞 창이 설정 창이면 화면 위젯이 그 뒤로, 다른 창이면 다시 항상 위
    fn sync_card_stack(&mut self) {
        let Some(card) = &mut self.screen else { return };
        let (front, mut pid) = (unsafe { GetForegroundWindow() }, 0);
        unsafe { GetWindowThreadProcessId(front, &mut pid) };
        card.set_under(if self.settings.as_ref().is_some_and(|s| s.pid() == pid) { front } else { null_mut() });
    }

    fn settle_card(&self) {
        if let Some(card) = &self.screen {
            card.settle();
        }
    }

    fn reposition_widgets(&mut self) {
        for w in &mut self.widgets {
            w.reposition();
        }
        self.push_squeeze();
    }

    /// 작업 표시줄 자리가 모자라 줄어든 정도 (여러 모니터면 가장 많이 줄어든 쪽), 일부 모니터만 그런지
    fn squeeze(&self) -> (Squeeze, bool) {
        let worst = self.widgets.iter().map(Widget::squeeze).max().unwrap_or_default();
        (worst, self.widgets.iter().any(|w| w.squeeze() != worst))
    }

    /// 위젯 설정을 보는 동안 자리 부족 상태가 바뀌면 안내만 다시 보냄
    fn push_squeeze(&self) {
        let now = self.squeeze();
        if now == self.squeeze_sent.get() || self.ctl.preview_target() != Some(Target::Bar) {
            return;
        }
        if let (Some(settings), Some(preview)) = (&self.settings, self.widget_preview()) {
            settings.push(json!({ "widgetPreviewOnly": preview }).to_string());
        }
    }

    // -------------------------------------------------------------- 그리기

    /// 위젯에 보일 내용: 계정마다 이 위젯에 넣은 그래프의 라벨·값·비율
    fn widget_sections(&self, target: Target, now: f64) -> Vec<Section> {
        self
            .ctl
            .snap
            .as_ref()
            .map(|s| {
                s.visible()
                    .filter(|p| !p.meters.is_empty() || s.logged_out(&p.account_id) || p.trouble.is_some())
                    // 이 위젯에서 그래프를 모두 뺀 계정은 로그인 필요·연결 오류도 표시하지 않음
                    .filter(|p| account_shown(self.ctl.state(), target, &p.account_id, p.meters.iter().map(|m| m.label.as_str())) != Shown::None)
                    .map(|p| {
                        // 글자 색. Codex 대표 색은 흑백 로고라 작업 표시줄 밝기에 맞춘 색 (기본과 같음)
                        let color = |look: Look| match look.ink {
                            TextInk::Plain => None,
                            TextInk::Brand => usagi_core::logos::brand_color(p.id),
                            TextInk::Custom(r, g, b) => Some((r, g, b)),
                        };
                        let look = widget_look::account(self.ctl.widget_state(), target, &p.account_id);
                        let ink = color(look);
                        // 로그아웃: 예전 값 대신 "로그인 필요"
                        if s.logged_out(&p.account_id) {
                            return Section { id: p.id, key: p.account_id.clone(), rows: Vec::new(), note: Some(texts::login_needed().into()), ink, look };
                        }
                        // 마지막 확인 실패: 예전 값 대신 "연결 오류" 등
                        if let Some(trouble) = p.trouble {
                            return Section { id: p.id, key: p.account_id.clone(), rows: Vec::new(), note: Some(trouble.text().into()), ink, look };
                        }
                        let rows: Vec<Row> = p
                            .meters
                            .iter()
                            .filter(|m| graph_shown(self.ctl.state(), target, &usagi_core::engine::alert_key(&p.account_id, &m.label)))
                            .map(|m| {
                                let key = usagi_core::engine::alert_key(&p.account_id, &m.label);
                                let left = self.meter_left(&key);
                                let own = widget_look::graph(self.ctl.widget_state(), target, &key).map(|look| (look, color(look)));
                                let show = own.map_or(look, |o| o.0).show;
                                let percent = m.exact && !show.time_first();
                                let usage = texts::fmt_usage(m.ratio, left);
                                // 값을 모르면 "–" 하나만
                                let time = texts::meter_value(m, ValueMode::Remaining, now);
                                let (value, second) = if percent { (usage, time) } else { (time, usage) };
                                let second = (m.exact && matches!(show, Show::Both { .. })).then_some(second);
                                // 언어에 맞춘 화면 이름 (m.label은 저장 키 그대로 key로)
                                let label = texts::widget_row_label(p.id, &m.label);
                                let short = (show != Show::Percent)
                                    .then(|| m.resets_at.filter(|&r| m.exact && r > now).map(|r| texts::fmt_hm_short(r - now)))
                                    .flatten();
                                Row { key: m.label.clone(), label, value, ratio: if m.exact { m.ratio } else { 0.0 }, known: m.exact, left, percent, second, short, own }
                            })
                            .collect();
                        Section { id: p.id, key: p.account_id.clone(), rows, note: None, ink, look }
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 위젯 하나에 보일 내용 (하나씩 볼 때의 계정 목록 포함). `focus`는 설정 창 미리 보기에서 고른 계정
    fn widget_content(&self, target: Target, now: f64, focus: &str) -> Content {
        let mut sections = self.widget_sections(target, now);
        let accounts: Vec<_> = sections.iter().map(|s| (s.key.as_str(), s.level())).collect();
        let pages = widget_graphs::pages(self.ctl.state(), target, &accounts, focus);
        if let (Target::Bar, Some(pages)) = (target, &pages) {
            sections = vec![sections.swap_remove(pages.current)];
        }
        let ink = match target {
            Target::Bar => self.ink,
            Target::Screen if self.card_paper().light => win::INK_ON_LIGHT,
            Target::Screen => win::INK_ON_DARK,
        };
        Content { sections, pages, across: target == Target::Screen && usagi_core::screen_widget::across(self.ctl.state()), rabbit: None, ink }
    }

    /// 화면 위젯 바탕
    fn card_paper(&self) -> usagi_core::screen_widget::Paper {
        usagi_core::screen_widget::paper(self.ctl.widget_state(), win::taskbar_is_light())
    }

    /// 하나씩 보는 위젯을 다음 계정으로. 넘길 계정이 없으면 false
    fn turn_account(&mut self, target: Target) -> bool {
        let ids: Vec<String> = self.widget_sections(target, time::now()).into_iter().map(|s| s.key).collect();
        let fx = self.ctl.turn_account(target, &ids);
        let turned = !fx.is_empty();
        self.run(fx);
        turned
    }

    /// 하나씩 보는 화면 위젯에서 누른 아이콘의 계정으로
    fn go_to_account(&mut self, to: usize) {
        let ids: Vec<String> = self.widget_sections(Target::Screen, time::now()).into_iter().map(|s| s.key).collect();
        let fx = self.ctl.go_to_account(Target::Screen, &ids, to);
        self.run(fx);
    }

    /// 위젯 우클릭: 퍼센트 ↔ 남은 시간, 둘 다 보는 중이면 순서 바꾸기
    fn toggle_values(&mut self, target: Target) {
        let fx = self.ctl.toggle_mode(target);
        self.run(fx);
    }

    /// 설정 창에 보낼 위젯 미리 보기 그림과 실제 위젯의 자리 부족 상태
    fn widget_preview(&self) -> Option<serde_json::Value> {
        let mut preview = self.preview_image()?;
        let (squeeze, some) = self.squeeze();
        self.squeeze_sent.set((squeeze, some));
        preview["squeeze"] = json!(squeeze as u8);
        preview["squeezeSome"] = json!(some);
        Some(preview)
    }

    /// 설정 창에서 보고 있는 위젯의 미리 보기: 지금 계정·값·설정대로 그린 그림.
    /// 지난번에 보낸 것과 같으면 다시 보내지 않음 ({keep: true}), 보일 게 없으면 None
    fn preview_image(&self) -> Option<serde_json::Value> {
        let Some(target) = self.ctl.preview_target() else {
            self.preview_sent.set(0);
            return None;
        };
        let focus = self.ctl.preview_focus();
        let content = self.widget_content(target, time::now(), focus);
        if content.sections.is_empty() {
            self.preview_sent.set(0);
            return None;
        }
        // 크게 늘린 카드도 미리 보기 그림은 두 배까지만 (보이는 크기는 scale로 맞춤)
        let zoom = usagi_core::screen_widget::zoom(self.ctl.widget_state()) as f32;
        let (drawn, paper) = (zoom.min(2.0), self.card_paper());
        let scale = win::taskbar_dpi() as f32 / 96.0;
        let light = win::taskbar_is_light();
        let key = hash_of(&(format!("{target:?}{zoom}{focus}{content:?}{paper:?}"), light, (scale * 100.0) as i32)) | 1;
        if self.preview_sent.get() == key {
            return Some(json!({ "keep": true }));
        }
        self.preview_sent.set(key);
        let mut preview = match target {
            Target::Bar => crate::widget::preview_json(&content, scale, light, focus),
            Target::Screen => crate::widget::image_json(&crate::screen_widget::preview(&content, scale * drawn, paper, focus), scale * drawn / zoom, paper),
        };
        preview["target"] = json!(target.keys().name);
        Some(preview)
    }

    fn frame(&mut self) {
        let now = time::now();
        let pose = self.anim.frame(now);
        // 알림 영역 토끼: 로고 색 설정을 따름 (자동이면 작업 표시줄 색). 위젯 글자는 작업 표시줄 색(self.ink) 그대로
        let (size, tray_ink) = (self.icon_size, self.logo_ink());
        let key = hash_of(&(pose, tray_ink, size));
        self.tray.set_icon(key, || (rabbit::render(&pose, size), size, tray_ink));
        if !self.tray.is_added() {
            self.schedule_retry();
        }
        // 위젯: 값이 차오르는 중이거나 내용이 바뀌었을 때만 매 틱 다시 계산, 평소엔 1초에 한 번 (남은 시간 글자)
        let bar_on = self.widgets.iter().any(|w| w.enabled);
        let enabled = self.screen.is_some() || bar_on;
        let animating = self.animating();
        if enabled && (self.widget_dirty || animating || now - self.last_widget >= 1.0) {
            self.widget_dirty = false;
            self.last_widget = now;
            let bar = bar_on.then(|| self.widget_content(Target::Bar, now, ""));
            let card = self.screen.is_some().then(|| self.widget_content(Target::Screen, now, ""));
            if let Some(content) = bar {
                for w in self.widgets.iter_mut().filter(|w| w.enabled) {
                    w.update(content.clone());
                }
            }
            let paper = self.card_paper();
            if let (Some(w), Some(content)) = (&mut self.screen, card) {
                w.update(&content, self.ctl.widget_state(), paper);
                if let Some(spot) = w.take_pin() {
                    self.ctl.move_screen_widget(&spot);
                }
            }
            if let Some(w) = self.screen.take_if(|w| w.gone()) {
                unsafe { DestroyWindow(w.hwnd) };
            }
            self.push_squeeze();
        }
        for w in self.widgets.iter_mut().filter(|w| w.leaving()) {
            w.leave();
        }
        let frame_ms = if self.animating() {
            FAST_FRAME_MS
        } else {
            let control = if self.ctl.busy() { 0.2 } else { 1.0 };
            let widget = if enabled { self.last_widget + 1.0 - now } else { 1.0 };
            (self.anim.frame_delay(now).min(control).min(widget) * 1000.0).ceil().clamp(10.0, 1000.0) as u32
        };
        if frame_ms != self.frame_ms {
            self.frame_ms = frame_ms;
            unsafe { SetTimer(self.host, TIMER_ANIM, frame_ms, None) };
        }
    }

    fn animating(&self) -> bool {
        self.widgets.iter().any(|w| w.leaving() || w.enabled && w.animating()) || self.screen.as_ref().is_some_and(ScreenWidget::animating)
    }

    /// 알림: Windows 알림(토스트)으로, 설정에 따라 방해 금지 중에도 보이는 중요 알림. 안 되면 트레이 풍선.
    fn notify(&mut self, title: &str, message: &str) {
        let urgent = self.ctl.state().pref_bool("urgent", true);
        if crate::toast::show(title, message, urgent, (self.host, WM_SHOW_SETTINGS)).is_err() {
            self.tray.notify(title, message);
        }
    }

    // -------------------------------------------------------------- 컨트롤러가 시킨 일

    /// 사용량·설정이 바뀜 → 위젯을 바로 다시 그림
    fn redraw(&mut self) {
        self.widget_dirty = true;
        self.frame();
    }

    /// 끝내기: 메시지 루프 밖에서 창을 닫게 (APP을 빌린 채로 DestroyWindow하면 WM_DESTROY를 못 받음)
    fn quit(&self) {
        unsafe { PostMessageW(self.host, WM_CLOSE, 0, 0) };
    }

    /// 공통 컨트롤러(usagi-core)가 돌려준 일을 실행. 설정 화면은 마지막에 한 번만 다시 보냄.
    fn run(&mut self, effects: Vec<Effect>) {
        let mut queue: VecDeque<Effect> = effects.into();
        let mut push = false;
        while let Some(e) = queue.pop_front() {
            match e {
                Effect::Push => push = true,
                Effect::Redraw => self.redraw(),
                Effect::Preview => {
                    self.redraw();
                    if let Some(settings) = &self.settings {
                        if let Some(preview) = self.widget_preview().filter(|p| !p["keep"].as_bool().unwrap_or(false)) {
                            settings.push(json!({ "widgetPreviewOnly": preview }).to_string());
                        }
                    }
                }
                Effect::PlatformPref(key) => {
                    if matches!(key.as_str(), "widget" | "side" | "monitor") {
                        self.sync_widgets();
                    }
                    if matches!(key.as_str(), "widget" | "screenWidget") {
                        self.sync_screen_widget(); // "widget"은 설정 초기화 때도 옴
                    }
                    if key == "logo" {
                        // 알림 영역 토끼·풍선·알림 아이콘을 바로 새 색으로 (다음 틱을 기다리지 않음)
                        crate::toast::refresh_icon();
                        self.tray.set_balloon_icon(&rabbit::render(&Pose::default(), 64), 64, self.logo_ink());
                        self.frame();
                    }
                    if key == "locale" {
                        // 트레이 메뉴는 열 때마다 새로 만들고, 위젯은 뒤따르는 Redraw로 다시 그림. 툴팁만 여기서 바꿈
                        self.tray.set_tip(&texts::tooltip(self.ctl.snap.as_ref()));
                    }
                }
                Effect::Open(target) => shell_open(&target),
                Effect::OpenText(path) => shell_open(&path.to_string_lossy()),
                Effect::OpenNotifySettings => shell_open("ms-settings:notifications"),
                Effect::OpenAntigravity => {
                    if !usagi_core::antigravity::open_app() {
                        shell_open(usagi_core::antigravity::DOWNLOAD_URL);
                    }
                }
                Effect::Notify(title, body) => self.notify(&title, &body),
                Effect::SetAutostart(on) => {
                    // 테스트 빌드는 실제 앱의 자동 실행 등록을 바꾸지 않음
                    if cfg!(feature = "mock") {
                        self.ctl.set_error(usagi_core::tr!("테스트 빌드: 자동 실행 설정 안 함", "Test build: autostart is not changed"));
                    } else if let Err(error) = crate::autostart::set(on) {
                        self.ctl.set_error(error);
                    }
                }
                Effect::InstallCopy => {
                    if cfg!(feature = "mock") {
                        self.ctl.set_error(usagi_core::tr!("테스트 빌드: 설치 위치로 옮기지 않음", "Test build: not moved to the install folder"));
                    } else {
                        match crate::install::copy_and_restart() {
                            Ok(_) => {
                                self.quit();
                                return;
                            }
                            Err(error) => self.ctl.set_error(error),
                        }
                    }
                }
                Effect::CloseSettings => {
                    self.settings = None;
                    queue.extend(self.ctl.settings_closed());
                }
                Effect::Quit => {
                    self.quit();
                    return;
                }
                Effect::CheckUpdate { manual } => {
                    let host = self.host as isize;
                    std::thread::spawn(move || post_update(host, UpdateEvent::Checked(crate::updater::check(), manual)));
                }
                Effect::DownloadUpdate { release, install } => {
                    let host = self.host as isize;
                    std::thread::spawn(move || {
                        let r = crate::updater::download(&release);
                        post_update(host, UpdateEvent::Downloaded(release, r, install));
                    });
                }
                Effect::ApplyUpdate(staged) => match crate::updater::apply(&staged) {
                    Ok(()) => {
                        self.quit();
                        return;
                    }
                    Err(e) => queue.extend(self.ctl.update_apply_failed(e)),
                },
            }
        }
        if push {
            self.push_settings();
        }
    }

    fn schedule_retry(&mut self) {
        if !self.tray.retry_pending {
            self.tray.retry_pending = true;
            unsafe { SetTimer(self.host, TIMER_RETRY_ADD, 2000, None) };
        }
    }

    /// 로고 색 설정: 흰색 / 검은색 / 자동(작업 표시줄 색)
    fn logo_ink(&self) -> win::Rgb {
        match self.ctl.state().pref_str("logo", "auto").as_str() {
            "white" => win::INK_ON_DARK,
            "ink" => win::INK_ON_LIGHT,
            _ => self.ink,
        }
    }

    fn recheck_display(&mut self) {
        let (ink, size) = (win::theme_ink(), win::small_icon_size());
        if ink != self.ink || size != self.icon_size {
            self.ink = ink;
            self.icon_size = size;
            self.tray.clear_cache();
            self.tray.set_balloon_icon(&rabbit::render(&Pose::default(), 64), 64, self.logo_ink());
            crate::toast::refresh_icon(); // 라이트·다크 모드가 바뀌면 알림 아이콘 색도
        }
        self.sync_widgets();
        self.sync_screen_widget();
        crate::uia::poke_layout(); // 화면 구성·배율·테마가 바뀜: 작업 표시줄 좌표를 꼭 다시 잼
        self.redraw();
        self.push_settings();
    }

    fn apply(&mut self, snap: Snapshot) {
        let now = time::now();
        if let Some(st) = &snap.claude {
            self.anim.set(st, st.session_pct, st.weekly_pct, now);
        }
        self.tray.set_tip(&texts::tooltip(Some(&snap)));
        let fx = self.ctl.apply_snapshot(snap);
        self.run(fx);
    }

    // -------------------------------------------------------------- 설정 창 (화면 상태·명령 처리는 usagi-core 컨트롤러)

    fn open_settings(&mut self) {
        if let Some(s) = &self.settings {
            s.focus();
            return;
        }
        match settings::open(self.host) {
            Ok(s) => {
                self.settings = Some(s);
                // 새 설정 창에는 미리 보기 그림을 처음부터 다시 보냄
                self.preview_sent.set(0);
                self.ctl.settings_opened();
            }
            Err(e) => unsafe {
                MessageBoxW(self.host, wide(&e.to_string()).as_ptr(), wide("usAgI").as_ptr(), MB_ICONWARNING);
            },
        }
    }

    /// Windows에서 읽는 값: 시작 시 실행, 중요 알림 허용, 모니터 목록
    fn host_info(&self) -> HostInfo {
        let monitors = win::monitors()
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let (n, w, h) = (i + 1, m.rect.right - m.rect.left, m.rect.bottom - m.rect.top);
                let label = usagi_core::tr!(
                    format!("모니터 {n} · {} · {w}×{h}{}", m.name, if m.primary { " (주 모니터)" } else { "" }),
                    format!("Monitor {n} · {} · {w}×{h}{}", m.name, if m.primary { " (primary)" } else { "" })
                );
                json!({
                    "id": m.device,
                    "label": label,
                    "primary": m.primary,
                })
            })
            .collect();
        HostInfo {
            taskbar_light: Some(win::taskbar_is_light()),
            widget_preview: self.widget_preview(),
            bar_range: Some(crate::widget::bar_range()).map(|(a, b, c)| (a.round() as f64, b.round() as f64, c.round() as f64)),
            autostart: crate::autostart::enabled(),
            urgent_supported: crate::toast::urgent_supported(),
            urgent_allowed: crate::toast::urgent_allowed(),
            monitors,
            install_dir: crate::install::available().map(|dir| dir.to_string_lossy().into_owned()),
        }
    }

    fn push_settings(&self) {
        if let Some(s) = &self.settings {
            s.push(self.ctl.settings_state(&self.host_info()).to_string());
        }
    }

    // -------------------------------------------------------------- 트레이 메뉴

    /// 누를 때마다 새로 만듦 (언어를 바꿔도 다음에 열 때 바로 반영).
    /// `target`은 표시 값을 바꿀 위젯
    fn tray_menu(&mut self, target: Target) {
        let items = [
            (1u32, usagi_core::tr!("설정 열기", "Open settings")),
            (2, usagi_core::tr!("지금 새로고침", "Refresh now")),
            (0, ""),
            (4, usagi_core::tr!("작업 표시줄 위젯", "Taskbar widget")),
            (5, usagi_core::tr!("화면 위젯", "On-screen widget")),
            (7, usagi_core::tr!("화면 위젯 잠금", "Lock on-screen widget")),
            (6, self.ctl.toggle_mode_label(target)),
            (0, ""),
            (3, usagi_core::tr!("usAgI 종료", "Quit usAgI")),
        ];
        let widget_on = self.widget_on();
        let screen_on = usagi_core::screen_widget::enabled(self.ctl.state());
        let locked = usagi_core::screen_widget::locked(self.ctl.state());
        let cmd = unsafe {
            let menu = CreatePopupMenu();
            for (id, text) in items {
                if id == 0 {
                    AppendMenuW(menu, MF_SEPARATOR, 0, null());
                } else {
                    let checked = if (id == 4 && widget_on) || (id == 5 && screen_on) || (id == 7 && locked) { MF_CHECKED } else { MF_UNCHECKED };
                    let usable = if id == 7 && !screen_on { MF_GRAYED } else { MF_ENABLED };
                    AppendMenuW(menu, MF_STRING | checked | usable, id as usize, wide(text).as_ptr());
                }
            }
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(self.host);
            let cmd = TrackPopupMenuEx(menu, TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD | TPM_BOTTOMALIGN, pt.x, pt.y, self.host, null());
            PostMessageW(self.host, WM_NULL, 0, 0);
            DestroyMenu(menu);
            cmd as u32
        };
        match cmd {
            1 => self.open_settings(),
            2 => self.ctl.refresh_all(),
            4 => {
                let fx = self.ctl.set_pref("widget", json!(!widget_on));
                self.run(fx);
            }
            6 => self.toggle_values(target),
            5 => {
                let fx = self.ctl.set_pref("screenWidget", json!(!screen_on));
                self.run(fx);
            }
            7 => {
                let fx = self.ctl.set_pref("screenWidgetLock", json!(!locked));
                self.run(fx);
            }
            3 => self.quit(),
            _ => {}
        }
    }

    fn handle_screen_widget(&mut self, msg: u32, lp: LPARAM) -> Option<LRESULT> {
        let at = (lp as i16 as i32, (lp >> 16) as i16 as i32);
        let w = self.screen.as_mut()?;
        match msg {
            WM_MOUSEACTIVATE => return Some(MA_NOACTIVATE as LRESULT),
            // 하나씩 볼 때는 이어서 누른 것도 다음 계정
            WM_LBUTTONDBLCLK if !w.paged() && w.zone(at) == Zone::Card => self.open_settings(),
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => w.drag_start(at),
            WM_MOUSEMOVE | WM_MOUSELEAVE => {
                w.drag_move();
                let changed = w.hover((msg == WM_MOUSEMOVE).then_some(at));
                if msg == WM_MOUSEMOVE {
                    track_leave(w.hwnd);
                }
                if changed {
                    self.redraw();
                }
            }
            // 놓았거나, 다른 창이 마우스를 가져가서 끌기가 끊김
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                let released = w.drag_end(msg == WM_LBUTTONUP);
                // 크기를 바꾸다 카드 밖에서 놓았으면 바로 벗어난 것으로
                track_leave(w.hwnd);
                match released {
                    Some(CardRelease::Resized(spot, percent)) => {
                        self.ctl.move_screen_widget(&spot);
                        let fx = self.ctl.set_pref("screenWidgetSize", json!(percent));
                        self.run(fx);
                        self.redraw();
                    }
                    Some(CardRelease::Moved(spot)) => {
                        self.ctl.move_screen_widget(&spot);
                        self.redraw();
                    }
                    Some(CardRelease::Click(Zone::Card)) => {
                        self.turn_account(Target::Screen);
                    }
                    Some(CardRelease::Click(Zone::Account(i))) => self.go_to_account(i),
                    Some(CardRelease::Click(Zone::Logo(_))) => self.open_settings(),
                    None => {}
                }
            }
            WM_RBUTTONUP => self.toggle_values(Target::Screen),
            WM_RBUTTONDOWN | WM_CONTEXTMENU => {}
            WM_SETCURSOR => {
                let shape = w.resize_cursor()?;
                unsafe { SetCursor(LoadCursorW(null_mut(), shape)) };
                return Some(1);
            }
            _ => return None,
        }
        Some(0)
    }

    // -------------------------------------------------------------- 메시지

    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if let Some(w) = self.widgets.iter_mut().find(|w| w.hwnd == hwnd) {
            let at = (lp as i16 as i32, (lp >> 16) as i16 as i32);
            return match msg {
                WM_MOUSEACTIVATE => Some(MA_NOACTIVATE as LRESULT),
                WM_MOUSEMOVE | WM_MOUSELEAVE => {
                    let changed = w.hover((msg == WM_MOUSEMOVE).then_some(at));
                    if w.hovered() {
                        track_leave(hwnd);
                    }
                    if changed {
                        self.redraw();
                    }
                    Some(0)
                }
                // 로고(톱니바퀴)면 설정, 하나씩 볼 때는 다음 계정, 모두 볼 때는 더블클릭이 설정
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                    w.press(at);
                    if w.on_gear() || (!self.turn_account(Target::Bar) && msg == WM_LBUTTONDBLCLK) {
                        self.open_settings();
                    }
                    Some(0)
                }
                WM_RBUTTONUP => {
                    self.toggle_values(Target::Bar);
                    Some(0)
                }
                WM_RBUTTONDOWN | WM_CONTEXTMENU => Some(0),
                _ => None,
            };
        }
        if self.screen.as_ref().is_some_and(|w| w.hwnd == hwnd) {
            return self.handle_screen_widget(msg, lp);
        }
        if hwnd != self.host {
            return None;
        }
        match msg {
            WM_TIMER => {
                match wp {
                    TIMER_ANIM => {
                        self.frame();
                        let now = time::now();
                        let interval = if self.ctl.busy() { 0.2 } else { 1.0 };
                        if now - self.last_control_tick >= interval {
                            self.last_control_tick = now;
                            let fx = self.ctl.tick();
                            self.run(fx);
                        }
                    }
                    TIMER_PLACE => {
                        self.sync_widgets();
                        self.settle_card();
                    }
                    TIMER_STACK => {
                        unsafe { KillTimer(self.host, TIMER_STACK) };
                        self.settle_card();
                    }
                    TIMER_RECHECK => {
                        unsafe { KillTimer(self.host, TIMER_RECHECK) };
                        self.recheck_display();
                    }
                    TIMER_RETRY_ADD => {
                        unsafe { KillTimer(self.host, TIMER_RETRY_ADD) };
                        self.tray.retry_pending = false;
                        if !self.tray.is_added() && !self.tray.add() {
                            self.schedule_retry();
                        }
                    }
                    _ => {}
                }
                Some(0)
            }
            WM_UPDATE => {
                let events: Vec<UpdateEvent> = UPDATE_EVENTS.lock().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default();
                for ev in events {
                    let fx = match ev {
                        UpdateEvent::Checked(r, manual) => self.ctl.update_checked(r, manual),
                        UpdateEvent::Downloaded(rel, r, install) => self.ctl.update_downloaded(rel, r, install),
                    };
                    self.run(fx);
                }
                Some(0)
            }
            WM_SNAPSHOT => {
                if let Some(s) = LATEST.lock().ok().and_then(|mut g| g.take()) {
                    self.apply(s);
                }
                Some(0)
            }
            WM_IPC => {
                while let Some(m) = self.settings.as_ref().and_then(SettingsWindow::next_command) {
                    let fx = self.ctl.handle_ipc(&m);
                    self.run(fx);
                }
                Some(0)
            }
            WM_FOREGROUND => {
                // 앞 창이 바뀜: 작업 표시줄 버튼이 늘거나 줄었을 수 있으니 곧 다시 확인 (지문이 바뀌었을 때만 실제로 잼)
                crate::uia::poke();
                self.reposition_widgets();
                self.sync_card_stack();
                // 설정 창이 조금 뒤에 올라오기도 함
                unsafe { SetTimer(self.host, TIMER_STACK, 150, None) };
                Some(0)
            }
            WM_SHOW_SETTINGS => {
                self.open_settings();
                Some(0)
            }
            WM_TRAY => {
                // NOTIFYICON_VERSION_4: LOWORD(lParam) = 이벤트
                match (lp & 0xFFFF) as u32 {
                    // 작업 표시줄 위젯이 꺼져 있고 화면 위젯만 켜져 있으면 화면 위젯의 표시 값
                    WM_CONTEXTMENU => {
                        let only_screen = !self.widget_on() && self.screen.is_some();
                        self.tray_menu(if only_screen { Target::Screen } else { Target::Bar });
                    }
                    WM_LBUTTONDBLCLK => self.open_settings(),
                    _ => {}
                }
                Some(0)
            }
            WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_DPICHANGED => {
                win::forget_taskbar_layout_flags(); // 작업 표시줄 정렬·위젯 버튼 설정이 바뀌었을 수 있음
                unsafe { SetTimer(self.host, TIMER_RECHECK, 700, None) };
                None
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                Some(0)
            }
            m if m == self.taskbar_created && m != 0 => {
                // 작업 표시줄이 새로 만들어짐 (탐색기 재시작, 모니터/DPI 변경) → 같은 ID로 다시 등록
                if !self.tray.readd() {
                    self.schedule_retry();
                }
                // 탐색기가 다시 시작됐으면 프로세스가 바뀌었으므로 작업 표시줄 위치 훅도 새 프로세스에 다시 걺
                if !self.taskbar_layout_hook.is_null() {
                    unsafe { UnhookWinEvent(self.taskbar_layout_hook) };
                }
                self.taskbar_layout_hook = hook_taskbar_layout();
                unsafe { SetTimer(self.host, TIMER_RECHECK, 300, None) };
                Some(0)
            }
            _ => None,
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.ctl.engine.stop();
        self.settings = None;
        crate::uia::set_taskbars(Vec::new());
        if !self.hook.is_null() {
            unsafe { UnhookWinEvent(self.hook) };
        }
        if !self.taskbar_layout_hook.is_null() {
            unsafe { UnhookWinEvent(self.taskbar_layout_hook) };
        }
        for hwnd in self.widgets.iter().map(|w| w.hwnd).chain(self.screen.iter().map(|w| w.hwnd)) {
            unsafe { DestroyWindow(hwnd) };
        }
    }
}

// ------------------------------------------------------------------ Win32 콜백

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let handled = APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut guard) => guard.as_mut().and_then(|app| app.handle(hwnd, msg, wp, lp)),
        Err(_) => None, // 메뉴/웹뷰 생성 등으로 APP이 사용 중 → 기본 처리
    });
    match handled {
        Some(r) => r,
        None => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    let host = HOST.load(Ordering::Relaxed);
    if host != 0 {
        PostMessageW(host as HWND, WM_FOREGROUND, 0, 0);
    }
}

/// 작업 표시줄(탐색기 프로세스) 창이 움직일 때만 받는 훅. 모든 프로세스를 받으면 어느 창·커서가 움직여도
/// 화면 스레드가 깨어나므로(게임·영상 중에도 계속), 작업 표시줄을 가진 탐색기 프로세스로 좁힘
fn hook_taskbar_layout() -> HWINEVENTHOOK {
    let tray = win::taskbar();
    let mut pid = 0u32;
    if !tray.is_null() {
        unsafe { GetWindowThreadProcessId(tray, &mut pid) };
    }
    if pid == 0 {
        return null_mut(); // 작업 표시줄이 아직 없음: TaskbarCreated 때 다시 걺
    }
    unsafe {
        SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, null_mut(), Some(on_taskbar_layout), pid, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
    }
}

unsafe extern "system" fn on_taskbar_layout(_: HWINEVENTHOOK, _: u32, hwnd: HWND, object: i32, _: i32, _: u32, _: u32) {
    if hwnd.is_null() || object != OBJID_WINDOW || !crate::uia::is_active() {
        return;
    }
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    if matches!(win::class_name(root).as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
        crate::uia::poke_layout(); // 탐색기가 작업 표시줄 안을 다시 배치함
    }
}

fn register_class(name: &str, style: u32) {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(null()),
            hIcon: LoadIconW(GetModuleHandleW(null()), 1 as *const u16),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: wide(name).leak().as_ptr(),
            hIconSm: LoadImageW(GetModuleHandleW(null()), 1 as *const u16, IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_DEFAULTCOLOR) as _,
        };
        RegisterClassExW(&wc);
    }
}

/// 데이터 폴더별 실행 구분자: 설치형은 빈 글자(예전과 같은 잠금·창 제목), 포터블은 data 폴더 경로의 해시
fn instance_suffix() -> String {
    match config::portable_dir() {
        Some(dir) => {
            let mut h = DefaultHasher::new();
            dir.to_string_lossy().to_lowercase().hash(&mut h);
            format!("-{:016x}", h.finish())
        }
        // 개발 빌드는 데이터 폴더(usAgI-dev)가 따로라 실제 앱과 함께 실행. 같은 이름이면 실제 앱이 떠 있을 때
        // 개발 빌드가 실제 앱의 설정 창을 열고 끝나고, 개발 빌드가 먼저 떠 있으면 실제 앱의 자동 실행이 끝남
        None if config::DEV_BUILD => "-dev".into(),
        None => String::new(),
    }
}

/// 위젯 창 만들기. 먼저 작업 표시줄의 자식 창으로 (작업 표시줄과 함께 보이고 가려짐: 시작 메뉴·전체 화면 앱),
/// 안 되면(Windows 7, 권한 차이 등) 예전처럼 작업 표시줄 위에 띄우는 "항상 위" 창. 반환: (창, 자식 창인지)
///
/// WS_EX_NOPARENTNOTIFY: 만들고 없앨 때 탐색기에 동기 메시지를 보내지 않음 (탐색기가 멈춰 있어도 기다리지 않게)
fn create_widget_window(taskbar: HWND) -> Option<(HWND, bool)> {
    let child = create_layered("usAgI widget", WS_EX_NOACTIVATE | WS_EX_NOPARENTNOTIFY, WS_CHILD | WS_CLIPSIBLINGS, taskbar);
    if !child.is_null() {
        return Some((child, true));
    }
    let popup = create_popup("usAgI widget");
    (!popup.is_null()).then_some((popup, false))
}

/// 항상 위에 있고 포커스를 가져가지 않는 창 (작업 표시줄 단추·Alt+Tab에 없음)
fn create_popup(title: &str) -> HWND {
    create_layered(title, WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, WS_POPUP, null_mut())
}

/// 마우스가 창을 벗어나면 WM_MOUSELEAVE를 한 번 받음
fn track_leave(hwnd: HWND) {
    let mut track = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
    unsafe { TrackMouseEvent(&mut track) };
}

fn create_layered(title: &str, ex: u32, style: u32, parent: HWND) -> HWND {
    unsafe {
        CreateWindowExW(WS_EX_LAYERED | ex, wide(WIDGET_CLASS).as_ptr(), wide(title).as_ptr(), style, 0, 0, 1, 1, parent, null_mut(), GetModuleHandleW(null()), null())
    }
}

// ------------------------------------------------------------------ 도우미

fn shell_open(path: &str) {
    unsafe {
        ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(path).as_ptr(), null(), null(), SW_SHOWNORMAL);
    }
}

// ------------------------------------------------------------------ 시작

/// 어떻게 시작됐는지
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Start {
    Normal,
    /// 로그인할 때 자동 실행 (이미 떠 있으면 설정 창을 열지 않고 끝냄)
    Autostart,
    /// 설치 위치로 옮긴 사본의 첫 실행 (설정 창을 열어 이어서 설정)
    Installed,
}

pub fn run(start: Start) {
    let from_autostart = start == Start::Autostart;
    // 테스트 빌드는 exe 옆 data 폴더(포터블)에서만 실행: 실제 %APPDATA%\usAgI 설정·계정을 절대 읽거나 쓰지 않게
    if cfg!(feature = "mock") && !config::is_portable() {
        unsafe {
            MessageBoxW(
                null_mut(),
                wide("테스트 빌드는 exe 옆 data\\usagi.portable 폴더가 있어야 실행").as_ptr(),
                wide("usAgI 테스트").as_ptr(),
                MB_ICONWARNING,
            );
        }
        return;
    }
    // 내려받기·임시 폴더 사본인데 설치 위치에 usAgI가 있으면 그 사본으로 넘기고 끝냄 (더 오래됐으면 먼저 이 exe로 바꿈).
    // 설치 위치 사본이 시작 시 실행 등록을 넘겨받고 이 exe를 휴지통으로 옮긴 뒤 바로 가기를 둠
    if start != Start::Installed && crate::install::hand_off(from_autostart) {
        return;
    }
    // 중복 실행은 데이터 폴더마다 판단: 설치형(%APPDATA%\usAgI)은 하나만, 따로 data 폴더를 쓰는 포터블 사본은 각자 실행
    // (같은 설정을 두 프로세스가 동시에 쓰지 않는 것이 목적이라, 데이터 폴더가 다르면 막을 이유가 없음)
    let instance = instance_suffix();
    let title = format!("usAgI{instance}");
    unsafe {
        // 중복 실행: 직접 실행했으면 이미 떠 있는 usAgI의 설정 창을 엶, 자동 실행이면 조용히 끝냄
        CreateMutexW(null(), 0, wide(&format!("{INSTANCE_LOCK}{instance}")).as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if !from_autostart {
                let host = FindWindowW(wide(HOST_CLASS).as_ptr(), wide(&title).as_ptr());
                if !host.is_null() {
                    PostMessageW(host, WM_SHOW_SETTINGS, 0, 0);
                }
            }
            return;
        }
        win::enable_dpi_awareness();
        OleInitialize(null_mut());
    }

    register_class(HOST_CLASS, 0);
    register_class(WIDGET_CLASS, CS_DBLCLKS);

    let host = unsafe {
        // 방송 메시지(TaskbarCreated 등)를 받으려면 메시지 전용 창이 아닌 최상위 창이어야 함
        CreateWindowExW(WS_EX_TOOLWINDOW, wide(HOST_CLASS).as_ptr(), wide(&title).as_ptr(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), GetModuleHandleW(null()), null())
    };
    HOST.store(host as isize, Ordering::Relaxed);

    let on_snapshot = |snap| {
        if let Ok(mut g) = LATEST.lock() {
            *g = Some(snap);
        }
        let host = HOST.load(Ordering::Relaxed);
        if host != 0 {
            unsafe { PostMessageW(host as HWND, WM_SNAPSHOT, 0, 0) };
        }
    };
    #[cfg(not(feature = "mock"))]
    let engine = Engine::start(on_snapshot);
    #[cfg(feature = "mock")]
    let engine = Engine::mock(on_snapshot);

    // Windows 알림용 앱 이름·아이콘 등록 (설정 > 알림 목록에 usAgI로 보임). 테스트·개발 빌드는 실제 앱의 등록을 건드리지 않음
    #[cfg(not(feature = "mock"))]
    if !config::DEV_BUILD {
        crate::toast::refresh_icon();
    }
    let ink = win::theme_ink();
    let mut tray = Tray::new(host);
    tray.set_balloon_icon(&rabbit::render(&Pose::default(), 64), 64, ink);
    let hook = unsafe { SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, null_mut(), Some(on_foreground), 0, 0, WINEVENT_OUTOFCONTEXT) };
    let taskbar_layout_hook = hook_taskbar_layout();
    let seed = (time::now() * 1000.0) as u64;

    let app = App {
        host,
        tray,
        widgets: Vec::new(),
        screen: None,
        settings: None,
        preview_sent: std::cell::Cell::new(0),
        squeeze_sent: std::cell::Cell::default(),
        // 테스트 빌드는 스스로 업데이트하지 않음
        ctl: Controller::new(engine, Platform { name: "windows", repo: crate::updater::REPO, managed_update: cfg!(feature = "mock").then_some("테스트 빌드") }),
        anim: Animator::new(seed),
        ink,
        icon_size: win::small_icon_size(),
        taskbar_created: unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) },
        hook,
        taskbar_layout_hook,
        frame_ms: 0,
        last_control_tick: 0.0,
        widget_dirty: true,
        last_widget: 0.0,
    };
    APP.with(|cell| *cell.borrow_mut() = Some(app));
    APP.with(|cell| {
        if let Some(app) = cell.borrow_mut().as_mut() {
            app.tray.set_tip(usagi_core::tr!("usAgI · 불러오는 중…", "usAgI · Loading…"));
            app.sync_widgets();
            app.sync_screen_widget();
            app.frame();
            // 시작 메뉴 바로 가기를 맞추고, 자동 실행이 켜져 있으면 지금 위치로 로그온 작업을 맞춤 (예전 Run 등록은 옮김).
            // 테스트 빌드는 실제 앱의 등록을 건드리지 않음
            if !cfg!(feature = "mock") {
                crate::registration::refresh();
            }
            // 창이 뜬 뒤 지난 업데이트의 잔여물(.new·.old) 정리
            crate::updater::remove_leftovers();
            let fx = app.ctl.startup();
            app.run(fx);
            if start == Start::Installed || (!from_autostart && usagi_core::accounts::load(app.ctl.state()).is_empty()) {
                app.open_settings();
            }
        }
    });
    unsafe {
        SetTimer(host, TIMER_PLACE, 1000, None);
    }

    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    HOST.store(0, Ordering::Relaxed);
    APP.with(|cell| cell.borrow_mut().take()); // 트레이 아이콘 제거, 엔진 정지
}
