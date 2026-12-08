//! 위젯마다 표시할 그래프. 기본은 모든 계정과 그래프를 모든 위젯에 표시하고, 뺀 것만 저장.
//! 계정을 하나씩 볼 때의 지금 계정도 위젯마다 따로 기억함.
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

    /// 보기 설정 ("all" 모두 | "one" 하나씩)
    pub fn view_pref(self) -> &'static str {
        match self {
            Target::Bar => "widgetView",
            Target::Screen => "screenWidgetView",
        }
    }

    /// 하나씩 볼 때의 지금 계정
    fn account_pref(self) -> &'static str {
        match self {
            Target::Bar => "widgetAccount",
            Target::Screen => "screenWidgetAccount",
        }
    }
}

/// 하나씩 볼 때의 계정 점
#[derive(Clone, Debug, PartialEq)]
pub struct Pages {
    /// 지금 보이는 계정
    pub current: usize,
    /// 계정마다 가장 많이 쓴 그래프의 색 단계 (texts::level). 사용량을 모르면 None
    pub levels: Vec<Option<u8>>,
}

impl Pages {
    /// 점마다 시작 위치와 길이 (지금 계정은 `long`). `room`을 넘으면 전체를 줄임
    pub fn dots(&self, dot: f64, long: f64, gap: f64, room: f64) -> Vec<(f64, f64)> {
        let total = long + (self.levels.len() - 1) as f64 * (dot + gap);
        let k = (room / total).min(1.0);
        let mut at = 0.0;
        (0..self.levels.len())
            .map(|i| {
                let len = if i == self.current { long } else { dot };
                let start = at;
                at += len + gap;
                (start * k, len * k)
            })
            .collect()
    }
}

/// 하나씩 보는 중이고 넘길 계정이 있으면 계정 점. `accounts`는 이 위젯에 표시하는 (계정, 색 단계).
/// 보던 계정이 빠졌으면 첫 계정부터
pub fn pages(state: &State, target: Target, accounts: &[(&str, Option<u8>)]) -> Option<Pages> {
    if accounts.len() < 2 || state.pref_str(target.view_pref(), "all") != "one" {
        return None;
    }
    let id = state.pref_str(target.account_pref(), "");
    let current = accounts.iter().position(|(a, _)| *a == id).unwrap_or(0);
    Some(Pages { current, levels: accounts.iter().map(|a| a.1).collect() })
}

/// 다음 계정으로 (마지막이면 처음으로). 넘길 계정이 없으면 false
pub(crate) fn turn(state: &mut State, target: Target, ids: &[String]) -> bool {
    let accounts: Vec<_> = ids.iter().map(|id| (id.as_str(), None)).collect();
    let Some(pages) = pages(state, target, &accounts) else { return false };
    state.set_pref(target.account_pref(), json!(ids[(pages.current + 1) % ids.len()]));
    true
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
    fn one_at_a_time_goes_round_the_accounts_of_that_widget() {
        let ids = ["a", "b", "c"].map(String::from);
        let at = |s: &State, target, ids: &[&str]| pages(s, target, &ids.iter().map(|id| (*id, None)).collect::<Vec<_>>()).map(|p| p.current);
        let mut s = state(json!({}));
        assert!(!turn(&mut s, Target::Screen, &ids), "기본은 모두 보기");
        s.set_pref("screenWidgetView", json!("one"));
        assert_eq!(at(&s, Target::Screen, &["a", "b", "c"]), Some(0));
        for next in [1, 2, 0, 1] {
            assert!(turn(&mut s, Target::Screen, &ids));
            assert_eq!(at(&s, Target::Screen, &["a", "b", "c"]), Some(next));
        }
        assert_eq!(at(&s, Target::Bar, &["a", "b", "c"]), None, "다른 위젯은 그대로 모두 보기");
        assert_eq!(at(&s, Target::Screen, &["b", "a"]), Some(0), "순서를 바꿔도 보던 계정");
        assert_eq!(at(&s, Target::Screen, &["a", "c"]), Some(0), "보던 계정이 빠지면 첫 계정");
        assert!(!turn(&mut s, Target::Screen, &ids[..1]), "계정이 하나면 넘길 것이 없음");
    }

    #[test]
    fn dots_shrink_to_fit() {
        let p = Pages { current: 1, levels: vec![None; 3] };
        assert_eq!(p.dots(4.0, 10.0, 3.0, 40.0), [(0.0, 4.0), (7.0, 10.0), (20.0, 4.0)]);
        let (start, len) = Pages { current: 0, levels: vec![None; 12] }.dots(4.0, 10.0, 3.0, 40.0)[11];
        assert!((start + len - 40.0).abs() < 0.01);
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
