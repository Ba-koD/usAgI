//! Native settings view shared by the desktop hosts.
mod view_state;

use serde_json::{json, Value};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::io::{self, BufRead, Write};

/// 첫 상태를 받았을 때 언어를 한 번은 꼭 적용 (Slint가 시스템 언어로 먼저 골랐을 수 있음)
static LANG_SET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
slint::include_modules!();

fn send(message: Value) {
    let _ = writeln!(io::stdout().lock(), "{message}");
}

/// 칩을 줄마다 들어가는 만큼 놓을 때 각 줄이 시작하는 번호들, 마지막은 전체 개수 (첫 줄 폭 first, 다음 줄부터 room). 한 줄에 적어도 하나
fn chip_rows(widths: &[f32], first: f32, room: f32, gap: f32) -> Vec<i32> {
    let mut starts = vec![0];
    let (mut used, mut limit) = (0.0, first);
    for (i, w) in widths.iter().enumerate() {
        if used > 0.0 && used + gap + w > limit {
            starts.push(i as i32);
            (used, limit) = (*w, room);
        } else {
            used += if used > 0.0 { gap + w } else { *w };
        }
    }
    starts.push(widths.len() as i32);
    starts
}

/// 모양 설정 하나를 본체에 보낼 명령. id가 비어 있으면 위젯 전체 설정, 아니면 그 계정·그래프의 따로 설정
fn look_command(id: &str, target: &str, key: &str, value: &str) -> Option<Value> {
    let screen = target == "screen";
    let parsed = match key {
        "on" | "bars" => json!(value == "true"),
        "rows" | "barPx" => json!(value.parse::<f64>().ok().filter(|n| n.is_finite())?),
        _ => json!(value),
    };
    if !id.is_empty() {
        // 계정·그래프는 순서까지 한 값으로 저장
        let (key, parsed) = if key == "order" { ("show", json!(if value == "time" { "bothTime" } else { "both" })) } else { (key, parsed) };
        return Some(json!({"cmd":"accountLook","id":id,"target":target,"key":key,"value":parsed}));
    }
    let key = match (key, screen) {
        ("show", false) => "mode",
        ("show", true) => "screenWidgetMode",
        ("order", false) => "valueOrder",
        ("order", true) => "screenWidgetOrder",
        ("ink", false) => "menubarInk",
        ("ink", true) => "screenWidgetInk",
        ("bars", false) => "bars",
        ("bars", true) => "screenWidgetBars",
        ("rows", false) => "menubarRows",
        ("rows", true) => "screenWidgetRows",
        ("barPx", false) => "barPx",
        ("barPx", true) => "screenWidgetBarPx",
        _ => return None,
    };
    Some(json!({"cmd":"pref","key":key,"value":parsed}))
}

fn wire_actions(view: &SettingsView) {
    view.on_preview_target(|target, focus| send(json!({"cmd":"widgetPreview","target":target.as_str(),"focus":focus.as_str()})));
    let actions = view.global::<Actions>();
    actions.on_has_threshold(|values, threshold| values.iter().any(|v| v == threshold));
    actions.on_hex(|text| usagi_core::ui::ink_value(&text).filter(|v| v.starts_with('#')).unwrap_or_default().into());
    actions.on_hard_to_see(|text, back| usagi_core::ui::hard_to_see((text.red(), text.green(), text.blue()), (back.red(), back.green(), back.blue())));
    actions.on_chip_rows(|texts, count, widest, add, first, room, gap| {
        // 칩 = 글자 + 아이콘·여백 44px. 글자 폭이 나중에 바뀌어도 다시 계산되게 추적하며 읽음
        let text = |i| texts.row_data_tracked(i).filter(|w| *w > 0.0).unwrap_or(widest);
        let mut widths: Vec<f32> = (0..count.max(0) as usize).map(|i| text(i) + 44.0).collect();
        if add > 0.0 {
            widths.push(add);
        }
        ModelRc::new(VecModel::from(chip_rows(&widths, first, room, gap)))
    });
    actions.on_command(|cmd| send(json!({"cmd":cmd.as_str()})));
    actions.on_reset_page(|scope| send(json!({"cmd":"resetPrefs","scope":scope.as_str()})));
    actions.on_draft(|key, value| {
        send(if key.is_empty() { json!({"cmd":"draft"}) } else { json!({"cmd":"draft","set":{"cmd":"pref","key":key.as_str(),"value":value}}) });
    });
    actions.on_look(|id, target, key, value, draft| {
        if let Some(set) = look_command(&id, &target, &key, &value) {
            send(if draft { json!({"cmd":"draft","set":set}) } else { set });
        }
    });
    let weak = view.as_weak();
    actions.on_pick_monitor(move |i| {
        if let Some(value) = weak.upgrade().and_then(|view| view_state::pick_monitor(&view, i as usize)) {
            send(json!({"cmd":"pref","key":"monitor","value":value}));
        }
    });
    actions.on_pref(|key, value| {
        let key = key.as_str();
        let value = match key {
            // 갱신 주기(분): 미리 정한 값이나 직접 입력한 값. 화면 위젯 크기·불투명도(%)
            "refresh" | "screenWidgetSize" | "screenWidgetOpacity" => value.parse::<f64>().ok().filter(|m| m.is_finite()).map(|m| json!(m)),
            "monitor" | "side" | "basis" | "theme" | "logo" | "locale" | "widgetView" | "screenWidgetView" | "screenWidgetBack" => Some(json!(value.as_str())),
            // 화면 위젯을 처음 위치로
            "screenWidgetAt" => Some(Value::Null),
            _ => value.parse::<bool>().ok().map(Value::Bool),
        };
        if let Some(value) = value {
            send(json!({"cmd":"pref","key":key,"value":value}));
        }
    });
    let weak = view.as_weak();
    actions.on_account(move |cmd, id, value| {
        let (cmd, id, value) = (cmd.as_str(), id.as_str(), value.as_str());
        let message = match cmd {
            "addNew" => json!({"cmd":cmd,"provider":id,"preferExisting":value=="preferExisting"}),
            "openUsage" | "openGuide" => json!({"cmd":cmd,"provider":id}),
            "loginCode" => json!({"cmd":cmd,"code":value}),
            "label" => json!({"cmd":"account","id":id,"field":cmd,"value":value}),
            "collapse" => json!({"cmd":cmd,"id":id,"value":value=="true"}),
            // 본체의 답을 기다리지 않고 목록을 바로 옮김. 줄을 빼서 넣으므로 나머지 카드는 그대로 남음
            "move" => {
                let Some(view) = weak.upgrade() else { return };
                let accounts = view.get_accounts();
                let Some(rows) = accounts.as_any().downcast_ref::<VecModel<Account>>() else { return };
                let (Some(from), Ok(to)) = (rows.iter().position(|a| a.id == id), value.parse::<usize>()) else { return };
                if to >= rows.row_count() {
                    return;
                }
                let moved = rows.remove(from);
                rows.insert(to, moved);
                json!({"cmd":"reorder","ids":rows.iter().map(|a| a.id.to_string()).collect::<Vec<_>>()})
            }
            _ => json!({"cmd":cmd,"id":id}),
        };
        send(message);
    });
    wire_rule_editor(view);
    // 그래프 알림 하나 (코어 cmd: threshold / alertItem, kind: pct | reset)
    actions.on_alert(|op, key, kind, old, new| {
        let kind = if kind == 1 { "reset" } else { "pct" };
        let key = key.as_str();
        let message = match op.as_str() {
            "add" => json!({"cmd":"threshold","key":key,"kind":kind,"op":"add","new":new}),
            "replace" => json!({"cmd":"threshold","key":key,"kind":kind,"op":"replace","old":old,"new":new}),
            "delete" => json!({"cmd":"threshold","key":key,"kind":kind,"op":"delete","old":old}),
            "toggle" => json!({"cmd":"alertItem","key":key,"kind":kind,"value":old,"on":new != 0}),
            _ => return,
        };
        send(message);
    });
    // 계정 만료 알림 한 종류 (켜짐, 며칠 전)
    actions.on_expiry(|id, kind, on, days| {
        send(json!({"cmd":"expiry","id":id.as_str(),"kind":kind.as_str(),"on":on,"days":days}));
    });
    // 위젯에 넣고 빼기. 그 계정의 모든 그래프를 같이 보내 모두 같아지면 계정 전체로 저장되게 함
    let weak = view.as_weak();
    actions.on_graph(move |target, key, on| {
        let Some(view) = weak.upgrade() else { return };
        let graphs = view.get_accounts().iter().map(|a| a.meters.iter().map(|m| m.key.to_string()).collect::<Vec<_>>())
            .find(|keys| keys.iter().any(|k| key == k.as_str())).unwrap_or_default();
        send(json!({"cmd":"meterWidget","key":key.as_str(),"target":target.as_str(),"value":on,"graphs":graphs}));
    });
    let weak = view.as_weak();
    actions.on_meter(move |op, key, old, new| {
        let key = key.as_str();
        let basis = match old { 1 => "used", 2 => "left", _ => "default" };
        let message = match op.as_str() {
            "basis" => json!({"cmd":"meterBasis","key":key,"value":basis}),
            // 계정의 모든 그래프 (위젯 설정의 계정 기준)
            "accountBasis" => {
                let Some(view) = weak.upgrade() else { return };
                let graphs = view.get_accounts().iter().find(|a| a.id.as_str() == key)
                    .map(|a| a.meters.iter().map(|m| m.key.to_string()).collect::<Vec<_>>()).unwrap_or_default();
                json!({"cmd":"meterBasis","graphs":graphs,"value":basis})
            }
            "enabled" => json!({"cmd":"alert","key":key,"on":old!=0}),
            _ => json!({"cmd":"threshold","key":key,"op":op.as_str(),"old":old,"new":new}),
        };
        send(message);
    });
}

fn rule_condition(item: RuleCondition) -> Option<usagi_core::alert_rules::Condition> {
    Some(usagi_core::alert_rules::Condition {
        metric: *view_state::METRICS.get(item.metric as usize)?,
        op: *view_state::COMPARISONS.get(item.op as usize)?,
        value: u32::try_from(item.value).ok()?,
    })
}

fn update_rule_summary(actions: &Actions<'_>) {
    let separator = if actions.get_rule_logic() == 0 {
        usagi_core::tr!(" 그리고 ", " and ")
    } else {
        usagi_core::tr!(" 또는 ", " or ")
    };
    let terms = actions.get_rule_conditions().iter().filter_map(rule_condition).map(|term| {
        format!("{} {}", term.metric.label(), term.description())
    }).collect::<Vec<_>>();
    actions.set_rule_summary(terms.join(separator).into());
}

fn wire_rule_editor(view: &SettingsView) {
    use usagi_core::alert_rules::Logic;
    let actions = view.global::<Actions>();
    let weak = view.as_weak();
    actions.on_open_rule(move |key, label, maximum, rule| {
        let Some(view) = weak.upgrade() else { return };
        let actions = view.global::<Actions>();
        let mut draft = rule.conditions.iter().collect::<Vec<_>>();
        if draft.is_empty() {
            draft = vec![
                RuleCondition { metric: 0, op: 1, value: maximum.min(60) },
                RuleCondition { metric: 1, op: 1, value: 20 },
            ];
        }
        actions.set_rule_meter(label);
        actions.set_rule_max(maximum);
        actions.set_rule_id(rule.id);
        actions.set_rule_logic(rule.logic);
        actions.set_rule_conditions(ModelRc::new(VecModel::from(draft)));
        actions.set_rule_key(key);
        update_rule_summary(&actions);
    });
    let weak = view.as_weak();
    actions.on_rule_logic_changed(move || {
        if let Some(view) = weak.upgrade() { update_rule_summary(&view.global::<Actions>()); }
    });
    let weak = view.as_weak();
    actions.on_rule_row(move |field, index, value| {
        let Some(view) = weak.upgrade() else { return };
        let actions = view.global::<Actions>();
        let model = actions.get_rule_conditions();
        let Some(rows) = model.as_any().downcast_ref::<VecModel<RuleCondition>>() else { return };
        if field == "add" {
            let metric = (0..3).find(|metric| rows.iter().all(|condition| condition.metric != *metric)).unwrap_or(1);
            let (op, value) = match metric {
                0 => (1, actions.get_rule_max().min(60)),
                1 => (1, 20),
                _ => (4, 80),
            };
            rows.push(RuleCondition { metric, op, value });
            update_rule_summary(&actions);
            return;
        }
        let index = index as usize;
        let Some(mut row) = rows.row_data(index) else { return };
        match field.as_str() {
            "remove" if rows.row_count() > 1 => {
                rows.remove(index);
                update_rule_summary(&actions);
                return;
            }
            "metric" if (0..3).contains(&value) && row.metric != value => {
                row.metric = value;
                row.value = match value { 0 => actions.get_rule_max().min(60), 1 => 20, _ => 80 };
                row.op = if value == 2 { 4 } else { 1 };
            }
            "operator" if (0..5).contains(&value) => row.op = value,
            "value" => row.value = value.clamp(0, if row.metric == 0 { actions.get_rule_max() } else { 100 }),
            _ => return,
        }
        if rows.row_data(index) != Some(row.clone()) {
            rows.set_row_data(index, row);
            update_rule_summary(&actions);
        }
    });
    let weak = view.as_weak();
    actions.on_save_rule(move || {
        let Some(view) = weak.upgrade() else { return };
        let actions = view.global::<Actions>();
        let draft = actions.get_rule_conditions();
        let conditions = draft.iter().map(rule_condition).collect::<Option<Vec<_>>>();
        let Some(conditions) = conditions.filter(|items| !items.is_empty()) else { return };
        let id = actions.get_rule_id();
        let logic = if actions.get_rule_logic() == 0 { Logic::And } else { Logic::Or };
        send(json!({"cmd":"alertRule", "op": if id == 0 { "add" } else { "edit" },
            "key":actions.get_rule_key().as_str(), "id":id, "logic":logic, "conditions":conditions}));
        actions.set_rule_key("".into());
    });
    let weak = view.as_weak();
    actions.on_delete_rule(move |key, id| {
        send(json!({"cmd":"alertRule","op":"delete","key":key.as_str(),"id":id}));
        if let Some(view) = weak.upgrade() { view.global::<Actions>().set_selected_rule_key("".into()); }
    });
}

/// 개발용 마우스 입력: "<down|move|up|exit>:x:y" (창 안 논리 픽셀)
fn pointer_event(text: &str) -> Option<slint::platform::WindowEvent> {
    use slint::platform::{PointerEventButton, WindowEvent};
    let mut parts = text.split(':');
    let kind = parts.next()?;
    let position = slint::LogicalPosition::new(parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    let button = PointerEventButton::Left;
    Some(match kind {
        "down" => WindowEvent::PointerPressed { position, button },
        "move" => WindowEvent::PointerMoved { position },
        "up" => WindowEvent::PointerReleased { position, button },
        "exit" => WindowEvent::PointerExited,
        "wheel-up" => WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 60.0 },
        "wheel-down" => WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -60.0 },
        _ => return None,
    })
}

pub fn run() -> Result<(), slint::PlatformError> {
    // 작업 표시줄: 본체(시작 메뉴 바로 가기)와 다른 앱 ID를 줘서, 바로 가기 아이콘 대신 창 아이콘(로고 색 설정)을 쓰게 함
    #[cfg(windows)]
    live::set_app_id();
    let view = SettingsView::new()?;
    #[cfg(all(target_os = "macos", feature = "external-fonts"))]
    load_bundled_fonts(view.window())?;
    #[cfg(windows)]
    {
        view.global::<Motion>().set_live_clock(true);
        let weak = view.as_weak();
        view.on_resizing(move || live::start(weak.clone()));
    }
    view.set_accounts(ModelRc::new(VecModel::default()));
    view.set_font_license(include_str!("../ui/fonts/OFL.txt").into());
    wire_actions(&view);
    view.show()?;
    let weak = view.as_weak();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if weak
                .upgrade_in_event_loop(move |view| {
                    if message == "focus" {
                        view.window().with_winit_window(|w| {
                            w.set_minimized(false);
                            w.focus_window();
                        });
                    } else if let Some(preview) = message.get("widgetPreviewOnly") {
                        view_state::apply_widget_preview(&view, preview);
                    } else if message.is_object() {
                        // 언어: 영어면 번역 묶음, 한국어면 원문 ("")
                        let lang = if message["lang"] == "en" { usagi_core::i18n::Lang::En } else { usagi_core::i18n::Lang::Ko };
                        if lang != usagi_core::i18n::lang() || !LANG_SET.swap(true, std::sync::atomic::Ordering::Relaxed) {
                            usagi_core::i18n::set(lang);
                            let _ = slint::select_bundled_translation(if lang == usagi_core::i18n::Lang::En { "en" } else { "" });
                            // 글자 길이가 바뀌어 옮겨 가는 것은 움직임 없이 바로 제자리로
                            view.global::<Motion>().set_pressed(false);
                        }
                        view_state::apply(&view, &message);
                    } else if cfg!(debug_assertions) {
                        // 개발용 화면 캡처: "page:N" 페이지 전환, "sidebar" 사이드바 펼치기·접기, "confirm" 확인 창,
                        // "pointer:<down|move|up|exit|wheel-up|wheel-down>:x:y" 실제 마우스를 쓰지 않는 왼쪽 단추·휠 입력
                        match message.as_str().unwrap_or_default() {
                            "sidebar" => view.set_sidebar_flipped(!view.get_sidebar_flipped()),
                            // "open:<이름>": 조건부 팝업 열기 (add:<키>, add-reset:<키>, edit:<키>:<종류>:<값>, basis:<키>, providers)
                            open if open.starts_with("open:") => {
                                view.global::<Debug>().set_open("".into());
                                view.global::<Debug>().set_open(open["open:".len()..].into());
                                // 그리는 도중에 열린 팝업은 다음 그리기 요청이 없으면 열림 애니메이션이 멈춰 있음 (캡처용으로 몇 번 다시 그림)
                                for ms in [40u64, 120, 260] {
                                    let weak = view.as_weak();
                                    slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || {
                                        if let Some(v) = weak.upgrade() {
                                            v.window().request_redraw();
                                        }
                                    });
                                }
                            }
                            "confirm" => {
                                view.global::<Actions>().set_confirm_text(usagi_core::tr!("usAgI 종료 확인", "Quit usAgI?").into());
                                view.global::<Actions>().set_confirm_cmd("quit".into());
                            }
                            // "confirm:<cmd>": 설정 초기화·계정 삭제 확인 창
                            c if c.starts_with("confirm:") => {
                                let (cmd, id) = c["confirm:".len()..].split_once(':').unwrap_or((&c["confirm:".len()..], ""));
                                let text = match cmd {
                                    "resetSettings" => usagi_core::tr!("설정 초기화 확인", "Reset settings?"),
                                    _ => usagi_core::tr!("계정 삭제 확인", "Remove this account?"),
                                };
                                view.global::<Actions>().set_confirm_text(text.into());
                                view.global::<Actions>().set_confirm_cmd(cmd.into());
                                view.global::<Actions>().set_confirm_id(id.into());
                            }
                            other => {
                                if let Some(n) = other.strip_prefix("page:").and_then(|n| n.parse().ok()) {
                                    view.set_page(n);
                                } else if let Some(px) = other.strip_prefix("scroll:").and_then(|n| n.parse::<f32>().ok()) {
                                    view.set_debug_scroll(px);
                                } else if let Some(event) = other.strip_prefix("pointer:").and_then(pointer_event) {
                                    let _ = view.window().dispatch_event_with_result(event);
                                }
                            }
                        }
                    }
                })
                .is_err()
            {
                return;
            }
        }
        let _ = slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        });
    });
    send(json!({"cmd":"ready"}));
    slint::run_event_loop()
}

#[cfg(all(target_os = "macos", feature = "external-fonts"))]
fn load_bundled_fonts(window: &slint::Window) -> Result<(), slint::PlatformError> {
    // Slint exposes dynamic font registration through its renderer.
    use slint::private_unstable_api::re_exports::WindowInner;

    let exe = std::env::current_exe().map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    let contents = exe.parent().and_then(std::path::Path::parent)
        .ok_or_else(|| slint::PlatformError::Other("Missing app bundle".into()))?;
    let fonts = contents.join("Resources/Fonts");
    let adapter = WindowInner::from_pub(window).window_adapter();
    for name in ["UsagiUI-Medium.otf", "UsagiUI-SemiBold.otf"] {
        adapter.renderer().register_font_from_path(&fonts.join(name))
            .map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    }
    Ok(())
}

pub fn main_window() {
    if let Err(e) = run() {
        send(json!({"cmd":"settingsError","error":e.to_string()}));
    }
}

/// Windows: 창 테두리를 끄는 동안(시스템 크기 조절 루프) Slint의 애니메이션·타이머 시계가 멈추므로,
/// 그동안만 스레드 타이머로 시계를 돌리고 다시 그림. 루프가 끝나면 타이머를 멈춤.
#[cfg(windows)]
mod live {
    use super::SettingsView;
    use std::cell::{Cell, RefCell};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetGUIThreadInfo, KillTimer, SetTimer, GUITHREADINFO, GUI_INMOVESIZE};

    thread_local! {
        static TIMER: Cell<usize> = const { Cell::new(0) };
        static VIEW: RefCell<Option<slint::Weak<SettingsView>>> = const { RefCell::new(None) };
    }

    pub fn set_app_id() {
        let id: Vec<u16> = "usAgI.Settings".encode_utf16().chain(Some(0)).collect();
        unsafe { SetCurrentProcessExplicitAppUserModelID(id.as_ptr()) };
    }

    fn sizing() -> bool {
        let mut info: GUITHREADINFO = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
        unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut info) != 0 && info.flags & GUI_INMOVESIZE != 0 }
    }

    pub fn start(view: slint::Weak<SettingsView>) {
        VIEW.with(|v| *v.borrow_mut() = Some(view));
        if TIMER.get() == 0 && sizing() {
            // 약 60fps
            TIMER.set(unsafe { SetTimer(std::ptr::null_mut(), 0, 15, Some(tick)) });
        }
    }

    unsafe extern "system" fn tick(_: HWND, _: u32, id: usize, _: u32) {
        if !sizing() {
            unsafe { KillTimer(std::ptr::null_mut(), id) };
            TIMER.set(0);
            return;
        }
        // 직전 그리기에서 애니메이션이 돌고 있었을 때만 다시 그림 (그 외에는 크기 변화가 알아서 다시 그림)
        VIEW.with(|v| {
            let view = v.borrow().as_ref().and_then(|w| w.upgrade());
            use slint::ComponentHandle;
            let animating = view.as_ref().is_some_and(|view| view.window().has_active_animations());
            slint::platform::update_timers_and_animations();
            if let (true, Some(view)) = (animating, view) {
                view.window().request_redraw();
            }
        });
    }
}
