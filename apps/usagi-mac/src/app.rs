//! macOS 메뉴 막대 앱.
//!
//! - 메뉴 막대: 계정마다 [로고] 옆에 그래프. 기본은 5h·7d를 위아래 두 줄로, 설정에서 1줄도 가능 (토끼 없이, 공급자 로고만. title.rs)
//! - 누르면: 설정 열기, 새로고침, 보기 바꾸기, 종료 (누른 자리 아래에 정해진 너비로. popup.rs)
//! - 우클릭: 퍼센트 ↔ 남은 시간 (Windows 위젯 우클릭과 같음). 위젯을 끄면 토끼 아이콘만 남고 우클릭도 메뉴
//! - 설정 창: Windows와 같은 Slint 화면, 화면 상태와 명령 처리도 Windows와 같은
//!   usagi-core 컨트롤러. 이 파일은 메뉴 막대·창·알림·로그인할 때 실행·업데이트 적용만 맡음.

use crate::screen_widget::{Action, ScreenWidget};
use usagi_core::screen_widget::Paper;
use usagi_core::settings_window::SettingsWindow;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use usagi_core::accounts::{self, Account};
use usagi_core::config;
use usagi_core::controller::{Controller, Effect, HostInfo, Platform};
use usagi_core::engine::{alert_key, Engine, Meter, ProviderView, Snapshot};
use usagi_core::update::Release;
use usagi_core::widget_graphs::{self, account_shown, graph_shown, Shown, Target};
use usagi_core::widget_look::{self, Look, Show};
use usagi_core::{b64, texts, time, ui};

pub enum UserEvent {
    Snapshot,
    Menu(MenuEvent),
    /// 메뉴 막대 항목 왼쪽 클릭 (버튼을 누를 때). 누른 자리의 가로 위치 (화면 좌표, pt)
    TrayClick(f64),
    /// 메뉴 막대 항목 위에서 마우스가 움직인 가로 위치. 벗어나면 None
    TrayHover(Option<f64>),
    /// 메뉴 막대 항목 우클릭 (버튼을 놓을 때)
    RightClick,
    SettingsInput,
    Update(UpdateEvent),
    /// 알림을 누름
    OpenSettings,
    /// 화면 위젯을 옮기거나 누름
    ScreenWidget(Action),
    /// 앞에 있는 앱이 바뀜
    FrontApp,
}

/// 위젯이 움직이는 동안의 장면 간격
const FRAME: std::time::Duration = std::time::Duration::from_millis(16);

pub enum UpdateEvent {
    Checked(Result<Option<Release>, String>, bool),
    Downloaded(Release, Result<std::path::PathBuf, String>, bool),
}

struct App {
    proxy: EventLoopProxy<UserEvent>,
    tray: Option<TrayIcon>,
    /// 메뉴 막대 항목을 누르면 여는 메뉴 (tray-icon에 넘기지 않고 직접 띄움: popup.rs)
    menu: Menu,
    /// 사용량·계정·로그인·업데이트·설정 화면 처리 (Windows와 같은 usagi-core 코드)
    ctl: Controller,
    /// 다른 창 위에 떠 있는 카드 (켰을 때만)
    screen: Option<ScreenWidget>,
    /// 화면 위젯이 설정 창 바로 뒤에 있는지 다시 볼 때
    stack_checks: Vec<Instant>,
    title_sig: String,
    /// 메뉴 막대에 넣은 그림의 배치, 하나씩 볼 때의 계정, 모양
    title: Option<(std::rc::Rc<crate::title::Layout>, Option<String>, String)>,
    /// 메뉴 막대에서 계정을 넘기거나 모양을 바꾸는 중이면 이전 그림과 시작한 때, 밀리는지 (계정을 넘길 때)
    title_turn: Option<(std::rc::Rc<crate::title::Layout>, Instant, bool)>,
    /// 마우스를 올린 로고 → 톱니바퀴. 톱니바퀴가 아닌 자리를 누르면 그 근처(`title_rest`)에서는 바뀌지 않음
    title_gear: usagi_core::motion::Gear,
    /// 마지막으로 그린 톱니바퀴와 계정 점
    title_hover_drawn: (Option<(usize, f32)>, f32),
    /// 하나씩 볼 때 마우스를 올린 동안만 보이는 계정 점
    title_dots: usagi_core::motion::Fade,
    title_rest: Option<f64>,
    menu_sig: String,
    settings: Option<SettingsWindow>,
    /// 설정 창에 마지막으로 보낸 메뉴 막대 미리 보기 (같으면 다시 그리지 않음)
    preview_sent: std::cell::Cell<u64>,
    /// 끝내야 함 (종료 명령, 업데이트 적용)
    exit: bool,
}

/// 진단 기록 (설정 폴더의 usagi-mac.log, 최근 것만)
pub fn log(msg: &str) {
    use std::io::Write;
    let dir = config::config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("usagi-mac.log");
    if std::fs::metadata(&path).map(|m| m.len() > 256 * 1024).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{}] {msg}", time::now() as i64);
    }
}

/// Finder에서 실행한 앱은 터미널의 PATH를 모름 → 로그인 셸에서 PATH를 받아 옴 (claude, codex, node 찾기).
/// rc 파일이 다른 글자를 출력해도 표시 사이의 값만 읽고, 상대 경로 항목(빈 항목·`.` 등)은 뺌. 셸이 멈추면 5초 뒤 포기
fn fix_path() {
    let shell = std::env::var_os("SHELL")
        .map(std::path::PathBuf::from)
        .filter(|shell| shell.is_absolute() && shell.is_file())
        .unwrap_or_else(|| "/bin/zsh".into());
    let mut command = Command::new(&shell);
    command.args(["-lc", usagi_core::login::LOGIN_PATH_SCRIPT]);
    let found = usagi_core::login::run_bounded_command(command, "", std::time::Duration::from_secs(5))
        .as_deref()
        .and_then(usagi_core::login::parse_login_path);
    if let Some(path) = found {
        std::env::set_var("PATH", path);
        return;
    }
    let cur = std::env::var("PATH").unwrap_or_default();
    let fallback = format!("/opt/homebrew/bin:/usr/local/bin:{cur}");
    let path = usagi_core::login::absolute_paths(fallback.as_ref()).unwrap_or_else(|| "/usr/bin:/bin:/usr/sbin:/sbin".into());
    std::env::set_var("PATH", path);
}

pub fn run() {
    // 테스트 빌드는 앱 옆 data 폴더(포터블)에서만 실행: 실제 설정·계정을 절대 읽거나 쓰지 않게
    if cfg!(feature = "mock") && !config::is_portable() {
        eprintln!("테스트 빌드는 앱 옆에 usagi.portable이 든 data 폴더가 있어야 실행");
        return;
    }
    let dir = config::config_dir();
    let lock = std::fs::create_dir_all(&dir).and_then(|()| {
        std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
            .open(dir.join("instance.lock"))
    });
    let Ok(instance) = lock else {
        log("Could not open usAgI instance lock");
        return;
    };
    if instance.try_lock().is_err() { return; }
    log(&format!("시작 v{}", usagi_core::VERSION));
    fix_path();
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    event_loop.set_activation_policy(ActivationPolicy::Accessory); // Dock 아이콘 없이 메뉴 막대만

    let proxy = event_loop.create_proxy();
    {
        let proxy = proxy.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let _ = proxy.send_event(UserEvent::Menu(e));
        })));
    }
    {
        // 메뉴 막대 항목을 만들기 전에 등록 (먼저 이벤트가 나면 등록이 무시됨).
        // 처리기가 없으면 tray-icon이 마우스 이동·클릭을 아무도 읽지 않는 큐에 계속 쌓으므로, 왼쪽 누름·우클릭·이동만 넘기고 나머지는 버림
        let proxy = proxy.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            let event = match e {
                // 누른 순간의 위치 (메뉴를 띄울 때는 마우스가 움직였을 수 있음). 이 처리기는 누를 때 메인 스레드에서 바로 불림
                TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Down, .. } => {
                    UserEvent::TrayClick(objc2_app_kit::NSEvent::mouseLocation().x)
                }
                TrayIconEvent::Click { button: MouseButton::Right, button_state: MouseButtonState::Up, .. } => UserEvent::RightClick,
                TrayIconEvent::Enter { .. } | TrayIconEvent::Move { .. } => UserEvent::TrayHover(Some(objc2_app_kit::NSEvent::mouseLocation().x)),
                TrayIconEvent::Leave { .. } => UserEvent::TrayHover(None),
                _ => return,
            };
            let _ = proxy.send_event(event);
        }));
    }
    let latest: Arc<Mutex<Option<Snapshot>>> = Arc::new(Mutex::new(None));
    let engine = {
        let latest = latest.clone();
        let proxy = proxy.clone();
        let on_snapshot = move |snap| {
            if let Ok(mut g) = latest.lock() {
                *g = Some(snap);
            }
            let _ = proxy.send_event(UserEvent::Snapshot);
        };
        #[cfg(not(feature = "mock"))]
        let engine = Engine::start(on_snapshot);
        #[cfg(feature = "mock")]
        let engine = Engine::mock(on_snapshot);
        engine
    };
    // 테스트 빌드는 스스로 업데이트하지 않음
    let managed_update = if cfg!(feature = "mock") { Some("테스트 빌드") } else { crate::updater::installed_by_brew().then_some(crate::updater::BREW_HINT) };
    let mut app = App {
        proxy,
        tray: None,
        ctl: Controller::new(engine, Platform { name: "mac", repo: crate::updater::REPO, managed_update }),
        // 언어는 Controller::new가 정함 → 그다음에 만듦
        menu: base_menu(),
        screen: None,
        title_sig: String::new(),
        title: None,
        title_turn: None,
        title_gear: Default::default(),
        title_hover_drawn: Default::default(),
        title_dots: Default::default(),
        title_rest: None,
        stack_checks: Vec::new(),
        menu_sig: String::new(),
        settings: None,
        preview_sent: std::cell::Cell::new(0),
        exit: false,
    };

    let mut scheduled_tick: Option<Instant> = None;
    // 위젯이 움직이는 동안 다음 장면을 그릴 때
    let mut next_frame: Option<Instant> = None;
    event_loop.run(move |event, _, control_flow| {
        let _instance = &instance;
        // 카드를 누르면 설정 창 앞으로 나오기도 함
        if let Event::UserEvent(UserEvent::ScreenWidget(_)) = &event {
            app.check_card_stack_soon();
        }
        match event {
            Event::NewEvents(StartCause::Init) => {
                let proxy = app.proxy.clone();
                crate::notify::init(move || {
                    let _ = proxy.send_event(UserEvent::OpenSettings);
                });
                app.create_tray();
                app.watch_front_app();
                // 파일 정리라 백그라운드: 로그인할 때 실행을 지금 위치로 맞추고, 조금 뒤 지난 업데이트 잔여물(.app.old 등)을 지움
                let running = crate::updater::running_binary();
                let _ = std::thread::Builder::new().name("usagi-housekeeping".into()).spawn(move || {
                    // 테스트 빌드는 로그인할 때 실행 등록을 건드리지 않음
                    if cfg!(feature = "mock") {
                        return;
                    }
                    refresh_autostart();
                    std::thread::sleep(crate::updater::LEFTOVER_DELAY);
                    crate::updater::remove_leftovers(running);
                });
                let fx = app.ctl.startup();
                app.run(fx);
            }
            Event::NewEvents(_) if scheduled_tick.is_some_and(|at| Instant::now() >= at) => {
                scheduled_tick = None;
                let fx = app.ctl.tick();
                if !fx.is_empty() {
                    app.run(fx);
                }
            }
            Event::UserEvent(UserEvent::Snapshot) => {
                if let Some(s) = latest.lock().ok().and_then(|mut g| g.take()) {
                    let fx = app.ctl.apply_snapshot(s);
                    app.run(fx);
                }
            }
            Event::UserEvent(UserEvent::Menu(e)) => app.on_menu(e.id().0.as_str()),
            Event::UserEvent(UserEvent::TrayClick(x)) => app.on_click(x),
            Event::UserEvent(UserEvent::TrayHover(x)) => app.on_hover(x),
            Event::UserEvent(UserEvent::RightClick) => app.on_right_click(),
            Event::UserEvent(UserEvent::ScreenWidget(action)) => match action {
                Action::Moved => {
                    if let Some(spot) = app.screen.as_ref().and_then(ScreenWidget::spot) {
                        app.ctl.move_screen_widget(&spot);
                    }
                    app.refresh_screen_widget();
                }
                Action::Stretch => {
                    let content = app.content(Target::Screen, "");
                    if let Some(card) = &mut app.screen {
                        card.stretch(&content);
                    }
                }
                Action::Stretched => {
                    if let Some((spot, percent)) = app.screen.as_mut().and_then(ScreenWidget::stretched) {
                        app.ctl.move_screen_widget(&spot);
                        let fx = app.ctl.set_pref("screenWidgetSize", serde_json::json!(percent));
                        app.run(fx);
                    }
                    app.refresh_screen_widget();
                }
                Action::Click => {
                    app.turn_account(Target::Screen);
                }
                Action::RightClick => app.toggle_values(Target::Screen),
                Action::Settings => app.open_settings(),
                Action::Hover(logo, over) => {
                    if let Some(card) = &mut app.screen {
                        card.hover(logo, over);
                    }
                    app.refresh_screen_widget();
                }
                Action::Account(i) => app.go_to_account(i),
            },
            Event::UserEvent(UserEvent::FrontApp) => {
                app.sync_card_stack();
                app.check_card_stack_soon();
            }
            // 실행 중에 Finder·Launchpad에서 다시 열면 설정 창 (Windows에서 한 번 더 실행할 때와 같음)
            Event::Reopen { .. } | Event::UserEvent(UserEvent::OpenSettings) => app.open_settings(),
            Event::UserEvent(UserEvent::SettingsInput) => {
                while let Some(raw) = app.settings.as_ref().and_then(SettingsWindow::next_command) {
                    let fx = app.ctl.handle_ipc(&raw);
                    app.run(fx);
                }
                app.sync_card_stack();
            }
            Event::UserEvent(UserEvent::Update(ev)) => {
                let fx = match ev {
                    UpdateEvent::Checked(r, manual) => app.ctl.update_checked(r, manual),
                    UpdateEvent::Downloaded(rel, r, install) => app.ctl.update_downloaded(rel, r, install),
                };
                app.run(fx);
            }
            Event::MainEventsCleared => {
                if app.stack_checks.first().is_some_and(|at| Instant::now() >= *at) {
                    app.stack_checks.remove(0);
                    app.sync_card_stack();
                    if let Some(card) = &app.screen {
                        card.settle();
                    }
                }
                if next_frame.is_none_or(|at| Instant::now() >= at) {
                    next_frame = app.animate().then(|| Instant::now() + FRAME);
                }
            }
            _ => {}
        }
        if app.exit {
            app.ctl.engine.stop();
            app.settings = None;
            app.screen = None;
            app.tray = None;
            *control_flow = ControlFlow::Exit;
        } else {
            // 아주 먼 시각은 Instant에 더하면 넘침 → 예약하지 않음 (다음 이벤트 때 다시 계산)
            scheduled_tick = app.ctl.next_tick_delay(time::now()).and_then(|delay| Instant::now().checked_add(delay)).map(|next| {
                scheduled_tick.map_or(next, |previous| previous.min(next))
            });
            *control_flow = scheduled_tick.into_iter().chain(next_frame).chain(app.stack_checks.first().copied()).min().map_or(ControlFlow::Wait, ControlFlow::WaitUntil);
        }
    });
}

impl App {
    fn create_tray(&mut self) {
        // 토끼 아이콘 없이 글자만 (공급자 로고는 글자 안에).
        // 메뉴는 tray-icon에 주지 않고 왼쪽 클릭 때 직접 띄움 (popup.rs: 메뉴가 항목 너비만큼 늘어나지 않게). 우클릭은 보기 전환
        match TrayIconBuilder::new().with_title("usAgI").with_tooltip("usAgI").build() {
            Ok(t) => {
                log("메뉴 막대 항목 만듦");
                self.tray = Some(t);
            }
            Err(e) => {
                log(&format!("메뉴 막대 항목 실패: {e}"));
                notify("usAgI", &usagi_core::tr!(format!("메뉴 막대 표시 실패: {e}"), format!("Couldn't show the menu bar item: {e}")));
            }
        }
    }

    /// 공통 컨트롤러(usagi-core)가 돌려준 일을 실행. 설정 화면은 마지막에 한 번만 다시 보냄.
    fn run(&mut self, effects: Vec<Effect>) {
        let mut queue: std::collections::VecDeque<Effect> = effects.into();
        let mut push = false;
        while let Some(e) = queue.pop_front() {
            match e {
                Effect::Push => push = true,
                Effect::Redraw => self.refresh_ui(),
                Effect::Preview => {
                    self.refresh_ui();
                    if let (Some(settings), Some(preview)) = (&self.settings, self.widget_preview().filter(|p| p["keep"] != true)) {
                        settings.push(serde_json::json!({ "widgetPreviewOnly": preview }).to_string());
                    }
                }
                // 언어가 바뀜: 메뉴를 새 언어로 다시 만듦 (뒤따르는 Redraw가 사용량 메뉴를 다시 채움)
                Effect::PlatformPref(key) if key == "locale" => {
                    self.menu_sig.clear();
                    if self.ctl.snap.is_none() {
                        self.menu = base_menu();
                    }
                }
                // 위젯 위치·모니터·중요 알림은 Windows 전용
                Effect::PlatformPref(_) => {}
                Effect::Open(target) => open(&target),
                Effect::OpenText(path) => {
                    let _ = Command::new("/usr/bin/open").arg("-t").arg(path).spawn();
                }
                Effect::OpenNotifySettings => open("x-apple.systempreferences:com.apple.Notifications-Settings.extension"),
                Effect::OpenAntigravity => {
                    if !usagi_core::antigravity::open_app() {
                        open(usagi_core::antigravity::DOWNLOAD_URL);
                    }
                }
                Effect::Notify(title, body) => notify(&title, &body),
                Effect::SetAutostart(on) => {
                    if cfg!(feature = "mock") {
                        self.ctl.set_error(usagi_core::tr!("테스트 빌드: 자동 실행 설정 안 함", "Test build: autostart is not changed"));
                    } else if let Err(e) = set_autostart(on) {
                        self.ctl.set_error(e);
                    }
                }
                // macOS 앱은 Finder·설치 스크립트로 옮김 (화면에도 옮기기 단추를 보이지 않음)
                Effect::InstallCopy => {}
                Effect::CloseSettings => {
                    self.settings = None;
                    queue.extend(self.ctl.settings_closed());
                }
                Effect::Quit => {
                    self.exit = true;
                    return;
                }
                Effect::CheckUpdate { manual } => {
                    let proxy = self.proxy.clone();
                    std::thread::spawn(move || {
                        let _ = proxy.send_event(UserEvent::Update(UpdateEvent::Checked(crate::updater::check(), manual)));
                    });
                }
                Effect::DownloadUpdate { release, install } => {
                    let proxy = self.proxy.clone();
                    std::thread::spawn(move || {
                        let r = crate::updater::download(&release);
                        let _ = proxy.send_event(UserEvent::Update(UpdateEvent::Downloaded(release, r, install)));
                    });
                }
                Effect::ApplyUpdate(staged) => match crate::updater::apply(&staged) {
                    Ok(()) => {
                        self.exit = true;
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

    // -------------------------------------------------------------- 메뉴 막대·메뉴

    /// 그래프 값과, 둘 다 볼 때 뒤에 붙는 값. 남은 시간은 메뉴 막대에서 짧게(2h13m), 화면 위젯에서 전체(2시간 13분)
    fn values(&self, target: Target, show: Show, acc: &str, m: &Meter, now: f64) -> (String, Option<String>) {
        let long = target == Target::Screen;
        if !m.exact {
            return ("–".into(), None);
        }
        let time = || m.resets_at.filter(|&r| r > now).map(|r| if long { texts::fmt_hm(r - now) } else { texts::fmt_hm_short(r - now) }).unwrap_or_else(|| "–".into());
        let percent = || texts::fmt_usage(m.ratio, ui::meter_left(self.ctl.state(), &alert_key(acc, &m.label)));
        match show {
            Show::Percent => (percent(), None),
            Show::Time => (time(), None),
            Show::Both { time_first: true } => (time(), Some(percent())),
            Show::Both { time_first: false } => (percent(), Some(time())),
        }
    }

    /// 메뉴 막대 칸: [로고] 5h ▬▬ 53%  7d ▬▬ 64%  │  [로고] 7d ▬▬ 92% (사용량을 받기 전엔 빈 목록).
    /// 화면 위젯은 라벨과 시간을 전체 이름으로
    fn title_parts(&self, target: Target, now: f64) -> Vec<crate::title::Part> {
        let long = target == Target::Screen;
        let Some(snap) = &self.ctl.snap else { return Vec::new() };
        let state = self.ctl.widget_state();
        let mut parts = Vec::new();
        for acc in accounts::load(state).iter().filter(|a| a.show) {
            let Some(v) = view(snap, acc) else { continue };
            // 이 위젯에서 그래프를 모두 뺀 계정은 로그인 필요·연결 오류도 표시하지 않음
            if account_shown(state, target, &acc.id, v.meters.iter().map(|m| m.label.as_str())) == Shown::None {
                continue;
            }
            // Codex 대표 색은 흑백 로고라 메뉴 막대 밝기에 맞춘 색 (기본과 같음)
            let color = |look: Look| match look.ink {
                ui::TextInk::Plain => None,
                ui::TextInk::Brand => usagi_core::logos::brand_color(v.id),
                ui::TextInk::Custom(r, g, b) => Some((r, g, b)),
            };
            let look = widget_look::account(state, target, &acc.id);
            let lines = look.lines;
            // 로그아웃: 예전 값 대신 "로그인 필요"
            if snap.logged_out(&acc.id) {
                parts.push(crate::title::Part { provider: v.id, items: Vec::new(), note: Some(texts::login_needed().into()), id: acc.id.clone(), level: Some(2), lines });
                continue;
            }
            // 마지막 확인 실패: 예전 값 대신 "연결 오류" 등
            if let Some(trouble) = v.trouble {
                parts.push(crate::title::Part { provider: v.id, items: Vec::new(), note: Some(trouble.text().into()), id: acc.id.clone(), level: Some(2), lines });
                continue;
            }
            let graphs = || v.meters.iter().filter(|m| graph_shown(state, target, &alert_key(&acc.id, &m.label)));
            let level = graphs().filter(|m| m.exact).map(|m| texts::level(m.ratio)).max();
            let items: Vec<crate::title::Item> = graphs()
                .map(|m| {
                    let key = alert_key(&acc.id, &m.label);
                    let (left, look) = (ui::meter_left(state, &key), widget_look::graph(state, target, &key).unwrap_or(look));
                    // 남은 양 기준이면 줄어드는 막대 (색은 사용량 기준 그대로, Windows 위젯과 같음)
                    let fill = if !m.exact { 0.0 } else if left { (1.0 - m.ratio).max(0.0) } else { m.ratio };
                    let (value, second) = self.values(target, look.show, &acc.id, m, now);
                    crate::title::Item {
                        key: m.label.clone(),
                        show: look.show,
                        ink: color(look),
                        label: if long { texts::widget_row_label(v.id, &m.label) } else { crate::title::short_label(&m.label) },
                        bar: look.bars.then_some(crate::title::Bar { fill, level: texts::level(m.ratio), len: look.bar_px }),
                        value,
                        second,
                    }
                })
                .collect();
            if !items.is_empty() {
                parts.push(crate::title::Part { provider: v.id, items, note: None, id: acc.id.clone(), level, lines });
            }
        }
        parts
    }

    /// 메뉴 막대나 화면 위젯에 보일 내용 (하나씩 볼 때의 계정 목록 포함). `focus`는 설정 창 미리 보기에서 고른 계정
    fn content(&self, target: Target, focus: &str) -> crate::title::Content {
        let mut parts = self.title_parts(target, time::now());
        let accounts: Vec<_> = parts.iter().map(|p| (p.id.as_str(), p.level)).collect();
        let pages = widget_graphs::pages(self.ctl.state(), target, &accounts, focus);
        if let (Target::Bar, Some(pages)) = (target, &pages) {
            parts = vec![parts.swap_remove(pages.current)];
        }
        crate::title::Content { parts, pages, across: target == Target::Screen && usagi_core::screen_widget::across(self.ctl.state()) }
    }

    /// 하나씩 볼 때 다음 계정으로. 넘길 계정이 없으면 false
    fn turn_account(&mut self, target: Target) -> bool {
        let ids: Vec<String> = self.title_parts(target, time::now()).into_iter().map(|p| p.id).collect();
        let fx = self.ctl.turn_account(target, &ids);
        let turned = !fx.is_empty();
        self.run(fx);
        turned
    }

    /// 하나씩 보는 화면 위젯에서 누른 아이콘의 계정으로
    fn go_to_account(&mut self, to: usize) {
        let ids: Vec<String> = self.title_parts(Target::Screen, time::now()).into_iter().map(|p| p.id).collect();
        let fx = self.ctl.go_to_account(Target::Screen, &ids, to);
        self.run(fx);
    }

    fn refresh_ui(&mut self) {
        if self.ctl.snap.is_none() {
            return;
        }
        self.refresh_screen_widget();
        self.refresh_title();
        self.refresh_menu();
    }

    /// 메뉴 막대 그림을 설정과 사용량에 맞춤
    fn refresh_title(&mut self) {
        let on = self.ctl.state().pref_bool("widget", true);
        let content = if on { self.content(Target::Bar, "") } else { crate::title::Content { parts: Vec::new(), pages: None, across: false } };
        self.title_gear.tick();
        self.title_dots.tick();
        let hover = (self.title_gear.shown(), self.title_dots.level());
        let dark = self.tray.as_ref().is_some_and(crate::title::is_dark);
        let shape = format!("{on}{}", content.shape());
        let sig = format!("{on}{}{dark}", content.sig());
        let fresh = sig != self.title_sig;
        if fresh || hover != self.title_hover_drawn {
            self.title_hover_drawn = hover;
            let layout = if on { crate::title::menubar(&content, dark, hover.0, hover.1) } else { crate::title::rabbit(dark) };
            let account = content.pages.as_ref().and(content.parts.first()).map(|p| p.id.clone());
            if let Some((old, before, _)) = self.title.take().filter(|old| old.2 != shape) {
                self.title_turn = Some((old, Instant::now(), before.is_some() && account.is_some() && before != account));
            }
            self.title = Some((layout, account, shape));
            self.draw_title();
        }
        if fresh {
            // 진단: 메뉴 막대에 보인 글자 (바뀔 때만)
            let text = content
                .parts
                .iter()
                .map(|p| {
                    let items = p.items.iter().map(|i| format!("{}{} {}{}", i.label, if i.bar.is_some() { " ▬" } else { "" }, i.value, i.second.as_ref().map(|s| format!(" {s}")).unwrap_or_default()));
                    format!("[{}] {}{}", p.provider.name(), items.collect::<Vec<_>>().join("  "), p.note.as_deref().unwrap_or(""))
                })
                .collect::<Vec<_>>()
                .join(" │ ");
            log(&format!("메뉴 막대: {}", if text.is_empty() { "(사용량 없음)" } else { &text }));
            self.title_sig = sig;
        }
    }

    /// 표시 값을 바꿀 위젯. 메뉴 막대 위젯이 꺼져 있고 화면 위젯만 켜져 있으면 화면 위젯 (Windows와 같음)
    fn mode_target(&self) -> Target {
        if !self.ctl.state().pref_bool("widget", true) && usagi_core::screen_widget::enabled(self.ctl.state()) { Target::Screen } else { Target::Bar }
    }

    /// 메뉴: 명령만 (사용량은 메뉴 막대와 설정 창에서 봄)
    fn refresh_menu(&mut self) {
        let mode = self.ctl.toggle_mode_label(self.mode_target());
        let bar_on = self.ctl.state().pref_bool("widget", true);
        let screen_on = usagi_core::screen_widget::enabled(self.ctl.state());
        let locked = usagi_core::screen_widget::locked(self.ctl.state());
        // 언어도 넣어 둠: 바뀌면 항목 글자를 새 언어로 다시 만듦
        let sig = format!("{mode}{bar_on}{screen_on}{locked}{}", usagi_core::i18n::lang().code());
        if sig == self.menu_sig {
            return;
        }
        self.menu_sig = sig;
        let menu = Menu::new();
        let _ = menu.append(&MenuItem::with_id("settings", usagi_core::tr!("설정 열기…", "Open settings…"), true, None));
        let _ = menu.append(&MenuItem::with_id("refresh", usagi_core::tr!("지금 새로고침", "Refresh now"), true, None));
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&CheckMenuItem::with_id("widget", usagi_core::tr!("메뉴 막대 위젯", "Menu bar widget"), true, bar_on, None));
        let _ = menu.append(&CheckMenuItem::with_id("screenWidget", usagi_core::tr!("화면 위젯", "On-screen widget"), true, screen_on, None));
        let _ = menu.append(&CheckMenuItem::with_id("screenWidgetLock", usagi_core::tr!("화면 위젯 잠금", "Lock on-screen widget"), screen_on, locked, None));
        let _ = menu.append(&MenuItem::with_id("mode", mode, true, None));
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&MenuItem::with_id("quit", usagi_core::tr!("usAgI 종료", "Quit usAgI"), true, None));
        self.menu = menu;
    }

    fn draw_title(&mut self) {
        let turn = self.title_turn.take().and_then(|(old, start, slides)| Some((old, usagi_core::motion::turn(start)?, start, slides)));
        if let (Some(tray), Some((layout, ..))) = (&self.tray, &self.title) {
            crate::title::apply(tray, layout, turn.as_ref().map(|(old, step, _, slides)| (old.clone(), *step, *slides)));
        }
        self.title_turn = turn.map(|(old, _, start, slides)| (old, start, slides));
    }

    /// 움직이는 위젯의 다음 장면을 그림. 더 움직일 것이 없으면 false
    fn animate(&mut self) -> bool {
        let moving = |app: &Self| (app.title_turn.is_some() || app.title_gear.moving() || app.title_dots.moving(), app.screen.as_ref().is_some_and(ScreenWidget::animating));
        let (title, card) = moving(self);
        if self.title_gear.moving() || self.title_dots.moving() {
            self.refresh_title();
        }
        if title && self.title_turn.is_some() {
            self.draw_title();
        }
        if card {
            self.refresh_screen_widget();
        }
        moving(self) != (false, false)
    }

    /// 앞에 있는 앱이 바뀔 때마다 알림을 받음 (앱이 끝날 때까지)
    fn watch_front_app(&self) {
        let proxy = self.proxy.clone();
        let changed = block2::RcBlock::new(move |_: std::ptr::NonNull<objc2_foundation::NSNotification>| {
            let _ = proxy.send_event(UserEvent::FrontApp);
        });
        let center = objc2_app_kit::NSWorkspace::sharedWorkspace().notificationCenter();
        let observer = unsafe { center.addObserverForName_object_queue_usingBlock(Some(objc2_app_kit::NSWorkspaceDidActivateApplicationNotification), None, None, &changed) };
        std::mem::forget(observer);
    }

    /// 설정 창이 앞에 있으면 화면 위젯이 그 뒤로, 다른 앱이 앞이면 다시 항상 위
    fn sync_card_stack(&mut self) {
        if self.screen.as_mut().is_some_and(|card| card.set_under(self.settings.as_ref().map(SettingsWindow::pid))) {
            self.check_card_stack_soon();
        }
    }

    /// 앞에 있는 앱이 바뀐 뒤에 설정 창이 올라오기도 해서 조금 뒤에 다시 봄
    fn check_card_stack_soon(&mut self) {
        if self.settings.is_some() && self.screen.is_some() {
            self.stack_checks = [150, 1000].map(|ms| Instant::now() + Duration::from_millis(ms)).to_vec();
        }
    }

    /// 퍼센트 ↔ 남은 시간, 둘 다 보는 중이면 순서 바꾸기
    fn toggle_values(&mut self, target: Target) {
        let fx = self.ctl.toggle_mode(target);
        self.run(fx);
    }

    /// 화면 위젯을 설정대로 켜고 끄고, 내용과 자리를 맞춤
    fn refresh_screen_widget(&mut self) {
        if !usagi_core::screen_widget::enabled(self.ctl.state()) {
            // 서서히 사라진 뒤에 없앰
            if self.screen.as_mut().is_some_and(|w| w.leave(self.ctl.state())) {
                self.screen = None;
            }
            return;
        }
        if self.screen.is_none() {
            let proxy = self.proxy.clone();
            self.screen = ScreenWidget::new(move |action| {
                let _ = proxy.send_event(UserEvent::ScreenWidget(action));
            });
        }
        let (content, paper) = (self.content(Target::Screen, ""), self.card_paper());
        if let Some(w) = &mut self.screen {
            w.update(&content, self.ctl.widget_state(), paper);
            if let Some(spot) = w.take_pin() {
                self.ctl.move_screen_widget(&spot);
            }
        }
        self.sync_card_stack();
    }

    /// 화면 위젯 바탕
    fn card_paper(&self) -> Paper {
        usagi_core::screen_widget::paper(self.ctl.widget_state(), !self.tray.as_ref().is_some_and(crate::title::is_dark))
    }

    /// 메뉴 누름
    fn on_menu(&mut self, id: &str) {
        match id {
            "mode" => self.toggle_values(self.mode_target()),
            "quit" => self.exit = true,
            "settings" => self.open_settings(),
            "refresh" => self.ctl.refresh_all(),
            "widget" => {
                let on = self.ctl.state().pref_bool("widget", true);
                let fx = self.ctl.set_pref("widget", serde_json::json!(!on));
                self.run(fx);
            }
            "screenWidget" => {
                let on = usagi_core::screen_widget::enabled(self.ctl.state());
                let fx = self.ctl.set_pref("screenWidget", serde_json::json!(!on));
                self.run(fx);
            }
            "screenWidgetLock" => {
                let on = usagi_core::screen_widget::locked(self.ctl.state());
                let fx = self.ctl.set_pref("screenWidgetLock", serde_json::json!(!on));
                self.run(fx);
            }
            _ => {}
        }
    }

    /// 클릭: 톱니바퀴로 바뀐 로고는 설정, 하나씩 볼 때는 다음 계정, 나머지는 메뉴. Option을 누르고 클릭하면 언제나 메뉴
    fn on_click(&mut self, x: f64) {
        if objc2_app_kit::NSEvent::modifierFlags_class().contains(objc2_app_kit::NSEventModifierFlags::Option) {
            return self.show_menu(x);
        }
        self.on_hover(Some(x));
        let gear = self.title_gear.is_over();
        if !gear {
            self.title_rest = Some(x);
        }
        if !gear && !self.paged() {
            return self.show_menu(x);
        }
        if let Some(t) = &self.tray {
            crate::title::unhighlight(t);
        }
        if gear {
            self.open_settings();
        } else {
            self.turn_account(Target::Bar);
        }
    }

    /// 우클릭: 퍼센트 ↔ 남은 시간, 둘 다 보는 중이면 순서 바꾸기 (메뉴의 "보기 바꾸기"와 같음).
    /// 위젯을 껐을 때의 토끼 아이콘은 메뉴
    fn on_right_click(&mut self) {
        if let Some(t) = &self.tray {
            crate::title::unhighlight(t);
        }
        if !self.ctl.state().pref_bool("widget", true) {
            return self.show_menu(objc2_app_kit::NSEvent::mouseLocation().x);
        }
        self.toggle_values(Target::Bar);
    }

    /// 메뉴 막대에서 계정을 하나씩 보는 중
    fn paged(&self) -> bool {
        self.title.as_ref().is_some_and(|t| t.1.is_some())
    }

    fn show_menu(&self, x: f64) {
        if let Some(t) = &self.tray {
            crate::popup::show(t, &self.menu, x);
        }
    }

    /// 마우스를 올린 로고를 톱니바퀴로 바꾸고 계정 점을 보임. 방금 누른 자리 근처에서는 그대로 (계정을 넘기면 로고가 마우스 밑으로 올 수 있음)
    fn on_hover(&mut self, x: Option<f64>) {
        if !self.title_rest.zip(x).is_some_and(|(rest, x)| (rest - x).abs() <= 8.0) {
            self.title_rest = None;
        }
        let over = match (&self.tray, &self.title, x.filter(|_| self.title_rest.is_none())) {
            (Some(tray), Some((layout, ..)), Some(x)) => crate::title::logo_under(tray, layout, x),
            _ => None,
        };
        self.title_gear.hover(over);
        self.title_dots.set(x.is_some() && self.paged());
    }

    // -------------------------------------------------------------- 설정 창

    fn open_settings(&mut self) {
        if let Some(s) = &self.settings {
            s.focus();
            return;
        }
        let proxy = self.proxy.clone();
        match crate::settings_program().and_then(|program| SettingsWindow::open(program, move || {
            let _ = proxy.send_event(UserEvent::SettingsInput);
        })) {
            Ok(s) => {
                self.settings = Some(s);
                self.preview_sent.set(0);
                self.ctl.settings_opened();
            }
            Err(e) => {
                log(&e.to_string());
                notify("usAgI", &e.to_string());
            }
        }
    }

    /// macOS에서 읽는 값: 로그인할 때 실행, 위젯 미리 보기 (위젯 모니터·중요 알림은 없음)
    fn host_info(&self) -> HostInfo {
        let bar_range = Some(crate::title::bar_range(widget_graphs::lines(self.ctl.state(), Target::Bar)));
        HostInfo { autostart: autostart_enabled(), widget_preview: self.widget_preview(), bar_range, ..HostInfo::default() }
    }

    /// 설정 창에서 보고 있는 메뉴 막대나 화면 위젯의 미리 보기 그림 (바뀌지 않았으면 그대로 두라는 표시만)
    fn widget_preview(&self) -> Option<serde_json::Value> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let Some(target) = self.ctl.preview_target() else {
            self.preview_sent.set(0);
            return None;
        };
        let focus = self.ctl.preview_focus();
        let content = self.content(target, focus);
        if target == Target::Screen && content.parts.is_empty() {
            self.preview_sent.set(0);
            return None;
        }
        // 크게 늘린 카드도 미리 보기 그림은 두 배까지만 (보이는 크기는 scale로 맞춤)
        let zoom = usagi_core::screen_widget::zoom(self.ctl.widget_state());
        let drawn = zoom.min(2.0);
        let dark = self.tray.as_ref().is_some_and(crate::title::is_dark);
        let (paper, shrink) = match target {
            Target::Bar => (Paper::plain(!dark), 1.0),
            Target::Screen => (self.card_paper(), drawn / zoom),
        };
        let mut h = DefaultHasher::new();
        (target.keys().name, focus, zoom.to_bits(), content.sig(), paper, usagi_core::i18n::lang().code()).hash(&mut h);
        let key = h.finish() | 1;
        if self.preview_sent.get() == key {
            return Some(serde_json::json!({ "keep": true }));
        }
        let p = match target {
            Target::Bar => crate::title::preview(&content, dark, focus)?,
            Target::Screen => crate::screen_widget::preview(&content, drawn, paper, focus)?,
        };
        self.preview_sent.set(key);
        Some(serde_json::json!({ "target": target.keys().name, "w": p.w, "h": p.h, "scale": p.scale * shrink, "light": paper.light, "back": paper.hex(), "rgba": b64::encode(&p.rgba) }))
    }

    fn push_settings(&self) {
        if let Some(s) = &self.settings {
            s.push(self.ctl.settings_state(&self.host_info()).to_string());
        }
    }
}

/// 사용량을 받기 전의 메뉴 (설정 열기·종료만). 언어를 바꾸면 이걸로 다시 만듦
fn base_menu() -> Menu {
    let menu = Menu::new();
    let _ = menu.append(&MenuItem::with_id("settings", usagi_core::tr!("설정 열기…", "Open settings…"), true, None));
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&MenuItem::with_id("quit", usagi_core::tr!("usAgI 종료", "Quit usAgI"), true, None));
    menu
}

fn view<'a>(snap: &'a Snapshot, acc: &Account) -> Option<&'a ProviderView> {
    snap.providers.iter().find(|p| p.account_id == acc.id)
}

fn open(target: &str) {
    let _ = Command::new("/usr/bin/open").arg(target).spawn();
}

fn esc_applescript(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// macOS 알림 (알림 센터). 앱 자체 알림을 쓸 수 없을 때만 osascript
pub fn notify(title: &str, msg: &str) {
    use std::io::Write;
    use std::process::Stdio;
    if crate::notify::send(title, msg) {
        return;
    }
    let script = format!("display notification \"{}\" with title \"{}\"", esc_applescript(msg), esc_applescript(title));
    let child = Command::new("/usr/bin/osascript").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    if let Ok(mut child) = child {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(script.as_bytes());
        }
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// 디자인 확인용: 예시 값으로 메뉴 막대 미리 보기를 PNG로 (인자: 저장 경로, light, nobars, spent, time, both, timefirst, brand, loggedout, antigravity, fable, lines=<줄 수>, bar=<막대 길이>, mixed(계정마다 다른 모양), graphs(그래프마다 다른 모양), screen, across(옆으로), page=<계정 번호>, named, turn=<전환 0..1, 첫 계정에서 넘어옴>, gear=<톱니바퀴 0..1>, zoom=<화면 위젯 배율>, back=<바탕 색: light, dark, clear, #RRGGBB>, edge(투명한 바탕에 마우스를 올린 테두리), focus=<codex 또는 codex:5h>)
#[cfg(debug_assertions)]
pub fn write_menubar_preview(args: &[String]) {
    use crate::title::{Bar, Item, Part};
    use usagi_core::engine::ProviderId;
    let has = |f: &str| args.iter().any(|a| a == f);
    let path = args.first().cloned().unwrap_or_else(|| "menubar.png".into());
    let time_first = has("time") || has("timefirst");
    let look = Look {
        show: if has("both") { Show::Both { time_first } } else if time_first { Show::Time } else { Show::Percent },
        bars: !has("nobars"),
        bar_px: args.iter().find_map(|a| a.strip_prefix("bar=")).and_then(|v| v.parse().ok()),
        lines: args.iter().find_map(|a| a.strip_prefix("lines=")).and_then(|v| v.parse().ok()).unwrap_or(2),
        ..Look::default()
    };
    let (one_line, plain) = if has("mixed") { (Look { show: Show::Both { time_first: true }, lines: 1, ..look }, Look { bars: false, lines: 4, show: Show::Time, ..look }) } else { (look, look) };
    let item = |look: Look, label: &str, ratio: f64, left: f64| {
        let (look, ink) = match label {
            "5h" if has("graphs") => (Look { bar_px: Some(40.0), ..look }, Some((255, 176, 32))),
            "7d" if has("graphs") => (Look { show: Show::Both { time_first: false }, ..look }, None),
            _ if has("graphs") => (Look { bars: false, show: Show::Time, ..look }, None),
            _ => (look, None),
        };
        let (percent, time) = (texts::fmt_usage(ratio, false), if has("screen") { texts::fmt_hm(left) } else { texts::fmt_hm_short(left) });
        let key = label.to_string();
        let label = if has("screen") { label.replace("5h", "5시간").replace("7d", "주간") } else { label.to_string() };
        let (value, second) = if look.show.time_first() { (time, percent) } else { (percent, time) };
        Item { key, show: look.show, ink, label, bar: look.bars.then_some(Bar { fill: ratio, level: texts::level(ratio), len: look.bar_px }), value, second: matches!(look.show, Show::Both { .. }).then_some(second) }
    };
    let first = if has("spent") { 1.0 } else { 0.62 };
    let claude = if has("loggedout") {
        Part { provider: ProviderId::Claude, items: vec![], note: Some(texts::login_needed().into()), id: String::new(), level: Some(2), lines: look.lines }
    } else {
        Part { provider: ProviderId::Claude, items: vec![item(look, "5h", first, 2.0 * 3600.0 + 14.0 * 60.0), item(look, "7d", 0.38, 4.0 * 86400.0 + 17.0 * 3600.0)], note: None, id: String::new(), level: Some(1), lines: look.lines }
    };
    let mut claude = claude;
    if has("fable") {
        claude.items.push(item(look, "Fable", 0.18, 6.0 * 86400.0 + 11.0 * 3600.0));
    }
    let mut parts = vec![claude, Part { provider: ProviderId::Codex, items: vec![item(one_line, "5h", 0.47, 3.0 * 3600.0), item(one_line, "7d", 0.12, 5.0 * 86400.0)], note: None, id: "codex".into(), level: Some(0), lines: one_line.lines }];
    if has("antigravity") {
        // Antigravity 계정 하나는 값, 하나는 마지막 확인 실패
        parts.push(Part { provider: ProviderId::Antigravity, items: vec![item(plain, "5h", 0.21, 3.0 * 3600.0), item(plain, "7d", 0.09, 6.0 * 86400.0), item(plain, "C/G 5h", 0.68, 3.0 * 3600.0), item(plain, "C/G 7d", 0.36, 6.0 * 86400.0)], note: None, id: String::new(), level: Some(1), lines: plain.lines });
        parts.push(Part { provider: ProviderId::Antigravity, items: vec![], note: Some(usagi_core::engine::Trouble::Connection.text().into()), id: String::new(), level: Some(2), lines: look.lines });
    }
    if has("brand") {
        for p in &mut parts {
            let ink = usagi_core::logos::brand_color(p.provider);
            p.items.iter_mut().for_each(|i| i.ink = ink);
        }
    }
    // 하나씩 보기: page=<지금 계정 번호>
    let mut content = crate::title::Content { parts, pages: None, across: has("across") };
    let number = |name: &str| args.iter().find_map(|a| a.strip_prefix(name)).and_then(|v| v.parse::<f32>().ok());
    let mut turned = None;
    let mut state = usagi_core::config::State(serde_json::Map::new());
    state.set_pref("screenWidgetBack", serde_json::json!(args.iter().find_map(|a| a.strip_prefix("back=")).unwrap_or("auto")));
    let (paper, edge) = (usagi_core::screen_widget::paper(&state, has("light")), if has("edge") { 1.0 } else { 0.0 });
    if let Some(current) = args.iter().find_map(|a| a.strip_prefix("page=")).and_then(|v| v.parse::<usize>().ok()).filter(|p| *p < content.parts.len()) {
        content.pages = Some(widget_graphs::Pages { current, name: if has("named") { "업무용 계정".into() } else { String::new() }, levels: content.parts.iter().map(|p| p.level).collect() });
        if let Some(t) = number("turn=").or_else(|| has("screen").then(|| number("gear=").map(|_| 1.0)).flatten()) {
            let step = usagi_core::motion::step(t);
            if has("screen") {
                turned = crate::screen_widget::preview_turn(&content, 0, paper, step, number("gear=").unwrap_or(0.0), edge);
            } else {
                let pages = |current| content.pages.clone().map(|p| widget_graphs::Pages { current, ..p });
                let mut one = |at: usize, pages| crate::title::Content { parts: vec![content.parts.remove(at)], pages, across: false };
                let (old_pages, new_pages) = (pages(0), pages(current));
                let new = one(current, new_pages);
                turned = crate::title::preview_turn(&one(0, old_pages), &new, !has("light"), step);
            }
        } else if !has("screen") {
            content.parts = vec![content.parts.swap_remove(current)];
        }
    }
    if has("screen") && has("edge") && turned.is_none() {
        turned = crate::screen_widget::preview_turn(&content, 0, paper, usagi_core::motion::step(1.0), 0.0, edge);
    }
    let focus = args.iter().find_map(|a| a.strip_prefix("focus=")).unwrap_or("-").to_string();
    let image = if turned.is_some() { turned } else if has("screen") { crate::screen_widget::preview(&content, number("zoom=").unwrap_or(1.0) as f64, paper, &focus) } else { crate::title::preview(&content, !has("light"), &focus) };
    let Some(p) = image else {
        eprintln!("미리 보기 실패");
        return;
    };
    let mut px = p.rgba.clone();
    // 화면 위젯 모서리 밖은 투명함: 바탕색 위에
    for c in px.chunks_exact_mut(4) {
        let inv = 255 - c[3] as u32;
        for (c, bg) in c.iter_mut().zip([90, 120, 160, 255]) {
            *c = (*c as u32 + bg * inv / 255).min(255) as u8;
        }
    }
    match tiny_skia::Pixmap::from_vec(px, tiny_skia::IntSize::from_wh(p.w, p.h).unwrap()).map(|pm| pm.save_png(&path)) {
        Some(Ok(())) => println!("{path} {}x{}", p.w, p.h),
        _ => eprintln!("저장 실패"),
    }
}

// ------------------------------------------------------------------ 로그인할 때 실행 (LaunchAgent)

/// 개발 빌드는 다른 이름 (실제 앱의 등록을 덮어쓰지 않게)
const AGENT_LABEL: &str = if usagi_core::config::DEV_BUILD { "dev.usagi.usagi.dev" } else { "dev.usagi.usagi" };

fn agent_path() -> Option<std::path::PathBuf> {
    usagi_core::logs::home_dir().map(|h| h.join("Library/LaunchAgents").join(format!("{AGENT_LABEL}.plist")))
}

fn autostart_enabled() -> bool {
    agent_path().is_some_and(|p| p.exists())
}

/// .app 묶음 경로 (…/usAgI.app). 묶음 밖에서 실행 중이면 exe 그대로.
fn app_path() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let bundle = exe.parent()?.parent()?.parent()?;
    Some(if bundle.extension().is_some_and(|e| e == "app") { bundle.to_path_buf() } else { exe })
}

fn set_autostart(on: bool) -> Result<(), String> {
    let path = agent_path().ok_or(usagi_core::tr!("홈 폴더 찾기 실패", "Couldn't find the home folder"))?;
    if !on {
        return match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(usagi_core::tr!(
                format!("시작 시 실행 해제 실패 ({error})"),
                format!("Could not turn off start at login ({error})")
            )),
        };
    }
    // 내려받기·임시 폴더(격리된 앱이 옮겨져 실행되는 App Translocation 포함)의 경로는 등록하지 않음
    if let Some(kind) = usagi_core::location::current() {
        return Err(kind.blocked(("로그인 시 실행", "start at login")));
    }
    let app = app_path().ok_or(usagi_core::tr!("앱 위치 찾기 실패", "Couldn't find the app location"))?;
    let target = app.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;");
    let args = if app.extension().is_some_and(|e| e == "app") {
        format!("<string>/usr/bin/open</string><string>-a</string><string>{target}</string>")
    } else {
        format!("<string>{target}</string>")
    };
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{AGENT_LABEL}</string>
  <key>ProgramArguments</key><array>{args}</array>
  <key>RunAtLoad</key><true/>
</dict>
</plist>
"#
    );
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(&path, plist).map_err(|e| usagi_core::tr!(format!("로그인 시 실행 켜기 실패: {e}"), format!("Couldn't turn on open at login: {e}")))
}

/// 앱이 뜰 때: 로그인할 때 실행이 켜져 있는데 등록된 앱이 없어졌거나 내려받기·임시 폴더 사본이면 이 앱으로 다시 등록.
/// 앱을 옮긴 뒤에도 등록이 예전 경로를 가리켜, 로그인해도 아무것도 뜨지 않던 문제를 고침.
/// 고정 위치에 있는 다른 사본을 가리키는 등록은 그대로 둠. 이 앱이 내려받기·임시 폴더에 있으면 바꾸지 않음 ([`set_autostart`]가 거절)
fn refresh_autostart() {
    let Some(path) = agent_path() else { return };
    // 등록 파일이 없으면 꺼진 상태
    let Ok(plist) = std::fs::read_to_string(&path) else { return };
    let (Some(target), Some(me)) = (agent_target(&plist), app_path()) else { return };
    if usagi_core::location::current().is_some() {
        return;
    }
    let transient = usagi_core::location::transient(&target).is_some();
    if adopts(&target, target.exists(), transient, &me) {
        match set_autostart(true) {
            Ok(()) => log("로그인 시 실행: 옮긴 앱 위치로 다시 등록"),
            Err(error) => log(&format!("로그인 시 실행 다시 등록 실패: {error}")),
        }
    }
}

/// 이 앱이 등록을 넘겨받을지: 등록된 앱이 이 앱이 아니고, 없어졌거나 내려받기·임시 폴더 사본일 때만
fn adopts(target: &std::path::Path, target_exists: bool, target_transient: bool, me: &std::path::Path) -> bool {
    let canon = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
    canon(target) != canon(me) && (!target_exists || target_transient)
}

/// [`set_autostart`]가 쓴 등록 파일에서 여는 앱 경로: `/usr/bin/open -a <앱>`이면 그 앱, 아니면 첫 인자(실행 파일)
fn agent_target(plist: &str) -> Option<std::path::PathBuf> {
    let (_, rest) = plist.split_once("<key>ProgramArguments</key>")?;
    let (array, _) = rest.split_once("</array>")?;
    let args: Vec<String> = array
        .split("<string>")
        .skip(1)
        .filter_map(|part| part.split_once("</string>"))
        .map(|(text, _)| text.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"))
        .collect();
    let target = match args.iter().position(|arg| arg == "-a") {
        Some(i) if args.first().is_some_and(|program| program == "/usr/bin/open") => args.get(i + 1)?,
        _ => args.first()?,
    };
    (!target.is_empty()).then(|| std::path::PathBuf::from(target))
}

/// 앱 아이콘 .iconset (빌드 스크립트가 iconutil로 .icns를 만듦)
pub fn write_iconset(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    for (n, name) in [
        (16, "icon_16x16.png"),
        (32, "icon_16x16@2x.png"),
        (32, "icon_32x32.png"),
        (64, "icon_32x32@2x.png"),
        (128, "icon_128x128.png"),
        (256, "icon_128x128@2x.png"),
        (256, "icon_256x256.png"),
        (512, "icon_256x256@2x.png"),
        (512, "icon_512x512.png"),
        (1024, "icon_512x512@2x.png"),
    ] {
        if let Some(png) = mac_app_icon(n).and_then(|pm| pm.encode_png().ok()) {
            let _ = std::fs::write(dir.join(name), png);
        }
    }
}

fn mac_app_icon(size: u32) -> Option<tiny_skia::Pixmap> {
    use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Transform};

    let mut icon = Pixmap::new(size, size)?;
    // Leave a transparent margin around the rounded macOS icon tile.
    let mut tile = PathBuilder::new();
    tile.move_to(29.0, 10.0);
    tile.line_to(71.0, 10.0);
    tile.quad_to(90.0, 10.0, 90.0, 29.0);
    tile.line_to(90.0, 71.0);
    tile.quad_to(90.0, 90.0, 71.0, 90.0);
    tile.line_to(29.0, 90.0);
    tile.quad_to(10.0, 90.0, 10.0, 71.0);
    tile.line_to(10.0, 29.0);
    tile.quad_to(10.0, 10.0, 29.0, 10.0);
    tile.close();

    let mut black = Paint::default();
    black.set_color_rgba8(0, 0, 0, 255);
    black.anti_alias = true;
    let scale = size as f32 / 100.0;
    icon.fill_path(&tile.finish()?, &black, FillRule::Winding, Transform::from_scale(scale, scale), None);

    let rabbit_size = (size as f32 * 0.70).round() as u32;
    let rabbit = usagi_core::rabbit::app_icon(rabbit_size)?;
    let offset = ((size - rabbit_size) / 2) as i32;
    icon.draw_pixmap(offset, offset, rabbit.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    Some(icon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn reads_the_app_the_launch_agent_opens() {
        let plist = r#"<plist version="1.0">
<dict>
  <key>Label</key><string>dev.usagi.usagi</string>
  <key>ProgramArguments</key><array><string>/usr/bin/open</string><string>-a</string><string>/Users/me/Tools &amp; Apps/usAgI.app</string></array>
  <key>RunAtLoad</key><true/>
</dict>
</plist>"#;
        assert_eq!(agent_target(plist), Some("/Users/me/Tools & Apps/usAgI.app".into()));
        let bare = "<key>ProgramArguments</key><array><string>/Users/me/usagi-mac</string></array>";
        assert_eq!(agent_target(bare), Some("/Users/me/usagi-mac".into()));
        assert_eq!(agent_target("<key>Label</key><string>x</string>"), None, "ProgramArguments가 없으면 모름");
    }

    #[test]
    fn adopts_only_missing_or_transient_registrations() {
        let me = Path::new("/Applications/usAgI.app");
        let desktop = Path::new("/Users/me/Desktop/usAgI.app");
        assert!(adopts(desktop, false, false, me), "옮겨서 없어진 앱은 넘겨받음");
        assert!(adopts(Path::new("/Users/me/Downloads/usAgI.app"), true, true, me), "내려받기 사본은 넘겨받음");
        assert!(!adopts(desktop, true, false, me), "고정 위치에 있는 다른 사본은 그대로");
        assert!(!adopts(me, false, true, me), "이미 이 앱을 가리키면 다시 쓰지 않음");
    }
}
