//! 그래프마다 지금 속도로 언제 다 쓰는지. 최근에 오른 속도, 기록이 모자라면 이번 기간의 평균 속도

use crate::engine::{alert_key, reset_lead_max, Meter, Snapshot};
use crate::texts;
use crate::tracker::{forecast_from, ForecastKind, Reading};
use std::collections::HashMap;

const HOUR: f64 = 3600.0;
/// 기간이 막 시작했을 때의 평균 속도는 믿지 않음
const MIN_ELAPSED: f64 = 600.0;

/// 그래프("계정:라벨")마다 최근 8시간의 사용량
#[derive(Default)]
pub(crate) struct Paces(HashMap<String, Vec<Reading>>);

impl Paces {
    pub fn note(&mut self, snap: &Snapshot) {
        for p in &snap.providers {
            let at = p.updated_at.unwrap_or(snap.now);
            for m in p.meters.iter().filter(|m| m.exact) {
                let list = self.0.entry(alert_key(&p.account_id, &m.label)).or_default();
                list.retain(|r| r.at > snap.now - 8.0 * HOUR);
                let last = list.last().copied();
                if last.is_some_and(|r| r.at >= at) {
                    continue;
                }
                // 서버가 주는 리셋 시각은 몇 초씩 흔들림
                let reset = last.and_then(|r| r.reset).filter(|old| m.resets_at.is_some_and(|new| (new - old).abs() < 120.0)).or(m.resets_at);
                // 자주 들어오는 값은 1분에 하나만 남김
                if let [.., before, _] = list[..] {
                    if at - before.at < 60.0 {
                        list.pop();
                    }
                }
                list.push(Reading { at, ratio: m.ratio, reset });
            }
        }
        self.0.retain(|key, _| snap.providers.iter().any(|p| key.split_once(':').is_some_and(|(id, _)| id == p.account_id)));
    }

    /// (한 줄, 리셋 전에 다 쓰는지). 다 썼거나 아직 알 수 없으면 None
    pub fn line(&self, key: &str, meter: &Meter, now: f64) -> Option<(String, bool)> {
        let window = f64::from(reset_lead_max(key)) * 60.0;
        let list = self.0.get(key).filter(|_| meter.exact)?;
        let last = *list.last()?;
        let recent = forecast_from(list, ForecastKind::Session, (window / 5.0).min(6.0 * HOUR), now);
        let forecast = recent.or_else(|| {
            let start = Reading { at: last.reset? - window, ratio: 0.0, reset: last.reset };
            (last.at - start.at > MIN_ELAPSED).then(|| forecast_from(&[start, last], ForecastKind::Session, window, now)).flatten()
        })?;
        Some(if forecast.safe {
            (crate::tr!("이 속도면 리셋까지 여유", "At this pace, lasts until reset").into(), false)
        } else if forecast.at - now < 60.0 {
            (crate::tr!("곧 소진", "Runs out soon").into(), true)
        } else {
            (crate::tr!(format!("이 속도면 {}에 소진", texts::fmt_clock(forecast.at, now)), format!("At this pace, runs out {}", texts::when_en(forecast.at, now))), true)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_795_000_000.0;

    #[test]
    fn a_graph_tells_when_it_runs_out() {
        let meter = |ratio| Meter { label: "5시간".into(), ratio, resets_at: Some(NOW + 2.0 * HOUR), exact: true, missing: false };
        let line = |readings: &[(f64, f64)]| {
            let list = readings.iter().map(|(ago, ratio)| Reading { at: NOW - ago, ratio: *ratio, reset: Some(NOW + 2.0 * HOUR) }).collect();
            Paces(HashMap::from([("a:5시간".into(), list)])).line("a:5시간", &meter(readings[readings.len() - 1].1), NOW)
        };
        // 기록이 하나뿐이면 3시간 동안의 평균 속도
        assert!(line(&[(0.0, 0.9)]).unwrap().1);
        assert!(!line(&[(0.0, 0.3)]).unwrap().1);
        // 최근 한 시간의 속도가 먼저
        let (text, soon) = line(&[(3000.0, 0.1), (0.0, 0.6)]).unwrap();
        assert!(soon && text.contains(&texts::fmt_clock(NOW + 2400.0, NOW)), "{text}");
        assert!(!line(&[(3000.0, 0.9), (0.0, 0.9)]).unwrap().1, "쓰지 않는 중");
        assert_eq!(line(&[(0.0, 1.0)]), None, "다 썼으면 예상하지 않음");
        assert_eq!(Paces::default().line("a:5시간", &meter(0.5), NOW), None);
    }
}
