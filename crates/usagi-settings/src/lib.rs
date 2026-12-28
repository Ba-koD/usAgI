//! Native settings view shared by the desktop hosts.
mod alert_guard;
mod view_state;

use serde_json::{json, Value};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::io::{self, BufRead, Write};
use usagi_core::time::{self, Parts, HOUR};
use view_state::{HistoryFrame, RangeKey, ZoomBack};

/// 첫 상태를 받았을 때 언어를 한 번은 꼭 적용 (Slint가 시스템 언어로 먼저 골랐을 수 있음)
static LANG_SET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
slint::include_modules!();

thread_local! {
    /// 알림 삭제 확인 (계정마다 5분 유예, 이번 창에서 새로 만든 알림)
    static ALERT_GUARD: std::cell::RefCell<alert_guard::AlertDeleteGuard> = std::cell::RefCell::default();
}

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

/// 검색: 대소문자를 가리지 않고 글자 안에 찾는 말이 있는지 (앞뒤 빈칸은 무시, 비어 있으면 모두)
fn contains_ci(text: &str, query: &str) -> bool {
    let query = query.trim();
    query.is_empty() || text.to_lowercase().contains(&query.to_lowercase())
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

/// 그래프 확대 기간 (epoch 초, `historySpan`의 "<시작>:<끝>"). `a`·`b`는 양 끝 (그래프 왼쪽 0 ~ 오른쪽 1).
/// - 끌기 (`drag`): 양 끝을 가까운 현지 정시로, 적어도 1시간 (모자라면 가운데가 든 1시간). 끌기는 하루 보기로 보지 않음
/// - 한 번 누름: 7일·30일·90일·1년·전체 보기에서 누른 날 0시 ~ 다음 날 0시. 그 밖에는 None.
///   7일·30일은 본체가 하루를 같은 폭의 칸으로 그리므로 칸 번호로 날짜를 셈 (서머타임으로 23·25시간인 날도 맞게)
///
/// `parts`·`to_ts`는 현지 시간 변환 (시험에서 시간대를 고정하려고 받음)
fn zoom_span(frame: &HistoryFrame, a: f32, b: f32, drag: bool, parts: impl Fn(f64) -> Parts, to_ts: impl Fn(i32, u32, u32, u32, u32) -> Option<f64>) -> Option<(f64, f64)> {
    if !(a.is_finite() && b.is_finite() && frame.start.is_finite() && frame.end > frame.start) {
        return None;
    }
    let (a, b) = (f64::from(a).clamp(0.0, 1.0), f64::from(b).clamp(0.0, 1.0));
    let (lo, hi) = (a.min(b), a.max(b));
    let at = |k: f64| frame.start + k * (frame.end - frame.start);
    // 현지 정시: 분·초를 뺌 (30분 단위 시간대도 맞게)
    let hour_floor = |t: f64| {
        let whole = t.floor();
        whole - f64::from(parts(whole).minute) * 60.0 - whole.rem_euclid(60.0)
    };
    if drag {
        let nearest = |t: f64| {
            let start = hour_floor(t);
            if t - start >= HOUR / 2.0 { start + HOUR } else { start }
        };
        let (from, to) = (nearest(at(lo)), nearest(at(hi)));
        if to - from >= HOUR {
            return Some((from, to));
        }
        let from = hour_floor((at(lo) + at(hi)) / 2.0);
        return Some((from, from + HOUR));
    }
    let day = match frame.range {
        RangeKey::Week | RangeKey::Month => {
            let slots = if frame.range == RangeKey::Week { 7.0 } else { 30.0 };
            let slot = (lo.min(0.999_999) * slots).floor() as i64;
            // 첫 칸의 날짜 (하루 안쪽 시각으로 읽음: 자정에 서머타임이 바뀌는 곳)
            let first = parts(frame.start + HOUR);
            time::add_days(first.year, first.month, first.day, slot)
        }
        range if range.drills_into_days() => {
            let p = parts(at(lo));
            (p.year, p.month, p.day)
        }
        _ => return None,
    };
    let start = to_ts(day.0, day.1, day.2, 0, 0)?;
    let (y, m, d) = time::add_days(day.0, day.1, day.2, 1);
    let end = to_ts(y, m, d, 0, 0)?;
    (end > start).then_some((start, end))
}

/// 끄는 동안 보여 줄 구간 글자 (zoom_span과 같은 정시 계산): "12/10 09:00 ~ 15:00 · 6시간"
fn zoom_label(frame: &HistoryFrame, a: f32, b: f32, parts: impl Fn(f64) -> Parts, to_ts: impl Fn(i32, u32, u32, u32, u32) -> Option<f64>) -> String {
    let Some((from, to)) = zoom_span(frame, a, b, true, &parts, &to_ts) else { return String::new(); };
    let (s, e) = (parts(from), parts(to));
    let next_day = time::add_days(s.year, s.month, s.day, 1);
    let range = if (s.year, s.month, s.day) == (e.year, e.month, e.day) {
        format!("{}/{:02} {:02}:00 ~ {:02}:00", s.month, s.day, s.hour, e.hour)
    } else if (e.year, e.month, e.day) == next_day && e.hour == 0 && e.minute == 0 {
        format!("{}/{:02} {:02}:00 ~ 24:00", s.month, s.day, s.hour)
    } else if s.year == e.year {
        format!("{}/{:02} {:02}:00 ~ {}/{:02} {:02}:00", s.month, s.day, s.hour, e.month, e.day, e.hour)
    } else {
        format!("{}/{:02}/{:02} {:02}:00 ~ {}/{:02}/{:02} {:02}:00", s.year, s.month, s.day, s.hour, e.year, e.month, e.day, e.hour)
    };
    let hours = ((to - from) / HOUR).round().max(1.0) as i64;
    let span = if hours >= 24 && hours % 24 == 0 {
        let days = hours / 24;
        usagi_core::tr!(format!("{days}일"), format!("{days}d"))
    } else if hours >= 24 {
        let (days, rem) = (hours / 24, hours % 24);
        usagi_core::tr!(format!("{days}일 {rem}시간"), format!("{days}d {rem}h"))
    } else {
        usagi_core::tr!(format!("{hours}시간"), format!("{hours}h"))
    };
    format!("{range} · {span}")
}

/// 확대할 때 기억할 돌아갈 기간: 직접 지정이 아닌 보기에서 확대하면 그 기간, 직접 지정에서 처음 확대하면 그 시작·끝.
/// 이미 확대한 직접 지정을 다시 확대하면 처음 기억한 것을 그대로 둠
fn zoom_back_after(current: Option<ZoomBack>, frame: &HistoryFrame) -> ZoomBack {
    match (frame.range, current) {
        (RangeKey::Custom, Some(back)) => back,
        (RangeKey::Custom, None) => ZoomBack { range: RangeKey::Custom, span: Some((frame.start, frame.end)) },
        (range, _) => ZoomBack { range, span: None },
    }
}

/// [원래 기간으로]에서 본체에 보낼 명령: 기억한 기간 (직접 지정이었으면 그 시작·끝), 모르면 24시간
fn unzoom_message(back: Option<ZoomBack>) -> Value {
    match back {
        Some(ZoomBack { range: RangeKey::Custom, span: Some(span) }) => json!({"cmd":"pref","key":"historySpan","value":span_value(span)}),
        Some(ZoomBack { range: RangeKey::Custom, span: None }) | None => json!({"cmd":"pref","key":"historyRange","value":"24h"}),
        Some(ZoomBack { range, .. }) => json!({"cmd":"pref","key":"historyRange","value":range.key()}),
    }
}

/// 확대 기간을 본체에 보낼 값 ("<시작>:<끝>", 초 단위 정수)
fn span_value((from, to): (f64, f64)) -> String {
    format!("{}:{}", from.round() as i64, to.round() as i64)
}

fn wire_actions(view: &SettingsView) {
    view.on_preview_target(|target, focus| send(json!({"cmd":"widgetPreview","target":target.as_str(),"focus":focus.as_str()})));
    let actions = view.global::<Actions>();
    actions.on_has_threshold(|values, threshold| values.iter().any(|v| v == threshold));
    actions.on_contains_ci(|text, query| contains_ci(&text, &query));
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
    actions.on_pill_rows(|texts, count, widest, chrome, room, gap| {
        // 단추 = 글자 + 글자 밖 폭 (계정은 로고·여백, 그래프는 여백만). 글자 폭이 나중에 바뀌어도 다시 계산되게 추적하며 읽음
        let text = |i| texts.row_data_tracked(i).filter(|w| *w > 0.0).unwrap_or(widest);
        let widths: Vec<f32> = (0..count.max(0) as usize).map(|i| text(i) + chrome).collect();
        ModelRc::new(VecModel::from(chip_rows(&widths, room, room, gap)))
    });
    actions.on_command(|cmd| send(json!({"cmd":cmd.as_str()})));
    actions.on_submit_api_key(|id, provider, key| send(json!({"cmd":"submitApiKey","id":id.as_str(),"provider":provider.as_str(),"key":key.as_str()})));
    actions.on_use_env_api_key(|id, provider| send(json!({"cmd":"useEnvApiKey","id":id.as_str(),"provider":provider.as_str()})));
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
        let value = pref_value(key, &value);
        if let Some(value) = value {
            // 기간을 직접 바꾸면 (기간 고르기·직접 지정 고르기·주기 줄·이번 주기 기준) 확대 전 기간은 잊음
            if matches!(key, "historyRange" | "historySpan" | "historyCycleMeter") {
                view_state::ZOOM_BACK.set(None);
            }
            send(json!({"cmd":"pref","key":key,"value":value}));
        }
    });
    // 그래프를 끌어 확대하거나 한 번 눌러 그날 하루로 (직접 지정). 처음 확대할 때의 기간을 기억해 [원래 기간으로]
    actions.on_zoom_history(|a, b, drag| {
        let Some(frame) = view_state::HISTORY_FRAME.get() else { return };
        let Some(span) = zoom_span(&frame, a, b, drag, time::local, time::local_to_ts) else { return };
        view_state::ZOOM_BACK.set(Some(zoom_back_after(view_state::ZOOM_BACK.get(), &frame)));
        send(json!({"cmd":"pref","key":"historySpan","value":span_value(span)}));
    });
    actions.on_zoom_preview(|a, b| {
        view_state::HISTORY_FRAME.get()
            .map(|frame| zoom_label(&frame, a, b, time::local, time::local_to_ts))
            .unwrap_or_default()
            .into()
    });
    actions.on_unzoom_history(|| send(unzoom_message(view_state::ZOOM_BACK.take())));
    let weak = view.as_weak();
    actions.on_account(move |cmd, id, value| {
        let (cmd, id, value) = (cmd.as_str(), id.as_str(), value.as_str());
        let message = match cmd {
            "addNew" => json!({"cmd":cmd,"provider":id,"preferExisting":value=="preferExisting"}),
            "openUsage" | "openGuide" => json!({"cmd":cmd,"provider":id}),
            "loginCode" => json!({"cmd":cmd,"code":value}),
            "label" => json!({"cmd":"account","id":id,"field":cmd,"value":value}),
            "collapse" => json!({"cmd":cmd,"id":id,"value":value=="true"}),
            // 기록 파일 전체 삭제·정리 (확인 창에서)
            "clearHistory" | "compactHistory" => json!({"cmd":cmd}),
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
    let weak = view.as_weak();
    actions.on_alert(move |op, key, kind_index, old, new| {
        use alert_guard::AlertToken;
        let kind = if kind_index == 1 { "reset" } else { "pct" };
        let key = key.as_str();
        let token = |value| AlertToken::Threshold { key: key.to_owned(), kind: kind_index, value };
        let taken = weak.upgrade().is_some_and(|view| has_alert(&view, key, kind_index, new));
        let message = match op.as_str() {
            "add" => {
                if !taken {
                    ALERT_GUARD.with_borrow_mut(|g| g.added(token(new)));
                }
                json!({"cmd":"threshold","key":key,"kind":kind,"op":"add","new":new})
            }
            "replace" => {
                ALERT_GUARD.with_borrow_mut(|g| g.replaced(&token(old), token(new), taken));
                json!({"cmd":"threshold","key":key,"kind":kind,"op":"replace","old":old,"new":new})
            }
            "delete" => {
                let message = json!({"cmd":"threshold","key":key,"kind":kind,"op":"delete","old":old});
                let Some(view) = weak.upgrade() else { return };
                let summary = alert_summary(&view, key, |meter| {
                    meter.alerts.iter().find(|a| a.kind == kind_index && a.value == old).map(|a| a.text.to_string())
                });
                request_alert_delete(&view, token(old), message, &summary);
                return;
            }
            "toggle" => json!({"cmd":"alertItem","key":key,"kind":kind,"value":old,"on":new != 0}),
            _ => return,
        };
        send(message);
    });
    // 확인 창: 보류한 알림 삭제를 보내고 그 계정은 5분 유예, 취소는 버림
    actions.on_confirm_alert_delete(|| {
        if let Some(message) = ALERT_GUARD.with_borrow_mut(|g| g.confirm(std::time::Instant::now())) {
            send(message);
        }
    });
    actions.on_cancel_alert_delete(|| ALERT_GUARD.with_borrow_mut(|g| g.cancel()));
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
        let taken = op == "replace" && weak.upgrade().is_some_and(|view| has_alert(&view, key, 0, new));
        ALERT_GUARD.with_borrow_mut(|g| note_meter_op(g, &op, key, old, new, taken));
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

/// 그 그래프에 같은 종류·값의 알림(켜짐·꺼짐 포함)이 이미 있는지 (중복 추가·바꾸기 거절 판별용)
fn has_alert(view: &SettingsView, key: &str, kind: i32, value: i32) -> bool {
    view.get_accounts().iter().flat_map(|a| a.meters.iter().collect::<Vec<_>>())
        .find(|m| m.key == key)
        .is_some_and(|m| m.alerts.iter().any(|a| a.kind == kind && a.value == value))
}

/// 막대 위 눈금을 끌어 사용량 알림 값을 바꿈 (Actions.meter "replace"): 알림 칩 편집과 같게 새 알림 여부를 옮김
fn note_meter_op(guard: &mut alert_guard::AlertDeleteGuard, op: &str, key: &str, old: i32, new: i32, target_exists: bool) {
    if op == "replace" {
        let token = |value| alert_guard::AlertToken::Threshold { key: key.to_owned(), kind: 0, value };
        guard.replaced(&token(old), token(new), target_exists);
    }
}

/// 확인 창에 보일 알림: "그래프 · 알림" (그래프를 못 찾으면 알림만)
fn alert_summary(view: &SettingsView, key: &str, item: impl Fn(&Meter) -> Option<String>) -> String {
    let meter = view.get_accounts().iter().flat_map(|a| a.meters.iter().collect::<Vec<_>>()).find(|m| m.key == key);
    let Some(meter) = meter else { return item_fallback(key) };
    match item(&meter) {
        Some(text) if !meter.label.is_empty() => format!("{} · {text}", meter.label),
        Some(text) => text,
        None => meter.label.to_string(),
    }
}

fn item_fallback(key: &str) -> String {
    key.split_once(':').map_or(key, |(_, meter)| meter).to_owned()
}

/// 알림 삭제: 유예 중인 계정의 기존 알림은 바로 보내고, 아니면 확인 창
fn request_alert_delete(view: &SettingsView, token: alert_guard::AlertToken, message: Value, summary: &str) {
    match ALERT_GUARD.with_borrow_mut(|g| g.request(token, message, std::time::Instant::now())) {
        alert_guard::Decision::Now(message) => send(message),
        alert_guard::Decision::Confirm => {
            let actions = view.global::<Actions>();
            actions.set_confirm_text(usagi_core::tr!("알림 삭제 확인", "Delete alert?").into());
            actions.set_confirm_detail(usagi_core::tr!(
                format!("{summary} 알림을 삭제함.\n확인 후 5분간 이 계정의 기존 알림은 바로 삭제"),
                format!("Deletes {summary}.\nExisting alerts on this account can be deleted directly for 5 minutes after confirming.")
            ).into());
            actions.set_confirm_id("".into());
            actions.set_confirm_cmd("confirmAlertDelete".into());
        }
    }
}

/// 새 복합 알림을 기다리는 그래프: 받은 상태에서 새로 생긴 규칙 번호를 새 알림으로
fn observe_new_rules(view: &SettingsView) {
    for account in view.get_accounts().iter() {
        for meter in account.meters.iter() {
            let ids: Vec<i32> = meter.compound.iter().map(|r| r.id).collect();
            ALERT_GUARD.with_borrow_mut(|g| g.observe_rules(&meter.key, &ids));
        }
    }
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
        if id == 0 {
            // 새 복합 알림: 지금 있는 번호를 적어 두고 다음 상태에서 새 번호를 찾음
            let key = actions.get_rule_key();
            let existing: Vec<i32> = view.get_accounts().iter().flat_map(|a| a.meters.iter().collect::<Vec<_>>())
                .filter(|m| m.key == key).flat_map(|m| m.compound.iter().map(|r| r.id).collect::<Vec<_>>()).collect();
            ALERT_GUARD.with_borrow_mut(|g| g.rule_saved(&key, existing));
        }
        send(json!({"cmd":"alertRule", "op": if id == 0 { "add" } else { "edit" },
            "key":actions.get_rule_key().as_str(), "id":id, "logic":logic, "conditions":conditions}));
        actions.set_rule_key("".into());
    });
    let weak = view.as_weak();
    actions.on_delete_rule(move |key, id| {
        let Some(view) = weak.upgrade() else { return };
        let message = json!({"cmd":"alertRule","op":"delete","key":key.as_str(),"id":id});
        let summary = alert_summary(&view, &key, |_| Some(usagi_core::tr!("복합 알림", "compound alert").to_string()));
        request_alert_delete(&view, alert_guard::AlertToken::Rule { key: key.to_string(), id }, message, &summary);
        view.global::<Actions>().set_selected_rule_key("".into());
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
                        observe_new_rules(&view);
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

/// 설정 창 고르기 값을 본체 pref 값으로: 숫자·글자·참거짓 (모르는 글자 키는 참거짓으로 읽어 맞지 않으면 보내지 않음)
fn pref_value(key: &str, value: &str) -> Option<Value> {
    match key {
        // 갱신 주기(분): 미리 정한 값이나 직접 입력한 값. 화면 위젯 크기·불투명도(%)
        "refresh" | "screenWidgetSize" | "screenWidgetOpacity" => value.parse::<f64>().ok().filter(|m| m.is_finite()).map(|m| json!(m)),
        "monitor" | "side" | "basis" | "theme" | "logo" | "locale" | "widgetView" | "screenWidgetView" | "screenWidgetBack" => Some(json!(value)),
        // 기록 페이지 보기: 기간, 계정, 그래프 이름, 겹쳐 볼 그래프 켜고 끄기, 이번 주기의 기준 그래프, 사용량·남은 양, 직접 지정 기간,
        // 보관 기간 (마일스톤 켜고 끄기는 참·거짓)
        "historyRange" | "historyAccount" | "historyMeter" | "historyMeterToggle" | "historyCycleMeter" | "historyBasis" | "historySpan" | "historyRetention" => Some(json!(value)),
        // 화면 위젯을 처음 위치로
        "screenWidgetAt" => Some(Value::Null),
        _ => value.parse::<bool>().ok().map(Value::Bool),
    }
}

#[cfg(test)]
mod tests {
    use super::{contains_ci, pref_value, span_value, unzoom_message, zoom_back_after, zoom_span, HistoryFrame, RangeKey, ZoomBack};
    use serde_json::json;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, PlatformError, WindowAdapter};
    use slint::ComponentHandle;
    use std::rc::Rc;
    use usagi_core::time::{self, HOUR};

    /// 기록 페이지의 글자 값 설정은 글자 그대로 보냄 (참거짓으로 읽으면 보내지 않고 사라짐)
    #[test]
    fn history_text_prefs_reach_the_host_as_text() {
        for key in ["historyRange", "historyAccount", "historyMeter", "historyMeterToggle", "historyCycleMeter", "historyBasis", "historySpan", "historyRetention"] {
            assert_eq!(pref_value(key, "주간"), Some(json!("주간")), "{key}");
        }
        assert_eq!(pref_value("historyMsReset", "false"), Some(json!(false)));
        assert_eq!(pref_value("historyMsReset", "주간"), None, "참거짓 키에 글자는 보내지 않음");
        assert_eq!(pref_value("refresh", "2.5"), Some(json!(2.5)));
        assert_eq!(pref_value("refresh", "NaN"), None);
    }

    fn headless_settings() -> (super::SettingsView, Rc<MinimalSoftwareWindow>) {
        struct Headless(Rc<MinimalSoftwareWindow>);
        impl Platform for Headless {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> { Ok(self.0.clone()) }
        }

        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
        let view = super::SettingsView::new().unwrap();
        view.show().unwrap();
        (view, window)
    }

    #[test]
    fn settings_view_renders_responsive_look_layout_headlessly() {
        let (view, window) = headless_settings();
        view.set_page(2);
        for width in [640_u32, 700, 760, 1000] {
            window.set_size(slint::PhysicalSize::new(width, 700));
            slint::platform::update_timers_and_animations();
            let mut pixels = vec![slint::Rgb8Pixel::new(0, 0, 0); width as usize * 700];
            window.request_redraw();
            assert!(window.draw_if_needed(|renderer| { renderer.render(&mut pixels, width as usize); }));
            assert!(pixels.iter().any(|pixel| *pixel != pixels[0]), "blank settings view at {width}px");
        }
    }

    #[test]
    fn subscription_tip_follows_pointer_keyboard_and_account_updates() {
        use slint::platform::{Key, WindowEvent};
        let (view, window) = headless_settings();
        let tip = view.global::<super::SubscriptionTip>();
        let end = json!({ "ends": "12월 23일(수)", "endsAt": "2026년 12월 23일(수) 오전 9시", "remaining": "7일" });
        let older = json!({ "ends": "12월 23일(수)" });
        let (active, inactive) = ("codex-1", "");
        let state = |subscription: &serde_json::Value| json!({ "accounts": [{
            "id": active, "provider": "codex", "name": "Codex", "login": { "state": "in" },
            "subscription": subscription,
            "meters": [{ "label": "5시간", "exact": true, "ratio": 0.42 }, { "label": "주간", "exact": true, "ratio": 0.08 }],
        }] });
        let apply = |subscription: &serde_json::Value| super::view_state::apply(&view, &state(subscription));
        let send = |event| { view.window().dispatch_event(event); };
        let move_to = |x, y| send(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(x, y) });
        let click = |x, y| {
            let position = slint::LogicalPosition::new(x, y);
            let button = slint::platform::PointerEventButton::Left;
            send(WindowEvent::PointerPressed { position, button });
            send(WindowEvent::PointerReleased { position, button });
        };
        let key = |key: Key| {
            send(WindowEvent::KeyPressed { text: key.into() });
            send(WindowEvent::KeyReleased { text: key.into() });
        };
        let render = |width: u32| {
            let mut pixels = vec![slint::Rgb8Pixel::new(0, 0, 0); width as usize * 700];
            slint::platform::update_timers_and_animations();
            window.request_redraw();
            assert!(window.draw_if_needed(|renderer| { renderer.render(&mut pixels, width as usize); }));
        };
        for (width, chip_x) in [(1000, 350.0), (640, 185.0)] {
            window.set_size(slint::PhysicalSize::new(width, 700));
            apply(&end);
            render(width);
            move_to(chip_x, 185.0);
            assert_eq!(tip.get_id(), active, "{width}px");
            let anchored_y = tip.get_bottom();
            assert_eq!(tip.get_detail().ends_at, "2026년 12월 23일(수) 오전 9시");
            render(width);

            move_to(chip_x, anchored_y + 3.0);
            std::thread::sleep(std::time::Duration::from_millis(140));
            slint::platform::update_timers_and_animations();
            assert_eq!(tip.get_id(), active, "{width}px pointer crossing the gap");
            move_to(2.0, 2.0);
            render(width);
            std::thread::sleep(std::time::Duration::from_millis(140));
            slint::platform::update_timers_and_animations();
            assert_eq!(tip.get_id(), inactive, "{width}px pointer left");

            click(chip_x, 185.0);
            assert!(tip.get_pinned());
            click(2.0, 2.0);
            assert_eq!(tip.get_id(), inactive);
            move_to(chip_x, 185.0);
            assert_eq!(tip.get_id(), active);
            apply(&json!({ "ends": "12월 23일(수)", "endsAt": "2026년 12월 23일(수) 오전 9시", "remaining": "6일 23시간" }));
            render(width);
            assert_eq!(tip.get_detail().remaining, "6일 23시간");
            apply(&serde_json::Value::Null);
            render(width);
            assert_eq!(tip.get_id(), inactive, "expired subscription");

            apply(&older);
            render(width);
            move_to(2.0, 2.0);
            move_to(chip_x, 185.0);
            assert_eq!(tip.get_id(), inactive, "older host sends a date without details");
            move_to(2.0, 2.0);
        }

        apply(&end);
        render(640);
        for _ in 0..24 {
            key(Key::Tab);
            if tip.get_id() == active { break; }
        }
        assert_eq!(tip.get_id(), active, "keyboard focus on the subscription chip");
        key(Key::Escape);
        assert_eq!(tip.get_id(), inactive);
        key(Key::Return);
        assert!(tip.get_pinned());
        key(Key::Escape);
        assert_eq!(tip.get_id(), inactive);
    }

    /// 개발용: USAGI_SETTINGS_SHOT_DIR이 있으면 그린 화면을 PPM으로 저장 (테스트 결과와 상관없음)
    fn dump(pixels: &[slint::Rgb8Pixel], width: u32, height: u32, name: &str) {
        let Some(dir) = std::env::var_os("USAGI_SETTINGS_SHOT_DIR") else { return };
        let mut out = format!("P6\n{width} {height}\n255\n").into_bytes();
        out.extend(pixels.iter().flat_map(|p| [p.r, p.g, p.b]));
        std::fs::write(std::path::Path::new(&dir).join(format!("{name}.ppm")), out).unwrap();
    }

    /// 버전 선택 상자: 열기, 마지막 줄까지 굴려 고르기, 설치 → 확인 창 글자, 확인 → 본체로 보낼 명령 (1000·640px)
    #[test]
    fn version_picker_scrolls_to_the_last_row_and_confirms_the_install() {
        use slint::platform::{PointerEventButton, WindowEvent};
        use std::cell::RefCell;
        let (view, window) = headless_settings();
        let sent: Rc<RefCell<Vec<(String, String, String)>>> = Rc::default();
        let log = sent.clone();
        view.global::<super::Actions>().on_account(move |cmd, id, value| log.borrow_mut().push((cmd.into(), id.into(), value.into())));
        // 본체가 만드는 이전 버전 확인 글자 (가장 긴 경우)
        const OLDER: &str = "지금 버전(v0.9.0-beta.6)보다 이전 버전. 그 버전에 없는 기능과 설정은 쓸 수 없음. 설치하면 자동 업데이트 끔. 다시 켜면 최신 버전으로 업데이트. 설치 후 usAgI 다시 시작.";
        let versions: Vec<String> = (0..12).map(|i| format!("0.{}.0", 20 - i)).collect();
        // 맨 위는 지금 버전 (확인 창 글자 없음)
        const CURRENT: &str = "0.21.0-beta.12";
        let choices: Vec<_> = std::iter::once(json!({ "version": CURRENT, "label": format!("v{CURRENT} · 베타 (현재)"), "current": true }))
            .chain(versions.iter().map(|v| json!({
                "version": v, "label": format!("v{v}"), "title": format!("v{v} 설치 확인"), "detail": format!("{v}: {OLDER}"),
            }))).collect();
        let state = json!({ "version": CURRENT, "update": {
            "status": "latest", "checkedAt": "15:12", "current": CURRENT, "choices": choices, "choicesNote": "지금 계정을 불러오지 못하는 이전 버전 2개 제외",
        }});
        let send = |event| { view.window().dispatch_event(event); };
        let click = |x: f32, y: f32| {
            let position = slint::LogicalPosition::new(x, y);
            send(WindowEvent::PointerMoved { position });
            send(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
            send(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
        };
        let render = |width: u32, name: &str| {
            let mut pixels = vec![slint::Rgb8Pixel::new(0, 0, 0); width as usize * 700];
            slint::platform::update_timers_and_animations();
            window.request_redraw();
            window.draw_if_needed(|renderer| { renderer.render(&mut pixels, width as usize); });
            dump(&pixels, width, 700, name);
        };
        let wheel = |x: f32, y: f32, dy: f32| {
            send(WindowEvent::PointerScrolled { position: slint::LogicalPosition::new(x, y), delta_x: 0.0, delta_y: dy });
        };
        let settle = |width: u32, name: &str| {
            for _ in 0..4 { std::thread::sleep(std::time::Duration::from_millis(70)); render(width, name); }
        };
        let actions = view.global::<super::Actions>();
        let empty = json!({ "version": "0.9.0-beta.6", "update": { "status": "latest", "checkedAt": "15:12", "choices": [] }});
        view.set_page(5);
        // (상자 가운데 x, 설치 단추 x, 확인 창 [설치]·[취소] x): 상자와 단추는 줄의 오른쪽 끝, 확인 창은 가운데 420px (긴 글자 세 줄이면 단추 y 395)
        for (width, field_x, install_x, confirm_x, cancel_x) in [(1000_u32, 759.0, 921.0, 659.0, 598.0), (640, 415.0, 577.0, 479.0, 418.0)] {
            window.set_size(slint::PhysicalSize::new(width, 700));
            // 목록이 바뀌면 고른 줄을 풀고, 고르기 전에는 설치 단추가 확인 창을 열지 않음
            super::view_state::apply(&view, &empty);
            settle(width, &format!("versions-{width}-empty"));
            super::view_state::apply(&view, &state);
            settle(width, &format!("versions-{width}-closed"));
            click(install_x, 180.0);
            assert_eq!(actions.get_confirm_cmd(), "", "{width}px 고르기 전");
            assert_eq!(view.get_update().current_choice, 0, "고르기 전 상자에는 지금 버전");
            // 지금 버전 줄을 골라도 설치 단추는 꺼져 있음
            click(field_x, 180.0);
            settle(width, &format!("versions-{width}-open"));
            click(field_x, 228.0);
            settle(width, &format!("versions-{width}-current"));
            click(install_x, 180.0);
            assert_eq!(actions.get_confirm_cmd(), "", "{width}px 지금 버전은 설치하지 않음");
            // 지금 버전 줄이 한 줄에 들어감 (두 줄로 넘치면 y 252도 첫 줄이고, 상자에서는 (현재)가 잘림)
            click(field_x, 180.0);
            settle(width, &format!("versions-{width}-second"));
            click(field_x, 252.0);
            click(install_x, 180.0);
            assert_eq!(actions.get_confirm_id(), "0.20.0", "{width}px 둘째 줄");
            settle(width, &format!("versions-{width}-second-confirm"));
            click(cancel_x, 395.0);
            click(field_x, 180.0);
            settle(width, &format!("versions-{width}-reopen"));
            for _ in 0..12 { wheel(field_x, 330.0, -60.0); }
            settle(width, &format!("versions-{width}-bottom"));
            // 마지막 줄 (목록 아래 안내 바로 위)
            click(field_x, 398.0);
            settle(width, &format!("versions-{width}-picked"));
            click(install_x, 180.0);
            settle(width, &format!("versions-{width}-confirm"));
            assert_eq!(
                (actions.get_confirm_cmd().as_str(), actions.get_confirm_id().as_str(), actions.get_confirm_text().as_str(), actions.get_confirm_detail().as_str()),
                ("installVersion", "0.9.0", "v0.9.0 설치 확인", format!("0.9.0: {OLDER}").as_str()),
                "{width}px"
            );
            // [취소]는 아무것도 보내지 않고 닫음, [설치]는 고른 버전을 본체로
            click(cancel_x, 395.0);
            assert_eq!((actions.get_confirm_cmd().as_str(), sent.borrow().len()), ("", 0), "{width}px 취소");
            click(install_x, 180.0);
            settle(width, &format!("versions-{width}-confirm-again"));
            click(confirm_x, 395.0);
            assert_eq!(actions.get_confirm_cmd(), "", "{width}px 확인 후 닫힘");
            assert_eq!(sent.borrow_mut().drain(..).collect::<Vec<_>>(), [("installVersion".to_string(), "0.9.0".to_string(), String::new())], "{width}px");
        }
    }

    /// 버전 선택 줄의 영어: 번역 묶음으로 그린 화면 (글자는 화면 캡처로 확인)
    #[test]
    fn version_picker_renders_in_english() {
        let (view, window) = headless_settings();
        slint::select_bundled_translation("en").unwrap();
        view.set_page(5);
        const CURRENT: &str = "0.21.0-beta.12";
        let actions = view.global::<super::Actions>();
        for (name, choices) in [("empty", json!([])), ("listed", json!([
            {"version": CURRENT, "label": format!("v{CURRENT} · beta (current)"), "current": true},
            {"version": "0.8.1", "label": "v0.8.1", "title": "Install v0.8.1?", "detail": "x"},
        ]))] {
            super::view_state::apply(&view, &json!({ "version": CURRENT, "update": { "status": "latest", "checkedAt": "3:12 PM", "current": CURRENT, "choices": choices }}));
            for (width, field_x, install_x) in [(1000_u32, 746.0, 915.0), (640, 402.0, 571.0)] {
                window.set_size(slint::PhysicalSize::new(width, 700));
                let mut pixels = vec![slint::Rgb8Pixel::new(0, 0, 0); width as usize * 700];
                for _ in 0..3 {
                    std::thread::sleep(std::time::Duration::from_millis(60));
                    slint::platform::update_timers_and_animations();
                    window.request_redraw();
                    window.draw_if_needed(|renderer| { renderer.render(&mut pixels, width as usize); });
                }
                assert!(pixels.iter().any(|p| *p != pixels[0]));
                dump(&pixels, width, 700, &format!("versions-en-{name}-{width}"));
                if name == "empty" { continue; }
                // 영어도 지금 버전 줄이 한 줄에 들어가 둘째 줄이 y 252
                let click = |x: f32, y: f32| {
                    use slint::platform::{PointerEventButton, WindowEvent};
                    let position = slint::LogicalPosition::new(x, y);
                    view.window().dispatch_event(WindowEvent::PointerMoved { position });
                    view.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
                    view.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
                };
                click(field_x, 180.0);
                for _ in 0..4 {
                    std::thread::sleep(std::time::Duration::from_millis(70));
                    slint::platform::update_timers_and_animations();
                    window.request_redraw();
                    window.draw_if_needed(|renderer| { renderer.render(&mut pixels, width as usize); });
                }
                dump(&pixels, width, 700, &format!("versions-en-open-{width}"));
                click(field_x, 252.0);
                click(install_x, 180.0);
                assert_eq!(actions.get_confirm_id(), "0.8.1", "{width}px 둘째 줄");
                actions.set_confirm_cmd("".into());
                actions.set_confirm_id("".into());
                // 고른 줄을 풀어 다음 너비도 처음부터
                super::view_state::apply(&view, &json!({ "version": CURRENT, "update": { "status": "latest", "choices": [] }}));
                super::view_state::apply(&view, &json!({ "version": CURRENT, "update": { "status": "latest", "checkedAt": "3:12 PM", "current": CURRENT, "choices": choices }}));
            }
        }
    }

    /// 이번 주기 칸: 겹쳐 볼 때 기준 그래프의 주기 이름, 다시 누르면 다음 그래프 (끝이면 처음). 하나만 보면 이번 주기 그대로
    #[test]
    fn history_cycle_segment_names_the_basis_and_swaps_to_the_next_meter() {
        let (view, window) = headless_settings();
        view.set_page(1);
        let state = |selected: &[&str], cycle: &str, label: &str| json!({"prefs": {"history": true}, "history": {
            "enabled": true, "range": "cycle", "account": "claude-1", "provider": "claude", "hasData": true,
            "accounts": [{"id": "claude-1", "name": "Claude", "provider": "claude", "has": true}],
            "meters": [{"key": "5시간", "label": "5시간"}, {"key": "주간", "label": "주간"}, {"key": "Fable 주간", "label": "Fable 주간"}],
            "selectedMeters": selected,
            "series": selected.iter().enumerate().map(|(i, key)| json!({"key": key, "label": key, "colorIndex": i, "samples": [{"has": true, "peak": 10}]})).collect::<Vec<_>>(),
            "cycleMeter": cycle, "cycleLabel": label,
        }});
        let g = view.global::<super::History>();
        let check = |selected: &[&str], cycle: &str, label: &str, expected: (&str, i32, &str)| {
            super::view_state::apply(&view, &state(selected, cycle, label));
            assert_eq!((g.get_cycle_label().as_str(), g.get_cycle_index(), g.invoke_next_cycle_meter().as_str()), expected, "{selected:?} {cycle}");
            window.set_size(slint::PhysicalSize::new(640, 700));
            let mut pixels = vec![slint::Rgb8Pixel::new(0, 0, 0); 640 * 700];
            window.request_redraw();
            window.draw_if_needed(|renderer| { renderer.render(&mut pixels, 640); });
        };
        check(&["5시간", "주간"], "5시간", "5시간 주기", ("5시간 주기", 0, "주간"));
        check(&["5시간", "주간"], "주간", "주간 주기", ("주간 주기", 1, "5시간"));
        check(&["5시간", "주간"], "주간", "Weekly cycle", ("Weekly cycle", 1, "5시간"));
        check(&["5시간", "주간", "Fable 주간"], "Fable 주간", "Fable 주간 주기", ("Fable 주간 주기", 2, "5시간"));
        check(&["주간"], "주간", "", ("", -1, ""));
    }

    fn seoul(y: i32, m: u32, d: u32, h: u32, mi: u32) -> f64 {
        time::to_ts_in(y, m, d, h, mi, &time::tz_named("Asia/Seoul").unwrap()).unwrap()
    }

    fn zoom_in(zone: &str, frame: &HistoryFrame, a: f32, b: f32) -> Option<(f64, f64)> {
        zoom_at(zone, frame, a, b, true)
    }

    fn click_in(zone: &str, frame: &HistoryFrame, at: f32) -> Option<(f64, f64)> {
        zoom_at(zone, frame, at, at, false)
    }

    fn zoom_at(zone: &str, frame: &HistoryFrame, a: f32, b: f32, drag: bool) -> Option<(f64, f64)> {
        let tz = time::tz_named(zone).unwrap();
        zoom_span(frame, a, b, drag, |t| time::parts_in(t, &tz), |y, m, d, h, mi| time::to_ts_in(y, m, d, h, mi, &tz))
    }

    #[test]
    fn dragging_zooms_to_whole_local_hours_with_exact_timestamps() {
        // 7일 보기: 12월 3일 0시 ~ 12월 10일 0시 (10자리 시각, f32로는 128초씩 뭉개짐)
        let frame = HistoryFrame { start: seoul(2026, 12, 3, 0, 0), end: seoul(2026, 12, 10, 0, 0), range: RangeKey::Week };
        // 1/7 ~ 2/7 지점 = 12월 4일 0시 ~ 12월 5일 0시 (f32 위치 오차는 가까운 정시로)
        assert_eq!(zoom_in("Asia/Seoul", &frame, 1.0 / 7.0, 2.0 / 7.0), Some((seoul(2026, 12, 4, 0, 0), seoul(2026, 12, 5, 0, 0))));
        // 거꾸로 끌어도 같음, 범위 밖은 양 끝으로
        assert_eq!(zoom_in("Asia/Seoul", &frame, 2.0 / 7.0, 1.0 / 7.0), zoom_in("Asia/Seoul", &frame, 1.0 / 7.0, 2.0 / 7.0));
        assert_eq!(zoom_in("Asia/Seoul", &frame, -0.4, 1.7), Some((frame.start, frame.end)));
        // 24시간 보기에서 40분 남짓 끈 구간: 가운데가 든 1시간
        let day = HistoryFrame { start: seoul(2026, 12, 9, 14, 0), end: seoul(2026, 12, 10, 14, 0), range: RangeKey::Day };
        let (from, to) = zoom_in("Asia/Seoul", &day, 0.50, 0.535).unwrap();
        assert_eq!((from, to - from), (seoul(2026, 12, 10, 2, 0), HOUR), "적어도 1시간");
        // 30분 단위 시간대도 현지 정시
        let kolkata = |h| time::to_ts_in(2026, 12, 9, h, 0, &time::tz_named("Asia/Kolkata").unwrap()).unwrap();
        let frame = HistoryFrame { start: kolkata(0), end: kolkata(0) + 24.0 * HOUR, range: RangeKey::Day };
        assert_eq!(zoom_in("Asia/Kolkata", &frame, 0.25, 0.5), Some((kolkata(6), kolkata(12))));
        assert_eq!(span_value((1_796_900_000.0, 1_796_903_600.4)), "1796900000:1796903600");
    }

    #[test]
    fn a_click_opens_that_local_day_in_week_and_longer_views() {
        let week = HistoryFrame { start: seoul(2026, 12, 3, 0, 0), end: seoul(2026, 12, 10, 0, 0), range: RangeKey::Week };
        // 12월 5일 15시쯤을 누름
        let at = ((seoul(2026, 12, 5, 15, 0) - week.start) / (week.end - week.start)) as f32;
        let day = Some((seoul(2026, 12, 5, 0, 0), seoul(2026, 12, 6, 0, 0)));
        assert_eq!(click_in("Asia/Seoul", &week, at), day);
        // 짧게 끈 것은 하루 보기가 아니라 그 구간 확대 (적어도 1시간)
        let (from, to) = zoom_in("Asia/Seoul", &week, at, at + 0.002).unwrap();
        assert_eq!((from, to - from), (seoul(2026, 12, 5, 15, 0), HOUR));
        assert_eq!(zoom_in("Asia/Seoul", &HistoryFrame { range: RangeKey::Day, ..week }, at, at).map(|(f, t)| t - f), Some(HOUR), "끌기는 어느 보기에서나 확대");
        // 긴 보기는 시각 그대로 (30일은 칸으로: 아래 시험)
        for range in [RangeKey::Quarter, RangeKey::Year, RangeKey::All] {
            let frame = HistoryFrame { range, ..week };
            assert_eq!(click_in("Asia/Seoul", &frame, at), day, "{range:?}");
        }
        // 이번 주기·24시간·직접 지정에서는 누르기만 하면 그대로
        for range in [RangeKey::Cycle, RangeKey::Day, RangeKey::Custom] {
            assert_eq!(click_in("Asia/Seoul", &HistoryFrame { range, ..week }, at), None, "{range:?}");
        }
        // 해가 바뀌는 날
        let year = HistoryFrame { start: seoul(2026, 1, 1, 0, 0) - 10.0 * 24.0 * HOUR, end: seoul(2026, 1, 1, 0, 0) + 10.0 * 24.0 * HOUR, range: RangeKey::Year };
        assert_eq!(click_in("Asia/Seoul", &year, 0.48), Some((seoul(2025, 12, 31, 0, 0), seoul(2026, 1, 1, 0, 0))));
        // 틀이 없거나 값이 이상하면 보내지 않음
        assert_eq!(zoom_in("Asia/Seoul", &HistoryFrame { end: week.start, ..week }, 0.2, 0.6), None);
        assert_eq!(zoom_in("Asia/Seoul", &week, f32::NAN, 0.5), None);
        assert_eq!(click_in("Asia/Seoul", &week, f32::NAN), None);
        // 여름 시간이 끝나는 날도 그날 0시 ~ 다음 날 0시 (25시간)
        let ny = |m, d| time::to_ts_in(2026, m, d, 0, 0, &time::tz_named("America/New_York").unwrap()).unwrap();
        let fall = HistoryFrame { start: ny(10, 29), end: ny(11, 5), range: RangeKey::Week };
        let at = ((ny(11, 1) + 12.0 * HOUR - fall.start) / (fall.end - fall.start)) as f32;
        assert_eq!(click_in("America/New_York", &fall, at), Some((ny(11, 1), ny(11, 2))));
        assert_eq!(ny(11, 2) - ny(11, 1), 25.0 * HOUR);
        assert_eq!(click_in("America/New_York", &fall, 1.0), Some((ny(11, 4), ny(11, 5))), "오른쪽 끝은 마지막 칸");
    }

    #[test]
    fn day_clicks_in_7_and_30_day_views_follow_the_equal_width_day_slots_across_dst() {
        // 30일 보기: 2월 20일 ~ 3월 22일 (3월 8일은 23시간). 본체는 하루를 같은 폭의 칸 30개로 그림
        let ny = |m, d| time::to_ts_in(2026, m, d, 0, 0, &time::tz_named("America/New_York").unwrap()).unwrap();
        let month = HistoryFrame { start: ny(2, 20), end: ny(3, 22), range: RangeKey::Month };
        assert_eq!(month.end - month.start, (30.0 * 24.0 - 1.0) * HOUR);
        // 열한째 칸(3월 2일)의 왼쪽 끝: 시각으로 나누면 3월 1일 23시대지만 칸으로는 3월 2일
        let at = 10.001 / 30.0;
        assert_eq!(click_in("America/New_York", &month, at), Some((ny(3, 2), ny(3, 3))));
        assert_eq!(click_in("America/New_York", &HistoryFrame { range: RangeKey::All, ..month }, at), Some((ny(3, 1), ny(3, 2))), "긴 보기는 시각 그대로");
        // 23시간인 날의 칸
        assert_eq!(click_in("America/New_York", &month, 16.5 / 30.0), Some((ny(3, 8), ny(3, 9))));
        assert_eq!(ny(3, 9) - ny(3, 8), 23.0 * HOUR);
        // 7일 보기도 칸으로
        let week = HistoryFrame { start: ny(3, 5), end: ny(3, 12), range: RangeKey::Week };
        for (slot, day) in (0..7).zip(5..12) {
            assert_eq!(click_in("America/New_York", &week, (slot as f32 + 0.01) / 7.0), Some((ny(3, day), ny(3, day + 1))), "칸 {slot}");
        }
    }

    #[test]
    fn unzoom_goes_back_to_the_range_or_custom_span_before_the_first_zoom() {
        // 직접 지정 (정확한 10자리 시각) → 확대 → 다시 확대 → [원래 기간으로]: 처음 직접 지정 기간
        let custom = HistoryFrame { start: 1_796_900_000.0, end: 1_797_504_800.0, range: RangeKey::Custom };
        let back = zoom_back_after(None, &custom);
        assert_eq!(back, ZoomBack { range: RangeKey::Custom, span: Some((1_796_900_000.0, 1_797_504_800.0)) });
        let zoomed = HistoryFrame { start: 1_797_000_000.0, end: 1_797_100_000.0, range: RangeKey::Custom };
        let back = zoom_back_after(Some(back), &zoomed);
        assert_eq!(back.span, Some((1_796_900_000.0, 1_797_504_800.0)), "다시 확대해도 처음 기간");
        assert_eq!(unzoom_message(Some(back)), json!({"cmd":"pref","key":"historySpan","value":"1796900000:1797504800"}));
        // 7일 보기에서 확대: 7일로 (예전에 기억한 직접 지정은 버림)
        let week = HistoryFrame { range: RangeKey::Week, ..custom };
        let back = zoom_back_after(Some(back), &week);
        assert_eq!(back, ZoomBack { range: RangeKey::Week, span: None });
        assert_eq!(unzoom_message(Some(back)), json!({"cmd":"pref","key":"historyRange","value":"7d"}));
        // 모르면 24시간
        assert_eq!(unzoom_message(None), json!({"cmd":"pref","key":"historyRange","value":"24h"}));
        assert_eq!(unzoom_message(Some(ZoomBack { range: RangeKey::Custom, span: None })), json!({"cmd":"pref","key":"historyRange","value":"24h"}));
    }

    #[test]
    fn dragging_a_threshold_mark_keeps_new_and_existing_alerts_as_they_were() {
        use crate::alert_guard::{AlertDeleteGuard, AlertToken};
        let pct = |value| AlertToken::Threshold { key: "A:5h".into(), kind: 0, value };
        let mut guard = AlertDeleteGuard::default();
        guard.added(pct(60));
        super::note_meter_op(&mut guard, "replace", "A:5h", 60, 65, false);
        assert!(guard.is_fresh(&pct(65)) && !guard.is_fresh(&pct(60)));
        // 이미 있는 기존 알림 80 위로 겹쳐 놓으면 본체가 거절하므로 65의 새 알림 표시를 유지
        super::note_meter_op(&mut guard, "replace", "A:5h", 65, 80, true);
        assert!(guard.is_fresh(&pct(65)) && !guard.is_fresh(&pct(80)));
        super::note_meter_op(&mut guard, "replace", "A:5h", 80, 85, false);
        assert!(!guard.is_fresh(&pct(85)));
        // 다른 명령은 새 알림 여부를 바꾸지 않음
        super::note_meter_op(&mut guard, "basis", "A:5h", 65, 0, false);
        assert!(guard.is_fresh(&pct(65)));
    }

    #[test]
    fn drag_preview_formats_same_day_midnight_and_multiday_ranges() {
        let tz = time::tz_named("Asia/Seoul").unwrap();
        let parts = |t: f64| time::parts_in(t, &tz);
        let to_ts = |y, m, d, h, mi| time::to_ts_in(y, m, d, h, mi, &tz);
        let start = seoul(2026, 12, 10, 0, 0);
        let frame = HistoryFrame { start, end: start + 24.0 * HOUR, range: RangeKey::Day };
        assert_eq!(super::zoom_label(&frame, 9.0 / 24.0, 15.0 / 24.0, parts, to_ts), "12/10 09:00 ~ 15:00 · 6시간");
        assert_eq!(super::zoom_label(&frame, 18.0 / 24.0, 1.0, parts, to_ts), "12/10 18:00 ~ 24:00 · 6시간");
        let week = HistoryFrame { start: seoul(2026, 12, 8, 0, 0), end: seoul(2026, 12, 11, 0, 0), range: RangeKey::Week };
        assert_eq!(super::zoom_label(&week, 0.0, 2.0 / 3.0, parts, to_ts), "12/08 00:00 ~ 12/10 00:00 · 2일");
    }

    #[test]
    fn provider_search_ignores_case_and_matches_korean() {
        assert!(contains_ci("GitHub Copilot copilot 코파일럿", "copilot"));
        assert!(contains_ci("GitHub Copilot copilot 코파일럿", "COPI"));
        assert!(contains_ci("Gemini CLI gemini 제미나이 로컬 OAuth", "  gemini "));
        assert!(contains_ci("Gemini CLI gemini 제미나이 로컬 OAuth", "제미"));
        assert!(contains_ci("Grok grok CLI · OAuth", "oauth"));
        assert!(contains_ci("Claude", ""), "빈 검색어는 모두");
        assert!(contains_ci("Claude", "   "));
        assert!(!contains_ci("Cursor", "claude"));
        assert!(!contains_ci("", "x"));
    }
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
