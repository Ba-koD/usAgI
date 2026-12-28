use super::{Account, BarRange, Widgets, AlertItem, ExpiryItem, RouteLine, CompoundRule, LoginInfo, Look, Meter, MonitorPick, NoteLine, Preferences, RuleCondition, RuleDetail, SettingsView, Shot, Subscription, UpdateInfo, VersionChoice};
use super::{History, HistoryBand, HistoryCell, HistoryChoice, HistoryCycle, HistoryDot, HistoryHit, HistoryKpi, HistoryLine, HistoryMark, HistorySeries, HistoryTick};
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
    ["antigravity", "codex", "copilot", "cursor", "grok", "gemini", "windsurf", "jetbrains", "kiro", "openrouter", "deepseek", "kimi", "zai"].into_iter().find(|p| id.starts_with(p)).unwrap_or("claude")
}

fn login_info(login: &Value) -> LoginInfo {
    let done_bool = login["done"].as_bool();
    LoginInfo {
        id: text(login, "id").into(),
        provider: match text(login, "provider") {
            "" => login_provider(text(login, "id")),
            provider => provider,
        }.into(),
        message: match (done_bool, text(login, "message")) {
            (Some(true), "") => tr!("로그인 완료 · 계정 정보 불러오는 중", "Logged in · Loading account info"),
            (Some(false), "") => tr!("로그인 실패", "Login failed"),
            (None, "") if flag(login, "acceptsKey") => tr!("API 키 입력 대기", "Awaiting API key"),
            (None, "") if flag(login, "codeSent") => tr!("코드 전송 완료 · 확인 중", "Code sent · Verifying"),
            (None, "") => tr!("브라우저에서 로그인을 승인하면 연결 완료", "Approve the login in your browser to connect the account"),
            (_, message) => message,
        }
        .into(),
        can_open: flag(login, "canOpen") && login["done"].is_null(),
        accepts_code: flag(login, "acceptsCode")
            && !flag(login, "codeSent")
            && login["done"].is_null(),
        accepts_key: flag(login, "acceptsKey"),
        key_busy: flag(login, "keyBusy"),
        env_var: text(login, "envVar").into(),
        env_detected: flag(login, "envDetected"),
        key_storage_note: text(login, "keyStorageNote").into(),
        done: done_bool.is_some(),
        failed: done_bool == Some(false) || flag(login, "failed"),
    }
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

/// 잰 글자 폭을 담을 칸을 `count`개로 맞춤 (남는 칸은 그대로 두고, 새 칸은 0 = 아직 재지 않음)
fn sized(current: ModelRc<f32>, count: usize) -> ModelRc<f32> {
    let Some(model) = current.as_any().downcast_ref::<VecModel<f32>>() else {
        return ModelRc::new(VecModel::from(vec![0.0; count]));
    };
    while model.row_count() > count {
        model.remove(model.row_count() - 1);
    }
    while model.row_count() < count {
        model.push(0.0);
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
        text(v, "keySource"),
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
        auth_kind: text(v, "authKind").into(),
        key_source: text(v, "keySource").into(),
        label: label.into(),
        title: title.into(),
        plan: v["plan"]
            .as_str()
            .unwrap_or_else(|| text(login, "plan"))
            .into(),
        status: status.into(),
        // Codex 크레딧이 없으면 Claude 추가 사용량·지출 한도를 같은 자리에
        credits: if credits.is_empty() { text(v, "extra").to_string() } else { credits }.into(),
        subscription: subscription(&v["subscription"]),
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
        "copilot" => "Copilot",
        "cursor" => "Cursor",
        "grok" => "Grok",
        "gemini" => "Gemini",
        "windsurf" => "Windsurf",
        "jetbrains" => "JetBrains AI",
        "kiro" => "Kiro",
        "openrouter" => "OpenRouter",
        "deepseek" => "DeepSeek",
        "kimi" => "Kimi",
        "zai" => "Z.ai",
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

/// 기간이 끝나는 날을 알 때만 칩 표시. 예전 본체의 날짜만 있는 응답도 표시.
fn subscription(v: &Value) -> Subscription {
    let day = text(v, "ends");
    if day.is_empty() {
        return Subscription::default();
    }
    Subscription {
        text: tr!(format!("구독 기간 ~ {day}"), format!("Subscription until {day}")).into(),
        ends_at: text(v, "endsAt").into(),
        remaining: text(v, "remaining").into(),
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
    // 버전 글자가 있는 줄만 (패키지 관리자 설치는 고르지 않음)
    let choices: Vec<VersionChoice> = if managed { Vec::new() } else {
        v["choices"].as_array().into_iter().flatten().filter(|c| !text(c, "version").is_empty()).map(|c| VersionChoice {
            version: text(c, "version").into(),
            label: text(c, "label").into(),
            title: text(c, "title").into(),
            detail: text(c, "detail").into(),
        }).collect()
    };
    let labels: Vec<SharedString> = choices.iter().map(|c| c.label.clone()).collect();
    // 지금 버전 줄 (고르기 전 상자에 보이고, 설치 단추는 꺼짐)
    let current = text(v, "current");
    let current_choice = choices.iter().position(|c| c.version == current).map_or(-1, |i| i as i32);
    UpdateInfo {
        status: description.into(),
        install: install.into(),
        managed,
        busy: matches!(status, "checking" | "downloading" | "installing"),
        failed: status == "error",
        choices: ModelRc::new(VecModel::from(choices)),
        choice_labels: ModelRc::new(VecModel::from(labels)),
        choices_note: text(v, "choicesNote").into(),
        current_choice,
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
        beta_updates: flag(prefs, "betaUpdates"),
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
    view.set_login(login_info(login));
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
    apply_history(view, state);
}

fn number(v: &Value, key: &str) -> f32 {
    v[key].as_f64().filter(|n| n.is_finite()).unwrap_or(0.0) as f32
}

fn history_cell(v: &Value) -> HistoryCell {
    HistoryCell {
        tip: text(v, "tip").into(),
        avg: number(v, "avg"),
        peak: number(v, "peak"),
        has: flag(v, "has"),
        hit: flag(v, "hit"),
        now: flag(v, "now"),
        future: flag(v, "future"),
        mark: text(v, "mark").into(),
        hit_tip: SharedString::new(),
    }
}

/// 한도 도달 점이 든 칸에 그 말풍선을 붙임 (칸 i는 i/n ~ (i+1)/n, 오른쪽 끝 1.0은 마지막 칸). 한 칸에 여럿이면 줄마다 하나 (같은 글자는 한 번)
fn attach_hit_tips(cells: &mut [HistoryCell], hits: &[HistoryHit]) {
    let n = cells.len();
    for cell in cells.iter_mut() {
        cell.hit_tip = SharedString::new();
    }
    if n == 0 {
        return;
    }
    for hit in hits.iter().filter(|h| !h.tip.is_empty()) {
        let i = ((hit.at * n as f32).floor() as usize).min(n - 1);
        let tip = &mut cells[i].hit_tip;
        if tip.is_empty() {
            *tip = hit.tip.clone();
        } else if !tip.lines().any(|line| line == hit.tip.as_str()) {
            *tip = format!("{tip}\n{}", hit.tip).into();
        }
    }
}

/// 있으면 0~max 안으로. 없거나, 숫자가 아니거나, 음수(본체의 "없음" -1)면 -1 (표시 안 함)
fn optional(v: &Value, key: &str, max: f32) -> f32 {
    v[key].as_f64().filter(|n| n.is_finite() && *n >= 0.0).map_or(-1.0, |n| (n as f32).min(max))
}

/// 한도 도달 점: 주기마다 하나 (위치 0~1, 말풍선 글자). 없으면 빈 목록
fn history_hits(h: &Value) -> Vec<HistoryHit> {
    list(&h["hits"]).iter().map(|hit| HistoryHit { at: number(hit, "at").clamp(0.0, 1.0), tip: text(hit, "tip").into() }).collect()
}

/// 최고 사용률(남은 양이면 최저 남은 양)의 위치(0~1)와 값(0~100). 모르면 (-1, -1)
fn history_peak(h: &Value) -> (f32, f32) {
    match (optional(h, "peakAt", 1.0), optional(h, "peakVal", 100.0)) {
        (at, value) if at >= 0.0 && value >= 0.0 => (at, value),
        _ => (-1.0, -1.0),
    }
}

/// 최근 리셋 주기 한 줄. 그래프 위 구간(startAt~endAt, 0~1)은 모르면 -1
fn history_cycle(c: &Value) -> HistoryCycle {
    HistoryCycle {
        period: text(c, "period").into(),
        peak: number(c, "peak"),
        hit: flag(c, "hit"),
        ongoing: flag(c, "ongoing"),
        span: text(c, "span").into(),
        selected: flag(c, "selected"),
        start_at: optional(c, "startAt", 1.0),
        end_at: optional(c, "endAt", 1.0),
        meter: text(c, "meter").into(),
        color_index: color_index(c),
    }
}

/// 요약 한 칸 (겹쳐 볼 때는 계열 색 번호)
fn history_kpi(k: &Value) -> HistoryKpi {
    HistoryKpi {
        label: text(k, "label").into(),
        value: text(k, "value").into(),
        unit: text(k, "unit").into(),
        sub: text(k, "sub").into(),
        tone: text(k, "tone").into(),
        color_index: color_index(k),
    }
}

/// 알림 기준선 한 줄 (겹쳐 볼 때는 그 그래프의 계열 색 번호)
fn history_alert_line(l: &Value) -> HistoryLine {
    HistoryLine {
        at: number(l, "at").clamp(0.0, 100.0),
        label: text(l, "label").into(),
        warn: flag(l, "warn"),
        default: flag(l, "default"),
        color_index: color_index(l),
    }
}

/// 여러 그래프를 겹쳐 볼 때의 색 번호 (0~). 한 그래프만 보거나 없으면 -1
fn color_index(v: &Value) -> i32 {
    v["colorIndex"].as_i64().filter(|n| *n >= 0).map_or(-1, |n| n.min(99) as i32)
}

fn strings(v: &Value) -> Vec<SharedString> {
    list(v).iter().map(|s| SharedString::from(s.as_str().unwrap_or_default())).collect()
}

fn index(v: &Value, key: &str) -> i32 {
    v[key].as_i64().map_or(0, |n| n.clamp(0, 99) as i32)
}

/// 기록 그래프의 기간 종류 (확대·하루 보기 계산용)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeKey {
    Cycle,
    Day,
    Week,
    Month,
    Quarter,
    Year,
    All,
    Custom,
}

impl RangeKey {
    pub fn of(key: &str) -> Self {
        match key {
            "cycle" => Self::Cycle,
            "7d" => Self::Week,
            "30d" => Self::Month,
            "90d" => Self::Quarter,
            "1y" => Self::Year,
            "all" => Self::All,
            "custom" => Self::Custom,
            _ => Self::Day,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Cycle => "cycle",
            Self::Day => "24h",
            Self::Week => "7d",
            Self::Month => "30d",
            Self::Quarter => "90d",
            Self::Year => "1y",
            Self::All => "all",
            Self::Custom => "custom",
        }
    }

    /// 한 번 누르면 그날 하루로 들어가는 기간 (7일 이상)
    pub fn drills_into_days(self) -> bool {
        matches!(self, Self::Week | Self::Month | Self::Quarter | Self::Year | Self::All)
    }
}

/// 지금 보는 그래프의 틀: 왼쪽·오른쪽 끝 (epoch 초)과 기간 종류
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HistoryFrame {
    pub start: f64,
    pub end: f64,
    pub range: RangeKey,
}

/// 확대하기 전의 기간 ([원래 기간으로]): 기간 종류와, 직접 지정이었으면 그 시작·끝 (epoch 초)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomBack {
    pub range: RangeKey,
    pub span: Option<(f64, f64)>,
}

thread_local! {
    /// 마지막으로 받은 그래프 틀 (화면 스레드에서만 씀)
    pub static HISTORY_FRAME: std::cell::Cell<Option<HistoryFrame>> = const { std::cell::Cell::new(None) };
    /// 드래그·하루 보기로 확대하기 전의 기간. 기간을 직접 바꾸면 잊음
    pub static ZOOM_BACK: std::cell::Cell<Option<ZoomBack>> = const { std::cell::Cell::new(None) };
}

/// 기간 고르기 칸: 0 이번 주기 · 1 24시간 · 2 7일 · 3 30일 · 4 직접 지정 · 5 긴 기간 (90일 | 1년 | 전체)
fn range_index(key: &str) -> i32 {
    match key {
        "cycle" => 0,
        "7d" => 2,
        "30d" => 3,
        "custom" => 4,
        "90d" | "1y" | "all" => 5,
        _ => 1,
    }
}

/// 보관 기간: 0 30일 · 1 90일 · 2 1년 · 3 무제한. 기록 값(`retention`)이 없으면 설정(`historyRetention`), 둘 다 없으면 30일.
/// 글자("90d") 또는 날 수(90, 0은 무제한)
fn retention_index(h: &Value, prefs: &Value) -> i32 {
    let read = |v: &Value| -> Option<i32> {
        if let Some(key) = v.as_str() {
            return match key.trim() {
                "30d" => Some(0),
                "90d" => Some(1),
                "1y" | "365d" => Some(2),
                "all" | "unlimited" | "forever" => Some(3),
                _ => None,
            };
        }
        let days = v.as_f64().filter(|d| d.is_finite())?;
        Some(match days {
            d if d <= 0.0 => 3,
            d if d <= 30.0 => 0,
            d if d <= 90.0 => 1,
            d if d <= 366.0 => 2,
            _ => 3,
        })
    };
    read(&h["retention"]).or_else(|| read(&prefs["historyRetention"])).unwrap_or(0)
}

/// 기록 파일 크기와 정리 미리 보기 (없으면 빈 글자·0)
#[derive(Debug, Default, PartialEq)]
struct HistoryStorage {
    size: String,
    points: i32,
    events: i32,
    after: String,
    saved: String,
    removed: i32,
    can_compact: bool,
}

fn history_storage(v: &Value) -> HistoryStorage {
    let count = |key: &str| v[key].as_f64().filter(|n| n.is_finite()).map_or(0, |n| n.clamp(0.0, f64::from(i32::MAX)) as i32);
    HistoryStorage {
        size: text(v, "sizeText").into(),
        points: count("points"),
        events: count("events"),
        after: text(v, "afterSizeText").into(),
        saved: text(v, "savedText").into(),
        removed: count("removed"),
        can_compact: flag(v, "canCompact"),
    }
}

/// 그래프 틀 (`frameStart`~`frameEnd`, epoch 초). 없거나 거꾸로면 None
fn history_frame(h: &Value) -> Option<(f64, f64)> {
    let at = |key: &str| h[key].as_f64().filter(|t| t.is_finite() && *t > 0.0);
    let (start, end) = (at("frameStart")?, at("frameEnd")?);
    (end > start).then_some((start, end))
}

/// 기록 페이지를 다시 그릴지 가르는 값: 기록, 마일스톤 표시 설정, 보관 설정, 돌아갈 기간, 언어
#[derive(Debug, Default, PartialEq)]
struct HistoryFingerprint {
    history: Value,
    milestones: [Option<bool>; 4],
    retention: Value,
    zoom_back: &'static str,
    english: bool,
}

const MILESTONE_PREFS: [&str; 4] = ["historyMsReset", "historyMsRefill", "historyMsCoupon", "historyMsAlerts"];

thread_local! {
    /// 마지막으로 그린 기록 페이지의 값 (같으면 다시 계산·대입하지 않음)
    static LAST_HISTORY: std::cell::RefCell<Option<HistoryFingerprint>> = const { std::cell::RefCell::new(None) };
}

/// 지난번과 같은 기록이면 false. 다르면 새 값을 기억하고 true (복사는 바뀌었을 때만)
fn history_changed(last: &mut Option<HistoryFingerprint>, state: &Value, zoom_back: &'static str, english: bool) -> bool {
    let h = &state["history"];
    let prefs = &state["prefs"];
    let milestones = MILESTONE_PREFS.map(|key| prefs[key].as_bool());
    let retention = &prefs["historyRetention"];
    if let Some(prev) = last.as_ref() {
        if prev.history == *h && prev.milestones == milestones && prev.retention == *retention && prev.zoom_back == zoom_back && prev.english == english {
            return false;
        }
    }
    *last = Some(HistoryFingerprint { history: h.clone(), milestones, retention: retention.clone(), zoom_back, english });
    true
}

/// 그리기 명령이 바뀌었을 때만 Slint에 넣음 (같은 Path를 다시 넣으면 소프트웨어 렌더러가 다시 그림)
fn changed_path(current: &SharedString, next: String) -> Option<SharedString> {
    (current.as_str() != next).then(|| next.into())
}

/// 그래프에 켜 둔 알림 기준이 있음 (없으면 [알림 기준선] 칩과 선 모두 없음)
fn history_has_alerts(h: &Value) -> bool {
    flag(h, "hasAlerts")
}

/// 고른 계정의 이름 (계정 목록에서 id가 같은 것, 없으면 첫 계정 이름·account id 순으로 대체)
fn history_account_label(h: &Value) -> &str {
    let account = text(h, "account");
    let accounts = list(&h["accounts"]);
    accounts
        .iter()
        .find(|a| text(a, "id") == account)
        .or_else(|| accounts.first())
        .map(|a| text(a, "name"))
        .filter(|name| !name.is_empty())
        .unwrap_or(account)
}

/// 기록 페이지 (본체가 계산한 값). 꺼져 있으면 켜기 안내만
fn apply_history(view: &SettingsView, state: &Value) {
    let zoom_back = ZOOM_BACK.get().map_or("", |back| back.range.key());
    let english = usagi_core::i18n::lang() == usagi_core::i18n::Lang::En;
    if !LAST_HISTORY.with_borrow_mut(|last| history_changed(last, state, zoom_back, english)) {
        return;
    }
    let h = &state["history"];
    let prefs = &state["prefs"];
    let g = view.global::<History>();
    g.set_on(flag(h, "enabled"));
    g.set_stored(flag(h, "stored"));
    let range = text(h, "range");
    g.set_range(range_index(range));
    g.set_retention(retention_index(h, prefs));
    let storage = history_storage(&h["storage"]);
    g.set_storage_size(storage.size.into());
    g.set_storage_points(storage.points);
    g.set_storage_events(storage.events);
    g.set_storage_after(storage.after.into());
    g.set_storage_saved(storage.saved.into());
    g.set_storage_removed(storage.removed);
    g.set_storage_can_compact(storage.can_compact);
    // 그래프 틀 (epoch 초, f64 그대로 여기에만 둠: Slint float는 32비트라 10자리 시각이 뭉개짐)
    let frame = history_frame(h);
    HISTORY_FRAME.set(frame.map(|(start, end)| HistoryFrame { start, end, range: RangeKey::of(range) }));
    g.set_zoomable(frame.is_some());
    // 확대해서 온 직접 지정이면 돌아갈 기간 (기간을 직접 바꾸면 lib.rs에서 잊음)
    g.set_zoom_back(zoom_back.into());
    let left = flag(h, "left");
    g.set_left(left);
    g.set_account(text(h, "account").into());
    g.set_account_label(history_account_label(h).into());
    g.set_provider(text(h, "provider").into());
    g.set_meter(text(h, "meter").into());
    // 마일스톤 표시 (기본 켜짐)
    let on = |key: &str| prefs[key].as_bool().unwrap_or(true);
    g.set_ms_reset(on("historyMsReset"));
    g.set_ms_refill(on("historyMsRefill"));
    g.set_ms_coupon(on("historyMsCoupon"));
    g.set_ms_alerts(on("historyMsAlerts"));
    g.set_has_alerts(history_has_alerts(h));
    // 칩 글자 폭 칸을 칩 수에 맞춘 뒤 칩을 바꿈 (화면이 새 칩의 폭을 그 칸에 씀)
    g.set_meter_widths(sized(g.get_meter_widths(), list(&h["meters"]).len()));
    g.set_accounts(rows(g.get_accounts(), list(&h["accounts"]).iter().map(|a| HistoryChoice {
        key: text(a, "id").into(),
        label: text(a, "name").into(),
        provider: text(a, "provider").into(),
        has: flag(a, "has"),
        selected: false,
        color_index: -1,
    }).collect()));
    let series = history_series(h, left);
    let selected = history_selected(h);
    g.set_meters(rows(g.get_meters(), list(&h["meters"]).iter().map(|m| {
        let key = text(m, "key");
        let at = selected.iter().position(|s| s == key);
        HistoryChoice {
            key: key.into(),
            label: text(m, "label").into(),
            provider: SharedString::new(),
            has: true,
            selected: at.is_some(),
            // 계열 색 번호 (본체가 준 계열 색, 없으면 고른 순서)
            color_index: at.map_or(-1, |i| series.iter().find(|s| s.key == key).map_or(i as i32, |s| s.color_index)),
        }
    }).collect()));
    g.set_has_data(flag(h, "hasData"));
    g.set_empty(text(h, "empty").into());
    g.set_span(text(h, "span").into());
    g.set_kpis(rows(g.get_kpis(), list(&h["kpis"]).iter().map(history_kpi).collect()));
    // 칸 수·빈칸·마우스 칸은 첫 계열 기준 (모든 계열이 같은 칸 격자)
    let first: Vec<HistoryCell> = series.first().map(|s| s.cells.clone()).unwrap_or_default();
    g.set_gaps(rows(g.get_gaps(), gap_bands(&first)));
    g.set_samples(rows(g.get_samples(), first));
    g.set_series_key(series.iter().map(|s| s.key.as_str()).collect::<Vec<_>>().join(",").into());
    let (cycle_label, cycle_index) = history_cycle_basis(h, &series);
    g.set_cycle_label(cycle_label.into());
    g.set_cycle_index(cycle_index);
    g.set_series(series_rows(g.get_series(), series));
    g.set_markers(rows(g.get_markers(), list(&h["markers"]).iter().map(|m| HistoryMark {
        at: number(m, "at").clamp(0.0, 1.0),
        kind: text(m, "kind").into(),
    }).collect()));
    // 켜 둔 알림 기준이 없으면 선도 없음 (기본 주의선을 보내더라도 그리지 않음)
    let alert_lines = if history_has_alerts(h) { list(&h["alertLines"]) } else { &[] };
    g.set_alert_lines(rows(g.get_alert_lines(), alert_lines.iter().map(history_alert_line).collect()));
    g.set_ticks(rows(g.get_ticks(), list(&h["ticks"]).iter().map(|t| HistoryTick { label: text(t, "label").into(), at: number(t, "at").clamp(0.0, 1.0) }).collect()));
    g.set_now_at(h["nowAt"].as_f64().filter(|a| (0.0..=1.0).contains(a)).map_or(-1.0, |a| a as f32));
    g.set_cycles(rows(g.get_cycles(), list(&h["cycles"]).iter().map(history_cycle).collect()));
    // 직접 지정 고르기 (직접 지정일 때만 목록이 옴)
    let custom = &h["custom"];
    g.set_days(rows(g.get_days(), strings(&custom["days"])));
    g.set_start_hours(rows(g.get_start_hours(), strings(&custom["startHours"])));
    g.set_end_hours(rows(g.get_end_hours(), strings(&custom["endHours"])));
    g.set_from_day(index(custom, "fromDay"));
    g.set_from_hour(index(custom, "fromHour"));
    g.set_to_day(index(custom, "toDay"));
    g.set_to_hour(index(custom, "toHour").max(1));
}

/// 겹쳐 볼 때 이번 주기의 기준: 기간 칸 글자(`cycleLabel`)와 그 계열 번호 (`cycleMeter`의 계열 자리).
/// 계열이 하나뿐이거나 기준 그래프가 계열에 없으면 ("", -1): 기간 칸은 "이번 주기", 다시 눌러도 바뀌지 않음
fn history_cycle_basis(h: &Value, series: &[SeriesData]) -> (String, i32) {
    let meter = text(h, "cycleMeter");
    let label = text(h, "cycleLabel");
    match series.iter().position(|s| s.key == meter) {
        Some(at) if series.len() > 1 && !label.is_empty() => (label.to_owned(), at as i32),
        _ => (String::new(), -1),
    }
}

/// 고른 그래프 키 (`selectedMeters`, 없으면 `meter` 하나)
fn history_selected(h: &Value) -> Vec<String> {
    let given: Vec<String> = list(&h["selectedMeters"]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
    if !given.is_empty() {
        return given;
    }
    let meter = text(h, "meter");
    if meter.is_empty() { Vec::new() } else { vec![meter.to_owned()] }
}

/// 그래프 한 계열 (그리기 명령까지 계산한 값)
#[derive(Debug, Default, PartialEq)]
struct SeriesData {
    key: String,
    label: String,
    color_index: i32,
    cells: Vec<HistoryCell>,
    paths: LinePaths,
    hits: Vec<HistoryHit>,
    peak: (f32, f32),
}

/// 한 계열: 칸·리셋 낙차·한도 도달·최고 사용률 (`src`는 계열 하나, 또는 예전 본체의 기록 값 자체)
/// `slots`가 있으면 칸 수를 그만큼으로 맞춤 (모자라면 값 없는 칸, 넘치면 버림)
fn series_data(key: &str, label: &str, color_index: i32, src: &Value, left: bool, slots: Option<usize>) -> SeriesData {
    let hits = history_hits(src);
    let mut cells: Vec<HistoryCell> = list(&src["samples"]).iter().map(history_cell).collect();
    if let Some(n) = slots {
        cells.resize_with(n, HistoryCell::default);
    }
    attach_hit_tips(&mut cells, &hits);
    let cuts: Vec<(f32, usize)> = list(&src["drops"])
        .iter()
        .filter_map(|d| Some((number(d, "at").clamp(0.0, 1.0), usize::try_from(d["cut"].as_u64()?).ok()?)))
        .collect();
    let paths = line_paths(&cells, &cuts, left);
    SeriesData { key: key.into(), label: label.into(), color_index, cells, paths, hits, peak: history_peak(src) }
}

/// 겹쳐 그릴 계열들 (`series`, 고른 순서). 없으면 위쪽 값(samples·drops·hits·peak)으로 하나 (색 0).
/// 둘 이상이면 아래 영역은 그리지 않음 (겹친 영역이 선을 가리지 않게)
fn history_series(h: &Value, left: bool) -> Vec<SeriesData> {
    let given = list(&h["series"]);
    let mut out: Vec<SeriesData> = if given.is_empty() {
        let meter = text(h, "meter");
        let label = list(&h["meters"]).iter().find(|m| text(m, "key") == meter).map_or(meter, |m| text(m, "label"));
        vec![series_data(meter, label, 0, h, left, None)]
    } else {
        // 칸 격자는 첫 계열 기준 (본체는 모든 계열을 같은 칸 수로 보냄. 어긋나도 마우스 칸·선 위치가 맞게)
        let slots = list(&given[0]["samples"]).len();
        given
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let color = s["colorIndex"].as_i64().filter(|n| *n >= 0).map_or(i as i32, |n| n.min(99) as i32);
                series_data(text(s, "key"), text(s, "label"), color, s, left, Some(slots))
            })
            .collect()
    };
    if out.len() > 1 {
        for s in &mut out {
            s.paths.area.clear();
        }
    }
    out
}

/// 계열 목록을 Slint 값으로. 같은 자리의 예전 목록·그리기 명령은 바뀌었을 때만 바꿈 (같은 Path를 다시 넣지 않게)
fn series_rows(current: ModelRc<HistorySeries>, next: Vec<SeriesData>) -> ModelRc<HistorySeries> {
    let values = next
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            let old = current.row_data(i).unwrap_or_default();
            let path = |old: &SharedString, next: String| changed_path(old, next).unwrap_or_else(|| old.clone());
            HistorySeries {
                key: s.key.into(),
                label: s.label.into(),
                color_index: s.color_index,
                line: path(&old.line, s.paths.line),
                area: path(&old.area, s.paths.area),
                bridge: path(&old.bridge, s.paths.bridge),
                drops: path(&old.drops, s.paths.drops),
                drop_dots: rows(old.drop_dots, s.paths.dots),
                hits: rows(old.hits, s.hits),
                peak_at: s.peak.0,
                peak_val: s.peak.1,
                cells: rows(old.cells, s.cells),
            }
        })
        .collect();
    rows(current, values)
}

/// 기록이 없는 구간 (지나간 시간만, 0~1). 아직 오지 않은 시간은 비워 둠.
/// 앞뒤에 값이 있으면 그 점의 가운데까지 (선이 끊기는 곳과 맞게), 아니면 칸 경계
fn gap_bands(cells: &[HistoryCell]) -> Vec<HistoryBand> {
    let n = cells.len();
    let band = |from: usize, to: usize| {
        let start = if from > 0 && cells[from - 1].has { from as f32 - 0.5 } else { from as f32 };
        let end = if to < n && cells[to].has { to as f32 + 0.5 } else { to as f32 };
        HistoryBand { from: start / n as f32, to: end / n as f32 }
    };
    let mut bands = Vec::new();
    let mut start: Option<usize> = None;
    for (i, cell) in cells.iter().enumerate() {
        let missing = !cell.has && !cell.future;
        match (missing, start) {
            (true, None) => start = Some(i),
            (false, Some(from)) => {
                bands.push(band(from, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(from) = start {
        bands.push(band(from, n));
    }
    bands
}

/// 선 그래프 그리기 명령 (가로 = 점 번호 + 0.5, 세로 = 100 - 값): 선, 아래 영역, 빈칸 앞뒤를 잇는 점선, 리셋 낙차 점선과 그 점들
#[derive(Debug, Default, PartialEq)]
struct LinePaths {
    line: String,
    area: String,
    bridge: String,
    drops: String,
    dots: Vec<HistoryDot>,
}

/// 값이 없는 칸에서 선이 끊기고, 홀로 있는 점은 짧은 가로선. 빈칸은 같은 주기 안에서만 점선으로 이음.
/// `cuts`(리셋 경계: 가로 위치 0~1, 새 주기의 첫 점 번호)마다 톱니처럼: 끝난 주기는 경계까지 마지막 값 그대로 가서
/// 기준선(사용량 0%, `left`면 남은 양 100%)까지 점선으로 내려오고, 새 주기는 경계의 기준선에서 시작.
/// - 주기마다 끊어 그릴 때 (`cuts`가 있음): 빈칸이 리셋에 걸쳐 있으면 점선으로 잇지 않음 (앞 주기 값과 새 주기 값을 잇지 않게)
/// - 추이만 그릴 때 (`cuts`가 비어 있음, 7일·30일 × 5시간): 점이 여러 주기의 최고값 추이라 빈칸은 리셋과 상관없이 점선으로 이음.
///   일부러 그렇게 둠 (리셋마다 끊으면 5시간 창에서 5시간 넘는 빈칸은 점선으로 이어질 수 없음)
fn line_paths(cells: &[HistoryCell], cuts: &[(f32, usize)], left: bool) -> LinePaths {
    use std::fmt::Write;
    let n = cells.len() as f32;
    let base = if left { 0.0 } else { 100.0 };
    let mut out = LinePaths::default();
    let mut run: Vec<(f32, f32)> = Vec::new();
    let mut before: Option<(f32, f32)> = None;
    let flush = |run: &mut Vec<(f32, f32)>, out: &mut LinePaths| {
        let points: Vec<(f32, f32)> = match run.as_slice() {
            [] => return,
            [(x, y)] => vec![(x - 0.35, *y), (x + 0.35, *y)],
            many => many.to_vec(),
        };
        let (first, last) = (points[0], points[points.len() - 1]);
        let _ = write!(out.area, "M {:.2} 100 ", first.0);
        for (i, (x, y)) in points.iter().enumerate() {
            let _ = write!(out.line, "{} {x:.2} {y:.2} ", if i == 0 { "M" } else { "L" });
            let _ = write!(out.area, "L {x:.2} {y:.2} ");
        }
        let _ = write!(out.area, "L {:.2} 100 Z ", last.0);
        run.clear();
    };
    let mut next = 0;
    for (i, cell) in cells.iter().enumerate() {
        while next < cuts.len() && cuts[next].1 <= i {
            let x = cuts[next].0 * n;
            next += 1;
            match run.last().copied() {
                // 끝난 주기: 경계까지 마지막 값 그대로, 기준선까지 낙차. 뒤가 빈칸이면 새 주기는 기준선에서 이어짐
                Some((_, y)) => {
                    run.push((x, y));
                    flush(&mut run, &mut out);
                    let _ = write!(out.drops, "M {x:.2} {y:.2} L {x:.2} {base:.2} ");
                    out.dots.push(HistoryDot { x: x / n, value: 100.0 - y, filled: false });
                    out.dots.push(HistoryDot { x: x / n, value: 100.0 - base, filled: true });
                    before = Some((x, base));
                }
                // 경계 앞이 빈칸: 다른 주기와 잇지 않음
                None => before = None,
            }
            if cell.has {
                run.push((x, base));
            }
        }
        if !cell.has {
            if let Some(&end) = run.last() {
                before = Some(end);
            }
            flush(&mut run, &mut out);
            continue;
        }
        let point = (i as f32 + 0.5, 100.0 - cell.peak.clamp(0.0, 100.0));
        if run.is_empty() {
            if let Some((x, y)) = before {
                let _ = write!(out.bridge, "M {x:.2} {y:.2} L {:.2} {:.2} ", point.0, point.1);
            }
        }
        run.push(point);
    }
    // 마지막 점 뒤의 경계: 끝난 주기만 경계까지 가서 낙차
    for (at, _) in &cuts[next..] {
        let x = at * n;
        if let Some((_, y)) = run.last().copied() {
            run.push((x, y));
            flush(&mut run, &mut out);
            let _ = write!(out.drops, "M {x:.2} {y:.2} L {x:.2} {base:.2} ");
            out.dots.push(HistoryDot { x: x / n, value: 100.0 - y, filled: false });
            out.dots.push(HistoryDot { x: x / n, value: 100.0 - base, filled: true });
        }
    }
    flush(&mut run, &mut out);
    for text in [&mut out.line, &mut out.area, &mut out.bridge, &mut out.drops] {
        let trimmed = text.trim_end().len();
        text.truncate(trimmed);
    }
    out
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

    fn cell(peak: f32, has: bool, future: bool) -> HistoryCell {
        HistoryCell { peak, has, future, ..Default::default() }
    }

    #[test]
    fn history_line_breaks_at_gaps_and_bridges_them() {
        let cells = [cell(10.0, true, false), cell(20.0, true, false), cell(0.0, false, false), cell(0.0, false, false), cell(50.0, true, false), cell(0.0, false, true)];
        let paths = line_paths(&cells, &[], false);
        assert_eq!(paths.line, "M 0.50 90.00 L 1.50 80.00 M 4.15 50.00 L 4.85 50.00", "홀로 있는 점은 짧은 가로선");
        assert_eq!(paths.area, "M 0.50 100 L 0.50 90.00 L 1.50 80.00 L 1.50 100 Z M 4.15 100 L 4.15 50.00 L 4.85 50.00 L 4.85 100 Z");
        assert_eq!(paths.bridge, "M 1.50 80.00 L 4.50 50.00", "빈칸 앞뒤 값만 이음");
        assert_eq!((paths.drops.as_str(), paths.dots.len()), ("", 0), "리셋이 없으면 낙차 없음");
        assert_eq!(gap_bands(&cells).len(), 1, "아직 오지 않은 시간은 빈칸으로 보지 않음");
        assert_eq!(line_paths(&[], &[], false), LinePaths::default());
        assert!(gap_bands(&[]).is_empty());
    }

    #[test]
    fn line_gaps_meet_the_neighbor_points() {
        let cells = [cell(10.0, true, false), cell(20.0, true, false), cell(0.0, false, false), cell(0.0, false, false), cell(50.0, true, false), cell(0.0, false, true)];
        let line = gap_bands(&cells);
        assert_eq!((line[0].from, line[0].to), (1.5 / 6.0, 4.5 / 6.0), "선이 끊기는 점 가운데부터 다시 시작하는 점 가운데까지");
        // 앞뒤에 값이 없으면 (처음·끝) 칸 경계
        let edges = gap_bands(&[cell(0.0, false, false), cell(5.0, true, false), cell(0.0, false, false)]);
        assert_eq!(edges.iter().map(|b| (b.from, b.to)).collect::<Vec<_>>(), [(0.0, 1.5 / 3.0), (1.5 / 3.0, 1.0)]);
        // 빈칸 뒤가 아직 오지 않은 시간이면 그 칸 경계까지
        let future = gap_bands(&[cell(5.0, true, false), cell(0.0, false, false), cell(0.0, false, true)]);
        assert_eq!(future.iter().map(|b| (b.from, b.to)).collect::<Vec<_>>(), [(0.5 / 3.0, 2.0 / 3.0)]);
    }

    #[test]
    fn history_account_label_matches_selected_account() {
        let h = json!({"account": "b", "accounts": [{"id": "a", "name": "개인"}, {"id": "b", "name": "회사"}]});
        assert_eq!(history_account_label(&h), "회사");
        assert_eq!(history_account_label(&json!({"account": "c", "accounts": [{"id": "a", "name": "개인"}]})), "개인", "목록에 없으면 첫 계정 이름으로 대체");
        assert_eq!(history_account_label(&json!({"account": "", "accounts": [{"id": "a", "name": "개인"}]})), "개인", "비어 있어도 첫 계정 이름으로 대체");
        assert_eq!(history_account_label(&json!({"account": "claude-1", "accounts": []})), "claude-1", "목록이 비면 account id로 대체");
        assert_eq!(history_account_label(&json!({})), "");
    }

    #[test]
    fn history_has_alerts_reads_flag_with_safe_default() {
        assert!(history_has_alerts(&json!({"hasAlerts": true})));
        assert!(!history_has_alerts(&json!({"hasAlerts": false})));
        assert!(!history_has_alerts(&json!({})), "없으면 알림 기준선 없음");
        assert!(!history_has_alerts(&json!({"hasAlerts": "true"})), "글자는 무시");
    }

    #[test]
    fn history_ranges_retention_and_frame_read_with_safe_defaults() {
        for (key, index) in [("cycle", 0), ("24h", 1), ("7d", 2), ("30d", 3), ("custom", 4), ("90d", 5), ("1y", 5), ("all", 5), ("", 1), ("??", 1)] {
            assert_eq!(range_index(key), index, "{key}");
        }
        for key in ["cycle", "24h", "7d", "30d", "90d", "1y", "all", "custom"] {
            assert_eq!(RangeKey::of(key).key(), key);
        }
        assert!(RangeKey::of("all").drills_into_days() && !RangeKey::of("24h").drills_into_days() && !RangeKey::of("custom").drills_into_days());
        let none = json!({});
        assert_eq!(retention_index(&none, &none), 0, "모르면 30일");
        assert_eq!(retention_index(&json!({"retention": "1y"}), &json!({"historyRetention": "90d"})), 2, "기록 값이 먼저");
        assert_eq!(retention_index(&none, &json!({"historyRetention": "90d"})), 1);
        assert_eq!(retention_index(&json!({"retention": "all"}), &none), 3);
        assert_eq!(retention_index(&json!({"retention": "x"}), &json!({"historyRetention": "all"})), 3, "모르는 글자는 설정으로");
        for (days, index) in [(30, 0), (90, 1), (365, 2), (0, 3), (1000, 3)] {
            assert_eq!(retention_index(&json!({"retention": days}), &none), index, "{days}일");
        }
        // 그래프 틀: f64 그대로, 없거나 거꾸로면 없음
        assert_eq!(history_frame(&json!({"frameStart": 1_796_900_000.0, "frameEnd": 1_797_504_800.0})), Some((1_796_900_000.0, 1_797_504_800.0)));
        assert_eq!(history_frame(&json!({"frameStart": 1_796_900_000})), None);
        assert_eq!(history_frame(&json!({"frameStart": 10.0, "frameEnd": 5.0})), None);
        assert_eq!(history_frame(&json!({"frameStart": -1, "frameEnd": -1})), None);
    }

    #[test]
    fn history_redraws_only_when_its_inputs_change() {
        let state = json!({"history": {"samples": [{"peak": 5}]}, "prefs": {"historyMsReset": true, "other": 1}});
        let mut last = None;
        assert!(history_changed(&mut last, &state, "", false), "처음은 그림");
        assert!(!history_changed(&mut last, &state, "", false), "같은 값이면 건너뜀");
        let other_pref = json!({"history": {"samples": [{"peak": 5}]}, "prefs": {"historyMsReset": true, "other": 2}});
        assert!(!history_changed(&mut last, &other_pref, "", false), "기록과 상관없는 설정은 무시");
        assert!(history_changed(&mut last, &other_pref, "7d", false), "돌아갈 기간");
        assert!(history_changed(&mut last, &other_pref, "7d", true), "언어");
        let ms_off = json!({"history": {"samples": [{"peak": 5}]}, "prefs": {"historyMsReset": false}});
        assert!(history_changed(&mut last, &ms_off, "7d", true), "마일스톤 표시");
        let new_sample = json!({"history": {"samples": [{"peak": 6}]}, "prefs": {"historyMsReset": false}});
        assert!(history_changed(&mut last, &new_sample, "7d", true), "새 기록");
        assert!(!history_changed(&mut last, &new_sample, "7d", true));

        let current = SharedString::from("M 0 0");
        assert_eq!(changed_path(&current, "M 0 0".into()), None, "같은 선은 다시 넣지 않음");
        assert_eq!(changed_path(&current, "M 1 0".into()), Some(SharedString::from("M 1 0")));
    }

    #[test]
    fn storage_preview_reads_with_safe_defaults() {
        let s = history_storage(&json!({"sizeText": "1.72 MB", "points": 5120, "events": 42, "afterSizeText": "0.41 MB", "savedText": "1.31 MB 줄어듦", "removed": 3900, "canCompact": true}));
        assert_eq!(s, HistoryStorage { size: "1.72 MB".into(), points: 5120, events: 42, after: "0.41 MB".into(), saved: "1.31 MB 줄어듦".into(), removed: 3900, can_compact: true });
        assert_eq!(history_storage(&Value::Null), HistoryStorage::default(), "예전 본체: 빈 값");
        assert_eq!(history_storage(&json!({"points": -5, "removed": 1e12, "canCompact": "yes"})), HistoryStorage { points: 0, removed: i32::MAX, ..HistoryStorage::default() });
    }

    #[test]
    fn resets_draw_a_sawtooth_and_bridges_stay_inside_a_cycle() {
        // 10 → 50 → 90%, 리셋(3/8 위치, 새 주기 첫 점 3), 0 → 20%, 빈칸 둘, 40%
        let cells = [
            cell(10.0, true, false), cell(50.0, true, false), cell(90.0, true, false), cell(0.0, true, false), cell(20.0, true, false),
            cell(0.0, false, false), cell(0.0, false, false), cell(40.0, true, false),
        ];
        let paths = line_paths(&cells, &[(0.375, 3)], false);
        assert_eq!(paths.line, "M 0.50 90.00 L 1.50 50.00 L 2.50 10.00 L 3.00 10.00 M 3.00 100.00 L 3.50 100.00 L 4.50 80.00 M 7.15 60.00 L 7.85 60.00",
            "끝난 주기는 경계까지 마지막 값, 새 주기는 경계의 0%에서");
        assert_eq!(paths.drops, "M 3.00 10.00 L 3.00 100.00", "경계에서 기준선까지 점선");
        assert_eq!(paths.dots, [HistoryDot { x: 0.375, value: 90.0, filled: false }, HistoryDot { x: 0.375, value: 0.0, filled: true }]);
        assert_eq!(paths.bridge, "M 4.50 80.00 L 7.50 60.00", "같은 주기 안의 빈칸만 이음");
        // 남은 양: 기준선은 100%
        let left = [cell(90.0, true, false), cell(10.0, true, false), cell(100.0, true, false), cell(80.0, true, false)];
        let paths = line_paths(&left, &[(0.5, 2)], true);
        assert_eq!(paths.line, "M 0.50 10.00 L 1.50 90.00 L 2.00 90.00 M 2.00 0.00 L 2.50 0.00 L 3.50 20.00");
        assert_eq!(paths.drops, "M 2.00 90.00 L 2.00 0.00");
        assert_eq!(paths.dots[1], HistoryDot { x: 0.5, value: 100.0, filled: true });
    }

    #[test]
    fn no_bridge_across_a_reset_hidden_in_a_gap() {
        // 값 → 빈칸 → (리셋) → 새 주기: 앞 주기와 잇지 않고 새 주기는 경계의 0%에서
        let cells = [cell(10.0, true, false), cell(50.0, true, false), cell(0.0, false, false), cell(0.0, false, false), cell(30.0, true, false), cell(40.0, true, false)];
        let paths = line_paths(&cells, &[(4.0 / 6.0, 4)], false);
        assert_eq!(paths.bridge, "");
        assert_eq!(paths.drops, "", "끝난 주기의 마지막 값을 모르면 낙차 없음");
        assert!(paths.line.ends_with("M 4.00 100.00 L 4.50 70.00 L 5.50 60.00"), "{}", paths.line);
        // 리셋 바로 뒤가 빈칸: 낙차를 그리고, 새 주기는 기준선에서 다음 값까지 이음 (같은 주기)
        let cells = [cell(10.0, true, false), cell(50.0, true, false), cell(0.0, false, false), cell(30.0, true, false)];
        let paths = line_paths(&cells, &[(0.5, 2)], false);
        assert_eq!(paths.drops, "M 2.00 50.00 L 2.00 100.00");
        assert_eq!(paths.bridge, "M 2.00 100.00 L 3.50 70.00");
        // 마지막 점 뒤의 경계: 끝난 주기만 경계까지
        let paths = line_paths(&[cell(10.0, true, false), cell(60.0, true, false)], &[(1.0, 2)], false);
        assert_eq!(paths.line, "M 0.50 90.00 L 1.50 40.00 L 2.00 40.00");
        assert_eq!(paths.drops, "M 2.00 40.00 L 2.00 100.00");
    }

    #[test]
    fn a_gap_straddling_a_reset_is_bridged_only_in_trend_mode() {
        // 50% → 빈칸 셋 (그 가운데 3.3에서 리셋, 새 주기 첫 점 3) → 30% → 빈칸 → 40%
        let cells = [
            cell(10.0, true, false), cell(50.0, true, false), cell(0.0, false, false), cell(0.0, false, false), cell(0.0, false, false),
            cell(30.0, true, false), cell(0.0, false, false), cell(40.0, true, false),
        ];
        let n = cells.len() as f32;
        // 주기마다 끊어 그림: 리셋에 걸친 빈칸은 잇지 않고, 새 주기 안의 빈칸만 이음. 끝난 주기의 끝을 모르니 낙차도 없음
        let split = line_paths(&cells, &[(3.3 / n, 3)], false);
        assert_eq!(split.bridge, "M 5.50 70.00 L 7.50 60.00", "다른 주기의 값을 잇지 않음");
        assert!(!split.bridge.contains("1.50 50.00"), "앞 주기의 마지막 값에서 나가는 점선 없음");
        assert_eq!((split.drops.as_str(), split.dots.len()), ("", 0));
        assert_eq!(split.line, "M 0.50 90.00 L 1.50 50.00 M 5.15 70.00 L 5.85 70.00 M 7.15 60.00 L 7.85 60.00");
        // 추이만: 같은 빈칸이라도 이음 (일부러)
        let trend = line_paths(&cells, &[], false);
        assert_eq!(trend.bridge, "M 1.50 50.00 L 5.50 70.00 M 5.50 70.00 L 7.50 60.00");
        // 리셋이 빈칸 끝 칸에 있어도 (새 주기 첫 점이 빈칸) 앞 주기와 잇지 않음
        let late = line_paths(&cells, &[(4.6 / n, 5)], false);
        assert!(!late.bridge.contains("1.50 50.00"), "{}", late.bridge);
    }

    #[test]
    fn pill_width_slots_follow_the_number_of_pills() {
        // 처음: 0으로 채운 새 칸 (16개 넘어도)
        let widths = sized(ModelRc::default(), 20);
        assert_eq!(widths.row_count(), 20);
        widths.set_row_data(19, 80.0);
        widths.set_row_data(3, 40.0);
        // 늘면 잰 폭은 그대로 두고 뒤에 0, 줄면 뒤에서 버림 (같은 모델)
        let grown = sized(widths.clone(), 25);
        assert_eq!((grown.row_count(), grown.row_data(19), grown.row_data(24)), (25, Some(80.0), Some(0.0)));
        let shrunk = sized(grown, 4);
        assert_eq!(shrunk.iter().collect::<Vec<_>>(), [0.0, 0.0, 0.0, 40.0]);
        assert_eq!(widths.row_count(), 4, "같은 모델을 고침 (화면이 쓴 폭이 이어짐)");
        // 20개도 줄마다 들어가는 만큼 (60 + 6 + 60 + 6 + 60 = 192 ≤ 200: 세 개씩)
        assert_eq!(crate::chip_rows(&[60.0; 20], 200.0, 200.0, 6.0), [0, 3, 6, 9, 12, 15, 18, 20]);
    }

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
        let all = ["claude", "codex", "antigravity", "copilot", "cursor", "grok", "gemini", "windsurf", "jetbrains", "kiro"].map(|p| a(p, ""));
        assert_eq!(tab_names(&all), ["Claude", "Codex", "Antigravity", "Copilot", "Cursor", "Grok", "Gemini", "Windsurf", "JetBrains AI", "Kiro"]);
        let api_keys = ["openrouter", "deepseek", "kimi", "zai"].map(|p| a(p, ""));
        assert_eq!(tab_names(&api_keys), ["OpenRouter", "DeepSeek", "Kimi", "Z.ai"]);
        assert_eq!(tab_names(&[a("gemini", ""), a("gemini", ""), a("grok", "")]), ["Gemini 1", "Gemini 2", "Grok"]);
    }

    #[test]
    fn login_panel_names_the_provider_from_the_account_id() {
        assert_eq!(login_provider("antigravity"), "antigravity");
        assert_eq!(login_provider("antigravity-2"), "antigravity");
        assert_eq!(login_provider("codex"), "codex");
        assert_eq!(login_provider("claude-1"), "claude");
        for p in ["copilot", "cursor", "grok", "gemini", "windsurf", "jetbrains", "kiro", "openrouter", "deepseek", "kimi", "zai"] {
            assert_eq!(login_provider(p), p);
            assert_eq!(login_provider(&format!("{p}-3")), p);
        }
        for p in ["windsurf", "jetbrains", "kiro"] {
            assert_eq!(login_provider(&format!("{p}-1")), p);
        }
        assert_eq!(login_provider("claude"), "claude");
        assert_eq!(login_provider(""), "claude", "모르는 id는 Claude");
    }

    #[test]
    fn api_key_login_fields_follow_the_ipc_contract() {
        for provider in ["openrouter", "deepseek", "kimi", "zai"] {
            let id = format!("{provider}-2");
            let session = json!({
                "id": id, "message": "API key ready", "acceptsKey": true,
                "keyBusy": true, "envVar": "TEST_API_KEY", "envDetected": true,
                "keyStorageNote": "OS encrypted storage"
            });
            let info = login_info(&session);
            assert_eq!(info.id, id);
            assert_eq!(info.provider, provider);
            assert_eq!(info.message, "API key ready");
            assert!(info.accepts_key);
            assert!(info.key_busy);
            assert_eq!(info.env_var, "TEST_API_KEY");
            assert!(info.env_detected);
            assert_eq!(info.key_storage_note, "OS encrypted storage");
        }
    }

    #[test]
    fn pending_api_key_login_uses_explicit_provider() {
        let state = json!({"loginSession": {
            "id": "pending-openrouter", "provider": "openrouter",
            "done": null, "failed": false, "acceptsKey": true,
            "keyBusy": false, "envVar": "OPENROUTER_API_KEY",
            "envDetected": false, "keyStorageNote": "OS encrypted storage"
        }});
        let login = login_info(&state["loginSession"]);
        assert_eq!(login.id, "pending-openrouter");
        assert_eq!(login.provider, "openrouter");
        assert!(login.accepts_key);
        assert!(!login.done);
        assert!(!login.failed);

        let mut state = state;
        state["loginSession"]["failed"] = Value::Bool(true);
        let login = login_info(&state["loginSession"]);
        assert!(login.accepts_key);
        assert!(!login.done);
        assert!(login.failed);
    }

    #[test]
    fn api_key_accounts_show_source_without_secret() {
        for provider in ["openrouter", "deepseek", "kimi", "zai"] {
            let row = json!({
                "id": provider, "provider": provider, "name": provider,
                "authKind": "apiKey", "keySource": "Environment variable TEST_API_KEY",
                "secretKey": "sk-secret", "login": {"state": "in"}
            });
            let card = account(&row, provider.to_string(), None, 120);
            assert_eq!(card.auth_kind, "apiKey");
            assert_eq!(card.key_source, "Environment variable TEST_API_KEY");
            assert!(card.details.contains("Environment variable TEST_API_KEY"));
            assert!(!card.details.contains("sk-secret"));
        }
    }

    #[test]
    fn hit_tips_land_in_the_cell_that_holds_the_dot() {
        let hit = |at: f32, tip: &str| HistoryHit { at, tip: tip.into() };
        let mut cells = vec![cell(0.0, true, false); 4];
        attach_hit_tips(&mut cells, &[hit(0.3, "A"), hit(1.0, "C"), hit(0.8, "")]);
        let tips: Vec<String> = cells.iter().map(|c| c.hit_tip.to_string()).collect();
        assert_eq!(tips, ["", "A", "", "C"], "1.0은 마지막 칸, 빈 말풍선은 무시");
        // 넓은 칸 하나에 두 주기의 한도 도달: 둘 다 줄을 나눠 표시, 같은 글자는 한 번
        attach_hit_tips(&mut cells, &[hit(0.3, "A"), hit(0.45, "B"), hit(0.4, "A")]);
        assert_eq!(cells[1].hit_tip, "A\nB");
        assert!(cells[0].hit_tip.is_empty() && cells[3].hit_tip.is_empty(), "다시 붙이면 예전 말풍선은 지움");
        attach_hit_tips(&mut cells, &[]);
        assert!(cells.iter().all(|c| c.hit_tip.is_empty()), "점이 없어지면 말풍선도 지움");
        attach_hit_tips(&mut [], &[hit(0.5, "A")]);
    }

    #[test]
    fn history_hits_peak_and_cycle_spans_read_with_safe_defaults() {
        let h = json!({
            "hits": [{"at": 0.25, "tip": "12월 9일 오후 3시 한도 도달"}, {"at": 1.4, "tip": ""}, {"at": -0.2}],
            "peakAt": 0.6, "peakVal": 97.5,
        });
        let hits = history_hits(&h);
        assert_eq!(hits.iter().map(|x| x.at).collect::<Vec<_>>(), [0.25, 1.0, 0.0], "위치는 0~1로");
        assert_eq!(hits[0].tip, "12월 9일 오후 3시 한도 도달");
        assert_eq!(hits[2].tip, "", "말풍선이 없으면 빈 글자");
        assert_eq!(history_peak(&h), (0.6, 97.5));
        assert_eq!(history_peak(&json!({"peakAt": 2.0, "peakVal": 140.0})), (1.0, 100.0), "범위 밖은 안으로");
        // 예전 본체 (새 값이 없음): 빈 목록과 -1
        let old = json!({"cycles": [{"period": "12월 1일 ~ 12월 8일", "peak": 80.0, "hit": true}]});
        assert!(history_hits(&old).is_empty());
        assert_eq!(history_peak(&old), (-1.0, -1.0));
        assert_eq!(history_peak(&json!({"peakAt": 0.5})), (-1.0, -1.0), "값 하나만 있으면 표시 안 함");
        assert_eq!(history_peak(&json!({"peakAt": null, "peakVal": "x"})), (-1.0, -1.0));
        let cycle = history_cycle(&old["cycles"][0]);
        assert_eq!((cycle.start_at, cycle.end_at, cycle.peak, cycle.hit), (-1.0, -1.0, 80.0, true));
        let cycle = history_cycle(&json!({"period": "이번 주기", "ongoing": true, "startAt": 0.4, "endAt": 1.2}));
        assert_eq!((cycle.start_at, cycle.end_at, cycle.ongoing), (0.4, 1.0, true));
        // 본체는 보는 기간 밖의 주기에 -1을 보냄
        let outside = history_cycle(&json!({"startAt": -1.0, "endAt": -1.0}));
        assert_eq!((outside.start_at, outside.end_at), (-1.0, -1.0));
        assert_eq!(history_peak(&json!({"peakAt": -1.0, "peakVal": -1.0})), (-1.0, -1.0), "-1은 0으로 바꾸지 않음");
        assert_eq!(history_cycle(&json!({"startAt": 0.0, "endAt": 0.5})).start_at, 0.0, "왼쪽 끝에서 시작하는 주기");
    }

    #[test]
    fn history_series_reads_every_selected_meter_on_one_grid() {
        let series = |key: &str, color: i64, peak: f64| json!({
            "key": key, "label": format!("{key} 이름"), "colorIndex": color,
            "samples": [{"has": true, "peak": peak}, {"has": false}, {"has": true, "peak": peak, "hit": true}],
            "drops": [], "hits": [{"at": 0.9, "tip": "한도 도달 14:00"}], "peakAt": 0.5, "peakVal": peak,
        });
        let h = json!({
            "meter": "5h", "selectedMeters": ["5h", "7d"],
            "series": [series("5h", 0, 40.0), series("7d", 1, 70.0)],
            "kpis": [{"label": "최고", "colorIndex": 1}, {"label": "평균"}],
            "alertLines": [{"at": 80, "meter": "7d", "colorIndex": 1}, {"at": 50, "colorIndex": -1}],
            "cycles": [{"period": "이번 주기", "meter": "7d 이름", "colorIndex": 1}],
        });
        assert_eq!(history_selected(&h), ["5h", "7d"]);
        let out = history_series(&h, false);
        assert_eq!(out.len(), 2);
        assert_eq!((out[0].key.as_str(), out[0].label.as_str(), out[0].color_index), ("5h", "5h 이름", 0));
        assert_eq!((out[1].key.as_str(), out[1].color_index, out[1].peak), ("7d", 1, (0.5, 70.0)));
        assert!(out.iter().all(|s| s.cells.len() == 3), "모두 같은 칸 격자");
        assert!(out.iter().all(|s| !s.paths.line.is_empty() && s.paths.area.is_empty()), "둘 이상이면 선만, 아래 영역 없음");
        assert_eq!(out[1].cells[2].hit_tip, "한도 도달 14:00", "계열마다 한도 도달 말풍선");
        assert_eq!(out[1].paths.line, line_paths(&out[1].cells, &[], false).line);
        assert_eq!(history_kpi(&h["kpis"][0]).color_index, 1);
        assert_eq!(history_kpi(&h["kpis"][1]).color_index, -1, "없으면 그래프 하나 보기");
        let line = history_alert_line(&h["alertLines"][0]);
        assert_eq!((line.at, line.color_index), (80.0, 1));
        assert_eq!(history_alert_line(&h["alertLines"][1]).color_index, -1);
        let cycle = history_cycle(&h["cycles"][0]);
        assert_eq!((cycle.meter.as_str(), cycle.color_index), ("7d 이름", 1));
        assert_eq!(history_cycle(&json!({"period": "x"})).color_index, -1);
        assert_eq!(history_cycle(&json!({"colorIndex": "1"})).color_index, -1, "글자는 무시");
        // 색 번호가 없으면 순서대로
        let unnumbered = json!({"series": [{"key": "a", "samples": [{"has": true, "peak": 1}]}, {"key": "b", "samples": [{"has": true, "peak": 2}]}]});
        assert_eq!(history_series(&unnumbered, false).iter().map(|s| s.color_index).collect::<Vec<_>>(), [0, 1]);
        // 하나만 고르면 아래 영역도 그림
        let one = json!({"selectedMeters": ["5h"], "series": [series("5h", 0, 40.0)]});
        assert!(!history_series(&one, false)[0].paths.area.is_empty());
    }

    #[test]
    fn history_cycle_basis_points_at_the_cycle_meter_series() {
        let series = |key: &str, color: i64| json!({"key": key, "colorIndex": color, "samples": [{"has": true, "peak": 10}]});
        let both = json!({"series": [series("5시간", 0), series("주간", 1)], "cycleMeter": "주간", "cycleLabel": "주간 주기"});
        assert_eq!(history_cycle_basis(&both, &history_series(&both, false)), ("주간 주기".to_owned(), 1));
        let en = json!({"series": [series("5시간", 0), series("주간", 1)], "cycleMeter": "5시간", "cycleLabel": "5-hour cycle"});
        assert_eq!(history_cycle_basis(&en, &history_series(&en, false)), ("5-hour cycle".to_owned(), 0));
        // 하나만 보거나, 기준이 계열에 없거나, 예전 본체라 값이 없으면 이번 주기 그대로
        let one = json!({"series": [series("5시간", 0)], "cycleMeter": "5시간", "cycleLabel": "5시간 주기"});
        assert_eq!(history_cycle_basis(&one, &history_series(&one, false)), (String::new(), -1));
        let stale = json!({"series": [series("5시간", 0), series("주간", 1)], "cycleMeter": "Fable 주간", "cycleLabel": "Fable 주간 주기"});
        assert_eq!(history_cycle_basis(&stale, &history_series(&stale, false)), (String::new(), -1));
        let old = json!({"series": [series("5시간", 0), series("주간", 1)]});
        assert_eq!(history_cycle_basis(&old, &history_series(&old, false)), (String::new(), -1));
    }

    #[test]
    fn history_series_keep_the_first_series_slot_count() {
        let h = json!({"series": [
            {"key": "a", "samples": [{"has": true, "peak": 10}, {"has": true, "peak": 20}, {"has": true, "peak": 30}]},
            {"key": "b", "samples": [{"has": true, "peak": 50}]},
            {"key": "c", "samples": [{"has": true, "peak": 1}, {"has": true, "peak": 2}, {"has": true, "peak": 3}, {"has": true, "peak": 4}]},
        ]});
        let out = history_series(&h, false);
        assert!(out.iter().all(|s| s.cells.len() == 3), "모든 계열이 첫 계열 칸 수");
        assert!(out[1].cells[0].has && !out[1].cells[1].has && !out[1].cells[2].has, "모자란 칸은 값 없음");
        assert_eq!(out[2].cells[2].peak, 3.0, "넘치는 칸은 버림");
        assert_eq!(out[1].paths.line, line_paths(&out[1].cells, &[], false).line);
    }

    #[test]
    fn history_series_falls_back_to_the_single_meter_fields() {
        let h = json!({
            "meter": "5h", "meters": [{"key": "5h", "label": "5시간"}, {"key": "7d", "label": "주간"}],
            "samples": [{"has": true, "peak": 30}, {"has": true, "peak": 60}],
            "drops": [{"at": 0.5, "cut": 1}], "hits": [{"at": 0.75, "tip": "도달"}], "peakAt": 0.75, "peakVal": 60,
        });
        assert_eq!(history_selected(&h), ["5h"], "selectedMeters가 없으면 meter 하나");
        assert!(history_selected(&json!({})).is_empty());
        let out = history_series(&h, false);
        assert_eq!(out.len(), 1);
        let s = &out[0];
        assert_eq!((s.key.as_str(), s.label.as_str(), s.color_index, s.peak), ("5h", "5시간", 0, (0.75, 60.0)));
        let cells: Vec<HistoryCell> = list(&h["samples"]).iter().map(history_cell).collect();
        let expected = line_paths(&cells, &[(0.5, 1)], false);
        assert_eq!(s.paths, expected, "예전 본체 값으로 같은 그림 (아래 영역 포함)");
        assert!(!s.paths.area.is_empty() && !s.paths.drops.is_empty());
        assert_eq!(s.cells[1].hit_tip, "도달");
        assert_eq!(history_series(&json!({"meter": "5h", "series": []}), false).len(), 1, "빈 series도 대체");
    }

    #[test]
    fn history_redraws_when_selected_meters_or_series_change() {
        let base = json!({"history": {"meter": "5h", "selectedMeters": ["5h"], "series": [{"key": "5h", "samples": [{"peak": 5}]}]}, "prefs": {}});
        let mut last = None;
        assert!(history_changed(&mut last, &base, "", false));
        assert!(!history_changed(&mut last, &base, "", false));
        let two = json!({"history": {"meter": "5h", "selectedMeters": ["5h", "7d"], "series": [{"key": "5h", "samples": [{"peak": 5}]}]}, "prefs": {}});
        assert!(history_changed(&mut last, &two, "", false), "고른 그래프");
        let more = json!({"history": {"meter": "5h", "selectedMeters": ["5h", "7d"], "series": [{"key": "5h", "samples": [{"peak": 5}]}, {"key": "7d", "samples": [{"peak": 9}]}]}, "prefs": {}});
        assert!(history_changed(&mut last, &more, "", false), "계열");
        assert!(!history_changed(&mut last, &more, "", false));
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
