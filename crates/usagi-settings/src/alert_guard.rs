//! 알림 삭제 확인: 계정마다 한 번 확인하면 5분 동안 그 계정의 기존 알림은 바로 삭제.
//! 이번 설정 창에서 새로 만든 알림은 그동안에도 늘 확인 (실수로 만든 직후 지우는 것과 구분하지 않음)
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// 확인 뒤 바로 삭제되는 시간
pub const GRACE: Duration = Duration::from_secs(300);

/// 알림 하나: 그래프 기준 알림(종류 0 % / 1 리셋 전, 저장된 값) 또는 복합 알림(규칙 번호)
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AlertToken {
    Threshold { key: String, kind: i32, value: i32 },
    Rule { key: String, id: i32 },
}

impl AlertToken {
    pub fn key(&self) -> &str {
        match self {
            Self::Threshold { key, .. } | Self::Rule { key, .. } => key,
        }
    }
}

/// 그래프 키 "<계정>:<그래프>"의 계정
pub fn account_of(key: &str) -> &str {
    key.split_once(':').map_or(key, |(account, _)| account)
}

/// 확인을 기다리는 삭제
#[derive(Clone, Debug, PartialEq)]
pub struct PendingAlertDelete {
    pub message: Value,
    pub account: String,
    pub token: AlertToken,
}

#[derive(Debug, PartialEq)]
pub enum Decision {
    /// 바로 보낼 삭제 명령
    Now(Value),
    /// 확인 창을 띄움 (보류됨)
    Confirm,
}

#[derive(Default)]
struct PendingRules {
    known: HashSet<i32>,
    waiting: usize,
}

#[derive(Default)]
pub struct AlertDeleteGuard {
    grace_until: HashMap<String, Instant>,
    fresh: HashSet<AlertToken>,
    /// 새 복합 알림을 저장한 그래프: 이미 본 규칙 번호들과 아직 상태에 나타나지 않은 새 알림 수
    new_rules: HashMap<String, PendingRules>,
    pending: Option<PendingAlertDelete>,
}

impl AlertDeleteGuard {
    /// 알림 추가 (이번 창에서 새로 만듦)
    pub fn added(&mut self, token: AlertToken) {
        self.fresh.insert(token);
    }

    /// 알림 값 바꾸기: 새로 만든 알림이면 새 값도 새 알림. 기존 알림이면 그대로 둠.
    /// `target_exists`(새 값이 이미 켜짐·꺼짐 목록에 있음)면 본체가 중복으로 거절하므로 기존/신규 표시를 모두 그대로 둠
    pub fn replaced(&mut self, old: &AlertToken, new: AlertToken, target_exists: bool) {
        if *old != new && !target_exists && self.fresh.remove(old) {
            self.fresh.insert(new);
        }
    }

    /// 새 복합 알림 저장: 처음이면 그때 그 그래프에 있던 규칙 번호를 적어 두고, 기다리는 수를 하나 늘림
    pub fn rule_saved(&mut self, key: &str, existing: impl IntoIterator<Item = i32>) {
        let entry = self.new_rules.entry(key.to_owned()).or_insert_with(|| PendingRules { known: existing.into_iter().collect(), waiting: 0 });
        entry.waiting += 1;
    }

    /// 상태를 받음: 새 복합 알림을 기다리던 그래프에 새 번호가 생겼으면 그 규칙을 새 알림으로 (기다리는 수만큼)
    pub fn observe_rules(&mut self, key: &str, ids: &[i32]) {
        let Some(entry) = self.new_rules.get_mut(key) else { return };
        let added: Vec<i32> = ids.iter().copied().filter(|id| !entry.known.contains(id)).collect();
        if added.is_empty() {
            return;
        }
        entry.known.extend(&added);
        entry.waiting = entry.waiting.saturating_sub(added.len());
        if entry.waiting == 0 {
            self.new_rules.remove(key);
        }
        for id in added {
            self.fresh.insert(AlertToken::Rule { key: key.to_owned(), id });
        }
    }

    pub fn is_fresh(&self, token: &AlertToken) -> bool {
        self.fresh.contains(token)
    }

    /// 삭제 요청: 기존 알림이고 그 계정이 유예 중이면 바로, 아니면 확인을 기다림
    pub fn request(&mut self, token: AlertToken, message: Value, now: Instant) -> Decision {
        let account = account_of(token.key()).to_owned();
        let in_grace = self.grace_until.get(&account).is_some_and(|until| now < *until);
        if in_grace && !self.is_fresh(&token) {
            self.pending = None;
            return Decision::Now(message);
        }
        self.pending = Some(PendingAlertDelete { message, account, token });
        Decision::Confirm
    }

    /// 확인 창 [삭제]: 보낼 명령. 그 계정은 지금부터 5분 유예
    pub fn confirm(&mut self, now: Instant) -> Option<Value> {
        let pending = self.pending.take()?;
        self.fresh.remove(&pending.token);
        self.grace_until.insert(pending.account, now + GRACE);
        Some(pending.message)
    }

    /// 확인 창 [취소]: 보류한 삭제를 버림 (유예 없음)
    pub fn cancel(&mut self) {
        self.pending = None;
    }

    #[cfg(test)]
    pub fn pending(&self) -> Option<&PendingAlertDelete> {
        self.pending.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pct(key: &str, value: i32) -> AlertToken {
        AlertToken::Threshold { key: key.into(), kind: 0, value }
    }

    fn delete(guard: &mut AlertDeleteGuard, token: AlertToken, now: Instant) -> Decision {
        let message = json!({"cmd":"threshold","op":"delete","key":token.key(),"old":0});
        guard.request(token, message, now)
    }

    #[test]
    fn account_comes_before_the_first_colon() {
        assert_eq!(account_of("claude-1:5h"), "claude-1");
        assert_eq!(account_of("a:b:c"), "a");
        assert_eq!(account_of("plain"), "plain");
    }

    #[test]
    fn first_delete_asks_and_confirming_grants_grace_to_that_account_only() {
        let (mut g, t0) = (AlertDeleteGuard::default(), Instant::now());
        assert_eq!(delete(&mut g, pct("A:5h", 80), t0), Decision::Confirm);
        assert_eq!(g.pending().map(|p| p.account.as_str()), Some("A"));
        let sent = g.confirm(t0).expect("보류한 삭제");
        assert_eq!(sent["key"], "A:5h");
        assert!(g.pending().is_none());
        assert_eq!(delete(&mut g, pct("B:5h", 80), t0 + Duration::from_secs(1)), Decision::Confirm, "다른 계정은 따로");
    }

    #[test]
    fn existing_alerts_delete_directly_within_five_minutes_then_ask_again() {
        let (mut g, t0) = (AlertDeleteGuard::default(), Instant::now());
        delete(&mut g, pct("A:5h", 80), t0);
        g.confirm(t0);
        let at = t0 + Duration::from_secs(299);
        assert!(matches!(delete(&mut g, pct("A:7d", 50), at), Decision::Now(m) if m["key"] == "A:7d"));
        assert!(g.pending().is_none());
        // 다른 그래프의 복합 알림도 같은 계정이면 바로
        let rule = AlertToken::Rule { key: "A:7d".into(), id: 3 };
        assert!(matches!(g.request(rule, json!({}), at), Decision::Now(_)));
        // 5분이 지나면 다시 확인
        assert_eq!(delete(&mut g, pct("A:5h", 90), t0 + GRACE), Decision::Confirm);
        assert_eq!(delete(&mut g, pct("A:5h", 90), t0 + Duration::from_secs(900)), Decision::Confirm);
    }

    #[test]
    fn new_alerts_still_ask_during_grace() {
        let (mut g, t0) = (AlertDeleteGuard::default(), Instant::now());
        delete(&mut g, pct("A:5h", 80), t0);
        g.confirm(t0);
        let at = t0 + Duration::from_secs(10);
        // 새로 만든 기준 알림
        g.added(pct("A:5h", 60));
        assert_eq!(delete(&mut g, pct("A:5h", 60), at), Decision::Confirm);
        g.cancel();
        // 새 복합 알림: 저장할 때 있던 번호 1, 다음 상태에서 생긴 번호 2
        g.rule_saved("A:5h", [1]);
        g.observe_rules("A:5h", &[1]);
        g.observe_rules("A:5h", &[1, 2]);
        assert!(g.is_fresh(&AlertToken::Rule { key: "A:5h".into(), id: 2 }));
        assert!(!g.is_fresh(&AlertToken::Rule { key: "A:5h".into(), id: 1 }));
        assert_eq!(g.request(AlertToken::Rule { key: "A:5h".into(), id: 2 }, json!({}), at), Decision::Confirm);
        assert!(matches!(g.request(AlertToken::Rule { key: "A:5h".into(), id: 1 }, json!({}), at), Decision::Now(_)));
        // 기존 기준 알림은 그대로 바로
        assert!(matches!(delete(&mut g, pct("A:5h", 90), at), Decision::Now(_)));
        // 새 알림도 확인하고 지우면 더는 새 알림이 아님
        delete(&mut g, pct("A:5h", 60), at);
        g.confirm(at);
        assert!(!g.is_fresh(&pct("A:5h", 60)));
    }

    #[test]
    fn editing_keeps_new_and_existing_alerts_as_they_were() {
        let mut g = AlertDeleteGuard::default();
        g.added(pct("A:5h", 60));
        g.replaced(&pct("A:5h", 60), pct("A:5h", 70), false);
        assert!(g.is_fresh(&pct("A:5h", 70)));
        assert!(!g.is_fresh(&pct("A:5h", 60)));
        g.replaced(&pct("A:5h", 80), pct("A:5h", 85), false);
        assert!(!g.is_fresh(&pct("A:5h", 85)));
        g.replaced(&pct("A:5h", 70), pct("A:5h", 70), true);
        assert!(g.is_fresh(&pct("A:5h", 70)), "같은 값은 그대로");
    }

    #[test]
    fn a_rejected_duplicate_replace_keeps_both_sides_unchanged() {
        let mut g = AlertDeleteGuard::default();
        g.added(pct("A:5h", 60));
        // 기존 80을 이미 있는 새 알림 60으로 바꾸려 함: 본체가 중복으로 거절하므로 60은 여전히 새 알림
        g.replaced(&pct("A:5h", 80), pct("A:5h", 60), true);
        assert!(g.is_fresh(&pct("A:5h", 60)));
        assert!(!g.is_fresh(&pct("A:5h", 80)));
        // 역방향: 새 알림 60을 이미 있는 기존 알림 80으로 바꾸려 함: 본체가 중복으로 거절하므로 60이 그대로 남아 새 알림 유지
        g.replaced(&pct("A:5h", 60), pct("A:5h", 80), true);
        assert!(g.is_fresh(&pct("A:5h", 60)));
        assert!(!g.is_fresh(&pct("A:5h", 80)));
        // 새 알림 60을 이미 있는 새 알림 70으로: 둘 다 새 알림으로 남음
        g.added(pct("A:5h", 70));
        g.replaced(&pct("A:5h", 60), pct("A:5h", 70), true);
        assert!(g.is_fresh(&pct("A:5h", 60)));
        assert!(g.is_fresh(&pct("A:5h", 70)));
    }

    #[test]
    fn two_new_compound_rules_in_flight_are_both_fresh_across_two_state_pushes() {
        let mut g = AlertDeleteGuard::default();
        let rule = |id| AlertToken::Rule { key: "A:5h".into(), id };
        g.rule_saved("A:5h", [1]);
        g.rule_saved("A:5h", [1]);
        // 첫 상태에는 하나만, 다음 상태에 둘째
        g.observe_rules("A:5h", &[1, 2]);
        assert!(g.is_fresh(&rule(2)));
        g.observe_rules("A:5h", &[1, 2, 3]);
        assert!(g.is_fresh(&rule(3)));
        assert!(!g.is_fresh(&rule(1)));
        // 다 나타난 뒤에는 더 기다리지 않음 (다른 창에서 생긴 규칙은 새 알림이 아님)
        g.observe_rules("A:5h", &[1, 2, 3, 4]);
        assert!(!g.is_fresh(&rule(4)));
    }

    #[test]
    fn cancelling_does_not_grant_grace() {
        let (mut g, t0) = (AlertDeleteGuard::default(), Instant::now());
        assert_eq!(delete(&mut g, pct("A:5h", 80), t0), Decision::Confirm);
        g.cancel();
        assert!(g.pending().is_none());
        assert_eq!(g.confirm(t0), None, "취소 뒤에는 보낼 것이 없음");
        assert_eq!(delete(&mut g, pct("A:5h", 80), t0 + Duration::from_secs(1)), Decision::Confirm);
    }
}
