//! 위젯마다 따로 두는 설정: 표시할 그래프, 하나씩 볼 때의 지금 계정, 모양의 저장 키 (모양은 widget_look).
//! 그래프는 기본으로 모든 계정과 그래프를 모든 위젯에 표시하고, 뺀 것만 저장.
//! 저장 키는 그래프("계정:라벨") 또는 계정 전체("계정:"). 계정 전체를 빼면 나중에 생긴 그래프도 빠짐.

use crate::accounts;
use crate::config::State;
use crate::engine::{alert_key, ProviderId};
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

/// 위젯마다 따로 두는 설정의 저장 키
pub struct Keys {
    /// 설정 화면과 주고받는 이름
    pub name: &'static str,
    /// 표시 값: "percent" | "time" | "both"
    pub mode: &'static str,
    /// 둘 다 볼 때 앞에 둘 값: "percent" | "time"
    pub order: &'static str,
    /// 글자 색: "plain" | "brand" | "#RRGGBB"
    pub ink: &'static str,
    /// 계정이나 그래프마다 따로 정한 모양 (widget_look)
    pub accounts: &'static str,
    /// 막대를 그릴지와 그 길이
    pub bars: &'static str,
    pub bar_px: &'static str,
    /// 그래프를 위아래로 쌓는 줄 수
    pub rows: &'static str,
    /// 계정 보기: "all" 모두(화면 위젯은 위아래로) | "across" 모두 옆으로 (화면 위젯만) | "one" 하나씩
    pub view: &'static str,
    /// 하나씩 볼 때의 지금 계정
    account: &'static str,
    /// 표시할 그래프
    graphs: &'static str,
}

const BAR: Keys = Keys { name: "bar", mode: "mode", order: "valueOrder", ink: "menubarInk", accounts: "widget_accounts", bars: "bars", bar_px: "barPx", rows: "menubarRows", view: "widgetView", account: "widgetAccount", graphs: "widget_meters" };
const SCREEN: Keys = Keys { name: "screen", mode: "screenWidgetMode", order: "screenWidgetOrder", ink: "screenWidgetInk", accounts: "screen_accounts", bars: "screenWidgetBars", bar_px: "screenWidgetBarPx", rows: "screenWidgetRows", view: "screenWidgetView", account: "screenWidgetAccount", graphs: "screen_meters" };

impl Target {
    pub const BOTH: [Target; 2] = [Target::Bar, Target::Screen];

    pub fn keys(self) -> &'static Keys {
        match self {
            Target::Bar => &BAR,
            Target::Screen => &SCREEN,
        }
    }

    pub(crate) fn of(name: &str) -> Option<Target> {
        Target::BOTH.into_iter().find(|t| t.keys().name == name)
    }
}

/// 하나씩 볼 때의 계정 목록
#[derive(Clone, Debug, PartialEq)]
pub struct Pages {
    /// 지금 보이는 계정
    pub current: usize,
    /// 지금 계정 이름 (같은 플랫폼 계정이 여럿일 때만. 하나뿐이면 아이콘으로 구분됨)
    pub name: String,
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

    /// 점 하나의 색과 진하기: 글자색(None)으로 옅게, 지금 계정은 조금 진하게. 다른 계정이 위험 단계면 그 막대 색
    pub fn dot(&self, i: usize) -> (Option<u8>, f32) {
        match self.levels[i] {
            Some(level @ 2..) if i != self.current => (Some(level), 1.0),
            _ => (None, if i == self.current { 0.65 } else { 0.3 }),
        }
    }

    /// 화면 위젯 아래 아이콘 줄: 아이콘마다 시작 위치, 지금 계정 이름에 쓸 너비, 줄 전체 너비. 이름은 지금 아이콘 바로 뒤에 놓임.
    /// `name`(이름 글자 너비)이 `room`에 다 들어가지 않으면 줄이고, 아이콘만으로도 넘치면 간격을 좁힘
    pub fn icons(&self, icon: f64, gap: f64, name_gap: f64, name: f64, room: f64) -> (Vec<f64>, f64, f64) {
        let others = (self.levels.len() - 1) as f64;
        let gap = gap.min((room - icon * (others + 1.0)) / others);
        let icons = icon * (others + 1.0) + gap * others;
        let left = room - icons - name_gap;
        // 두 글자도 안 들어가면 이름을 뺌
        let name = if left < 2.0 * icon { 0.0 } else { name.min(left) };
        let label = if name > 0.0 { name_gap + name } else { 0.0 };
        let at = (0..self.levels.len()).map(|i| i as f64 * (icon + gap) + if i > self.current { label } else { 0.0 }).collect();
        (at, name, icons + label)
    }
}

/// 같은 플랫폼 계정이 여럿일 때 지금 계정을 구분할 이름: 붙인 이름, 없으면 플랫폼 이름과 순번
fn account_name(state: &State, ids: &[&str], current: usize) -> String {
    let list = accounts::load(state);
    let find = |id: &str| list.iter().find(|a| a.id == id);
    let Some(account) = find(ids[current]) else { return String::new() };
    let same = |ids: &[&str]| ids.iter().filter(|id| find(id).is_some_and(|a| a.provider == account.provider)).count();
    match account.label.trim() {
        _ if same(ids) < 2 => String::new(),
        "" => format!("{} {}", ProviderId::of(&account.provider).map_or("", ProviderId::name), same(&ids[..=current])),
        label => label.into(),
    }
}

/// 하나씩 보는 중이고 넘길 계정이 있으면 계정 목록. `accounts`는 이 위젯에 표시하는 (계정, 색 단계).
/// 보던 계정이 빠졌으면 첫 계정부터. `focus`("계정" 또는 "계정:라벨")가 목록에 있으면 그 계정 (설정 창 미리 보기)
pub fn pages(state: &State, target: Target, accounts: &[(&str, Option<u8>)], focus: &str) -> Option<Pages> {
    if accounts.len() < 2 || state.pref_str(target.keys().view, "all") != "one" {
        return None;
    }
    let id = state.pref_str(target.keys().account, "");
    let at = |id: &str| accounts.iter().position(|(a, _)| *a == id);
    let current = at(focus.split(':').next().unwrap_or_default()).or_else(|| at(&id)).unwrap_or(0);
    let ids: Vec<&str> = accounts.iter().map(|a| a.0).collect();
    Some(Pages { current, name: account_name(state, &ids, current), levels: accounts.iter().map(|a| a.1).collect() })
}

/// 고른 계정으로. 하나씩 보는 중이 아니거나 이미 그 계정이면 false
pub(crate) fn go(state: &mut State, target: Target, ids: &[String], to: usize) -> bool {
    let accounts: Vec<_> = ids.iter().map(|id| (id.as_str(), None)).collect();
    let (Some(pages), Some(id)) = (pages(state, target, &accounts, ""), ids.get(to)) else { return false };
    if pages.current == to {
        return false;
    }
    state.set_pref(target.keys().account, json!(id));
    true
}

/// 다음 계정으로 (마지막이면 처음으로). 넘길 계정이 없으면 false
pub(crate) fn turn(state: &mut State, target: Target, ids: &[String]) -> bool {
    let accounts: Vec<_> = ids.iter().map(|id| (id.as_str(), None)).collect();
    let Some(pages) = pages(state, target, &accounts, "") else { return false };
    go(state, target, ids, (pages.current + 1) % ids.len())
}

/// 고를 수 있는 가장 많은 줄 수
pub const MAX_LINES: usize = 6;

/// 그래프를 위아래로 쌓는 줄 수 (1~6). 기본은 작업 표시줄 위젯·메뉴 막대 2줄, 화면 위젯 6줄. 0.7.0까지는 "one" | "two"로 저장
pub fn lines(state: &State, target: Target) -> usize {
    let key = target.keys().rows;
    match state.pref_f64(key) {
        Some(n) => (n as usize).clamp(1, MAX_LINES),
        None if target == Target::Screen => MAX_LINES,
        None if state.pref_str(key, "two") == "one" => 1,
        None => 2,
    }
}

/// 그래프를 `lines`줄로 쌓을 때 한 열에 넣을 개수. 열 수는 가장 적게, 개수는 고르게 (3줄에 4개면 2개씩 두 열)
pub fn per_column(graphs: usize, lines: usize) -> usize {
    let columns = graphs.div_ceil(lines.max(1)).max(1);
    graphs.div_ceil(columns).max(1)
}

/// 저장된 목록. 위젯별로 나눈 적이 없으면 화면 위젯도 작업 표시줄·메뉴 막대와 같음
fn saved(state: &State, target: Target) -> Option<&Map<String, Value>> {
    let prefs = state.0.get("prefs")?;
    prefs.get(target.keys().graphs).or_else(|| prefs.get(BAR.graphs))?.as_object()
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

/// 이 위젯에 보이는 그래프가 있을 수 있는 계정인지
fn in_widget(state: &State, target: Target, account: &str) -> bool {
    graph_shown(state, target, account) || saved(state, target).is_some_and(|map| map.iter().any(|(k, v)| k.starts_with(account) && v == true))
}

fn account_entry<'a>(state: &'a mut State, account: &str) -> Option<&'a mut Map<String, Value>> {
    let id = account.trim_end_matches(':');
    state.0.get_mut("accounts")?.as_array_mut()?.iter_mut().find(|a| a["id"] == id)?.as_object_mut()
}

/// 모든 위젯에서 뺀 계정(accounts의 show가 false)을 위젯별 설정으로 바꿈: 두 위젯에서 모두 뺀 상태
fn unhide(state: &mut State, account: &str) {
    if account_entry(state, account).is_none_or(|a| a.get("show") != Some(&json!(false))) {
        return;
    }
    for target in Target::BOTH {
        if let Some(map) = state.0["prefs"][target.keys().graphs].as_object_mut() {
            set_account(map, account, false);
        }
    }
    if let Some(entry) = account_entry(state, account) {
        entry.insert("show".into(), json!(true));
    }
}

/// 설정 창에서 넣고 뺌. 모든 위젯에서 빼면 토끼와 아이콘 설명에서도 빠짐. `key`가 "계정:"이면 계정 전체, `target`이 "bar"·"screen"이 아니면 모든 위젯.
/// `graphs`(그 계정의 모든 그래프 키)가 모두 같아지면 계정 전체로 저장해 새 그래프도 따라가게 함
pub fn apply(state: &mut State, msg: &Value) {
    let (Some(key), Some(on)) = (msg["key"].as_str().filter(|k| k.contains(':')), msg["value"].as_bool()) else { return };
    let account = account_key(key);
    let only = msg["target"].as_str().and_then(Target::of);
    let graphs: Vec<&str> = msg["graphs"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    split_graphs(state);
    unhide(state, account);
    for target in Target::BOTH.into_iter().filter(|t| only.is_none_or(|only| only == *t)) {
        let whole = key == account
            || (graphs.contains(&key) && graphs.iter().all(|g| *g == key || graph_shown(state, target, g) == on));
        let Some(map) = state.0["prefs"][target.keys().graphs].as_object_mut() else { continue };
        if whole {
            set_account(map, account, on);
        } else {
            map.insert(key.into(), json!(on));
        }
    }
    if !Target::BOTH.into_iter().any(|t| in_widget(state, t, account)) {
        if let Some(entry) = account_entry(state, account) {
            entry.insert("show".into(), json!(false));
        }
    }
}

/// 같이 쓰던 목록을 위젯마다 나눠 저장 (한쪽을 바꿔도 다른 쪽은 그대로)
fn split_graphs(state: &mut State) {
    let maps = Target::BOTH.map(|target| saved(state, target).cloned().unwrap_or_default());
    for (target, map) in Target::BOTH.into_iter().zip(maps) {
        state.set_pref(target.keys().graphs, Value::Object(map));
    }
}

/// 위젯 하나의 그래프와 모양을 기본값으로
pub(crate) fn reset(state: &mut State, target: Target) {
    split_graphs(state);
    for account in accounts::load(state) {
        unhide(state, &alert_key(&account.id, ""));
    }
    let keys = target.keys();
    state.set_pref(keys.graphs, json!({}));
    if let Some(prefs) = state.0.get_mut("prefs").and_then(Value::as_object_mut) {
        for key in [keys.mode, keys.order, keys.ink, keys.accounts, keys.bars, keys.rows, keys.view, keys.account] {
            prefs.remove(key);
        }
    }
}

/// 제거한 계정의 설정 정리
pub fn forget(state: &mut State, id: &str) {
    let account = alert_key(id, "");
    for keys in Target::BOTH.map(Target::keys) {
        let Some(prefs) = state.0.get_mut("prefs") else { return };
        if let Some(map) = prefs.get_mut(keys.graphs).and_then(Value::as_object_mut) {
            map.retain(|k, _| !k.starts_with(&account));
        }
        if let Some(map) = prefs.get_mut(keys.accounts).and_then(Value::as_object_mut) {
            map.retain(|k, _| k != id && !k.starts_with(&account));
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
    fn an_account_hidden_everywhere_comes_back_to_one_widget() {
        let mut s = state(json!({"widget_meters": {"claude-1:주간": false}}));
        s.0.insert("accounts".into(), json!([{"id": "claude-1", "provider": "claude", "dir": "x", "show": false}]));
        let visible = |s: &State| s.0["accounts"][0]["show"].clone();
        // 예전 버전의 계정 스위치로 숨긴 계정
        set(&mut s, "claude-1:", "screen", true);
        assert_eq!((visible(&s), shown(&s, GRAPHS[0]), shown(&s, GRAPHS[1])), (json!(true), [false, true], [false, true]));
        // 그래프 하나만 남아도 보이는 계정, 마지막까지 빼면 숨긴 계정
        set(&mut s, GRAPHS[0], "screen", false);
        assert_eq!(visible(&s), true);
        set(&mut s, GRAPHS[1], "screen", false);
        assert_eq!(visible(&s), false);
        set(&mut s, GRAPHS[1], "bar", true);
        assert_eq!((visible(&s), shown(&s, GRAPHS[0]), shown(&s, GRAPHS[1])), (json!(true), [false, false], [true, false]));
        // 초기화한 위젯에만 다시 표시
        set(&mut s, GRAPHS[1], "bar", false);
        reset(&mut s, Target::Bar);
        assert_eq!((visible(&s), shown(&s, GRAPHS[0])), (json!(true), [true, false]));
    }

    #[test]
    fn one_at_a_time_goes_round_the_accounts_of_that_widget() {
        let ids = ["a", "b", "c"].map(String::from);
        let at = |s: &State, target, ids: &[&str]| pages(s, target, &ids.iter().map(|id| (*id, None)).collect::<Vec<_>>(), "").map(|p| p.current);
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
        // 아이콘을 눌러 바로 그 계정으로
        assert!(go(&mut s, Target::Screen, &ids, 0) && go(&mut s, Target::Screen, &ids, 2));
        assert_eq!(at(&s, Target::Screen, &["a", "b", "c"]), Some(2));
        assert!(!go(&mut s, Target::Screen, &ids, 2) && !go(&mut s, Target::Screen, &ids, 3) && !go(&mut s, Target::Bar, &ids, 1));
    }

    #[test]
    fn graphs_fill_the_fewest_columns_evenly() {
        let at = |lines| (0..=7).map(|n| per_column(n, lines)).collect::<Vec<_>>();
        assert_eq!(at(1), [1, 1, 1, 1, 1, 1, 1, 1]);
        assert_eq!(at(2), [1, 1, 2, 2, 2, 2, 2, 2]);
        assert_eq!(at(3), [1, 1, 2, 3, 2, 3, 3, 3]);
    }

    #[test]
    fn dots_shrink_to_fit() {
        let p = Pages { current: 1, name: String::new(), levels: vec![None; 3] };
        assert_eq!(p.dots(4.0, 10.0, 3.0, 40.0), [(0.0, 4.0), (7.0, 10.0), (20.0, 4.0)]);
        let (start, len) = Pages { current: 0, name: String::new(), levels: vec![None; 12] }.dots(4.0, 10.0, 3.0, 40.0)[11];
        assert!((start + len - 40.0).abs() < 0.01);
    }

    #[test]
    fn dots_stay_gray_until_another_account_runs_low() {
        let p = Pages { current: 0, name: String::new(), levels: vec![Some(2), Some(1), Some(2), None] };
        assert_eq!([0, 1, 2, 3].map(|i| p.dot(i).0), [None, None, Some(2), None]);
        assert!(p.dot(0).1 > p.dot(1).1);
    }

    #[test]
    fn icons_make_room_for_the_name_then_shrink() {
        let row = |n, name| Pages { current: 1, name: String::new(), levels: vec![None; n] }.icons(14.0, 10.0, 5.0, name, 200.0);
        assert_eq!(row(3, 40.0), (vec![0.0, 24.0, 93.0], 40.0, 107.0), "지금 계정 뒤는 이름만큼 밀림");
        assert_eq!(row(3, 300.0).1, 200.0 - 62.0 - 5.0, "긴 이름은 남는 자리만큼");
        assert_eq!(row(8, 40.0), ((0..8).map(|i| i as f64 * 24.0).collect(), 0.0, 182.0), "자리가 없으면 아이콘만");
        assert!((row(20, 40.0).2 - 200.0).abs() < 0.01);
    }

    #[test]
    fn accounts_of_the_same_platform_have_names() {
        let mut s = state(json!({"screenWidgetView": "one"}));
        let account = |id: &str, provider: &str, label: &str| json!({"id": id, "provider": provider, "dir": "x", "label": label});
        s.0.insert("accounts".into(), json!([account("a", "claude", ""), account("b", "claude", "업무"), account("c", "claude", ""), account("d", "codex", "")]));
        let ids = ["a", "b", "c", "d"].map(String::from);
        let accounts: Vec<_> = ids.iter().map(|id| (id.as_str(), None)).collect();
        for name in ["Claude 1", "업무", "Claude 3", ""] {
            assert_eq!(pages(&s, Target::Screen, &accounts, "").unwrap().name, name);
            turn(&mut s, Target::Screen, &ids);
        }
    }

    #[test]
    fn resetting_one_widget_leaves_the_other_alone() {
        let mut s = state(json!({"widget_meters": {"claude-1:5시간": false}, "mode": "time", "screenWidgetMode": "both", "screenWidgetInk": "brand"}));
        reset(&mut s, Target::Bar);
        assert_eq!((shown(&s, GRAPHS[0]), s.pref_str("mode", "percent"), s.pref_str("screenWidgetMode", "percent")), ([true, false], "percent".into(), "both".into()));
        s.set_pref("mode", json!("time"));
        reset(&mut s, Target::Screen);
        assert_eq!((shown(&s, GRAPHS[0]), s.pref_str("mode", "percent"), s.pref_str("screenWidgetMode", "percent")), ([true, true], "time".into(), "percent".into()));
        assert_eq!(s.pref_str("screenWidgetInk", "plain"), "plain");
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
