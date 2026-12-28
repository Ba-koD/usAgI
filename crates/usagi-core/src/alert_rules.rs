//! Graph rules with explicit comparisons. Legacy threshold lists share only the graph's on/off switch.
use crate::{config::State, engine::{Meter, reset_lead_max}, texts, tr};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Metric { Time, Left, Used }

impl Metric {
    pub fn label(self) -> &'static str {
        match self {
            Self::Time => tr!("리셋까지 남은 시간", "Time until reset"),
            Self::Left => tr!("남은 사용량", "Remaining usage"),
            Self::Used => tr!("사용량", "Usage"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Comparison { Lt, Le, Eq, Gt, Ge }

impl Comparison {
    pub fn symbol(self) -> &'static str {
        match self { Self::Lt => "<", Self::Le => "≤", Self::Eq => "=", Self::Gt => ">", Self::Ge => "≥" }
    }

    fn matches(self, actual: u32, target: u32) -> bool {
        match self { Self::Lt => actual < target, Self::Le => actual <= target, Self::Eq => actual == target,
            Self::Gt => actual > target, Self::Ge => actual >= target }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Logic { And, Or }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Condition {
    pub metric: Metric,
    pub op: Comparison,
    pub value: u32,
}

impl Condition {
    pub fn amount(self) -> String {
        if self.metric == Metric::Time { texts::fmt_lead(f64::from(self.value)) }
        else { format!("{}%", self.value) }
    }

    pub fn description(self) -> String {
        let amount = self.amount();
        let operator = match self.op {
            Comparison::Lt => tr!("미만", "less than"),
            Comparison::Le => tr!("이하", "at most"),
            Comparison::Eq => tr!("같음", "equal to"),
            Comparison::Gt => tr!("초과", "greater than"),
            Comparison::Ge => tr!("이상", "at least"),
        };
        tr!(format!("{amount} {operator}"), format!("{operator} {amount}"))
    }

    fn matches(self, meter: &Meter, now: f64) -> bool {
        if self.metric == Metric::Time {
            let Some(seconds) = meter.resets_at.map(|reset| reset - now).filter(|&left| left.is_finite() && left > 0.0) else { return false };
            let limit = f64::from(self.value) * 60.0;
            return match self.op {
                Comparison::Lt => seconds < limit,
                Comparison::Le => seconds <= limit,
                // Equality covers the displayed minute without firing after a reset.
                Comparison::Eq if self.value == 0 => seconds < 60.0,
                Comparison::Eq => seconds <= limit && seconds > limit - 60.0,
                Comparison::Gt => seconds > limit,
                Comparison::Ge => seconds >= limit,
            };
        }
        let used = (meter.ratio.clamp(0.0, 1.0) * 100.0).round() as u32;
        meter.ratio.is_finite() && self.op.matches(if self.metric == Metric::Used { used } else { 100 - used }, self.value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: u32,
    pub logic: Logic,
    pub conditions: Vec<Condition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_reset: Option<i64>,
    /// `last_reset`이 아직 시작하지 않은 창의 것인지 (0%, 확인할 때마다 리셋 시각이 밀림: [`crate::history::unstarted`])
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    idle: bool,
}

impl Rule {
    fn valid(&self, key: &str) -> bool {
        (1..=i32::MAX as u32).contains(&self.id) && !self.conditions.is_empty() && self.conditions.iter().all(|c| c.value <=
            if c.metric == Metric::Time { reset_lead_max(key) } else { 100 })
    }

    fn matches(&self, meter: &Meter, now: f64) -> bool {
        let mut conditions = self.conditions.iter().map(|c| c.matches(meter, now));
        match self.logic { Logic::And => conditions.all(|m| m), Logic::Or => conditions.any(|m| m) }
    }
}

pub fn rules(state: &State, key: &str) -> Vec<Rule> {
    state.0.get("alerts").and_then(|v| v.get(key)).and_then(|v| v["rules"].as_array())
        .into_iter().flatten()
        .filter_map(|value| Rule::deserialize(value).ok())
        .filter(|rule| rule.valid(key)).collect()
}

pub(crate) fn apply(state: &mut State, key: &str, msg: &Value) {
    let mut items = rules(state, key);
    let id = msg["id"].as_u64().and_then(|n| u32::try_from(n).ok());
    let new = msg["op"] == "add";
    if msg["op"] == "delete" {
        let Some(index) = items.iter().position(|rule| Some(rule.id) == id) else { return };
        items.remove(index);
    } else {
        let Some((id, last_reset, idle)) = (if new {
            items.iter().map(|r| r.id).max().unwrap_or(0).checked_add(1).map(|id| (id, None, false))
        } else if msg["op"] == "edit" {
            items.iter().find(|r| Some(r.id) == id).map(|r| (r.id, r.last_reset, r.idle))
        } else { None }) else { return };
        let Ok(logic) = Logic::deserialize(&msg["logic"]) else { return };
        let Ok(conditions) = Vec::<Condition>::deserialize(&msg["conditions"]) else { return };
        let rule = Rule { id, logic, conditions, last_reset, idle };
        if !rule.valid(key) { return; }
        if new { items.push(rule); }
        else if let Some(old) = items.iter_mut().find(|r| r.id == id) { *old = rule; }
    }
    let alerts = state.0.entry("alerts").or_insert_with(|| json!({}));
    if !alerts.is_object() { *alerts = json!({}); }
    let value = alerts.as_object_mut().unwrap().entry(key).or_insert_with(|| json!({}));
    if !value.is_object() { *value = json!({}); }
    if items.is_empty() { value.as_object_mut().unwrap().remove("rules"); }
    else { value["rules"] = json!(items); }
}

/// 지금 울릴 규칙과 저장할 것이 있는지. `at`: 이 값을 받은 시각 (시작 전 창인지 그 시각 기준으로 봄)
pub(crate) fn due(state: &mut State, key: &str, meter: &Meter, at: f64, now: f64) -> (Vec<Rule>, bool) {
    let none = (Vec::new(), false);
    if !meter.exact || meter.resets_at.is_some_and(|reset| reset <= now) { return none; }
    let Some(graph) = state.0.get_mut("alerts").and_then(|v| v.get_mut(key)) else { return none };
    if graph.get("on").and_then(Value::as_bool) == Some(false) { return none; }
    // Mutable indexing panics when the stored entry is not an object.
    let Some(items) = graph.get_mut("rules").and_then(Value::as_array_mut) else { return none };
    // Use the provider's reset time when available, otherwise keep the legacy daily window.
    let stamp = stamp(meter, now);
    let idle = meter.resets_at.is_some_and(|reset| crate::history::unstarted(&meter.label, at, meter.ratio, reset));
    let mut triggered = Vec::new();
    let mut changed = false;
    for item in items {
        // serde는 배열도 구조체로 읽으므로 객체만 (배열에 아래 키를 쓰면 앱이 종료됨)
        if !item.is_object() { continue; }
        let Ok(rule) = Rule::deserialize(&*item) else { continue };
        // 시작 전 창에서 울렸으면 밀린 리셋 시각도, 그 창이 시작된 뒤도 같은 창 (확인할 때마다 다시 울리지 않게)
        let same = seen(&rule, stamp) || (rule.idle && meter.resets_at.zip(rule.last_reset)
            .is_some_and(|(reset, last)| crate::history::follows_unstarted(&meter.label, last as f64, at, reset)));
        let fire = !same && rule.valid(key) && rule.matches(meter, now);
        if fire || (same && (rule.idle || idle)) {
            changed |= fire || rule.idle != idle;
            item["last_reset"] = json!(stamp);
            if idle { item["idle"] = json!(true); } else if let Some(item) = item.as_object_mut() { item.remove("idle"); }
        }
        if fire { triggered.push(rule); }
    }
    (triggered, changed)
}

fn stamp(meter: &Meter, now: f64) -> i64 {
    meter.resets_at.map_or_else(|| -((now / 86400.0).floor() as i64) - 1, |t| t.round() as i64)
}

fn seen(rule: &Rule, stamp: i64) -> bool {
    rule.last_reset.is_some_and(|last| last == stamp || (last > 0 && stamp > 0 && last.abs_diff(stamp) <= 10))
}

/// Time comparisons can become true without a new usage reading.
pub(crate) fn next_check(state: &State, snapshot: &crate::engine::Snapshot, now: f64) -> Option<f64> {
    let alerts = state.0.get("alerts")?;
    let mut earliest = None;
    for provider in &snapshot.providers {
        for meter in provider.meters.iter().filter(|m| m.exact) {
            let Some(reset) = meter.resets_at.filter(|&reset| reset.is_finite() && reset > now) else { continue };
            let key = crate::engine::alert_key(&provider.account_id, &meter.label);
            if alerts[&key]["on"].as_bool() == Some(false) { continue; }
            for rule in rules(state, &key).iter().filter(|r| !seen(r, stamp(meter, now))) {
                for condition in rule.conditions.iter().filter(|c| c.metric == Metric::Time) {
                    let minutes = f64::from(condition.value);
                    let at = match condition.op {
                        Comparison::Le => reset - minutes * 60.0,
                        Comparison::Lt => reset - minutes * 60.0 + 0.02,
                        Comparison::Eq if condition.value == 0 => reset - 60.0 + 0.02,
                        Comparison::Eq => reset - minutes * 60.0,
                        _ => continue,
                    };
                    if at > now && at < reset {
                        earliest = Some(earliest.map_or(at, |previous: f64| previous.min(at)));
                    }
                }
            }
        }
    }
    earliest
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEY: &str = "claude-1:5시간";

    fn state() -> State {
        let mut state = State::default();
        state.0.insert("alerts".into(), json!({KEY: {"on":true, "at":80, "at_off":[85], "before":[20], "before_off":[30]}}));
        state
    }

    fn update(state: &mut State, op: &str, id: u32, logic: &str, limit: u32) {
        apply(state, KEY, &json!({"op":op,"id":id,"logic":logic,"conditions":[
            {"metric":"time","op":"le","value":80}, {"metric":"left","op":"le","value":limit}
        ]}));
    }

    #[test]
    fn edits_and_deletes_only_the_selected_compound_rule() {
        let mut state = state();
        let legacy = state.0["alerts"][KEY].clone();
        update(&mut state, "add", 0, "and", 20);
        update(&mut state, "add", 0, "or", 30);
        update(&mut state, "edit", 1, "or", 50);
        update(&mut state, "edit", 1, "and", 101);
        assert_eq!(rules(&state, KEY)[0].conditions[1].value, 50);
        assert_eq!(rules(&state, KEY)[0].logic, Logic::Or);
        update(&mut state, "delete", 1, "", 0);
        assert_eq!(rules(&state, KEY)[0].id, 2);
        update(&mut state, "delete", 2, "", 0);
        assert_eq!(state.0["alerts"][KEY], legacy);
    }

    #[test]
    fn compound_conditions_fire_once_per_reset_and_respect_disabled_graphs() {
        let mut state = state();
        update(&mut state, "add", 0, "and", 20);
        update(&mut state, "add", 0, "or", 20);
        let mut meter = Meter { label: "5시간".into(), ratio: 0.82, resets_at: Some(50_000.0), exact: true, missing: false };
        let before = 50_000.0 - 80.0 * 60.0 - 0.1;
        assert_eq!(due(&mut state, KEY, &meter, before, before).0[0].id, 2);
        let at = 50_000.0 - 80.0 * 60.0;
        assert_eq!(due(&mut state, KEY, &meter, at, at).0[0].id, 1);
        update(&mut state, "edit", 1, "or", 25);
        assert!(due(&mut state, KEY, &meter, at + 20.0, at + 20.0).0.is_empty());
        meter.resets_at = Some(70_000.0);
        state.0.get_mut("alerts").unwrap()[KEY]["on"] = json!(false);
        assert!(due(&mut state, KEY, &meter, 68_000.0, 68_000.0).0.is_empty());
        state.0.get_mut("alerts").unwrap()[KEY]["on"] = json!(true);
        assert_eq!(due(&mut state, KEY, &meter, 68_000.0, 68_000.0).0.len(), 2);
    }

    /// 쓰지 않는 한도는 공급자가 확인할 때마다 리셋 시각을 밀어서 줌: 한 번만 울리고, 창이 시작돼도 같은 창, 새 창이면 다시
    #[test]
    fn a_rule_met_by_an_unused_window_fires_once_until_the_next_window() {
        for (label, len) in [("5시간", 5.0 * 3600.0), ("주간", 7.0 * 86_400.0)] {
            let key = format!("antigravity-1:{label}");
            let mut state = State::default();
            state.0.insert("alerts".into(), json!({}));
            apply(&mut state, &key, &json!({"op": "add", "id": 0, "logic": "and", "conditions": [{"metric": "left", "op": "ge", "value": 90}]}));
            let meter = |ratio: f64, reset: f64| Meter { label: label.into(), ratio, resets_at: Some(reset), exact: true, missing: false };
            let mut check = |ratio: f64, reset: f64, at: f64, now: f64| due(&mut state, &key, &meter(ratio, reset), at, now);
            let t0 = 1_000_000.0;
            let fired = |found: (Vec<Rule>, bool)| (found.0.len(), found.1);
            assert_eq!(fired(check(0.0, t0 + len + 5.0, t0, t0)), (1, true), "{label}: 처음 한 번");
            for i in 1..200 {
                let at = t0 + f64::from(i) * 130.0;
                // 값을 받은 뒤 다음 값이 오기 전에 다시 확인해도 (now가 at보다 뒤) 같은 창
                assert_eq!(fired(check(0.0, at + len + 5.0, at, at)), (0, false), "{label} {i}: 밀린 리셋 시각");
                assert_eq!(fired(check(0.0, at + len + 5.0, at, at + 125.0)), (0, false), "{label} {i}: 같은 값");
            }
            // 사용이 시작돼도 같은 창 (저장할 것만 있음), 그 뒤로도 울리지 않음
            let start = t0 + 200.0 * 130.0;
            assert_eq!(fired(check(0.02, start + len, start + 60.0, start + 60.0)), (0, true), "{label}: 창이 시작됨");
            assert_eq!(fired(check(0.05, start + len + 1.0, start + 900.0, start + 900.0)), (0, false), "{label}");
            // 원래보다 일찍 리셋된 새 창(리필권)과 제때 리셋된 새 창은 다시 한 번씩
            let early = start + 3600.0;
            assert_eq!(fired(check(0.0, early + len, early, early)), (1, true), "{label}: 일찍 리셋");
            assert_eq!(fired(check(0.01, early + 300.0 + len, early + 400.0, early + 400.0)), (0, true), "{label}");
            let natural = early + 300.0 + len + 60.0;
            assert_eq!(fired(check(0.0, natural + len, natural, natural)), (1, true), "{label}: 제때 리셋");
        }
    }

    #[test]
    fn a_rule_stored_as_an_array_is_skipped_without_a_crash() {
        let mut state = state();
        update(&mut state, "add", 0, "or", 20);
        let rule = state.0["alerts"][KEY]["rules"][0].clone();
        let positional = json!([rule["id"], rule["logic"], rule["conditions"]]);
        assert!(Rule::deserialize(&positional).is_ok(), "serde가 배열도 규칙으로 읽음");
        state.0.get_mut("alerts").unwrap()[KEY]["rules"] = json!([positional]);
        let meter = Meter { label: "5시간".into(), ratio: 0.82, resets_at: Some(50_000.0), exact: true, missing: false };
        assert!(due(&mut state, KEY, &meter, 50_000.0 - 80.0 * 60.0, 50_000.0 - 80.0 * 60.0).0.is_empty());
    }

    #[test]
    fn a_graph_entry_that_is_not_an_object_has_no_due_rules() {
        let meter = Meter { label: "5시간".into(), ratio: 0.82, resets_at: Some(50_000.0), exact: true, missing: false };
        for entry in [json!(5), json!("on"), json!([1]), json!(null), json!({"rules": 7})] {
            let mut state = State::default();
            state.0.insert("alerts".into(), json!({KEY: entry}));
            assert!(due(&mut state, KEY, &meter, 40_000.0, 40_000.0).0.is_empty());
            assert!(rules(&state, KEY).is_empty());
        }
    }

    #[test]
    fn time_operators_distinguish_exact_boundary_and_equality_minute() {
        let meter = Meter { label: "5시간".into(), ratio: 0.5, resets_at: Some(5000.0), exact: true, missing: false };
        let condition = |op| Condition { metric: Metric::Time, op, value: 80 };
        assert!(!condition(Comparison::Le).matches(&meter, 199.9));
        assert!(condition(Comparison::Le).matches(&meter, 200.0));
        assert!(!condition(Comparison::Lt).matches(&meter, 200.0));
        assert!(condition(Comparison::Lt).matches(&meter, 200.1));
        assert!(condition(Comparison::Eq).matches(&meter, 259.9));
        assert!(!condition(Comparison::Eq).matches(&meter, 260.0));
    }
}
