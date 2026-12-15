//! 사용자가 누른 "지금 확인"·"새로고침": 시간 간격을 두고 받는 부가 정보(Claude 쿠폰·잔액, Codex 구독 기간)도
//! 그 확인에서 다시 받음. 요청 제한(429)을 피하려고 직전 조회가 정해진 간격(`min_gap`) 안이면 다시 받지 않음

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// 바로 확인을 눌러도 같은 부가 조회를 다시 보내지 않는 기본 간격
pub(crate) const MIN_GAP_SECS: f64 = 60.0;

/// 계정(사용량 키)별 마지막으로 바로 확인을 누른 시각
static REQUESTED: LazyLock<Mutex<HashMap<String, f64>>> = LazyLock::new(Mutex::default);

/// 이 계정의 바로 확인 요청 기록 (사용량 확인을 시작할 때)
pub(crate) fn request(key: &str, now: f64) {
    REQUESTED.lock().unwrap_or_else(|e| e.into_inner()).insert(key.to_owned(), now);
}

fn requested(key: &str) -> Option<f64> {
    REQUESTED.lock().unwrap_or_else(|e| e.into_inner()).get(key).copied()
}

/// 부가 조회를 지금 보낼지: 처음이거나, 간격(`interval`)이 지났거나(시계가 뒤로 간 경우 포함),
/// 직전 조회 뒤에 바로 확인을 눌렀고 직전 조회에서 `min_gap`이 지났을 때
pub(crate) fn due(key: &str, last: Option<f64>, interval: f64, min_gap: f64, now: f64) -> bool {
    let Some(last) = last else { return true };
    let gap = now - last;
    if !(0.0..interval).contains(&gap) {
        return true;
    }
    gap >= min_gap && requested(key).is_some_and(|at| at > last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_check_refetches_once_and_never_within_a_minute() {
        let key = "manual-check-test-1";
        let hour = 3600.0;
        // 처음, 간격이 지남, 시계가 뒤로 감
        assert!(due(key, None, hour, MIN_GAP_SECS, 1000.0));
        assert!(due(key, Some(1000.0), hour, MIN_GAP_SECS, 1000.0 + hour));
        assert!(due(key, Some(1000.0), hour, MIN_GAP_SECS, 999.0));
        // 누르지 않았으면 간격 안에서는 다시 받지 않음
        assert!(!due(key, Some(1000.0), hour, MIN_GAP_SECS, 1000.0 + 600.0));
        // 직전 조회 1분 안에 누르면 다시 받지 않음 (요청 제한 보호)
        request(key, 1030.0);
        assert!(!due(key, Some(1000.0), hour, MIN_GAP_SECS, 1030.0));
        assert!(!due(key, Some(1000.0), hour, MIN_GAP_SECS, 1000.0 + MIN_GAP_SECS - 1.0));
        // 1분이 지나면 이번 요청으로 다시 받음
        assert!(due(key, Some(1000.0), hour, MIN_GAP_SECS, 1000.0 + MIN_GAP_SECS));
        // 받은 뒤에는 같은 요청으로 또 받지 않음
        assert!(!due(key, Some(1100.0), hour, MIN_GAP_SECS, 1300.0));
        // 다른 계정의 요청은 영향 없음
        assert!(!due("manual-check-test-2", Some(1000.0), hour, MIN_GAP_SECS, 1300.0));
        // 더 긴 간격을 두는 조회는 그 간격이 지나야 다시 받음
        request("manual-check-test-3", 1100.0);
        assert!(!due("manual-check-test-3", Some(1000.0), hour, 300.0, 1100.0));
        assert!(due("manual-check-test-3", Some(1000.0), hour, 300.0, 1300.0));
    }
}
