//! 위젯에 그리는 모양(표시 값·글자 색·막대·줄 수): 위젯 설정과, 계정이나 그래프마다 따로 정한 설정.
//! 따로 정한 설정은 "계정" 또는 "계정:라벨" → {"on": 켜짐, "show", "ink", "bars", "rows", "barPx"}. 그래프는 계정을, 계정은 위젯을 따름

use crate::config::State;
use crate::ui::{self, TextInk};
use crate::widget_graphs::{self, Target, MAX_LINES};
use serde_json::{json, Map, Value};

/// 그래프에 붙는 값
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Show {
    Percent,
    Time,
    /// 퍼센트와 남은 시간을 나란히
    Both { time_first: bool },
}

impl Show {
    const NAMES: [(&'static str, Show); 4] =
        [("percent", Show::Percent), ("time", Show::Time), ("both", Show::Both { time_first: false }), ("bothTime", Show::Both { time_first: true })];

    fn of(name: &str) -> Option<Show> {
        Show::NAMES.iter().find(|n| n.0 == name).map(|n| n.1)
    }

    fn name(self) -> &'static str {
        Show::NAMES.iter().find(|n| n.1 == self).map_or("percent", |n| n.0)
    }

    /// 위젯 우클릭: 퍼센트 ↔ 남은 시간, 둘 다 볼 때는 둘의 순서만
    fn flipped(self) -> Show {
        match self {
            Show::Percent => Show::Time,
            Show::Time => Show::Percent,
            Show::Both { time_first } => Show::Both { time_first: !time_first },
        }
    }

    /// 남은 시간이 앞에 오는지
    pub fn time_first(self) -> bool {
        matches!(self, Show::Time | Show::Both { time_first: true })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub show: Show,
    pub ink: TextInk,
    pub bars: bool,
    /// 그래프를 위아래로 쌓는 줄 수
    pub lines: usize,
    /// 막대 길이 (논리 px, Windows 작업 표시줄 위젯). 없으면 기본 길이
    pub bar_px: Option<f64>,
}

impl Default for Look {
    fn default() -> Self {
        Look { show: Show::Percent, ink: TextInk::Plain, bars: true, lines: 2, bar_px: None }
    }
}

/// 막대 길이 설정값 (논리 px). 설정 창의 슬라이더는 0으로 막대를 끔
pub(crate) fn bar_pixels(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite()).map(|v| v.round().clamp(1.0, 400.0))
}

/// 위젯 설정대로의 모양
pub fn widget(state: &State, target: Target) -> Look {
    let keys = target.keys();
    let time_first = state.pref_str(keys.order, "percent") == "time";
    Look {
        show: match state.pref_str(keys.mode, "percent").as_str() {
            "time" => Show::Time,
            "both" => Show::Both { time_first },
            _ => Show::Percent,
        },
        ink: ui::text_ink(&state.pref_str(keys.ink, "plain")),
        bars: state.pref_bool(keys.bars, true),
        lines: widget_graphs::lines(state, target),
        bar_px: state.pref_f64("barPx"),
    }
}

fn saved<'a>(state: &'a State, target: Target, id: &str) -> Option<&'a Map<String, Value>> {
    state.0.get("prefs")?.get(target.keys().accounts)?.get(id)?.as_object()
}

fn is_on(own: &Map<String, Value>) -> bool {
    own.get("on") == Some(&json!(true))
}

/// 정한 값 먼저, 정하지 않은 것은 `look`대로
fn over(own: &Map<String, Value>, look: Look) -> Look {
    let text = |key: &str| own.get(key).and_then(Value::as_str);
    Look {
        show: text("show").and_then(Show::of).unwrap_or(look.show),
        ink: text("ink").map_or(look.ink, ui::text_ink),
        bars: own.get("bars").and_then(Value::as_bool).unwrap_or(look.bars),
        lines: own.get("rows").and_then(Value::as_u64).map_or(look.lines, |n| (n as usize).clamp(1, MAX_LINES)),
        // null이면 기본 길이
        bar_px: own.get("barPx").map_or(look.bar_px, Value::as_f64),
    }
}

/// 계정 하나의 모양: 따로 설정을 켠 계정은 정한 값 먼저
pub fn account(state: &State, target: Target, id: &str) -> Look {
    let look = widget(state, target);
    saved(state, target, id).filter(|own| is_on(own)).map_or(look, |own| over(own, look))
}

/// 따로 설정을 켠 그래프의 모양. 꺼져 있으면 None (계정과 같음). `key`는 "계정:라벨"
pub fn graph(state: &State, target: Target, key: &str) -> Option<Look> {
    let own = saved(state, target, key).filter(|own| is_on(own))?;
    Some(over(own, parent(state, target, key)))
}

/// 따로 설정을 끄면 따르는 모양: 그래프는 계정, 계정은 위젯
fn parent(state: &State, target: Target, id: &str) -> Look {
    match id.split_once(':') {
        Some((account_id, _)) => account(state, target, account_id),
        None => widget(state, target),
    }
}

/// 저장하는 모양. 줄 수는 계정까지만
fn fields(look: Look, graph: bool) -> Map<String, Value> {
    let ink = match look.ink {
        TextInk::Plain => "plain".into(),
        TextInk::Brand => "brand".into(),
        TextInk::Custom(r, g, b) => format!("#{r:02X}{g:02X}{b:02X}"),
    };
    let mut all = Map::from_iter([("show".into(), json!(look.show.name())), ("ink".into(), json!(ink)), ("bars".into(), json!(look.bars)), ("barPx".into(), json!(look.bar_px))]);
    if !graph {
        all.insert("rows".into(), json!(look.lines));
    }
    all
}

/// 설정 화면에 보낼 계정("계정")이나 그래프("계정:라벨")의 모양. 따로 설정이 꺼져 있으면 켰을 때의 모양
pub(crate) fn json(state: &State, target: Target, id: &str) -> Value {
    let (own, look) = (saved(state, target, id), parent(state, target, id));
    let mut all = fields(own.map_or(look, |own| over(own, look)), id.contains(':'));
    all.insert("on".into(), json!(own.is_some_and(is_on)));
    Value::Object(all)
}

/// 설정 화면에서 계정이나 그래프의 설정 하나를 바꿈: {"id", "target", "key", "value"}. 잘못된 값은 무시.
/// 따로 설정을 켜면 지금 모양을 모두 저장해, 위젯 설정을 바꿔도 그대로. 끄면 위젯과 다른 것만 남겨 다시 켤 때 씀
pub(crate) fn apply(state: &mut State, msg: &Value) {
    let (Some(id), Some(target), Some(key)) = (msg["id"].as_str().filter(|id| !id.is_empty()), msg["target"].as_str().and_then(Target::of), msg["key"].as_str()) else { return };
    let (value, graph) = (&msg["value"], id.contains(':'));
    let checked = match key {
        "on" | "bars" => value.as_bool().map(Value::Bool),
        "show" => value.as_str().and_then(Show::of).map(|show| json!(show.name())),
        "ink" => value.as_str().and_then(ui::ink_value).map(Value::String),
        "rows" if !graph => value.as_f64().map(f64::round).filter(|n| (1.0..=MAX_LINES as f64).contains(n)).map(|n| json!(n as u64)),
        "barPx" => bar_pixels(value).map(|px| json!(px)),
        _ => None,
    };
    // 막대 길이 0은 끔 (길이는 그대로 둠), 길이를 정하면 켬
    let off = key == "barPx" && value.as_f64() == Some(0.0);
    let Some(checked) = checked else { return };
    let (mut own, look) = (saved(state, target, id).cloned().unwrap_or_default(), parent(state, target, id));
    if key == "on" {
        if checked == true {
            own = fields(over(&own, look), graph);
        } else {
            let same = fields(look, graph);
            own.retain(|k, v| same.get(k) != Some(v));
        }
    }
    if key == "barPx" {
        own.insert("bars".into(), json!(!off));
    }
    if !off {
        own.insert(key.into(), checked);
    }
    store(state, target, id, own);
}

fn store(state: &mut State, target: Target, id: &str, own: Map<String, Value>) {
    let key = target.keys().accounts;
    let mut all = state.0.get("prefs").and_then(|p| p.get(key)).and_then(Value::as_object).cloned().unwrap_or_default();
    if own.keys().all(|k| k == "on") && !is_on(&own) {
        all.remove(id);
    } else {
        all.insert(id.into(), Value::Object(own));
    }
    state.set_pref(key, Value::Object(all));
}

/// 위젯 우클릭: 위젯의 표시 값과, 표시 값을 따로 정한 계정과 그래프도 함께 뒤집음
pub(crate) fn flip(state: &mut State, target: Target) {
    let (keys, show) = (target.keys(), widget(state, target).show.flipped());
    match show {
        Show::Both { time_first } => state.set_pref(keys.order, json!(if time_first { "time" } else { "percent" })),
        _ => state.set_pref(keys.mode, json!(show.name())),
    }
    let accounts = state.0.get_mut("prefs").and_then(|p| p.get_mut(keys.accounts)).and_then(Value::as_object_mut);
    for own in accounts.into_iter().flat_map(|all| all.values_mut()).filter(|own| own["on"] == true) {
        if let Some(show) = own["show"].as_str().and_then(Show::of) {
            own["show"] = json!(show.flipped().name());
        }
    }
}

/// 0.7.0까지 따로 저장하던 계정별 글자 색을 계정 설정으로 옮김
pub(crate) fn adopt_old_inks(state: &mut State) {
    let Some(old) = state.0.get_mut("prefs").and_then(Value::as_object_mut).and_then(|p| p.remove("ink_accounts")) else { return };
    for (id, ink) in old.as_object().into_iter().flatten() {
        if saved(state, Target::Bar, id).is_none() {
            let own = json!({ "on": true, "ink": ink });
            store(state, Target::Bar, id, own.as_object().cloned().unwrap_or_default());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(prefs: Value) -> State {
        State(json!({ "prefs": prefs }).as_object().cloned().unwrap())
    }

    fn set(state: &mut State, target: &str, key: &str, value: Value) {
        apply(state, &json!({"cmd": "accountLook", "id": "a", "target": target, "key": key, "value": value}));
    }

    #[test]
    fn an_account_with_its_own_settings_stays_put_when_the_widget_changes() {
        let mut s = state(json!({"mode": "time", "barPx": 90}));
        assert_eq!(account(&s, Target::Bar, "a"), widget(&s, Target::Bar));
        set(&mut s, "bar", "on", json!(true));
        assert_eq!(account(&s, Target::Bar, "a"), widget(&s, Target::Bar), "켜기만 하면 모양은 그대로");
        for (key, value) in [("show", json!("bothTime")), ("rows", json!(4)), ("bars", json!(false))] {
            set(&mut s, "bar", key, value);
        }
        let look = account(&s, Target::Bar, "a");
        assert_eq!((look.show, look.lines, look.bars, look.bar_px, look.ink), (Show::Both { time_first: true }, 4, false, Some(90.0), TextInk::Plain));
        assert_eq!(account(&s, Target::Bar, "b"), widget(&s, Target::Bar), "다른 계정은 그대로");
        assert_eq!(account(&s, Target::Screen, "a"), widget(&s, Target::Screen), "다른 위젯은 그대로");
        s.set_pref("barPx", json!(120));
        s.set_pref("menubarInk", json!("brand"));
        assert_eq!(account(&s, Target::Bar, "a"), look, "위젯 설정을 바꿔도 그대로");
        for (key, wrong) in [("show", json!("huge")), ("rows", json!(9)), ("ink", json!("gold")), ("bars", json!("no")), ("barPx", Value::Null), ("other", json!(1))] {
            set(&mut s, "bar", key, wrong);
        }
        assert_eq!(account(&s, Target::Bar, "a"), look, "잘못된 값은 무시");
        // 끄면 위젯 설정, 다시 켜면 정한 값
        set(&mut s, "bar", "on", json!(false));
        assert_eq!(account(&s, Target::Bar, "a"), widget(&s, Target::Bar));
        assert_eq!(json(&s, Target::Bar, "a")["show"], "bothTime", "꺼 둔 동안 설정 화면에는 켰을 때의 모양");
        set(&mut s, "bar", "on", json!(true));
        assert_eq!(account(&s, Target::Bar, "a"), look);
    }

    #[test]
    fn nothing_is_kept_for_an_account_left_the_same_as_the_widget() {
        let mut s = state(json!({}));
        set(&mut s, "bar", "on", json!(true));
        s.set_pref("barPx", json!(120));
        assert_eq!(account(&s, Target::Bar, "a").bar_px, None, "기본 막대 길이도 그대로");
        s.set_pref("barPx", Value::Null);
        set(&mut s, "bar", "on", json!(false));
        assert_eq!(s.0["prefs"]["widget_accounts"], json!({}), "켰다 끄기만 하면 남는 값이 없음");
    }

    #[test]
    fn a_graph_follows_its_account_until_it_has_its_own_settings() {
        let mut s = state(json!({"widget_accounts": {"a": {"on": true, "show": "time", "rows": 3}}}));
        let set = |s: &mut State, key: &str, value: Value| apply(s, &json!({"id": "a:주간", "target": "bar", "key": key, "value": value}));
        assert_eq!(graph(&s, Target::Bar, "a:주간"), None);
        assert_eq!(json(&s, Target::Bar, "a:주간"), json!({"on": false, "show": "time", "ink": "plain", "bars": true, "barPx": null}));
        for (key, value) in [("on", json!(true)), ("bars", json!(false)), ("rows", json!(5))] {
            set(&mut s, key, value);
        }
        let look = account(&s, Target::Bar, "a");
        assert_eq!(graph(&s, Target::Bar, "a:주간"), Some(Look { bars: false, ..look }), "줄 수는 계정대로");
        assert_eq!((graph(&s, Target::Bar, "a:5시간"), graph(&s, Target::Screen, "a:주간")), (None, None));
        apply(&mut s, &json!({"id": "a", "target": "bar", "key": "show", "value": "percent"}));
        assert_eq!(graph(&s, Target::Bar, "a:주간").map(|l| l.show), Some(Show::Time), "계정 설정을 바꿔도 그대로");
        flip(&mut s, Target::Bar);
        assert_eq!(graph(&s, Target::Bar, "a:주간").map(|l| l.show), Some(Show::Percent), "우클릭은 함께");
    }

    #[test]
    fn a_right_click_flips_accounts_with_their_own_values_too() {
        let mut s = state(json!({"widget_accounts": {
            "a": {"on": true, "show": "time"}, "b": {"on": true, "show": "both"}, "c": {"on": true, "bars": false}, "d": {"on": false, "show": "time"}
        }}));
        let shows = |s: &State| ["a", "b", "c", "d"].map(|id| account(s, Target::Bar, id).show);
        let before = shows(&s);
        assert_eq!(before, [Show::Time, Show::Both { time_first: false }, Show::Percent, Show::Percent]);
        flip(&mut s, Target::Bar);
        assert_eq!(shows(&s), [Show::Percent, Show::Both { time_first: true }, Show::Time, Show::Time]);
        assert_eq!(s.0["prefs"]["widget_accounts"]["d"]["show"], "time", "꺼 둔 설정은 그대로");
        assert_eq!(widget(&s, Target::Screen).show, Show::Percent, "다른 위젯은 그대로");
        flip(&mut s, Target::Bar);
        assert_eq!(shows(&s), before);
    }

    #[test]
    fn text_colors_saved_by_0_7_0_become_account_settings() {
        let mut s = state(json!({"ink_accounts": {"a": "#FF8800"}}));
        adopt_old_inks(&mut s);
        assert_eq!(account(&s, Target::Bar, "a").ink, TextInk::Custom(0xFF, 0x88, 0x00));
        assert!(s.0["prefs"].get("ink_accounts").is_none());
    }
}
