use super::{Account, BarRange, Widgets, AlertItem, ExpiryItem, RouteLine, CompoundRule, LoginInfo, Look, Meter, MonitorPick, NoteLine, Preferences, RuleCondition, RuleDetail, SettingsView, Shot, UpdateInfo};
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use usagi_core::{monitors, tr};
use usagi_core::alert_rules::{Comparison, Logic, Metric, Rule};

pub const METRICS: [Metric; 3] = [Metric::Time, Metric::Left, Metric::Used];
pub const COMPARISONS: [Comparison; 5] = [Comparison::Lt, Comparison::Le, Comparison::Eq, Comparison::Gt, Comparison::Ge];

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

/// 로그인 안내의 공급자: 계정 id ("codex-2") 또는 새 계정이면 공급자 이름 ("antigravity")
fn login_provider(id: &str) -> &'static str {
    ["antigravity", "codex"].into_iter().find(|p| id.starts_with(p)).unwrap_or("claude")
}

fn flag(v: &Value, key: &str) -> bool {
    v[key].as_bool().unwrap_or(false)
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

// Keep repeaters and their focused inputs alive across periodic snapshots.
fn rows<T: Clone + PartialEq + 'static>(current: ModelRc<T>, values: Vec<T>) -> ModelRc<T> {
    let Some(model) = current.as_any().downcast_ref::<VecModel<T>>() else {
        return ModelRc::new(VecModel::from(values));
    };
    while model.row_count() > values.len() {
        model.remove(model.row_count() - 1);
    }
    for (i, value) in values.into_iter().enumerate() {
        match model.row_data(i) {
            None => model.push(value),
            Some(old) if old != value => model.set_row_data(i, value),
            _ => {}
        }
    }
    current
}

fn compound(rule: Rule, previous: Option<CompoundRule>) -> CompoundRule {
    let logic = if rule.logic == Logic::And { "AND" } else { "OR" };
    let separator = format!("  {logic}  ");
    let (old_conditions, old_details) = previous.map(|r| (r.conditions, r.details)).unwrap_or_default();
    let conditions = rule.conditions.iter().map(|c| RuleCondition {
        metric: METRICS.iter().position(|m| *m == c.metric).unwrap() as i32,
        op: COMPARISONS.iter().position(|op| *op == c.op).unwrap() as i32,
        value: c.value as i32,
    }).collect();
    let details = rule.conditions.iter().map(|c| RuleDetail {
        metric: c.metric.label().into(), value: c.description().into(),
    }).collect();
    let full = rule.conditions.iter().map(|c| c.description()).collect::<Vec<_>>().join(&separator);
    let compact = rule.conditions.iter().map(|c| format!("{}{}", c.op.symbol(), c.amount())).collect::<Vec<_>>().join(&separator);
    let count = rule.conditions.len();
    let summary = if count == 1 { compact.clone() }
        else { tr!(format!("조건 {count}개 {logic}"), format!("{count} conditions · {logic}")) };
    let accessible = rule.conditions.iter().map(|c| format!("{} {}", c.metric.label(), c.description())).collect::<Vec<_>>().join(&separator);
    CompoundRule {
        id: rule.id as i32, logic: (rule.logic == Logic::Or) as i32,
        conditions: rows(old_conditions, conditions), details: rows(old_details, details),
        full: full.into(), compact: compact.into(), summary: summary.into(), accessible_text: accessible.into(),
    }
}

fn meter(v: &Value, previous: Option<Meter>, bar_default: i32) -> Meter {
    let key = text(v, "alertKey");
    let reset_lead_max = usagi_core::engine::reset_lead_max(key);
    let left = flag(v, "left");
    let ratio = v["ratio"].as_f64().unwrap_or_default().clamp(0.0, 1.0);
    // 남은 시간과 리셋 시각은 따로 (좁은 그래프에서는 두 줄로)
    let (detail, reset) = match v["resetAt"].as_str() {
        Some(reset) => (
            tr!(
                format!("{} 뒤 리셋", text(v, "remaining")),
                format!("Resets in {}", text(v, "remaining"))
            ),
            reset.to_owned(),
        ),
        None => (text(v, "hint").to_owned(), String::new()),
    };
    let nums = |key: &str| -> Vec<i32> { list(&v[key]).iter().filter_map(Value::as_f64).map(|x| x.round() as i32).collect() };
    let thresholds = nums("alertAt");
    // 알림 칩: 사용량(켜짐·꺼짐) → 리셋 전(켜짐·꺼짐), 각각 값 순서
    let mut items: Vec<AlertItem> = Vec::new();
    let pct_text = |at: i32| format!("{}%", if left { 100 - at } else { at });
    let lead_text = |m: i32| {
        let lead = usagi_core::texts::fmt_lead(m as f64);
        tr!(format!("{lead} 전"), format!("{lead} before"))
    };
    let mut pct: Vec<(i32, bool)> = nums("alertAt").into_iter().map(|x| (x, true)).chain(nums("alertAtOff").into_iter().map(|x| (x, false))).collect();
    // 남은 양 기준이면 남은 양 순서(큰 값 먼저 = 사용량 작은 값 먼저)로
    pct.sort_by_key(|&(x, _)| x);
    let mut lead: Vec<(i32, bool)> = nums("before").into_iter().map(|x| (x, true)).chain(nums("beforeOff").into_iter().map(|x| (x, false))).collect();
    lead.sort_by_key(|&(x, _)| x);
    for (x, on) in &pct {
        items.push(AlertItem { kind: 0, value: *x, on: *on, text: pct_text(*x).into() });
    }
    for (x, on) in &lead {
        items.push(AlertItem { kind: 1, value: *x, on: *on, text: lead_text(*x).into() });
    }
    let taken_pct: Vec<i32> = pct.iter().map(|&(x, _)| x).collect();
    let taken_reset: Vec<i32> = lead.iter().map(|&(x, _)| x).collect();
    let (old_thresholds, old_alerts, old_pct, old_reset, old_rules) = match previous {
        Some(m) => (m.thresholds, m.alerts, m.taken_pct, m.taken_reset, m.compound),
        None => Default::default(),
    };
    let rules = list(&v["alertRules"]).iter().filter_map(|raw| serde_json::from_value::<Rule>(raw.clone()).ok())
        .enumerate().map(|(i, rule)| {
            let previous = old_rules.row_data(i).filter(|r| r.id == rule.id as i32);
            compound(rule, previous)
        }).collect();
    Meter {
        key: key.into(),
        label: text(v, "label").into(),
        exact: flag(v, "exact"),
        spent: flag(v, "spent"),
        percent: ((if left { 1.0 - ratio } else { ratio }) * 100.0).round() as i32,
        level: v["level"].as_u64().unwrap_or_default().min(2) as i32,
        left,
        detail: detail.into(),
        reset: reset.into(),
        bar: flag(v, "bar"),
        screen: flag(v, "screen"),
        bar_look: look(&v["looks"]["bar"], bar_default),
        screen_look: look(&v["looks"]["screen"], CARD_BAR),
        pace: text(v, "pace").into(),
        runs_out: flag(v, "runsOut"),
        own_basis: flag(v, "hasOwnBasis"),
        alert_on: flag(v, "alertOn"),
        reset_lead_max: reset_lead_max as i32,
        reset_lead_label: usagi_core::texts::fmt_lead(f64::from(reset_lead_max)).into(),
        thresholds: rows(old_thresholds, thresholds),
        alerts: rows(old_alerts, items),
        compound: rows(old_rules, rules),
        taken_pct: rows(old_pct, taken_pct),
        taken_reset: rows(old_reset, taken_reset),
    }
}

fn refill_noun(n: u64) -> &'static str {
    if n == 1 {
        "refill"
    } else {
        "refills"
    }
}

/// Claude 쿠폰 표시: 가장 먼저 만료되는 것 ("쿠폰 $50 · 12월 5일까지", 더 있으면 " 외 n장")
fn coupon(c: &Value) -> String {
    let (Some(amount), Some(expires)) = (c["amount"].as_str(), c["expires"].as_str()) else {
        return String::new();
    };
    let date = expires.split('(').next().unwrap_or(expires).trim();
    match c["more"].as_u64().unwrap_or(0) {
        0 => tr!(format!("쿠폰 {amount} · {date}까지"), format!("{amount} coupon · until {date}")),
        more => tr!(
            format!("쿠폰 {amount} · {date}까지 외 {more}장"),
            format!("{amount} coupon · until {date} (+{more} more)")
        ),
    }
}

/// Claude 잔액 표시: "잔액 $62.50 · 자동 충전 켜짐"
fn balance(b: &Value) -> String {
    let Some(amount) = b["amount"].as_str() else {
        return String::new();
    };
    match b["autoReload"].as_bool() {
        Some(true) => tr!(format!("잔액 {amount} · 자동 충전 켜짐"), format!("{amount} balance · auto-reload on")),
        Some(false) => tr!(format!("잔액 {amount} · 자동 충전 꺼짐"), format!("{amount} balance · auto-reload off")),
        None => tr!(format!("잔액 {amount}"), format!("{amount} balance")),
    }
}

/// 직접 입력한 글자 색 (아니면 투명)
fn ink_color(value: &str) -> slint::Color {
    usagi_core::ui::ink_rgb(value).map_or_else(Default::default, |(r, g, b)| slint::Color::from_rgb_u8(r, g, b))
}

fn account(v: &Value, tab: String, previous: Option<Account>, bar_default: i32) -> Account {
    let login = &v["login"];
    let probe = &v["probe"];
    let label = text(v, "label");
    let email = v["email"].as_str().unwrap_or_else(|| text(login, "email"));
    let title = [label, email, text(v, "name")]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    let status = text(login, "state");
    let login_status = match status {
        "in" if email.is_empty() || label.is_empty() => tr!("로그인됨", "Logged in"),
        "in" => "",
        "out" => tr!("로그인 필요", "Login required"),
        // 확인이 실패했으면 그 이유만 (아래 error)
        _ if !text(login, "error").is_empty() => "",
        _ => tr!("로그인 상태 확인 중", "Checking login status"),
    };
    let details = [
        login_status,
        if label.is_empty() { "" } else { email },
        text(login, "org"),
        if flag(login, "reconnectSoon") { "" } else { text(login, "ends") },
        text(login, "error"),
        if text(login, "fallback").is_empty() { "" } else { tr!("대체 로그인 폴더 사용 중", "Using a backup sign-in folder") },
        if flag(v, "dup") {
            tr!("다른 카드와 동일한 계정", "Same account as another card")
        } else {
            ""
        },
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    let retry = if flag(probe, "running") {
        tr!("확인 중…", "Checking…").to_owned()
    } else if let Some(at) = probe["retryAt"].as_str().or_else(|| probe["nextAt"].as_str()) {
        tr!(format!("다음 확인 {at}"), format!("Next check {at}"))
    } else if let Some(at) = probe["triedAt"].as_str() {
        tr!(format!("마지막 확인 {at}"), format!("Last checked {at}"))
    } else {
        String::new()
    };
    // 연결 오류 등은 카드의 따로 된 줄에 이유와 함께 보임
    let probe_error = if text(v, "trouble").is_empty() { text(probe, "error") } else { "" };
    let refresh_status = [probe_error, &retry].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    // 크레딧·리필권은 카드 머리줄의 작은 표시로
    let credits = &v["credits"];
    let credits = if flag(credits, "unlimited") {
        tr!("크레딧 무제한", "Unlimited credits").to_string()
    } else {
        // 남은 크레딧이 없으면 표시하지 않음
        match credits["balance"].as_f64() {
            Some(balance) if balance > 0.0 => tr!(format!("크레딧 {balance}"), format!("{balance} credits")),
            _ => String::new(),
        }
    };
    // 만료는 날짜만 ("12월 13일(일) 오전 7시 22분" → "12월 13일")
    let refills = match (v["refills"]["available"].as_u64(), v["refills"]["expires"].as_str()) {
        (Some(n), Some(expires)) => {
            let date = expires.split('(').next().unwrap_or(expires).trim();
            tr!(
                format!("리필권 {n}장 · {date}까지"),
                format!("{n} {} · until {date}", refill_noun(n))
            )
        }
        (Some(n), None) => tr!(format!("리필권 {n}장"), format!("{n} {}", refill_noun(n))),
        _ => String::new(),
    };
    let route = &v["route"];
    let route_lines: Vec<RouteLine> = list(&route["rows"])
        .iter()
        .map(|r| RouteLine {
            name: text(r, "name").into(),
            detail: text(r, "detail").into(),
            status: text(r, "status").into(),
            tone: text(r, "tone").into(),
            used: flag(r, "used"),
        })
        .collect();
    let old_routes = previous.as_ref().map(|a| a.routes.clone()).unwrap_or_default();
    // 만료 알림 종류 (팝업이 열려 있어도 줄을 새로 만들지 않게 같은 모델을 고쳐 씀)
    let expiry: Vec<ExpiryItem> = list(&v["expiry"]).iter().filter_map(expiry_item).collect();
    let old_expiry = previous.as_ref().map(|a| a.expiry.clone()).unwrap_or_default();
    let old_meters = previous.map(|a| a.meters).unwrap_or_default();
    let [bar, screen] = ["bar", "screen"].map(|k| v[k].as_i64().map_or(2, |n| n.clamp(0, 2) as i32));
    let basis = account_basis(list(&v["meters"]).iter().map(|m| flag(m, "left")));
    // 계정의 기준을 따로 정함 = 모든 그래프의 기준을 따로 정함 (그래프 하나만 다르면 그 그래프만 따로 설정)
    let own_basis = !list(&v["meters"]).is_empty() && list(&v["meters"]).iter().all(|m| flag(m, "hasOwnBasis"));
    let meters = list(&v["meters"])
        .iter()
        .enumerate()
        .map(|(i, m)| meter(m, old_meters.row_data(i), bar_default))
        .collect();
    Account {
        id: text(v, "id").into(),
        provider: text(v, "provider").into(),
        label: label.into(),
        title: title.into(),
        plan: v["plan"]
            .as_str()
            .unwrap_or_else(|| text(login, "plan"))
            .into(),
        status: status.into(),
        // Codex 크레딧이 없으면 Claude 추가 사용량·지출 한도를 같은 자리에
        credits: if credits.is_empty() { text(v, "extra").to_string() } else { credits }.into(),
        subscription: subscription_chip(&v["subscription"]).into(),
        expiry_on: expiry.iter().any(|e| e.on),
        expiry: rows(old_expiry, expiry),
        refills: refills.into(),
        coupons: coupon(&v["coupons"]).into(),
        balance: balance(&v["balance"]).into(),
        // 대체 폴더를 쓰는 중이면 두 폴더 모두
        folder: match text(login, "fallback") {
            "" => text(v, "dir").to_string(),
            fb => tr!(
                format!("{} (로그인 만료) · 사용 중: {fb}", text(v, "dir")),
                format!("{} (signed out) · in use: {fb}", text(v, "dir"))
            ),
        }
        .into(),
        details: details.into(),
        footer: text(v, "note").into(),
        refresh_status: refresh_status.into(),
        refreshing: flag(probe, "running"),
        managed: flag(v, "managed"),
        reconnect_soon: flag(login, "reconnectSoon"),
        sign_in_ends: text(login, "ends").into(),
        trouble: text(v, "trouble").into(),
        trouble_detail: text(probe, "error").into(),
        collapsed: flag(v, "collapsed"),
        bar,
        screen,
        tab: tab.into(),
        bar_graphs: graphs(v, "bar"),
        screen_graphs: graphs(v, "screen"),
        bar_look: look(&v["looks"]["bar"], bar_default),
        screen_look: look(&v["looks"]["screen"], CARD_BAR),
        meters: rows(old_meters, meters),
        basis,
        own_basis,
        route_head: text(route, "head").into(),
        routes: rows(old_routes, route_lines),
    }
}

/// 계정 그래프들의 기준: 0 모두 사용량, 1 모두 남은 양, -1 섞임, -2 그래프 없음 (고를 것이 없어 줄을 숨김)
fn account_basis(left: impl Iterator<Item = bool>) -> i32 {
    let (mut used, mut remaining) = (false, false);
    for l in left {
        if l { remaining = true } else { used = true }
    }
    match (used, remaining) {
        (true, true) => -1,
        (false, true) => 1,
        (true, false) => 0,
        (false, false) => -2,
    }
}

fn px(v: &Value, default: i32) -> i32 {
    v.as_f64().map_or(default, |n| n.round() as i32)
}

/// 화면 위젯의 기본 막대 길이
const CARD_BAR: i32 = usagi_core::screen_widget::BAR.1 as i32;

/// 본체가 보낸 모양. 막대 길이를 정하지 않았으면 기본 길이
fn look(v: &Value, bar_default: i32) -> Look {
    Look {
        on: flag(v, "on"),
        show: ["percent", "time", "both", "bothTime"].iter().position(|s| *s == text(v, "show")).unwrap_or(0) as i32,
        ink: text(v, "ink").into(),
        ink_color: ink_color(text(v, "ink")),
        bars: v["bars"].as_bool().unwrap_or(true),
        rows: v["rows"].as_i64().or(v["rows"].as_f64().map(|n| n as i64)).unwrap_or(2) as i32,
        bar_px: px(&v["barPx"], bar_default),
    }
}

/// 위젯("bar" | "screen")에 표시하는 그래프 수
fn graphs(account: &Value, widget: &str) -> i32 {
    list(&account["meters"]).iter().filter(|m| flag(m, widget)).count() as i32
}

/// 위젯 설정 탭의 짧은 이름: 붙인 이름, 없으면 플랫폼 이름 (이름 없는 계정이 여럿이면 번호)
fn tab_names(accounts: &[Value]) -> Vec<String> {
    let plain = |a: &Value| text(a, "label").is_empty().then(|| match text(a, "provider") {
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        _ => "Claude",
    });
    (0..accounts.len())
        .map(|i| match plain(&accounts[i]) {
            None => text(&accounts[i], "label").to_string(),
            Some(name) if accounts.iter().filter(|a| plain(a) == Some(name)).count() == 1 => name.to_string(),
            Some(name) => format!("{name} {}", accounts[..=i].iter().filter(|a| plain(a) == Some(name)).count()),
        })
        .collect()
}

/// 구독 기간 칩: 기간이 끝나는 날을 알 때만 ("구독 기간 ~ 12월 23일(수)")
fn subscription_chip(v: &Value) -> String {
    match text(v, "ends") {
        "" => String::new(),
        day => tr!(format!("구독 기간 ~ {day}"), format!("Subscription until {day}")),
    }
}

/// 만료 알림 시점 (며칠 전, 1~14일, 기본 3일)
fn expiry_days(v: &Value) -> i32 {
    v.as_f64().filter(|d| d.is_finite()).map_or(3, |d| d.round().clamp(1.0, 14.0) as i32)
}

/// 계정 만료 알림 종류 한 줄: {"kind", "on", "days", "ends": 끝나는 날(아는 경우만)}
fn expiry_item(v: &Value) -> Option<ExpiryItem> {
    let kind = text(v, "kind");
    let title = match kind {
        "login" => tr!("로그인", "Sign-in"),
        "refill" => tr!("리필권", "Refills"),
        "coupon" => tr!("쿠폰", "Coupons"),
        "subscription" => tr!("구독 기간", "Subscription"),
        _ => return None,
    };
    let detail = match (text(v, "ends"), kind) {
        ("", "refill") => tr!("리필권 없음", "No refills").to_string(),
        ("", "coupon") => tr!("쿠폰 없음", "No coupons").to_string(),
        ("", _) => tr!("만료일 모름", "End date unknown").to_string(),
        (ends, _) => tr!(format!("{ends} 만료"), format!("Ends {ends}")),
    };
    Some(ExpiryItem {
        kind: kind.into(),
        title: title.into(),
        detail: detail.into(),
        on: v["on"].as_bool().unwrap_or(true),
        days: expiry_days(&v["days"]),
    })
}

/// 마크다운(변경 내용) → 화면 줄
fn note_lines(markdown: &str) -> Vec<NoteLine> {
    use usagi_core::changelog::{lines, Kind};
    lines(markdown)
        .into_iter()
        .map(|l| NoteLine {
            kind: match l.kind {
                Kind::Heading => 0,
                Kind::Bullet => 1,
                Kind::Text => 2,
            },
            level: l.level as i32,
            text: l.text.into(),
        })
        .collect()
}

fn update(v: &Value) -> UpdateInfo {
    let latest = text(v, "latest");
    let status = text(v, "status");
    let managed = flag(v, "brew");
    let mut description = match status {
        "checking" => tr!("업데이트 확인 중…", "Checking for updates…").into(),
        "latest" => tr!(
            format!("최신 버전 · {}", text(v, "checkedAt")),
            format!("Up to date · {}", text(v, "checkedAt"))
        ),
        "available" => tr!(format!("새 버전 v{latest}"), format!("New version v{latest}")),
        "downloading" => tr!(format!("v{latest} 다운로드 중…"), format!("Downloading v{latest}…")),
        "ready" => tr!(format!("v{latest} 다운로드 완료"), format!("v{latest} downloaded")),
        "installing" => tr!(format!("v{latest} 설치 중… 곧 다시 시작"), format!("Installing v{latest}… restarting soon")),
        "error" => text(v, "error").into(),
        _ => tr!("업데이트 확인 전", "Not checked yet").into(),
    };
    if let Some(hint) = v["managedHint"].as_str() {
        description.push_str(" · ");
        description.push_str(hint);
    }
    // 확인만 하고 받지 않음: 새 버전이 있으면 이 단추로 받고 바로 설치
    let install = match status {
        _ if managed => "",
        "ready" => tr!("지금 업데이트", "Update now"),
        "error" if flag(v, "retry") && !latest.is_empty() => tr!("다시 시도", "Try again"),
        "available" | "error" if !latest.is_empty() => tr!("지금 업데이트", "Update now"),
        _ => "",
    };
    UpdateInfo {
        status: description.into(),
        install: install.into(),
        managed,
        busy: matches!(status, "checking" | "downloading" | "installing"),
        failed: status == "error",
    }
}

/// 모니터 고르기. 체크는 지금 위젯이 보이는 모니터 (주 모니터·모든 모니터를 골랐을 때도)
fn apply_monitors(view: &SettingsView, pref: &Value, connected: &[Value]) {
    let ids: Vec<(&str, bool)> = connected.iter().map(|m| (text(m, "id"), flag(m, "primary"))).collect();
    let picks = connected.iter().zip(monitors::shown(pref, &ids)).map(|(m, on)| MonitorPick { id: text(m, "id").into(), text: text(m, "label").into(), on, locked: false }).collect();
    // 고른 모니터 중 지금 빠져 있는 것. 다른 모니터를 켜고 꺼도 유지
    let (here, away): (Vec<&str>, Vec<&str>) = monitors::names(pref).into_iter().partition(|n| ids.iter().any(|(id, _)| n.eq_ignore_ascii_case(id)));
    view.set_monitor_away(rows(view.get_monitor_away(), away.into_iter().map(SharedString::from).collect()));
    set_monitors(view, if pref.as_str() == Some("all") { 1 } else if here.is_empty() { 0 } else { -1 }, picks);
}

/// `current`: 0 주 모니터, 1 모든 모니터, -1 직접 고름. 하나 남은 체크는 풀 수 없음 (위젯을 끄는 것은 따로)
fn set_monitors(view: &SettingsView, current: i32, mut picks: Vec<MonitorPick>) {
    let on: Vec<usize> = (0..picks.len()).filter(|i| picks[*i].on).collect();
    for pick in &mut picks {
        pick.locked = pick.on && on.len() == 1;
    }
    view.set_monitor_current(current);
    view.set_monitor_summary(match on[..] {
        [one] => picks[one].text.clone(),
        _ => {
            let numbers = on.iter().map(|i| (i + 1).to_string()).collect::<Vec<_>>().join(", ");
            tr!(format!("모니터 {numbers}"), format!("Monitors {numbers}")).into()
        }
    });
    view.set_monitor_picks(rows(view.get_monitor_picks(), picks));
}

/// 모니터 하나를 켜고 끔. 저장할 값을 돌려주고, 이어서 눌러도 어긋나지 않게 화면에도 바로 반영
pub fn pick_monitor(view: &SettingsView, i: usize) -> Option<Value> {
    let mut picks: Vec<MonitorPick> = view.get_monitor_picks().iter().collect();
    let pick = picks.get_mut(i).filter(|p| !p.locked)?;
    pick.on = !pick.on;
    let names = picks.iter().filter(|p| p.on).map(|p| p.id.clone()).chain(view.get_monitor_away().iter()).map(|n| n.to_string()).collect::<Vec<_>>();
    set_monitors(view, -1, picks);
    Some(names.into())
}

pub fn apply(view: &SettingsView, state: &Value) {
    let prefs = &state["prefs"];
    apply_monitors(view, &prefs["monitor"], list(&state["monitors"]));
    let widgets = view.global::<Widgets>();
    widgets.set_windows(text(state, "platform") == "windows");
    widgets.set_bar(flag(prefs, "widget"));
    widgets.set_screen(flag(prefs, "screenWidget"));
    let bar_default = px(&prefs["barDefault"], 77);
    widgets.set_bar_range(BarRange { least: px(&prefs["barMin"], 20), normal: bar_default, most: px(&prefs["barMax"], 240) });
    let (least, _, most) = usagi_core::screen_widget::BAR;
    widgets.set_card_range(BarRange { least: least as i32, normal: CARD_BAR, most: most as i32 });
    let back = text(prefs, "screenWidgetBack");
    widgets.set_back(if back.is_empty() { "auto" } else { back }.into());
    widgets.set_back_color(ink_color(back));
    widgets.set_rows_max(prefs["menubarRowsMax"].as_i64().unwrap_or(6) as i32);
    view.set_prefs(Preferences {
        widget: flag(prefs, "widget"),
        screen_widget: flag(prefs, "screenWidget"),
        screen_size: prefs["screenWidgetSize"].as_f64().unwrap_or(100.0).round() as i32,
        bar_look: Look {
            rows: prefs["menubarRows"].as_i64().unwrap_or(2) as i32,
            bar_px: px(&prefs["barPx"], bar_default),
            ..widget_look(&prefs["bar"])
        },
        screen_look: Look {
            rows: prefs["screenWidgetRows"].as_i64().unwrap_or(4) as i32,
            bar_px: px(&prefs["screenWidgetBarPx"], CARD_BAR),
            ..widget_look(&prefs["screen"])
        },
        bar_one: text(&prefs["bar"], "view") == "one",
        screen_one: text(&prefs["screen"], "view") == "one",
        screen_across: text(&prefs["screen"], "view") == "across",
        screen_lock: flag(prefs, "screenWidgetLock"),
        screen_opacity: prefs["screenWidgetOpacity"].as_f64().unwrap_or(100.0).round() as i32,
        side: text(prefs, "side").into(),
        theme: match text(prefs, "theme") {
            "light" | "dark" => text(prefs, "theme"),
            _ => "system",
        }
        .into(),
        // 위젯마다 그래프를 가장 많이 표시하는 계정의 그래프 수
        most_graphs: list(&state["accounts"]).iter().map(|a| graphs(a, "bar")).max().unwrap_or(0),
        most_screen_graphs: list(&state["accounts"]).iter().map(|a| graphs(a, "screen")).max().unwrap_or(0),
        locale: match text(prefs, "locale") {
            "ko" | "en" => text(prefs, "locale"),
            _ => "system",
        }
        .into(),
        logo: match text(prefs, "logo") {
            "white" | "ink" => text(prefs, "logo"),
            _ => "auto",
        }
        .into(),
        basis: text(prefs, "basis").into(),
        refresh: prefs["refresh"].as_f64().filter(|m| m.is_finite()).map_or(5, |m| m.round() as i32),
        notify: flag(prefs, "notify"),
        usage: prefs["usageNotify"].as_bool().unwrap_or(true),
        expiry: prefs["expiryNotify"].as_bool().unwrap_or(true),
        urgent: flag(prefs, "urgent"),
        urgent_supported: flag(prefs, "urgentSupported"),
        urgent_status: match prefs["urgentAllowed"].as_bool() {
            Some(true) => tr!("Windows 중요 알림 허용됨", "Windows important notifications allowed"),
            Some(false) => tr!("Windows 중요 알림 꺼짐", "Windows important notifications off"),
            None => "",
        }
        .into(),
        autostart: flag(prefs, "autostart"),
        auto_update: flag(prefs, "autoUpdate"),
    });
    let old = view.get_accounts();
    let accounts: Vec<Account> = list(&state["accounts"])
        .iter()
        .zip(tab_names(list(&state["accounts"])))
        .enumerate()
        .map(|(i, (v, tab))| account(v, tab, old.row_data(i).filter(|a| a.id == text(v, "id")), bar_default))
        .collect();
    // 고른 계정이나 그래프가 없어졌으면 그 위 단계로
    match accounts.iter().find(|a| a.id == widgets.get_account()) {
        Some(a) if a.meters.iter().any(|m| m.key == widgets.get_graph()) => {}
        Some(_) => widgets.set_graph("".into()),
        None => {
            widgets.set_graph("".into());
            widgets.set_account("".into());
        }
    }
    view.set_accounts(rows(old, accounts));
    let inactive_profiles = list(&state["inactiveProfiles"]).iter().filter_map(Value::as_str).map(SharedString::from).collect();
    view.set_inactive_profiles(rows(view.get_inactive_profiles(), inactive_profiles));
    let login = &state["loginSession"];
    view.set_login(LoginInfo {
        id: text(login, "id").into(),
        provider: login_provider(text(login, "id")).into(),
        message: match (login["done"].as_bool(), text(login, "message")) {
            (Some(true), "") => tr!("로그인 완료 · 계정 정보 불러오는 중", "Logged in · Loading account info"),
            (Some(false), "") => tr!("로그인 실패", "Login failed"),
            (None, "") if flag(login, "codeSent") => tr!("코드 전송 완료 · 확인 중", "Code sent · Verifying"),
            (None, "") => tr!("브라우저에서 로그인을 승인하면 연결 완료", "Approve the login in your browser to connect the account"),
            (_, message) => message,
        }
        .into(),
        can_open: flag(login, "canOpen") && login["done"].is_null(),
        accepts_code: flag(login, "acceptsCode")
            && !flag(login, "codeSent")
            && login["done"].is_null(),
        done: login["done"].is_boolean(),
        failed: login["done"].as_bool() == Some(false),
    });
    // macOS: Slint는 창을 투명하게 만들어서 제목 표시줄 뒤로 다른 창이 비쳐 보임 → 불투명 창으로 (한 번만)
    #[cfg(target_os = "macos")]
    {
        use slint::winit_030::WinitWindowAccessor;
        use slint::ComponentHandle;
        use std::sync::atomic::{AtomicBool, Ordering};
        static OPAQUE: AtomicBool = AtomicBool::new(false);
        if !OPAQUE.load(Ordering::Relaxed) && view.window().with_winit_window(|w| w.set_transparent(false)).is_some() {
            OPAQUE.store(true, Ordering::Relaxed);
        }
    }
    // 창 제목 표시줄도 같은 테마로 (Windows는 Slint 색 설정이 제목 표시줄까지 가지 않음). 바뀔 때만.
    {
        use slint::winit_030::{winit::window::Theme as WinitTheme, WinitWindowAccessor};
        use slint::ComponentHandle;
        use std::sync::atomic::{AtomicU8, Ordering};
        static APPLIED: AtomicU8 = AtomicU8::new(u8::MAX);
        let (code, theme) = match text(prefs, "theme") {
            "light" => (1, Some(WinitTheme::Light)),
            "dark" => (2, Some(WinitTheme::Dark)),
            _ => (0, None),
        };
        if APPLIED.load(Ordering::Relaxed) != code && view.window().with_winit_window(|w| w.set_theme(theme)).is_some() {
            APPLIED.store(code, Ordering::Relaxed);
        }
    }
    // 작업 표시줄 단추 아이콘: 로고 색 설정을 따르고, 자동이면 작업 표시줄이 밝을 때 진한 토끼 (Windows 모드)
    #[cfg(windows)]
    if let Some(light) = match text(prefs, "logo") {
        "ink" => Some(true),
        "white" => Some(false),
        _ => state["taskbarLight"].as_bool(),
    } {
        use slint::winit_030::winit::{platform::windows::WindowExtWindows, window::Icon};
        use slint::winit_030::WinitWindowAccessor;
        use slint::ComponentHandle;
        use std::sync::atomic::{AtomicU8, Ordering};
        use usagi_core::rabbit::{icon_rgba, ICON_INK, ICON_WHITE};
        static TASKBAR: AtomicU8 = AtomicU8::new(u8::MAX);
        let code = light as u8;
        if TASKBAR.load(Ordering::Relaxed) != code {
            let n = 64;
            if let Ok(icon) = Icon::from_rgba(icon_rgba(n, if light { ICON_INK } else { ICON_WHITE }), n, n) {
                if view.window().with_winit_window(|w| w.set_taskbar_icon(Some(icon))).is_some() {
                    TASKBAR.store(code, Ordering::Relaxed);
                }
            }
        }
    }
    apply_widget_preview(view, &state["widgetPreview"]);
    view.set_update(update(&state["update"]));
    view.set_update_notes(rows(view.get_update_notes(), note_lines(text(&state["update"], "notes"))));
    // 이 버전의 변경 내용 (빌드에 들어 있는 CHANGELOG). 한 번만 채움
    if view.get_version_notes().row_count() == 0 {
        if let Some(section) = usagi_core::changelog::section(usagi_core::VERSION) {
            view.set_version_notes(ModelRc::new(VecModel::from(note_lines(section))));
        }
    }
    view.set_error(text(state, "error").into());
    view.set_install_help(text(state, "installHelp").into());
    view.set_windows(text(state, "platform") == "windows");
    view.set_version(text(state, "version").into());
    view.set_folder(text(state, "dataDir").into());
    view.set_portable(flag(state, "portable"));
    view.set_location_note(location_note(state).into());
    view.set_can_install(!text(&state["location"], "installDir").is_empty());
}

/// 내려받기·임시 폴더에서 실행 중일 때 등록하지 않는 것과 이유, 옮기는 방법 (없으면 빈 글자)
pub fn location_note(state: &Value) -> String {
    let location = &state["location"];
    let (ko, en) = match text(location, "transient") {
        "downloads" => ("내려받기 폴더", "the Downloads folder"),
        "temp" => ("임시 폴더", "a temporary folder"),
        _ => return String::new(),
    };
    let windows = text(state, "platform") == "windows";
    let (what_ko, what_en) = if windows {
        ("시작 시 실행, 시작 메뉴 바로 가기, Claude Code 실시간 연결", "start with Windows, the Start menu shortcut and the Claude Code live link")
    } else {
        ("로그인 시 실행, Claude Code 실시간 연결", "start at login and the Claude Code live link")
    };
    let install = text(location, "installDir");
    let (how_ko, how_en) = if !install.is_empty() {
        // 내려받기 폴더의 원래 exe는 옮긴 뒤 휴지통으로 가고 그 자리에 바로 가기가 생김 (임시 폴더는 그대로)
        let (rest_ko, rest_en) = if text(location, "transient") == "downloads" {
            (". 원래 파일은 휴지통으로 옮기고 그 자리에 바로 가기", ". The original goes to the Recycle Bin, with a shortcut in its place")
        } else {
            ("", "")
        };
        (format!("옮기기: {install}에 복사하고 그 사본으로 다시 시작{rest_ko}"), format!("Move: copies usAgI to {install} and restarts from there{rest_en}"))
    } else if windows {
        ("data 폴더와 함께 고정 위치로 옮긴 뒤 실행".into(), "Move it with its data folder to a permanent folder".into())
    } else {
        ("응용 프로그램 폴더로 옮긴 뒤 실행".into(), "Move usAgI to the Applications folder".into())
    };
    tr!(
        format!("{ko}에서 실행 중이라 {what_ko}을 등록하지 않음 (지워지거나 바뀌기 쉬운 위치). {how_ko}"),
        format!("Running from {en}, so {what_en} are not set up (files there are easily removed or replaced). {how_en}")
    )
}

/// 위젯 전체의 모양: 표시 값과 순서를 따로 저장함
fn widget_look(v: &Value) -> Look {
    let show = match (text(v, "mode"), text(v, "order")) {
        ("both", "time") => "bothTime",
        (mode, _) => mode,
    };
    look(&serde_json::json!({"show": show, "ink": v["ink"], "bars": v["bars"]}), 0)
}

/// 본체가 그려 보낸 위젯 그림 (target: 작업 표시줄 위젯·메뉴 막대 "bar", 화면 위젯 "screen"). {keep}이면 그대로 두고, 없으면 비움. squeeze는 실제 위젯이 자리가 모자라 줄어든 정도 (0~3)
pub fn apply_widget_preview(view: &SettingsView, preview: &Value) {
    let widgets = view.global::<Widgets>();
    widgets.set_squeeze(preview["squeeze"].as_i64().unwrap_or(0) as i32);
    widgets.set_squeeze_some(preview["squeezeSome"].as_bool().unwrap_or(false));
    match preview {
        Value::Object(p) if p.contains_key("rgba") => {
            let (w, h) = (p["w"].as_u64().unwrap_or(0) as u32, p["h"].as_u64().unwrap_or(0) as u32);
            let scale = p["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0) as f32;
            let bytes = p["rgba"].as_str().and_then(usagi_core::b64::decode).unwrap_or_default();
            let back = preview["back"].as_str().map(ink_color);
            let mut shot = Shot { light: flag(preview, "light"), back: back.unwrap_or_default(), clear: back.is_none(), ..Shot::default() };
            if w > 0 && h > 0 && bytes.len() == (w * h * 4) as usize {
                let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&bytes, w, h);
                (shot.source, shot.has) = (slint::Image::from_rgba8_premultiplied(buffer), true);
                (shot.width, shot.height) = (w as f32 / scale, h as f32 / scale);
            }
            if text(preview, "target") == "screen" { widgets.set_card_shot(shot) } else { widgets.set_bar_shot(shot) }
        }
        Value::Object(_) => {}
        _ => {
            if widgets.get_bar_shot().has || widgets.get_card_shot().has {
                widgets.set_bar_shot(Shot::default());
                widgets.set_card_shot(Shot::default());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn alert_chips_fill_each_row() {
        assert_eq!(crate::chip_rows(&[], 100.0, 136.0, 6.0), [0, 0]);
        assert_eq!(crate::chip_rows(&[70.0, 70.0, 100.0, 90.0], 150.0, 200.0, 6.0), [0, 2, 4]);
        assert_eq!(crate::chip_rows(&[70.0, 70.0, 100.0, 90.0], 140.0, 180.0, 6.0), [0, 1, 3, 4]);
        assert_eq!(crate::chip_rows(&[300.0, 300.0], 100.0, 100.0, 6.0), [0, 1, 2], "좁아도 한 줄에 하나씩");
    }

    #[test]
    fn looks_read_back_what_the_window_sends() {
        let mut own = serde_json::Map::new();
        for (key, value) in [("on", "true"), ("show", "both"), ("order", "time"), ("ink", "#FF8800"), ("bars", "false"), ("rows", "4"), ("barPx", "120")] {
            let set = crate::look_command("claude-1:주간", "bar", key, value).unwrap();
            assert_eq!((&set["cmd"], &set["id"], &set["target"]), (&json!("accountLook"), &json!("claude-1:주간"), &json!("bar")));
            own.insert(text(&set, "key").into(), set["value"].clone());
        }
        let l = look(&Value::Object(own), 76);
        assert_eq!((l.on, l.show, l.ink.as_str(), l.bars, l.rows, l.bar_px), (true, 3, "#FF8800", false, 4, 120));
        assert_eq!(l.ink_color, slint::Color::from_rgb_u8(0xFF, 0x88, 0x00));
        assert_eq!(look(&json!({"barPx": null}), 76).bar_px, 76, "정하지 않은 막대 길이는 기본 길이");
        // 위젯 전체는 원래 설정으로
        let whole = |target: &str, key: &str, value: &str| crate::look_command("", target, key, value).map(|v| (text(&v, "key").to_string(), v["value"].clone()));
        assert_eq!(whole("bar", "show", "both"), Some(("mode".into(), json!("both"))));
        assert_eq!(whole("screen", "order", "time"), Some(("screenWidgetOrder".into(), json!("time"))));
        assert_eq!(whole("bar", "rows", "3"), Some(("menubarRows".into(), json!(3.0))));
        assert_eq!(whole("screen", "rows", "3"), Some(("screenWidgetRows".into(), json!(3.0))));
        assert_eq!(whole("screen", "barPx", "90"), Some(("screenWidgetBarPx".into(), json!(90.0))));
        assert_eq!(widget_look(&json!({"mode": "both", "order": "time"})).show, 3);
        assert_eq!(widget_look(&json!({"mode": "time", "order": "time"})).show, 1);
    }

    #[test]
    fn account_basis_is_mixed_only_when_graphs_differ() {
        assert_eq!(account_basis([false, false].into_iter()), 0);
        assert_eq!(account_basis([true, true].into_iter()), 1);
        assert_eq!(account_basis([true, false].into_iter()), -1);
        assert_eq!(account_basis(std::iter::empty()), -2);
    }

    #[test]
    fn tabs_number_only_accounts_that_would_look_the_same() {
        let a = |provider: &str, label: &str| json!({"provider": provider, "label": label});
        assert_eq!(tab_names(&[a("claude", ""), a("codex", ""), a("claude", "회사"), a("claude", "")]), ["Claude 1", "Codex", "회사", "Claude 2"]);
    }

    #[test]
    fn login_panel_names_the_provider_from_the_account_id() {
        assert_eq!(login_provider("antigravity"), "antigravity");
        assert_eq!(login_provider("antigravity-2"), "antigravity");
        assert_eq!(login_provider("codex"), "codex");
        assert_eq!(login_provider("claude-1"), "claude");
    }

    #[test]
    fn location_note_explains_and_offers_the_install_folder() {
        assert_eq!(location_note(&json!({"platform": "windows", "location": null})), "");
        let downloads = location_note(&json!({"platform": "windows", "location": {"transient": "downloads", "installDir": r"C:\Users\me\AppData\Local\Programs\usAgI"}}));
        assert!(downloads.starts_with("내려받기 폴더에서 실행 중이라 시작 시 실행, 시작 메뉴 바로 가기, Claude Code 실시간 연결을 등록하지 않음"), "{downloads}");
        assert!(downloads.ends_with(r"C:\Users\me\AppData\Local\Programs\usAgI에 복사하고 그 사본으로 다시 시작. 원래 파일은 휴지통으로 옮기고 그 자리에 바로 가기"), "{downloads}");
        let temp = location_note(&json!({"platform": "windows", "location": {"transient": "temp", "installDir": r"C:\Users\me\AppData\Local\Programs\usAgI"}}));
        assert!(temp.ends_with("그 사본으로 다시 시작"), "임시 폴더 파일은 그대로: {temp}");
        let portable = location_note(&json!({"platform": "windows", "location": {"transient": "temp", "installDir": null}}));
        assert!(portable.starts_with("임시 폴더에서") && portable.ends_with("data 폴더와 함께 고정 위치로 옮긴 뒤 실행"), "{portable}");
        let mac = location_note(&json!({"platform": "mac", "location": {"transient": "temp"}}));
        assert!(mac.contains("로그인 시 실행") && mac.ends_with("응용 프로그램 폴더로 옮긴 뒤 실행"), "{mac}");
    }

    #[test]
    fn update_row_offers_update_now_only_when_a_new_version_waits() {
        let row = |v: serde_json::Value| { let u = update(&v); (u.status.to_string(), u.install.to_string(), u.busy) };
        assert_eq!(row(json!({"status": "latest", "checkedAt": "15:12"})), ("최신 버전 · 15:12".into(), "".into(), false));
        assert_eq!(row(json!({"status": "available", "latest": "9.0.0"})), ("새 버전 v9.0.0".into(), "지금 업데이트".into(), false));
        assert_eq!(row(json!({"status": "ready", "latest": "9.0.0"})).1, "지금 업데이트", "미리 받아 둔 버전도 같은 단추");
        assert_eq!(row(json!({"status": "downloading", "latest": "9.0.0"})), ("v9.0.0 다운로드 중…".into(), "".into(), true));
        assert_eq!(row(json!({"status": "installing", "latest": "9.0.0"})), ("v9.0.0 설치 중… 곧 다시 시작".into(), "".into(), true));
        assert_eq!(row(json!({"status": "error", "latest": "9.0.0", "error": "x", "retry": true})).1, "다시 시도");
        assert_eq!(row(json!({"status": "error", "latest": "9.0.0", "error": "x", "retry": false})).1, "지금 업데이트", "확인 실패는 아는 버전 설치");
        assert_eq!(row(json!({"status": "available", "latest": "9.0.0", "brew": true})).1, "", "패키지 관리자 설치는 단추 없음");
    }
}
