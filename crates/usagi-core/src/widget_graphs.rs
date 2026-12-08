//! 위젯마다 표시할 그래프. 기본은 모든 계정과 그래프를 모든 위젯에 표시하고, 뺀 것만 저장.
//! 저장 키는 그래프("계정:라벨") 또는 계정 전체("계정:"). 계정 전체를 빼면 나중에 생긴 그래프도 빠짐.

use crate::config::State;
use crate::engine::alert_key;
use serde_json::{json, Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// 작업 표시줄 위젯 (macOS는 메뉴 막대)
    Bar,
    /// 화면 위젯
    Screen,
}

/// 위젯에 표시하는 정도
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    None,
    Some,
    All,
}

impl Target {
    pub const BOTH: [Target; 2] = [Target::Bar, Target::Screen];

    fn field(self) -> &'static str {
        match self {
            Target::Bar => "widget_meters",
            Target::Screen => "screen_meters",
        }
    }
}

/// 저장된 목록. 위젯별로 나눈 적이 없으면 화면 위젯도 작업 표시줄·메뉴 막대와 같음
fn saved(state: &State, target: Target) -> Option<&Map<String, Value>> {
    let prefs = state.0.get("prefs")?;
    prefs.get(target.field()).or_else(|| prefs.get(Target::Bar.field()))?.as_object()
}

fn account_key(key: &str) -> &str {
    key.find(':').map_or(key, |i| &key[..=i])
}

/// 그래프를 이 위젯에 표시할지
pub fn graph_shown(state: &State, target: Target, key: &str) -> bool {
    let Some(map) = saved(state, target) else { return true };
    [key, account_key(key)].iter().find_map(|k| map.get(*k).and_then(Value::as_bool)).unwrap_or(true)
}

/// 계정의 그래프 중 이 위젯에 표시하는 정도 (아직 그래프가 없으면 계정 전체 설정)
pub fn account_shown<'a>(state: &State, target: Target, id: &str, labels: impl Iterator<Item = &'a str>) -> Shown {
    let on: Vec<bool> = labels.map(|label| graph_shown(state, target, &alert_key(id, label))).collect();
    let on = if on.is_empty() { vec![graph_shown(state, target, &alert_key(id, ""))] } else { on };
    match on.iter().filter(|on| **on).count() {
        0 => Shown::None,
        n if n == on.len() => Shown::All,
        _ => Shown::Some,
    }
}

fn set_account(map: &mut Map<String, Value>, account: &str, on: bool) {
    map.retain(|k, _| !k.starts_with(account));
    if !on {
        map.insert(account.into(), json!(false));
    }
}

/// 설정 창에서 넣고 뺌. `key`가 "계정:"이면 계정 전체, `target`이 "bar"·"screen"이 아니면 모든 위젯.
/// `graphs`(그 계정의 모든 그래프 키)가 모두 같아지면 계정 전체로 저장해 새 그래프도 따라가게 함
pub fn apply(state: &mut State, msg: &Value) {
    let (Some(key), Some(on)) = (msg["key"].as_str().filter(|k| k.contains(':')), msg["value"].as_bool()) else { return };
    let account = account_key(key);
    let targets = match msg["target"].as_str() {
        Some("bar") => &Target::BOTH[..1],
        Some("screen") => &Target::BOTH[1..],
        _ => &Target::BOTH[..],
    };
    let graphs: Vec<&str> = msg["graphs"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mut maps = Target::BOTH.map(|target| saved(state, target).cloned().unwrap_or_default());
    for &target in targets {
        let map = &mut maps[target as usize];
        let whole = key == account
            || (graphs.contains(&key) && graphs.iter().all(|g| *g == key || graph_shown(state, target, g) == on));
        if whole {
            set_account(map, account, on);
        } else {
            map.insert(key.into(), json!(on));
        }
    }
    if let Some(prefs) = state.0.entry("prefs").or_insert_with(|| json!({})).as_object_mut() {
        for (target, map) in Target::BOTH.into_iter().zip(maps) {
            prefs.insert(target.field().into(), Value::Object(map));
        }
    }
}

/// 제거한 계정의 설정 정리
pub fn forget(state: &mut State, id: &str) {
    let account = alert_key(id, "");
    for target in Target::BOTH {
        if let Some(map) = state.0.get_mut("prefs").and_then(|p| p.get_mut(target.field())).and_then(Value::as_object_mut) {
            map.retain(|k, _| !k.starts_with(&account));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRAPHS: [&str; 2] = ["claude-1:5시간", "claude-1:주간"];

    fn state(prefs: Value) -> State {
        State(json!({ "prefs": prefs }).as_object().cloned().unwrap())
    }

    /// [작업 표시줄, 화면]
    fn shown(state: &State, key: &str) -> [bool; 2] {
        Target::BOTH.map(|target| graph_shown(state, target, key))
    }

    fn set(state: &mut State, key: &str, target: &str, on: bool) {
        apply(state, &json!({"cmd": "meterWidget", "key": key, "target": target, "value": on, "graphs": GRAPHS}));
    }

    #[test]
    fn everything_is_shown_until_left_out() {
        let mut s = state(json!({}));
        assert_eq!(shown(&s, GRAPHS[0]), [true, true]);
        assert_eq!(account_shown(&s, Target::Screen, "new", [].into_iter()), Shown::All);
        // 위젯 하나에서만 뺌
        set(&mut s, GRAPHS[0], "screen", false);
        assert_eq!(shown(&s, GRAPHS[0]), [true, false]);
        assert_eq!(shown(&s, GRAPHS[1]), [true, true]);
        assert_eq!(account_shown(&s, Target::Bar, "claude-1", ["5시간", "주간"].into_iter()), Shown::All);
        assert_eq!(account_shown(&s, Target::Screen, "claude-1", ["5시간", "주간"].into_iter()), Shown::Some);
        // 대상을 정하지 않으면 모든 위젯
        set(&mut s, GRAPHS[1], "", false);
        assert_eq!(shown(&s, GRAPHS[1]), [false, false]);
        assert_eq!(shown(&s, "codex-1:주간"), [true, true]);
    }

    #[test]
    fn graphs_left_out_before_the_split_stay_out_of_both() {
        let mut s = state(json!({"widget_meters": {"claude-1:5시간": false}}));
        assert_eq!(shown(&s, GRAPHS[0]), [false, false]);
        set(&mut s, GRAPHS[0], "bar", true);
        assert_eq!(shown(&s, GRAPHS[0]), [true, false], "한쪽만 넣으면 다른 쪽은 그대로");
    }

    #[test]
    fn whole_accounts_cover_graphs_that_appear_later() {
        let later = "claude-1:Opus 주간";
        let mut s = state(json!({}));
        set(&mut s, "claude-1:", "screen", false);
        assert_eq!(shown(&s, later), [true, false]);
        assert_eq!(account_shown(&s, Target::Screen, "claude-1", [].into_iter()), Shown::None);
        // 하나만 다시 넣으면 그 그래프만
        set(&mut s, GRAPHS[0], "screen", true);
        assert_eq!((shown(&s, GRAPHS[0]), shown(&s, GRAPHS[1]), shown(&s, later)), ([true, true], [true, false], [true, false]));
        // 하나씩 모두 넣으면 계정 전체를 넣은 것과 같음
        set(&mut s, GRAPHS[1], "screen", true);
        assert_eq!(shown(&s, later), [true, true]);
        // 하나씩 모두 빼도 계정 전체를 뺀 것과 같음
        for key in GRAPHS {
            set(&mut s, key, "bar", false);
        }
        assert_eq!(shown(&s, later), [false, true]);
        // id가 같은 글자로 시작하는 다른 계정은 그대로
        assert_eq!(shown(&s, "claude-10:5시간"), [true, true]);
        forget(&mut s, "claude-1");
        assert_eq!(shown(&s, GRAPHS[0]), [true, true]);
    }
}
