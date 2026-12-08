//! 작업 표시줄 위젯을 표시할 모니터. 저장 값 "monitor": "primary" | "all" | 장치 이름 | 장치 이름 목록(둘 이상)

use crate::config::State;
use serde_json::{json, Value};

pub fn pref(state: &State) -> Value {
    state.0.get("prefs").and_then(|p| p.get("monitor")).and_then(checked).unwrap_or_else(|| json!("primary"))
}

/// 저장할 수 있는 값으로 정리 (빈 값·잘못된 값은 None, 이름 하나뿐인 목록은 그 이름만)
pub fn checked(value: &Value) -> Option<Value> {
    if let Some(list) = value.as_array() {
        let mut names: Vec<&str> = Vec::new();
        for name in list.iter().filter_map(Value::as_str).filter(|n| !n.is_empty()) {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                names.push(name);
            }
        }
        return match names[..] {
            [] => None,
            [one] => Some(json!(one)),
            _ => Some(json!(names)),
        };
    }
    value.as_str().filter(|s| !s.is_empty()).map(|s| json!(s))
}

/// 직접 고른 장치 이름 (주 모니터·모든 모니터면 없음)
pub fn names(pref: &Value) -> Vec<&str> {
    match pref.as_array() {
        Some(list) => list.iter().filter_map(Value::as_str).collect(),
        None => pref.as_str().filter(|s| !matches!(*s, "primary" | "all")).into_iter().collect(),
    }
}

/// 연결된 모니터(장치 이름, 주 모니터인지)마다 위젯을 표시할지. 고른 모니터가 하나도 없으면 주 모니터
pub fn shown(pref: &Value, monitors: &[(&str, bool)]) -> Vec<bool> {
    let names = names(pref);
    let all = pref.as_str() == Some("all");
    let on: Vec<bool> = monitors.iter().map(|(id, _)| all || names.iter().any(|n| n.eq_ignore_ascii_case(id))).collect();
    if on.contains(&true) { on } else { monitors.iter().map(|m| m.1).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_monitors_can_be_chosen() {
        let connected = [("D1", true), ("D2", false), ("D3", false)];
        let at = |pref: Value| shown(&pref, &connected);
        assert_eq!(at(json!("primary")), [true, false, false]);
        assert_eq!(at(json!("all")), [true, true, true]);
        assert_eq!(at(json!("d2")), [false, true, false]);
        assert_eq!(at(json!(["D2", "D3"])), [false, true, true]);
        assert_eq!(at(json!(["D3", "D9"])), [false, false, true], "빠진 모니터는 건너뜀");
        assert_eq!(at(json!(["D8", "D9"])), [true, false, false], "모두 빠지면 주 모니터");
    }

    #[test]
    fn only_usable_values_are_saved() {
        assert_eq!(checked(&json!(["D2", "", "d2"])), Some(json!("D2")));
        assert_eq!(checked(&json!(["D2", "D1"])), Some(json!(["D2", "D1"])));
        for bad in [json!([]), json!(""), json!(3), Value::Null] {
            assert_eq!(checked(&bad), None);
        }
        assert_eq!(pref(&State(json!({"prefs": {"monitor": 1}}).as_object().unwrap().clone())), "primary");
    }
}
