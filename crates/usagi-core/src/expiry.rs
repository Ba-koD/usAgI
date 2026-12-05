//! 만료 알림: 계정별·종류별(로그인, 리필권, 쿠폰, 구독 기간) 켜기·끄기와 알림 시점(며칠 전).
//!
//! 저장: `state["expiry"][계정 ID][종류] = {"on": bool, "days": 1~14}`.
//! 저장된 값이 없으면 예전 설정(로그인 만료 알림, 리필권·쿠폰 알림과 계정별 규칙)에서 기본값을 읽음.
//! 전체 켜기·끄기는 `prefs.expiryNotify`.

use crate::config::State;
use serde_json::{json, Value};

/// 알림 시점 범위 (끝나기 1~14일 전)
pub const MAX_DAYS: u32 = 14;
/// 예전 로그인 만료 경고 시점 (끝나기 3일 전)
const LOGIN_DAYS: u32 = crate::login::SIGN_IN_WARNING_DAYS as u32;
/// 구독 기간 기본 시점
const SUBSCRIPTION_DAYS: u32 = 3;
/// 예전 리필권·쿠폰 알림 기본 시점 (만료 몇 분 전)
const LEGACY_REFILL_LEAD_MIN: f64 = 24.0 * 60.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Login,
    Refill,
    Coupon,
    Subscription,
}

impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Refill => "refill",
            Self::Coupon => "coupon",
            Self::Subscription => "subscription",
        }
    }

    pub fn of(key: &str) -> Option<Self> {
        [Self::Login, Self::Refill, Self::Coupon, Self::Subscription].into_iter().find(|k| k.key() == key)
    }

    /// 계정 종류에 있는 만료 항목.
    /// Claude: 로그인·리필권(한도 리셋권)·쿠폰, Codex: 로그인·리필권·구독 기간. Antigravity는 만료 정보 없음
    pub fn for_provider(provider: &str) -> &'static [Kind] {
        match provider {
            "claude" => &[Self::Login, Self::Refill, Self::Coupon],
            "codex" => &[Self::Login, Self::Refill, Self::Subscription],
            _ => &[],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    pub on: bool,
    /// 끝나기 며칠 전에 알릴지
    pub days: u32,
}

impl Rule {
    /// 지금 알릴 때인지: 켜져 있고, 아직 끝나지 않았고, 정한 날 수 안쪽
    pub fn due(self, ends_at: f64, now: f64) -> bool {
        self.on && now < ends_at && ends_at - now <= f64::from(self.days) * crate::time::DAY
    }
}

fn clamp_days(v: f64) -> Option<u32> {
    v.is_finite().then(|| v.round().clamp(1.0, f64::from(MAX_DAYS)) as u32)
}

/// 전체 만료 알림. 설정이 없으면 예전 로그인·리필권 알림 중 하나라도 켜져 있었는지 (로그인 알림은 기본 켜짐)
pub fn enabled(state: &State) -> bool {
    match state.0.get("prefs").and_then(|p| p.get("expiryNotify")).and_then(Value::as_bool) {
        Some(on) => on,
        None => state.pref_bool("loginNotify", true) || state.pref_bool("refillNotify", false),
    }
}

/// 예전 리필권·쿠폰 알림 (켜짐, 며칠 전): 계정별 규칙 → 전체 설정. 한 번도 정하지 않았으면 켜짐, 하루 전
fn legacy_refill(state: &State, account_id: &str) -> (bool, u32) {
    let prefs = state.0.get("prefs");
    let on = prefs.and_then(|p| p.get("refillNotify")).and_then(Value::as_bool);
    let lead = prefs.and_then(|p| p.get("refillLead")).and_then(Value::as_f64);
    let rule = state.0.get("refill_rules").and_then(|r| r.get(account_id));
    let on = rule.and_then(|r| r.get("on")).and_then(Value::as_bool).or(on).unwrap_or(true);
    let lead = rule.and_then(|r| r.get("lead")).and_then(Value::as_f64).or(lead).unwrap_or(LEGACY_REFILL_LEAD_MIN);
    // 분 → 일 (올림): 예전 시점보다 늦게 알리지 않게
    (on, clamp_days((lead / (24.0 * 60.0)).ceil()).unwrap_or(1))
}

/// 계정 한 종류의 만료 알림 설정
pub fn rule(state: &State, account_id: &str, kind: Kind) -> Rule {
    let (on, days) = match kind {
        Kind::Login => (state.pref_bool("loginNotify", true), LOGIN_DAYS),
        Kind::Refill | Kind::Coupon => legacy_refill(state, account_id),
        Kind::Subscription => (true, SUBSCRIPTION_DAYS),
    };
    let saved = state.0.get("expiry").and_then(|e| e.get(account_id)).and_then(|a| a.get(kind.key()));
    Rule {
        on: saved.and_then(|s| s.get("on")).and_then(Value::as_bool).unwrap_or(on),
        days: saved.and_then(|s| s.get("days")).and_then(Value::as_f64).and_then(clamp_days).unwrap_or(days),
    }
}

/// 계정 한 종류의 만료 알림 저장 (시점은 1~14일로 맞춤)
pub fn set(state: &mut State, account_id: &str, kind: Kind, on: bool, days: f64) {
    let days = clamp_days(days).unwrap_or_else(|| rule(state, account_id, kind).days);
    let all = state.0.entry("expiry").or_insert_with(|| json!({}));
    if !all.is_object() {
        *all = json!({});
    }
    let Some(all) = all.as_object_mut() else { return };
    let account = all.entry(account_id.to_string()).or_insert_with(|| json!({}));
    if !account.is_object() {
        *account = json!({});
    }
    if let Some(account) = account.as_object_mut() {
        account.insert(kind.key().into(), json!({"on": on, "days": days}));
    }
}

/// 계정을 지울 때 함께 지움
pub fn forget(state: &mut State, account_id: &str) {
    if let Some(all) = state.0.get_mut("expiry").and_then(Value::as_object_mut) {
        all.remove(account_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(v: Value) -> State {
        let mut st = State::default();
        if let Value::Object(map) = v {
            st.0 = map;
        }
        st
    }

    #[test]
    fn defaults_come_from_the_old_settings() {
        // 처음 설치: 모두 켜짐, 로그인·구독 3일 전, 리필권·쿠폰 하루 전
        let fresh = State::default();
        assert!(enabled(&fresh));
        assert_eq!(rule(&fresh, "codex-1", Kind::Login), Rule { on: true, days: 3 });
        assert_eq!(rule(&fresh, "codex-1", Kind::Refill), Rule { on: true, days: 1 });
        assert_eq!(rule(&fresh, "claude-1", Kind::Coupon), Rule { on: true, days: 1 });
        assert_eq!(rule(&fresh, "codex-1", Kind::Subscription), Rule { on: true, days: 3 });
        // 예전에 로그인 알림을 끄고 리필권 알림을 90분 전으로 켰으면 그대로 (분은 일로 올림)
        let old = state(json!({"prefs": {"loginNotify": false, "refillNotify": true, "refillLead": 90}}));
        assert!(enabled(&old));
        assert!(!rule(&old, "codex-1", Kind::Login).on);
        assert_eq!(rule(&old, "codex-1", Kind::Refill), Rule { on: true, days: 1 });
        // 계정별 규칙이 전체 설정보다 먼저, 이틀 반은 3일
        let per = state(json!({"prefs": {"refillNotify": false}, "refill_rules": {"codex-2": {"on": true, "lead": 3600}}}));
        assert_eq!(rule(&per, "codex-2", Kind::Refill), Rule { on: true, days: 3 });
        assert!(!rule(&per, "codex-1", Kind::Refill).on);
        // 둘 다 꺼 뒀으면 전체 만료 알림도 꺼진 채로 시작
        assert!(!enabled(&state(json!({"prefs": {"loginNotify": false, "refillNotify": false}}))));
        assert!(!enabled(&state(json!({"prefs": {"expiryNotify": false, "loginNotify": true}}))));
    }

    #[test]
    fn saved_rules_win_and_days_stay_in_range() {
        let mut st = state(json!({"prefs": {"loginNotify": false}}));
        set(&mut st, "codex-1", Kind::Login, true, 30.0);
        set(&mut st, "codex-1", Kind::Subscription, false, 0.2);
        assert_eq!(rule(&st, "codex-1", Kind::Login), Rule { on: true, days: MAX_DAYS });
        assert_eq!(rule(&st, "codex-1", Kind::Subscription), Rule { on: false, days: 1 });
        assert!(!rule(&st, "codex-2", Kind::Login).on, "다른 계정은 그대로");
        set(&mut st, "codex-1", Kind::Refill, false, f64::NAN);
        assert_eq!(rule(&st, "codex-1", Kind::Refill), Rule { on: false, days: 1 }, "잘못된 시점은 지금 값 유지");
        forget(&mut st, "codex-1");
        assert!(!rule(&st, "codex-1", Kind::Login).on);
    }

    #[test]
    fn due_only_inside_the_lead_and_before_the_end() {
        let day = crate::time::DAY;
        let r = Rule { on: true, days: 3 };
        assert!(!r.due(10.0 * day, 6.0 * day), "4일 남음");
        assert!(r.due(10.0 * day, 7.0 * day), "정확히 3일 남음");
        assert!(!r.due(10.0 * day, 10.0 * day), "이미 끝남");
        assert!(!Rule { on: false, days: 3 }.due(10.0 * day, 9.0 * day));
        assert_eq!(Kind::for_provider("antigravity"), &[] as &[Kind]);
        assert_eq!(Kind::of("subscription"), Some(Kind::Subscription));
        assert_eq!(Kind::of("nap"), None);
    }
}
