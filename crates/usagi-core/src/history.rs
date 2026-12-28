//! 사용량 기록 (설정 폴더의 `history.jsonl`). 사용자가 켰을 때만 (`prefs.history`, 기본 꺼짐).
//!
//! - 남기는 것: 시각, 계정 번호(`claude-1`), 그래프 이름, 사용률(0~1), 리셋 시각만.
//!   이메일·이름·조직 ID·토큰·파일 경로는 남기지 않음 (계정 이름은 화면에 그릴 때 계정 목록에서 붙임)
//! - 그래프 이름은 짧은 `[이름 ]창` 모양만: "5시간"·"주간"·"Fable 주간"·"Claude·GPT 5시간".
//!   모델·묶음 이름은 공급자가 준 글자라 알려진 모델 계열·등급 낱말과 버전 번호로만 된 이름만 받고
//!   ("Opus 4.5", "gemini-pro"), 아니면 그 그래프는 저장하지 않음 (사람 이름·주소 같은 글자가 남지 않게)
//! - 꺼져 있으면 새 값을 적지 않음. 켠 적이 없어 파일이 없으면 파일 크기 확인 말고는 읽지도 쓰지도 않음
//!   (설정 창이 열려 있을 때, 그리고 6시간마다 한 번). 켰다가 끈 뒤 남은 파일은 6시간마다 한 번 선택한 보관 기간이 지난 값을
//!   지우고 줄임 ([`Recorder::prune_if_due`], 남는 줄이 없으면 파일을 지움)
//! - 저장하는 때: 그래프마다 첫 값, 새 창(리셋 시각이 2분 넘게 바뀜), 0.5%p 이상 변화, 15분 경과.
//!   같은 그래프는 1분에 한 번까지 (새 창은 바로). 받은 시각(값을 확인한 시각) 기준이라 같은 값을 다시 적지 않음
//! - 한 줄씩 덧붙여 쓰고, 6시간마다(또는 256 KB 늘면) 정리해 새 파일로 바꿈:
//!   이틀까지 원본, 30일까지 시간별 최저·첫 최고·마지막 값, 그 뒤는 날짜별 세 값만 남김. 선택한 보관 기간 뒤 값은 삭제
//! - 화면용으로 읽을 때는 보관 설정에 따라 파일 끝 4~32 MiB까지만 (깨진 줄은 건너뜀). 정리할 때와 계정을 지울 때는 파일 전체를 한 줄씩 훑음
//!   (정리가 끝부분만 보고 다시 쓰면 앞부분의 값이 사라지므로)
//! - 마일스톤 줄(`"kind":"event"`): 리필권 사용(장 수), 쿠폰 사용·크레딧 사용(금액, 세 글자 통화 코드)만.
//!   직전 스냅숏과 비교해 줄어든 것만 (만료로 줄어든 것은 빼고). 쿠폰 이름·이메일 같은 글자는 저장하지 않음

use crate::accounts::Account;
use crate::config::State;
use crate::engine::{ProviderView, Snapshot};
use crate::texts;
use crate::time::{self, DAY, HOUR, MINUTE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const FILE: &str = "history.jsonl";
/// 보관 기간
pub const KEEP_SECS: f64 = 30.0 * DAY;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Retention {
    #[default]
    Days30,
    Days90,
    Year1,
    Unlimited,
}

impl Retention {
    pub fn of(key: &str) -> Option<Self> {
        match key {
            "30d" => Some(Self::Days30),
            "90d" => Some(Self::Days90),
            "1y" => Some(Self::Year1),
            "all" => Some(Self::Unlimited),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self { Self::Days30 => "30d", Self::Days90 => "90d", Self::Year1 => "1y", Self::Unlimited => "all" }
    }

    pub fn seconds(self) -> Option<f64> {
        match self { Self::Days30 => Some(30.0 * DAY), Self::Days90 => Some(90.0 * DAY), Self::Year1 => Some(365.0 * DAY), Self::Unlimited => None }
    }

    fn max_points(self) -> usize {
        match self { Self::Days30 => 16_000, Self::Days90 => 32_000, Self::Year1 => 64_000, Self::Unlimited => 200_000 }
    }

    fn max_read(self) -> u64 {
        (match self { Self::Days30 => 4, Self::Days90 => 8, Self::Year1 => 16, Self::Unlimited => 32 }) * 1024 * 1024
    }

    fn max_events(self) -> usize {
        match self { Self::Days30 => 2_000, Self::Days90 => 4_000, Self::Year1 => 8_000, Self::Unlimited => 20_000 }
    }

    fn oldest(self, now: f64) -> f64 { self.seconds().map_or(f64::NEG_INFINITY, |s| now - s) }
}
/// 이 기간 안의 값은 받은 그대로, 그 전은 시간마다 하나로 줄임
const RAW_SECS: f64 = 2.0 * DAY;
/// 값이 그대로여도 이만큼 지나면 다시 적음 (그 시간에도 값을 확인했다는 기록)
pub const HEARTBEAT_SECS: f64 = 15.0 * MINUTE;
/// 같은 그래프를 다시 적기까지 최소 간격 (새 창은 예외)
const MIN_GAP_SECS: f64 = 55.0;
/// 이만큼 바뀌면 다시 적음 (0.5%p)
pub const MIN_STEP: f64 = 0.005;
/// 리셋 시각이 이 안에서 흔들리면 같은 창
pub const SAME_WINDOW_SECS: f64 = 120.0;
/// 새 창을 본 직후 옛 창의 값이 섞여 오면 이만큼 동안은 적지 않음 (잘못 본 새 창에 계속 막히지 않게 잠깐만)
const STALE_WINDOW_SECS: f64 = 10.0 * MINUTE;
/// 계정의 마지막 값보다 이만큼 넘게 앞에서 끊긴 그래프는 공급자가 더 주지 않는 그래프 (기본 그래프로 고르지 않음).
/// 같은 확인에서 오는 그래프는 15분마다 저장되고, 2일이 지난 기록은 시간마다 마지막 값만 남으므로 1시간
const CURRENT_METER_SECS: f64 = HOUR;
/// 한 값이 다음 값 없이 이어진다고 보는 시간 (앱이 꺼졌거나 값을 못 받은 동안은 빈칸)
const COVER_SECS: f64 = 75.0 * MINUTE;
/// 컴퓨터 시계가 조금 앞서도 받아들임
const CLOCK_SLACK: f64 = 10.0 * MINUTE;
/// 파일에서 읽는 최대 크기 (끝부분, 새 값부터)
pub const MAX_READ: u64 = 4 * 1024 * 1024;
/// 정리 뒤 남기는 값의 수 (오래된 것부터 버림)
pub const MAX_POINTS: usize = 16_000;
const COMPACT_GROWTH: u64 = 256 * 1024;
const COMPACT_EVERY: f64 = 6.0 * HOUR;
/// 화면에 보이는 최근 리셋 주기 수
const MAX_CYCLES: usize = 10;
/// 정리 뒤 남기는 마일스톤 수 (오래된 것부터 버림)
pub const MAX_EVENTS: usize = 2_000;
/// 리필권 한 번에 줄어드는 장 수의 상한 (넘으면 깨진 값)
const MAX_REFILLS: u32 = 100;
/// 쿠폰·크레딧 금액 상한 (넘으면 깨진 값)
const MAX_AMOUNT: f64 = 10_000_000.0;
/// 이보다 적게 줄면 금액 변화로 보지 않음 (반올림 오차)
const MIN_MONEY: f64 = 0.005;
/// 리셋과 리필권 사용이 이만큼 가까우면 같은 일 (리셋 표시 대신 리필권 표시)
pub const REFILL_NEAR_SECS: f64 = 10.0 * MINUTE;
/// 선 그래프를 리셋마다 끊어 그리는 최대 리셋 수 (넘으면 추이만: 7일·30일 × 5시간)
pub const MAX_DROPS: usize = 12;

/// 사용량 기록이 켜져 있는지 (기본 꺼짐)
pub fn enabled(state: &State) -> bool {
    state.pref_bool("history", false)
}

/// 기록 파일 위치. 테스트는 스레드마다 따로 (실제 설정 폴더는 건드리지 않음)
pub fn path() -> PathBuf {
    #[cfg(not(test))]
    return crate::config::config_dir().join(FILE);
    #[cfg(test)]
    {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        thread_local! { static ID: usize = NEXT.fetch_add(1, Ordering::Relaxed); }
        ID.with(|id| crate::config::config_dir().join(format!("history-test-{id}.jsonl")))
    }
}

/// 기록 한 줄. 이 다섯 값 말고는 저장하지 않음
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// 값을 확인한 시각 (epoch 초)
    pub ts: f64,
    pub account_id: String,
    /// 저장 키 그대로의 그래프 이름 ("5시간", "주간", "Fable 주간", "Claude·GPT 5시간").
    /// 정해진 창 이름과 알려진 모델·묶음 이름만 ([`valid_meter`]): 공급자가 준 다른 글자는 저장하지 않음
    pub meter: String,
    /// 사용률 0~1
    pub ratio: f64,
    #[serde(default)]
    pub resets_at: Option<f64>,
}

impl Point {
    /// 저장·읽기 전에 확인하고 다듬음 (시각은 초 단위, 사용률은 0~1·소수 넷째 자리). 쓸 수 없는 값이면 None
    fn checked(self, now: f64) -> Option<Self> {
        self.checked_with(now, Retention::Days30)
    }

    fn checked_with(mut self, now: f64, retention: Retention) -> Option<Self> {
        if !valid_account(&self.account_id) || !valid_meter(&self.meter) || !self.ratio.is_finite() || !self.ts.is_finite() {
            return None;
        }
        if self.ts < retention.oldest(now) || self.ts > now + CLOCK_SLACK {
            return None;
        }
        // 내림: 반올림하면 방금 받은 값이 지금보다 뒤가 될 수 있음
        self.ts = self.ts.floor();
        self.ratio = (self.ratio.clamp(0.0, 1.0) * 10_000.0).round() / 10_000.0;
        self.resets_at = self.resets_at.filter(|r| r.is_finite() && *r > 0.0 && *r < time::MAX_TIMESTAMP).map(f64::round);
        Some(self)
    }
}

/// 계정 번호: 영문 소문자·숫자·`-`·`_` (이메일·경로가 들어가지 않게)
fn valid_account(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// 통화 코드: 영문 대문자 세 글자 (USD, EUR, KRW)
fn valid_currency(code: &str) -> bool {
    code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase())
}

/// 마일스톤 줄의 표시 (`"kind":"event"`, 사용률 줄과 구분)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventTag {
    #[serde(rename = "event")]
    Event,
}

/// 마일스톤 종류. 이 셋 말고는 읽지도 쓰지도 않음
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventKind {
    /// 리필권(한도 초기화권) 사용: 장 수
    Refill,
    /// 쿠폰 사용: 금액·통화
    Coupon,
    /// 크레딧 사용: 금액 (Claude 잔액은 통화, Codex 크레딧은 통화 없음)
    Credit,
}

/// 마일스톤 한 줄. 시각, 계정 번호, 종류, 장 수 또는 금액·통화만 (다른 글자가 든 줄은 읽지 않음)
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub kind: EventTag,
    pub ts: f64,
    pub account_id: String,
    pub event: EventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
}

impl Event {
    pub fn refill(ts: f64, account_id: &str, count: u32) -> Self {
        Event { kind: EventTag::Event, ts, account_id: account_id.into(), event: EventKind::Refill, count: Some(count), amount: None, currency: None }
    }

    pub fn money(ts: f64, account_id: &str, event: EventKind, amount: f64, currency: Option<&str>) -> Self {
        Event { kind: EventTag::Event, ts, account_id: account_id.into(), event, count: None, amount: Some(amount), currency: currency.map(str::to_string) }
    }

    /// 저장·읽기 전에 확인하고 다듬음 (시각은 초 단위, 금액은 소수 둘째 자리). 정해진 모양이 아니면 None
    fn checked(self, now: f64) -> Option<Self> {
        self.checked_with(now, Retention::Days30)
    }

    fn checked_with(mut self, now: f64, retention: Retention) -> Option<Self> {
        if !valid_account(&self.account_id) || !self.ts.is_finite() || self.ts < retention.oldest(now) || self.ts > now + CLOCK_SLACK {
            return None;
        }
        self.ts = self.ts.floor();
        match self.event {
            EventKind::Refill => {
                let fine = self.count.is_some_and(|n| (1..=MAX_REFILLS).contains(&n)) && self.amount.is_none() && self.currency.is_none();
                fine.then_some(self)
            }
            EventKind::Coupon | EventKind::Credit => {
                let amount = self.amount.filter(|a| a.is_finite() && *a > 0.0 && *a <= MAX_AMOUNT)?;
                let amount = (amount * 100.0).round() / 100.0;
                // 쿠폰은 통화가 꼭 있음, 크레딧은 없어도 됨 (Codex)
                let currency_ok = match self.currency.as_deref() {
                    Some(code) => valid_currency(code),
                    None => self.event == EventKind::Credit,
                };
                if amount <= 0.0 || self.count.is_some() || !currency_ok {
                    return None;
                }
                self.amount = Some(amount);
                Some(self)
            }
        }
    }
}

/// 파일 한 줄: 사용률 값 또는 마일스톤
enum Line {
    Point(Point),
    Event(Event),
}

impl Line {
    fn account(&self) -> &str {
        match self {
            Line::Point(p) => &p.account_id,
            Line::Event(e) => &e.account_id,
        }
    }
}

/// 한 줄 읽기 (확인하고 다듬은 값). 사용률 줄이 대부분이라 먼저 확인
fn parse_line_with(line: &[u8], now: f64, retention: Retention) -> Option<Line> {
    if let Ok(p) = serde_json::from_slice::<Point>(line) {
        return p.checked_with(now, retention).map(Line::Point);
    }
    serde_json::from_slice::<Event>(line).ok()?.checked_with(now, retention).map(Line::Event)
}

#[cfg(test)]
fn parse_line(line: &[u8], now: f64) -> Option<Line> { parse_line_with(line, now, Retention::Days30) }

/// 그래프 이름의 최대 글자 수 (창 이름 포함)
const MAX_METER_CHARS: usize = 40;

/// 그래프 이름: `[이름 ]창`만 저장. 공급자가 준 글자(모델·묶음 이름)가 섞이므로 알려진 모양만 받음
/// - 창: "주간", 또는 0으로 시작하지 않는 1~4자리 숫자 + 시간·일·분 ("5시간"·"2일"·"90분")
/// - 이름(있으면): [`model_name`]
/// - 받지 않음: 사람 이름("John Smith"), 모르는 낱말·한글, 이메일·주소·경로, 따옴표·괄호 같은 기호, 긴 숫자, 긴 글
fn valid_meter(label: &str) -> bool {
    if label.chars().count() > MAX_METER_CHARS {
        return false;
    }
    if matches!(label, "크레딧" | "크레딧 한도" | "일간" | "MCP 월간" | "잔액") { return true; }
    match label.rsplit_once(' ') {
        Some((name, window)) => canonical_window(window) && model_name(name),
        None => canonical_window(label),
    }
}

/// 앱이 만드는 창 이름 그대로인지 (`codex::window_label` 모양)
fn canonical_window(window: &str) -> bool {
    if window == "주간" || window == "월간" {
        return true;
    }
    ["시간", "일", "분"].iter().any(|suffix| {
        window.strip_suffix(suffix).is_some_and(|n| {
            (1..=4).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()) && !n.starts_with('0')
        })
    })
}

/// 모델·묶음 이름의 첫 낱말이 될 수 있는 계열 (대소문자 무시)
const MODEL_FAMILIES: &[&str] = &["claude", "fable", "opus", "sonnet", "haiku", "gpt", "codex", "o1", "o3", "o4", "gemini", "gemma", "copilot", "cursor", "grok", "premium", "chat", "completions", "auto", "api", "프롬프트", "플로우", "보너스"];
/// 계열 뒤에 붙는 등급·종류 낱말 (대소문자 무시)
const MODEL_GRADES: &[&str] = &[
    "pro", "flash", "lite", "ultra", "nano", "mini", "max", "plus", "turbo", "spark", "preview", "thinking", "think", "deep",
    "high", "medium", "low",
];

/// 모델·묶음 이름: `·`·`-`·`_`·띄어쓰기로 나눈 낱말이 모두 알려진 낱말이고 첫 낱말은 계열.
/// "Fable", "Claude·GPT", "Opus 4.5", "Claude Sonnet 4", "gemini-pro", "GPT-5-Codex", "o4-mini"
fn model_name(name: &str) -> bool {
    let mut words = name.split(['·', '-', '_', ' ']);
    let known = |w: &str, list: &[&str]| list.iter().any(|k| w.eq_ignore_ascii_case(k));
    words.next().is_some_and(|first| known(first, MODEL_FAMILIES))
        && words.all(|w| known(w, MODEL_FAMILIES) || known(w, MODEL_GRADES) || model_version(w))
}

/// 버전 번호: 1~2자리 숫자 셋까지 `.`로 이음, 끝에 영문 소문자 하나까지 ("4", "4.5", "2.5", "4o"). 긴 숫자는 받지 않음
fn model_version(word: &str) -> bool {
    let digits = word.strip_suffix(|c: char| c.is_ascii_lowercase()).unwrap_or(word);
    let parts: Vec<&str> = digits.split('.').collect();
    parts.len() <= 3
        && parts.iter().all(|n| {
            (1..=2).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()) && (n.len() == 1 || !n.starts_with('0'))
        })
}

/// 스냅숏에서 기록할 값: 정확한 값만 (확인 실패·로그아웃·빠진 묶음·이미 끝난 창은 빼고).
/// 정해진 모양이 아닌 그래프 이름은 저장하지 않음 ([`valid_meter`])
pub fn observations(snap: &Snapshot) -> Vec<Point> {
    let mut out = Vec::new();
    for view in snap.providers.iter().filter(|p| p.trouble.is_none() && !snap.logged_out(&p.account_id)) {
        let ts = view.updated_at.filter(|t| t.is_finite() && *t <= snap.now + CLOCK_SLACK).unwrap_or(snap.now);
        for meter in view.meters.iter().filter(|m| m.exact && !m.missing) {
            if meter.resets_at.is_some_and(|r| r <= ts) {
                continue;
            }
            let point = Point { ts, account_id: view.account_id.clone(), meter: meter.label.clone(), ratio: meter.ratio, resets_at: meter.resets_at };
            out.extend(point.checked(snap.now));
        }
    }
    out
}

/// 계정마다 직전 스냅숏의 리필권·쿠폰·잔액·크레딧 (메모리에만, 줄어든 것을 찾는 데만 씀)
#[derive(Clone, Debug, Default, PartialEq)]
struct Wallet {
    /// (남은 장 수, 가장 먼저 만료되는 시각)
    refills: Option<(u32, Option<f64>)>,
    /// Claude 쿠폰 (남은 금액, 통화, 만료 시각). None: 쿠폰·잔액을 모름 (조회 전, Codex·Antigravity)
    coupons: Option<Vec<(f64, String, f64)>>,
    /// Claude 사용 크레딧 잔액 (쿠폰 포함)과 통화
    balance: Option<(f64, String)>,
    /// Codex 크레딧 (무제한이 아닐 때만)
    credits: Option<f64>,
}

impl Wallet {
    fn of(view: &ProviderView) -> Self {
        let known = !view.coupons.is_empty() || view.balance.is_some();
        Wallet {
            refills: view.refills.as_ref().map(|r| (r.available, r.expires_at)),
            coupons: known.then(|| {
                view.coupons
                    .iter()
                    .filter(|c| c.amount.is_finite() && c.expires_at.is_finite() && valid_currency(&c.currency))
                    .map(|c| (c.amount, c.currency.clone(), c.expires_at))
                    .collect()
            }),
            balance: view.balance.as_ref().filter(|b| b.amount.is_finite() && valid_currency(&b.currency)).map(|b| (b.amount, b.currency.clone())),
            credits: view.credits.as_ref().filter(|c| c.has && !c.unlimited && c.balance.is_finite()).map(|c| c.balance),
        }
    }
}

/// 직전과 비교해 줄어든 것: 리필권 사용, 쿠폰 사용, 크레딧 사용. `at`은 기록할 시각, `now`는 만료 판단 기준
/// - 리필권: 남은 장 수가 줄었고 직전에 알던 가장 빠른 만료가 아직 지나지 않음 (만료로 줄어든 것은 빼고)
/// - 쿠폰: 통화마다, 직전 쿠폰 중 지금도 만료되지 않은 것의 합보다 지금 합이 줄어든 만큼
/// - Claude 잔액: 쿠폰이 포함된 금액이라, 줄어든 금액에서 쿠폰이 줄어든 만큼(만료 포함)을 뺀 나머지만 크레딧 사용
/// - Codex 크레딧: 남은 크레딧이 줄어든 만큼
fn wallet_events(account: &str, prev: &Wallet, cur: &Wallet, at: f64, now: f64) -> Vec<Event> {
    let mut out = Vec::new();
    if let (Some((before, expires)), Some((after, _))) = (prev.refills, cur.refills) {
        if after < before && expires.is_none_or(|e| e > now) {
            out.push(Event::refill(at, account, before - after));
        }
    }
    // 통화마다 쿠폰이 줄어든 금액 (만료 포함, 잔액 계산용)
    let mut coupon_drop: HashMap<&str, f64> = HashMap::new();
    if let (Some(before), Some(after)) = (&prev.coupons, &cur.coupons) {
        let currencies: BTreeSet<&str> = before.iter().map(|c| c.1.as_str()).collect();
        for currency in currencies {
            let sum = |list: &[(f64, String, f64)], live_only: bool| -> f64 {
                list.iter().filter(|c| c.1 == currency && (!live_only || c.2 > now)).map(|c| c.0).sum()
            };
            let left = sum(after, false);
            let used = sum(before, true) - left;
            if used > MIN_MONEY {
                out.push(Event::money(at, account, EventKind::Coupon, used, Some(currency)));
            }
            coupon_drop.insert(currency, (sum(before, false) - left).max(0.0));
        }
    }
    if let (Some((before, code)), Some((after, code_now))) = (&prev.balance, &cur.balance) {
        if code == code_now && prev.coupons.is_some() && cur.coupons.is_some() {
            let paid = before - after - coupon_drop.get(code.as_str()).copied().unwrap_or(0.0);
            if paid > MIN_MONEY {
                out.push(Event::money(at, account, EventKind::Credit, paid, Some(code)));
            }
        }
    }
    if let (Some(before), Some(after)) = (prev.credits, cur.credits) {
        if before - after > MIN_MONEY {
            out.push(Event::money(at, account, EventKind::Credit, before - after, None));
        }
    }
    out
}

/// 그래프마다 마지막으로 저장한 값
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tail {
    ts: f64,
    ratio: f64,
    resets_at: Option<f64>,
}

impl Tail {
    fn of(p: &Point) -> Self {
        Tail { ts: p.ts, ratio: p.ratio, resets_at: p.resets_at }
    }
}

/// 새 값을 저장할지 (마지막으로 저장한 값과 비교)
fn worth_keeping(last: &Tail, p: &Point) -> bool {
    // 시계가 크게 뒤로 감: 처음부터 다시 적음
    if p.ts + CLOCK_SLACK < last.ts {
        return true;
    }
    if p.ts <= last.ts {
        return false;
    }
    let new_window = match (p.resets_at, last.resets_at) {
        (Some(new), Some(old)) => !continues(&p.meter, (last.ts, last.ratio, old), p.ts, new),
        (new, old) => new.is_some() != old.is_some(),
    };
    if new_window {
        return true;
    }
    let gap = p.ts - last.ts;
    gap >= MIN_GAP_SECS && ((p.ratio - last.ratio).abs() >= MIN_STEP - 1e-9 || gap >= HEARTBEAT_SECS)
}

/// 아직 시작하지 않은 창의 값: 사용률 0이고 리셋 시각이 "그 시각 + 창 길이".
/// 첫 사용 때 창이 시작되므로, 그 전에는 공급자가 확인할 때마다 리셋 시각을 지금 기준으로 밀어서 알려 줌 (Codex·Antigravity 주간)
pub(crate) fn unstarted(meter: &str, ts: f64, ratio: f64, resets_at: f64) -> bool {
    ratio <= 0.0 && window_secs(meter).is_some_and(|len| (resets_at - ts - len).abs() <= SAME_WINDOW_SECS)
}

/// 같은 창이 이어지는지. `last`는 앞 값 (시각, 사용률, 리셋 시각)
/// - 리셋 시각이 거의 같음
/// - 앞 값이 시작 전 창: 그 뒤 리셋 시각이 밀려 왔거나 그사이 창이 시작됨 (리셋 시각이 앞 값의 리셋 시각과 이번 시각 + 창 길이 사이)
fn continues(meter: &str, last: (f64, f64, f64), ts: f64, resets_at: f64) -> bool {
    let (last_ts, last_ratio, last_reset) = last;
    (resets_at - last_reset).abs() <= SAME_WINDOW_SECS
        || (unstarted(meter, last_ts, last_ratio, last_reset) && follows_unstarted(meter, last_reset, ts, resets_at))
}

/// 리셋 시각이 `last_reset`인 시작 전 창에서 이어진 값인지: 리셋 시각이 앞 값의 리셋 시각과 이번 시각 + 창 길이 사이
pub(crate) fn follows_unstarted(meter: &str, last_reset: f64, ts: f64, resets_at: f64) -> bool {
    window_secs(meter).is_some_and(|len| resets_at >= last_reset - SAME_WINDOW_SECS && resets_at <= ts + len + SAME_WINDOW_SECS)
}

/// 새 창을 본 직후 옛 창의 값이 섞여 온 것: 마지막으로 적은 값보다 리셋 시각이 이르고, 그 값을 적은 지 [`STALE_WINDOW_SECS`] 안
/// (창은 뒤로 가지 않음. 시간이 지나도 계속 이르면 그때는 적음: 잘못 본 새 창 하나에 기록이 막히지 않게)
fn stale_window(last: &Tail, p: &Point) -> bool {
    matches!((last.resets_at, p.resets_at), (Some(newer), Some(older)) if older < newer - SAME_WINDOW_SECS)
        && p.ts >= last.ts
        && p.ts - last.ts <= STALE_WINDOW_SECS
}

/// 화면용: 앞뒤 값보다 리셋 시각이 이른 값 하나 (리셋 직후 섞여 온 옛 창의 값, 이미 저장된 것 포함)를 뺌
fn without_stale_windows(points: Vec<&Point>) -> Vec<&Point> {
    let older = |a: Option<f64>, b: Option<f64>| a.zip(b).is_some_and(|(a, b)| a < b - SAME_WINDOW_SECS);
    (0..points.len())
        .filter(|&i| !(i > 0 && i + 1 < points.len() && older(points[i].resets_at, points[i - 1].resets_at) && older(points[i].resets_at, points[i + 1].resets_at)))
        .map(|i| points[i])
        .collect()
}

/// 그래프 (계정, 이름)
type SeriesKey = (String, String);

fn tails_of(points: &[Point]) -> HashMap<SeriesKey, Tail> {
    let mut tails: HashMap<SeriesKey, Tail> = HashMap::new();
    for p in points {
        let key = (p.account_id.clone(), p.meter.clone());
        if tails.get(&key).is_none_or(|t| t.ts <= p.ts) {
            tails.insert(key, Tail::of(p));
        }
    }
    tails
}

fn order(a: &Point, b: &Point) -> std::cmp::Ordering {
    a.ts.total_cmp(&b.ts).then_with(|| a.account_id.cmp(&b.account_id)).then_with(|| a.meter.cmp(&b.meter))
}

/// 파일에서 읽은 것: 사용률 값과 마일스톤 (각각 시각 순서), 버린 줄이 있었는지 (다시 써서 정리할지)
#[derive(Default)]
struct Stored {
    points: Vec<Point>,
    events: Vec<Event>,
    dropped: bool,
    raw_lines: usize,
    oldest_point: Option<f64>,
}

/// 파일 끝 [`MAX_READ`]까지 읽음 (화면용. 파일을 다시 쓰는 정리는 [`read_all`]로)
fn read(path: &Path, now: f64) -> Stored {
    read_with(path, now, Retention::Days30)
}

fn read_with(path: &Path, now: f64, retention: Retention) -> Stored {
    let Ok(mut file) = std::fs::File::open(path) else { return Stored::default() };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let max_read = retention.max_read();
    let skip = len.saturating_sub(max_read);
    if skip > 0 && file.seek(SeekFrom::Start(skip)).is_err() {
        return Stored::default();
    }
    let mut bytes = Vec::with_capacity(len.min(max_read) as usize);
    // 읽지 못하면 아무것도 없는 것으로 (정리하면서 지우지 않게 "버린 줄 없음")
    if file.take(max_read).read_to_end(&mut bytes).is_err() {
        return Stored::default();
    }
    let mut text: &[u8] = &bytes;
    let mut stored = Stored { dropped: skip > 0, ..Stored::default() };
    if skip > 0 {
        // 중간부터 읽었으면 잘린 첫 줄은 버림
        text = text.iter().position(|&b| b == b'\n').map_or(&[][..], |i| &text[i + 1..]);
    }
    for line in text.split(|&b| b == b'\n') {
        let line = line.trim_ascii();
        if line.is_empty() {
            continue;
        }
        match parse_line_with(line, now, retention) {
            Some(Line::Point(p)) => stored.points.push(p),
            Some(Line::Event(e)) => stored.events.push(e),
            None => stored.dropped = true,
        }
    }
    stored.points.sort_by(order);
    stored.events.sort_by(event_order);
    stored
}

fn event_order(a: &Event, b: &Event) -> std::cmp::Ordering {
    let rank = |kind: EventKind| match kind { EventKind::Refill => 0, EventKind::Coupon => 1, EventKind::Credit => 2 };
    a.ts.total_cmp(&b.ts)
        .then_with(|| a.account_id.cmp(&b.account_id))
        .then_with(|| rank(a.event).cmp(&rank(b.event)))
        .then_with(|| a.count.cmp(&b.count))
        .then_with(|| a.amount.unwrap_or(0.0).total_cmp(&b.amount.unwrap_or(0.0)))
        .then_with(|| a.currency.cmp(&b.currency))
}

/// 한 줄 최대 길이 (보통 100바이트 남짓). 넘는 줄은 깨진 줄로 봄
const MAX_LINE: u64 = 4 * 1024;

/// 파일 전체를 한 줄씩 훑음 ([`MAX_READ`] 한도 없이, 메모리에는 한 줄씩만). 줄마다 다듬은 값,
/// 쓸 수 없는 줄(깨짐·보관 기간 지남·너무 긺)은 None. 빈 줄은 건너뜀, 파일이 없으면 아무것도 하지 않음
fn each_line_with(path: &Path, now: f64, retention: Retention, mut each: impl FnMut(Option<Line>) -> std::io::Result<()>) -> std::io::Result<()> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut reader = std::io::BufReader::new(file);
    let mut line = Vec::with_capacity(256);
    loop {
        line.clear();
        if (&mut reader).take(MAX_LINE + 1).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if line.last() != Some(&b'\n') && line.len() as u64 > MAX_LINE {
            skip_line(&mut reader)?;
            each(None)?;
            continue;
        }
        let text = line.trim_ascii();
        each(if text.is_empty() { None } else { parse_line_with(text, now, retention) })?;
    }
}

/// 정리 중 메모리에 모으는 값의 상한 (넘으면 그때까지 모은 것을 먼저 줄임: 비정상적으로 큰 파일에서도 메모리가 커지지 않게)
/// 정리용: 파일 전체를 한 줄씩 읽음 ([`read`]와 달리 끝 [`MAX_READ`]에서 자르지 않음: 앞부분의 값을 잃지 않게).
/// 너무 많이 모이면 중간에 [`compacted`]·[`compacted_events`]로 먼저 줄임 (이때는 다시 쓰도록 "버린 줄 있음")
#[cfg(test)]
const SCAN_POINTS: usize = 4 * MAX_POINTS;
#[cfg(test)]
const SCAN_EVENTS: usize = 4 * MAX_EVENTS;
#[cfg(test)]
fn read_all(path: &Path, now: f64) -> std::io::Result<Stored> { read_all_with(path, now, Retention::Days30) }

fn read_all_with(path: &Path, now: f64, retention: Retention) -> std::io::Result<Stored> {
    let mut stored = Stored::default();
    each_line_with(path, now, retention, |line| {
        stored.raw_lines += 1;
        match line {
            Some(Line::Point(p)) => {
                stored.oldest_point = Some(stored.oldest_point.map_or(p.ts, |old| old.min(p.ts)));
                stored.points.push(p);
            }
            Some(Line::Event(e)) => stored.events.push(e),
            None => stored.dropped = true,
        }
        if stored.points.len() >= 4 * retention.max_points() {
            stored.points = compacted_points_with(std::mem::take(&mut stored.points), retention, now);
            stored.dropped = true;
        }
        if stored.events.len() >= 4 * retention.max_events() {
            stored.events = compacted_events_with(std::mem::take(&mut stored.events), retention, now);
            stored.dropped = true;
        }
        Ok(())
    })?;
    stored.points.sort_by(order);
    stored.events.sort_by(event_order);
    Ok(stored)
}

/// 파일 전체를 한 줄씩 훑어 `keep`(계정 번호)인 줄만 `out`에 씀 (사용률 값·마일스톤 모두, 메모리에는 한 줄씩만, 다듬은 값으로).
/// 남긴 수와, 뺀 줄(`keep`이 아님·깨짐·보관 기간 지남·너무 긺)이 있었는지. 파일이 없으면 (0, false)
fn filter_file_with(path: &Path, now: f64, retention: Retention, keep: impl Fn(&str) -> bool, out: &mut impl Write) -> std::io::Result<(usize, bool)> {
    let (mut kept, mut dropped) = (0, false);
    each_line_with(path, now, retention, |line| {
        match line {
            Some(line) if keep(line.account()) => {
                match &line {
                    Line::Point(p) => serde_json::to_writer(&mut *out, p)?,
                    Line::Event(e) => serde_json::to_writer(&mut *out, e)?,
                }
                out.write_all(b"\n")?;
                kept += 1;
            }
            _ => dropped = true,
        }
        Ok(())
    })?;
    Ok((kept, dropped))
}

/// 줄 끝(또는 파일 끝)까지 읽고 버림
fn skip_line(reader: &mut impl BufRead) -> std::io::Result<()> {
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok(());
        }
        let (used, done) = match memchr::memchr(b'\n', buf) {
            Some(i) => (i + 1, true),
            None => (buf.len(), false),
        };
        reader.consume(used);
        if done {
            return Ok(());
        }
    }
}

/// 정리: 이틀 지난 값은 그래프·시간·창마다 가장 낮은 값, 가장 높은 값(같으면 먼저 닿은 것), 마지막 값만
/// (겹치면 하나, 최대 셋: 최고·평균·마지막 값이 크게 바뀌지 않게). 같은 시각의 겹친 값은 하나, 전체 [`MAX_POINTS`]까지.
/// 정리한 결과를 다시 정리해도 그대로 (바뀐 것이 없으면 파일을 다시 쓰지 않음)
#[cfg(test)]
fn compacted(points: Vec<Point>, now: f64) -> Vec<Point> {
    compacted_points_with(points, Retention::Days30, now)
}

fn compacted_points_with(points: Vec<Point>, retention: Retention, now: f64) -> Vec<Point> {
    let cutoff = now - RAW_SECS;
    let daily_cutoff = now - KEEP_SECS;
    // [가장 낮은 값, 가장 높은 값, 마지막 값]
    type BucketKey = (String, String, i64, Option<i64>, bool);
    let mut buckets: HashMap<BucketKey, [Point; 3]> = HashMap::new();
    let mut out = Vec::with_capacity(points.len());
    for p in points {
        if p.ts < retention.oldest(now) { continue; }
        if p.ts >= cutoff {
            out.push(p);
            continue;
        }
        let daily = p.ts < daily_cutoff;
        let key = (p.account_id.clone(), p.meter.clone(), (p.ts / if daily { DAY } else { HOUR }).floor() as i64,
            if daily { None } else { p.resets_at.map(|r| (r / 600.0).round() as i64) }, daily);
        match buckets.get_mut(&key) {
            None => {
                buckets.insert(key, [p.clone(), p.clone(), p]);
            }
            Some([low, high, last]) => {
                if p.ratio < low.ratio || (p.ratio == low.ratio && p.ts < low.ts) {
                    *low = p.clone();
                }
                if p.ratio > high.ratio || (p.ratio == high.ratio && p.ts < high.ts) {
                    *high = p.clone();
                }
                if p.ts > last.ts {
                    *last = p;
                }
            }
        }
    }
    for [low, high, last] in buckets.into_values() {
        if last != low && last != high {
            out.push(last);
        }
        if high != low {
            out.push(high);
        }
        out.push(low);
    }
    out.sort_by(order);
    out.dedup_by(|a, b| a.ts == b.ts && a.account_id == b.account_id && a.meter == b.meter);
    if out.len() > retention.max_points() {
        out.drain(..out.len() - retention.max_points());
    }
    out
}

/// 마일스톤 정리: 보관 기간 안의 것만, 시각 순서, 같은 줄은 하나, 전체 [`MAX_EVENTS`]까지 (새것부터 남김)
#[cfg(test)]
fn compacted_events(events: Vec<Event>, now: f64) -> Vec<Event> {
    compacted_events_with(events, Retention::Days30, now)
}

fn compacted_events_with(mut events: Vec<Event>, retention: Retention, now: f64) -> Vec<Event> {
    events.retain(|e| e.ts >= retention.oldest(now) && e.ts <= now + CLOCK_SLACK);
    events.sort_by(event_order);
    events.dedup();
    if events.len() > retention.max_events() {
        events.drain(..events.len() - retention.max_events());
    }
    events
}

/// Deterministic result used by manual compaction and its storage preview.
pub fn compacted_with(points: Vec<Point>, events: Vec<Event>, retention: Retention, now: f64) -> (Vec<Point>, Vec<Event>) {
    (compacted_points_with(points, retention, now), compacted_events_with(events, retention, now))
}

/// 줄들 (사용률 값 다음에 마일스톤)
fn lines(points: &[Point], events: &[Event]) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(points.len() * 96 + events.len() * 96);
    for p in points {
        serde_json::to_writer(&mut buf, p)?;
        buf.push(b'\n');
    }
    for e in events {
        serde_json::to_writer(&mut buf, e)?;
        buf.push(b'\n');
    }
    Ok(buf)
}

fn size_text(bytes: u64) -> String {
    if bytes < 1024 { return format!("{bytes} B"); }
    if bytes < 1024 * 1024 { return format!("{} KB", (bytes as f64 / 1024.0).round() as u64); }
    format!("{:.2} MB", bytes as f64 / 1_000_000.0)
}

fn file_matches(path: &Path, expected: &[u8]) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else { return expected.is_empty() };
    let Ok(len) = file.metadata().map(|m| m.len()) else { return false };
    if len != expected.len() as u64 { return false; }
    let mut chunk = [0u8; 8192];
    for slice in expected.chunks(chunk.len()) {
        if file.read_exact(&mut chunk[..slice.len()]).is_err() || chunk[..slice.len()] != *slice { return false; }
    }
    true
}

/// 파일 전체를 새로 씀 (비었으면 파일을 지움)
fn write_all(path: &Path, points: &[Point], events: &[Event]) -> std::io::Result<()> {
    if points.is_empty() && events.is_empty() {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    crate::config::write_bytes(path, &lines(points, events)?)
}

/// 끝에 덧붙임. 지난번 쓰기가 줄 중간에서 끊겼으면 새 줄부터. 쓴 바이트 수
fn append(path: &Path, points: &[Point], events: &[Event]) -> std::io::Result<u64> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut buf = Vec::new();
    if let Ok(mut file) = std::fs::File::open(path) {
        if file.seek(SeekFrom::End(0))? > 0 {
            let mut last = [0u8];
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                buf.push(b'\n');
            }
        }
    }
    buf.extend(lines(points, events)?);
    std::fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(&buf)?;
    Ok(buf.len() as u64)
}

/// 기록 저장과 화면용 계산. 컨트롤러가 하나 가짐 (메모리에는 그래프마다 마지막 값과 계정마다 직전 리필권·쿠폰·크레딧만)
type StorageCacheKey = (u64, Retention, i64, String);

pub struct Recorder {
    path: PathBuf,
    /// 그래프마다 마지막으로 저장한 값. 켜져 있는 동안 처음 저장할 때 파일에서 읽음
    tails: Option<HashMap<SeriesKey, Tail>>,
    /// 계정마다 직전 스냅숏의 리필권·쿠폰·잔액·크레딧 (줄어든 것을 마일스톤으로 기록)
    wallets: HashMap<String, Wallet>,
    /// 계정마다 마지막으로 본 리필권 (장 수, 가장 먼저 만료되는 시각). 기록 옆 파일([`Recorder::refills_path`])에 둬서
    /// 앱을 다시 켰거나 확인이 막혔던 뒤에도 줄어든 것을 찾음. 처음 쓸 때 파일에서 읽음
    refills_seen: Option<HashMap<String, (u32, Option<f64>)>>,
    appended: u64,
    next_compact: f64,
    /// 파일을 바꿀 때마다 늘어남 (화면 계산 캐시 확인용)
    revision: u64,
    /// 마지막으로 만든 화면 JSON (같은 조건이면 다시 읽지 않음)
    cache: RefCell<Option<(String, Value)>>,
    storage_cache: RefCell<Option<(StorageCacheKey, Value, Option<f64>)>>,
    /// 테스트 빌드: 가짜 30일 기록을 이번에 넣어 봤는지
    #[cfg(any(test, feature = "mock"))]
    mock_seeded: bool,
}

impl Recorder {
    pub fn new(path: PathBuf) -> Self {
        Recorder {
            path,
            tails: None,
            wallets: HashMap::new(),
            refills_seen: None,
            appended: 0,
            next_compact: 0.0,
            revision: 0,
            cache: RefCell::new(None),
            storage_cache: RefCell::new(None),
            #[cfg(any(test, feature = "mock"))]
            mock_seeded: false,
        }
    }

    /// 스냅숏의 정확한 값 중 새로 적을 것과, 직전보다 줄어든 리필권·쿠폰·크레딧(마일스톤)을 저장. 저장한 줄 수
    pub fn record(&mut self, snap: &Snapshot) -> usize {
        self.record_with(snap, Retention::Days30)
    }

    pub fn record_with(&mut self, snap: &Snapshot, retention: Retention) -> usize {
        // 꺼져 있던 동안 쓴 리필권의 시각을 찾을 때 그래프마다 마지막 값이 필요함
        self.ensure_loaded(snap.now, retention);
        let events = self.note_wallets(snap);
        self.record_all_with(observations(snap), events, snap.now, retention)
    }

    pub fn record_points(&mut self, seen: Vec<Point>, now: f64) -> usize {
        self.record_all_with(seen, Vec::new(), now, Retention::Days30)
    }

    fn record_all_with(&mut self, seen: Vec<Point>, events: Vec<Event>, now: f64, retention: Retention) -> usize {
        if seen.is_empty() && events.is_empty() {
            return 0;
        }
        self.ensure_loaded(now, retention);
        let tails = self.tails.get_or_insert_with(HashMap::new);
        let mut accepted = Vec::new();
        for p in seen {
            let key = (p.account_id.clone(), p.meter.clone());
            if tails.get(&key).is_some_and(|last| stale_window(last, &p)) {
                continue;
            }
            if tails.get(&key).is_none_or(|last| worth_keeping(last, &p)) {
                tails.insert(key, Tail::of(&p));
                accepted.push(p);
            }
        }
        if accepted.is_empty() && events.is_empty() {
            return 0;
        }
        match append(&self.path, &accepted, &events) {
            Ok(bytes) => {
                self.appended += bytes;
                self.revision += 1;
            }
            Err(_) => {
                // 저장하지 못한 값은 다음에 다시 비교하도록 파일 기준으로 다시 읽음
                self.tails = None;
                return 0;
            }
        }
        if self.appended >= COMPACT_GROWTH || now >= self.next_compact {
            self.compact_with(retention, now);
        }
        accepted.len() + events.len()
    }

    /// 계정마다 직전과 비교해 줄어든 리필권·쿠폰·크레딧. 확인 실패·로그아웃·스냅숏에 없는 계정은 비교하지 않고 잊음
    /// (다시 보일 때 그사이 바뀐 것을 엉뚱한 시각에 적지 않게)
    fn note_wallets(&mut self, snap: &Snapshot) -> Vec<Event> {
        let mut out = Vec::new();
        let mut next = HashMap::new();
        let mut seen = self.refills_seen().clone();
        let mut seen_changed = false;
        for view in snap.providers.iter().filter(|p| p.trouble.is_none() && !snap.logged_out(&p.account_id)) {
            let at = view.updated_at.filter(|t| t.is_finite() && *t <= snap.now + CLOCK_SLACK).unwrap_or(snap.now);
            let wallet = Wallet::of(view);
            if let Some(prev) = self.wallets.get(&view.account_id) {
                out.extend(wallet_events(&view.account_id, prev, &wallet, at, snap.now).into_iter().filter_map(|e| e.checked(snap.now)));
            } else if let (Some(&(before, expires)), Some((after, _))) = (seen.get(&view.account_id), wallet.refills) {
                // 켜기 전(또는 확인이 막힌 동안) 줄어든 리필권: 그사이 일찍 리셋된 창이 있을 때만 그 시각에 (때를 모르면 적지 않음)
                if after < before && expires.is_none_or(|e| e > snap.now) {
                    if let Some(t) = self.early_reset(view, at, snap.now) {
                        out.extend(Event::refill(t, &view.account_id, before - after).checked(snap.now));
                    }
                }
            }
            if let Some(refills) = wallet.refills.filter(|(n, _)| *n <= MAX_REFILLS && valid_account(&view.account_id)) {
                if seen.get(&view.account_id) != Some(&refills) {
                    seen.insert(view.account_id.clone(), refills);
                    seen_changed = true;
                }
            }
            next.insert(view.account_id.clone(), wallet);
        }
        self.wallets = next;
        if seen_changed {
            self.save_refills_seen(seen);
        }
        out
    }

    /// 이 계정의 창 중 마지막으로 적은 값 뒤에, 원래 리셋 시각보다 일찍 새로 시작한 창의 시작 시각 (가장 늦은 것).
    /// 시작 시각은 리셋 시각 - 창 길이 (시작 전 창이면 지금)
    fn early_reset(&self, view: &ProviderView, at: f64, now: f64) -> Option<f64> {
        let tails = self.tails.as_ref()?;
        view.meters
            .iter()
            .filter(|m| m.exact && !m.missing)
            .filter_map(|m| {
                let start = m.resets_at? - window_secs(&m.label)?;
                let last = tails.get(&(view.account_id.clone(), m.label.clone()))?;
                (start > last.ts && start < last.resets_at? - SAME_WINDOW_SECS && start <= now + SAME_WINDOW_SECS).then_some(start.min(at))
            })
            .reduce(f64::max)
    }

    /// 마지막으로 본 리필권 파일: 기록 파일 옆 `history-refills.json` (장 수와 만료 시각만)
    fn refills_path(&self) -> PathBuf {
        let stem = self.path.file_stem().and_then(|s| s.to_str()).unwrap_or("history");
        self.path.with_file_name(format!("{stem}-refills.json"))
    }

    fn refills_seen(&mut self) -> &HashMap<String, (u32, Option<f64>)> {
        if self.refills_seen.is_none() {
            let read = std::fs::read(self.refills_path()).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
            let seen = read
                .as_ref()
                .and_then(|v| v["refills"].as_object())
                .into_iter()
                .flatten()
                .filter(|(id, _)| valid_account(id))
                .filter_map(|(id, v)| {
                    let available = u32::try_from(v[0].as_u64()?).ok().filter(|n| *n <= MAX_REFILLS)?;
                    let expires = match &v[1] {
                        Value::Null => None,
                        at => Some(at.as_f64().filter(|t| t.is_finite())?),
                    };
                    Some((id.clone(), (available, expires)))
                })
                .collect();
            self.refills_seen = Some(seen);
        }
        self.refills_seen.get_or_insert_with(HashMap::new)
    }

    /// 저장하지 못하면 메모리 값만 바꿈 (다음 변화 때 다시 씀)
    fn save_refills_seen(&mut self, seen: HashMap<String, (u32, Option<f64>)>) {
        let path = self.refills_path();
        let _ = if seen.is_empty() {
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            let accounts: serde_json::Map<String, Value> = seen.iter().map(|(id, (n, at))| (id.clone(), json!([n, at]))).collect();
            crate::config::write_bytes(&path, &serde_json::to_vec(&json!({ "refills": accounts })).unwrap_or_default())
        };
        self.refills_seen = Some(seen);
    }

    /// 처음 저장할 때: 파일에서 그래프마다 마지막 값을 읽고 한 번 정리
    fn ensure_loaded(&mut self, now: f64, retention: Retention) {
        if self.tails.is_none() {
            self.compact_with(retention, now);
        }
    }

    /// 오래된 값 지우기·줄이기. 파일 전체를 한 줄씩 읽어 ([`read_all`], 읽기 한도에서 자르지 않음) 바뀐 것이 있을 때만
    /// 임시 파일에 써서 바꿔치기 (남는 줄이 없으면 파일을 지움). 읽다가 실패하면 고쳐 쓰지 않음 (값을 잃지 않게)
    #[cfg(test)]
    fn compact(&mut self, now: f64) {
        self.compact_with(Retention::Days30, now);
    }

    fn compact_with(&mut self, retention: Retention, now: f64) {
        match read_all_with(&self.path, now, retention) {
            Ok(stored) => {
                let (kept, events) = compacted_with(stored.points, stored.events, retention, now);
                let changed = stored.dropped || lines(&kept, &events).ok().is_some_and(|content| !file_matches(&self.path, &content));
                if changed && write_all(&self.path, &kept, &events).is_ok() {
                    self.revision += 1;
                }
                self.tails = Some(tails_of(&kept));
            }
            Err(_) => self.tails = Some(tails_of(&read_with(&self.path, now, retention).points)),
        }
        self.appended = 0;
        self.next_compact = now + COMPACT_EVERY;
    }

    /// Apply the selected retention immediately after the user's compaction command.
    pub fn compact_now(&mut self, retention: Retention, now: f64) -> std::io::Result<()> {
        let stored = read_all_with(&self.path, now, retention)?;
        let (points, events) = compacted_with(stored.points, stored.events, retention, now);
        write_all(&self.path, &points, &events)?;
        self.tails = None;
        self.appended = 0;
        self.next_compact = now + COMPACT_EVERY;
        self.revision += 1;
        self.cache.take();
        self.storage_cache.take();
        Ok(())
    }

    /// On-disk size versus a full-file compaction. Called when the storage popover opens.
    pub fn storage_summary(&self, retention: Retention, now: f64) -> Value {
        let key = self.storage_key(retention, now);
        if let Some((old, value, _)) = self.storage_cache.borrow().as_ref() {
            if *old == key { return value.clone(); }
        }
        let bytes = std::fs::metadata(&self.path).map_or(0, |m| m.len());
        let (summary, oldest_point) = (|| -> std::io::Result<(Value, Option<f64>)> {
            let stored = read_all_with(&self.path, now, retention)?;
            let (before_points, before_events) = (stored.points.len(), stored.events.len());
            let (before_lines, oldest_point) = (stored.raw_lines, stored.oldest_point);
            let (points, events) = compacted_with(stored.points, stored.events, retention, now);
            let after_bytes = lines(&points, &events)?.len() as u64;
            let removed = before_lines.saturating_sub(points.len() + events.len());
            let saved = bytes.saturating_sub(after_bytes);
            let size = size_text(saved);
            let can_compact = saved > 0 || removed > 0;
            Ok((json!({
                "bytes": bytes, "sizeText": size_text(bytes), "points": before_points, "events": before_events,
                "afterBytes": after_bytes, "afterSizeText": size_text(after_bytes), "savedBytes": saved,
                "savedText": if can_compact { crate::tr!(format!("약 {size} 절약"), format!("Saves ~{size}")) } else { crate::tr!("이미 정리된 상태", "Already compact").to_string() },
                "removed": removed, "canCompact": can_compact, "ready": true,
            }), oldest_point))
        })().unwrap_or_else(|_| (json!({
            "bytes": bytes, "sizeText": size_text(bytes), "points": 0, "events": 0,
            "afterBytes": bytes, "afterSizeText": size_text(bytes), "savedBytes": 0,
            "savedText": crate::tr!("이미 정리된 상태", "Already compact"), "removed": 0, "canCompact": false, "ready": true,
        }), None));
        *self.storage_cache.borrow_mut() = Some((key, summary.clone(), oldest_point));
        summary
    }

    /// Return a cached preview or just the file size for routine settings updates.
    pub fn storage_quick(&self, retention: Retention, now: f64) -> Value {
        let key = self.storage_key(retention, now);
        if let Some((old, value, _)) = self.storage_cache.borrow().as_ref() {
            if *old == key { return value.clone(); }
        }
        let bytes = std::fs::metadata(&self.path).map_or(0, |m| m.len());
        json!({
            "bytes": bytes, "sizeText": size_text(bytes), "points": 0, "events": 0,
            "afterBytes": 0, "afterSizeText": "", "savedBytes": 0, "savedText": "",
            "removed": 0, "canCompact": false, "ready": false,
        })
    }

    fn storage_key(&self, retention: Retention, now: f64) -> StorageCacheKey {
        (self.revision, retention, (now / HOUR).floor() as i64, crate::i18n::lang().code().to_string())
    }

    pub fn oldest_stored_point(&self, retention: Retention, now: f64) -> Option<f64> {
        self.storage_summary(retention, now);
        self.storage_cache.borrow().as_ref().and_then(|(_, _, oldest)| *oldest)
    }

    /// 기록을 끈 동안 남은 파일 정리: [`COMPACT_EVERY`](6시간)마다 한 번, 보관 기간(30일) 지난 값을 지우고 줄임
    /// (남는 줄이 없으면 파일을 지움). 켠 적이 없어 파일이 없으면 파일 크기만 확인하고 아무것도 하지 않음.
    /// 새 값은 적지 않고, 정리한 뒤 메모리에는 아무것도 남기지 않음 (켜면 그때 다시 읽음)
    pub fn prune_if_due(&mut self, now: f64) {
        self.prune_if_due_with(Retention::Days30, now);
    }

    pub fn prune_if_due_with(&mut self, retention: Retention, now: f64) {
        if now < self.next_compact {
            return;
        }
        self.next_compact = now + COMPACT_EVERY;
        if !self.stored() {
            return;
        }
        self.compact_with(retention, now);
        self.tails = None;
        self.wallets.clear();
        self.cache.take();
    }

    /// 저장된 기록이 있는지 (파일 크기만 확인)
    pub fn stored(&self) -> bool {
        std::fs::metadata(&self.path).is_ok_and(|m| m.len() > 0)
    }

    /// 저장된 값 전체 (시각 순서)
    pub fn points(&self, now: f64) -> Vec<Point> {
        read(&self.path, now).points
    }

    /// 저장된 마일스톤 전체 (시각 순서)
    pub fn events(&self, now: f64) -> Vec<Event> {
        read(&self.path, now).events
    }

    /// 기록 전체 삭제. 직전 리필권·쿠폰·크레딧도 잊음 (지우기 전 값과 비교한 마일스톤이 지운 뒤에 생기지 않게)
    pub fn clear(&mut self) -> std::io::Result<()> {
        match std::fs::remove_file(&self.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        self.tails = Some(HashMap::new());
        self.wallets.clear();
        self.save_refills_seen(HashMap::new());
        self.appended = 0;
        self.revision += 1;
        self.cache.take();
        Ok(())
    }

    /// 지운 계정의 기록 삭제 (같은 번호로 새 계정을 만들어도 섞이지 않게: 그 계정의 직전 리필권·쿠폰·크레딧도 잊음).
    /// 읽기 한도([`MAX_READ`])와 상관없이 파일 전체를 한 줄씩 훑어, 그 계정(사용률 값·마일스톤)·깨진 줄·보관 기간 지난 줄을 뺀 새 파일로 바꿈
    /// (뺄 줄이 없으면 그대로, 남는 줄이 없으면 파일을 지움)
    pub fn forget_account(&mut self, id: &str, now: f64) -> std::io::Result<()> {
        self.forget_account_with(id, Retention::Days30, now)
    }

    pub fn forget_account_with(&mut self, id: &str, retention: Retention, now: f64) -> std::io::Result<()> {
        if let Some(tails) = self.tails.as_mut() {
            tails.retain(|(account, _), _| account != id);
        }
        self.wallets.remove(id);
        if self.refills_seen().contains_key(id) {
            let mut seen = self.refills_seen().clone();
            seen.remove(id);
            self.save_refills_seen(seen);
        }
        self.cache.take();
        let keep = |account: &str| account != id;
        let (kept, dropped) = filter_file_with(&self.path, now, retention, keep, &mut std::io::sink())?;
        if !dropped {
            return Ok(());
        }
        if kept == 0 {
            write_all(&self.path, &[], &[])?;
        } else {
            crate::config::write_with(&self.path, |file| {
                let mut out = std::io::BufWriter::new(file);
                filter_file_with(&self.path, now, retention, keep, &mut out)?;
                out.flush()
            })?;
        }
        self.appended = 0;
        self.revision += 1;
        Ok(())
    }

    /// 기록을 끔: 메모리에 둔 값을 비움 (파일은 그대로)
    pub fn unload(&mut self) {
        self.tails = None;
        self.wallets.clear();
        self.appended = 0;
        self.cache.take();
        #[cfg(any(test, feature = "mock"))]
        {
            self.mock_seeded = false;
        }
    }

    /// 설정 창의 기록 페이지. 같은 조건(파일·보기 설정·분·언어·계정)이면 지난 결과를 그대로
    pub fn view(&self, accounts: &[Account], opts: &Options, now: f64) -> Value {
        self.view_with(accounts, opts, Retention::Days30, now)
    }

    pub fn view_with(&self, accounts: &[Account], opts: &Options, retention: Retention, now: f64) -> Value {
        let names: String = accounts.iter().map(|a| format!("{}:{}:{}", a.id, a.provider, a.label)).collect::<Vec<_>>().join(",");
        let key = format!("{}|{opts:?}|{retention:?}|{}|{}|{names}", self.revision, (now / MINUTE).floor(), crate::i18n::lang().code());
        if let Some((cached, value)) = self.cache.borrow().as_ref() {
            if *cached == key {
                return value.clone();
            }
        }
        let stored = if effective_range(opts.range, retention) == Range::All && opts.selected_meters.len() >= 2 {
            read_all_with(&self.path, now, retention).unwrap_or_else(|_| read_with(&self.path, now, retention))
        } else {
            read_with(&self.path, now, retention)
        };
        let oldest = if matches!(opts.range, Range::Custom(..)) && retention == Retention::Unlimited {
            self.oldest_stored_point(retention, now)
        } else {
            None
        };
        let value = view_with_oldest(&stored.points, &stored.events, accounts, opts, retention, oldest, now);
        *self.cache.borrow_mut() = Some((key, value.clone()));
        value
    }

    /// 테스트 빌드: 기록이 비어 있으면 지금 계정·그래프로 가짜 30일 기록(마일스톤 포함)을 넣음 (켤 때·앱 시작 후 한 번)
    #[cfg(any(test, feature = "mock"))]
    pub fn seed_mock(&mut self, snap: &Snapshot) {
        self.seed_mock_with(snap, Retention::Days30);
    }

    #[cfg(any(test, feature = "mock"))]
    pub fn seed_mock_with(&mut self, snap: &Snapshot, retention: Retention) {
        if std::mem::replace(&mut self.mock_seeded, true) || self.stored() {
            return;
        }
        let (points, events) = synthetic(snap, snap.now);
        let (points, events) = compacted_with(points, events, retention, snap.now);
        if write_all(&self.path, &points, &events).is_ok() {
            self.tails = Some(tails_of(&points));
            self.revision += 1;
            self.appended = 0;
            self.next_compact = snap.now + COMPACT_EVERY;
        }
    }
}

// ------------------------------------------------------------------ 화면 계산

/// 보는 기간
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Range {
    /// 이번 주기: 고른 그래프의 지금 창 (리셋 시각 - 창 길이 ~ 리셋 시각). 끝난 창뿐이면 마지막 창
    Cycle,
    /// 24시간: 시간별 24칸, 눈금 4시간마다
    Day,
    /// 7일: 하루씩 7칸
    Week,
    /// 30일: 하루씩 30칸, 눈금 5일마다
    Month,
    Quarter,
    Year,
    All,
    /// 직접 지정 (시작, 끝 epoch 초): 이번 주기처럼 깔끔한 단위의 막대, 눈금 7개 이하
    Custom(f64, f64),
}

impl Range {
    pub const DEFAULT: &'static str = "24h";

    /// 정해진 기간 ("custom"은 기간이 따로 있어 [`saved_span`]으로)
    pub fn of(key: &str) -> Option<Self> {
        match key {
            "cycle" => Some(Range::Cycle),
            "24h" => Some(Range::Day),
            "7d" => Some(Range::Week),
            "30d" => Some(Range::Month),
            "90d" => Some(Range::Quarter),
            "1y" => Some(Range::Year),
            "all" => Some(Range::All),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Range::Cycle => "cycle",
            Range::Day => "24h",
            Range::Week => "7d",
            Range::Month => "30d",
            Range::Quarter => "90d",
            Range::Year => "1y",
            Range::All => "all",
            Range::Custom(..) => "custom",
        }
    }
}

fn effective_range(range: Range, retention: Retention) -> Range {
    match (range, retention) {
        (Range::All, Retention::Days30) | (Range::Quarter | Range::Year, Retention::Days30) => Range::Month,
        (Range::All | Range::Year, Retention::Days90) => Range::Quarter,
        (Range::All, Retention::Year1) => Range::Year,
        (range, _) => range,
    }
}

/// 그래프에 표시할 마일스톤 (설정 `historyMsReset`·`historyMsRefill`·`historyMsCoupon`·`historyMsAlerts`, 기본 모두 켜짐)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marks {
    pub reset: bool,
    pub refill: bool,
    pub coupon: bool,
    /// 알림 기준선 (가로선은 컨트롤러가 그래프의 알림 설정으로 붙임: [`alert_lines`])
    pub alerts: bool,
}

impl Default for Marks {
    fn default() -> Self {
        Marks { reset: true, refill: true, coupon: true, alerts: true }
    }
}

/// 기록 페이지 보기 설정
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub range: Range,
    /// 계정 번호 (없거나 지운 계정이면 기록이 있는 첫 계정)
    pub account: String,
    /// 그래프 이름 (없으면 지금도 오는 그래프 중 가장 짧은 창)
    pub meter: String,
    /// Selected meter keys; empty means the legacy single `meter` selection.
    pub selected_meters: Vec<String>,
    /// 그래프를 겹쳐 볼 때 이번 주기의 기준 그래프 키 (설정 `historyCycleMeter`). 고르지 않은 그래프면 첫 선택
    pub cycle_meter: String,
    /// 남은 양으로 보기 (설정 `historyBasis` "left")
    pub left: bool,
    pub marks: Marks,
}

impl Options {
    pub fn new(range: Range) -> Self {
        Options { range, account: String::new(), meter: String::new(), selected_meters: Vec::new(), cycle_meter: String::new(), left: false, marks: Marks::default() }
    }
}

/// 직접 지정 기간이 될 수 있는 범위: 30일 전 ~ 지금 시간 칸의 끝
fn span_limits_with(now: f64, retention: Retention, oldest: Option<f64>) -> (f64, f64) {
    let lower = match retention.seconds() {
        Some(seconds) => now - seconds,
        None => oldest.filter(|ts| ts.is_finite() && *ts < now - KEEP_SECS)
            .map(|ts| {
                let day = time::local(ts);
                time::local_to_ts(day.year, day.month, day.day, 0, 0).unwrap_or(ts)
            })
            .unwrap_or(now - KEEP_SECS),
    };
    (lower, hour_start(now) + HOUR)
}

/// 저장된 직접 지정 기간 (범위 밖은 잘라 냄). 1시간보다 짧아지면 None (30일 넘게 지난 기간 등)
pub fn saved_span(from: Option<f64>, to: Option<f64>, now: f64) -> Option<(f64, f64)> {
    saved_span_with(from, to, now, Retention::Days30)
}

pub fn saved_span_with(from: Option<f64>, to: Option<f64>, now: f64, retention: Retention) -> Option<(f64, f64)> {
    saved_span_with_oldest(from, to, now, retention, None)
}

pub fn saved_span_with_oldest(from: Option<f64>, to: Option<f64>, now: f64, retention: Retention, oldest: Option<f64>) -> Option<(f64, f64)> {
    let (lo, hi) = span_limits_with(now, retention, oldest);
    let (from, to) = (from.filter(|v| v.is_finite())?.max(lo), to.filter(|v| v.is_finite())?.min(hi));
    (to - from >= HOUR).then_some((from, to))
}

/// 직접 지정의 처음 기간: 지금 시간 칸까지 24시간 (현지 정시)
pub fn default_span(now: f64) -> (f64, f64) {
    let end = hour_start(now) + HOUR;
    (end - DAY, end)
}

/// 다음 현지 정시 (이미 정시면 그대로)
fn hour_ceil(ts: f64) -> f64 {
    let start = hour_start(ts);
    if start < ts { start + HOUR } else { start }
}

/// 며칠 전(오늘 0)의 현지 시각 (0~24시, 24시는 다음 날 0시)
fn day_hour(back: i64, hour: u32, now: f64) -> Option<f64> {
    let t = time::local(now);
    let (y, m, d) = time::add_days(t.year, t.month, t.day, i64::from(hour / 24) - back);
    time::local_to_ts(y, m, d, hour % 24, 0)
}

/// 직접 지정 기간 바꾸기 (`historySpan`). 범위 [30일 전, 지금 시간 칸의 끝] 안, 적어도 1시간
/// - `"<시작>:<끝>"`: epoch 초 (최근 리셋 주기를 눌렀을 때 그 주기 그대로)
/// - `"from:<며칠 전>:<시>"` (0~23시) / `"to:<며칠 전>:<시>"` (1~24시): 날짜·시각 고르기. 다른 쪽은 그대로 두고,
///   거꾸로 되거나 1시간보다 짧아지면 다른 쪽을 1시간 떨어진 곳으로 옮김
pub fn span_input(text: &str, current: (f64, f64), now: f64) -> Option<(f64, f64)> {
    span_input_with(text, current, now, Retention::Days30)
}

pub fn span_input_with(text: &str, current: (f64, f64), now: f64, retention: Retention) -> Option<(f64, f64)> {
    span_input_with_oldest(text, current, now, retention, None)
}

pub fn span_input_with_oldest(text: &str, current: (f64, f64), now: f64, retention: Retention, oldest: Option<f64>) -> Option<(f64, f64)> {
    let (lo, hi) = span_limits_with(now, retention, oldest);
    let parts: Vec<&str> = text.split(':').map(str::trim).collect();
    match parts.as_slice() {
        [from, to] => {
            let (from, to) = (from.parse::<f64>().ok()?, to.parse::<f64>().ok()?);
            // 범위와 겹치지 않는 기간은 받지 않음 (30일 넘게 지난 주기 등)
            if !(from.is_finite() && to.is_finite() && from < to && to > lo && from < hi) {
                return None;
            }
            fit(from.max(lo).round(), to.min(hi).round(), true, lo, hi)
        }
        [side, back, hour] => {
            let (back, hour) = (back.parse::<i64>().ok()?, hour.parse::<u32>().ok()?);
            let max_days = match retention.seconds() {
                Some(seconds) => (seconds / DAY) as i64,
                None => (time::local(now).day_number() - time::local(lo).day_number()).max(30),
            };
            if !(0..=max_days).contains(&back) {
                return None;
            }
            let lo = hour_ceil(lo);
            match *side {
                "from" if hour <= 23 => fit(day_hour(back, hour, now)?.clamp(lo, hi - HOUR), current.1.min(hi), true, lo, hi),
                "to" if (1..=24).contains(&hour) => fit(current.0.max(lo), day_hour(back, hour, now)?.clamp(lo + HOUR, hi), false, lo, hi),
                _ => None,
            }
        }
        _ => None,
    }
}

/// 적어도 1시간이 되게: 모자라면 고치지 않은 쪽을 옮김 (`keep_from`이면 시작을 그대로)
fn fit(from: f64, to: f64, keep_from: bool, lo: f64, hi: f64) -> Option<(f64, f64)> {
    if to - from >= HOUR {
        return Some((from, to));
    }
    let (from, to) = if keep_from {
        let to = (from + HOUR).min(hi);
        (to - HOUR, to)
    } else {
        let from = (to - HOUR).max(lo);
        (from, from + HOUR)
    };
    (from >= lo - 1.0 && to <= hi + 1.0).then_some((from, to))
}

/// 시각 이름 (고르기 목록): 15시 / 3 PM. 24시는 끝 시각 (다음 날 0시)
fn hour_name(hour: u32) -> String {
    if !crate::i18n::is_en() {
        return format!("{hour}시");
    }
    match hour {
        0 => "12 AM".into(),
        24 => "Midnight".into(),
        12 => "12 PM".into(),
        h if h < 12 => format!("{h} AM"),
        h => format!("{} PM", h - 12),
    }
}

/// 직접 지정 고르기 목록: 날짜(오늘부터 30일 전까지), 시작 시각(0~23시), 끝 시각(1~24시), 지금 고른 칸
fn span_picker_with(from: f64, to: f64, now: f64, retention: Retention, oldest: Option<f64>) -> Value {
    let today = time::local(now);
    let max_days = match retention.seconds() {
        Some(seconds) => (seconds / DAY).ceil() as i64,
        None => (today.day_number() - time::local(span_limits_with(now, retention, oldest).0).day_number()).max(30),
    };
    let back = |ts: f64| (today.day_number() - time::local(ts).day_number()).clamp(0, max_days);
    let days: Vec<String> = (0..=max_days)
        .map(|i: i64| {
            let (y, m, d) = time::add_days(today.year, today.month, today.day, -i);
            let noon = time::local_to_ts(y, m, d, 12, 0).unwrap_or(now - i as f64 * DAY);
            match i {
                0 => crate::tr!("오늘", "Today").to_string(),
                1 => crate::tr!("어제", "Yesterday").to_string(),
                _ => texts::fmt_date(noon),
            }
        })
        .collect();
    // 끝은 그 시각 직전이 든 칸 (0시 끝은 전날 24시, 정시가 아니면 올림)
    let last = to - 1.0;
    json!({
        "days": days,
        "startHours": (0..24).map(hour_name).collect::<Vec<_>>(),
        "endHours": (1..=24).map(hour_name).collect::<Vec<_>>(),
        "fromDay": back(from),
        "fromHour": time::local(from).hour,
        "toDay": back(last),
        "toHour": time::local(last).hour + 1,
    })
}

/// 그래프 이름의 창 부분: "Fable 주간" → "주간", "Claude·GPT 5시간" → "5시간"
fn window_kind(label: &str) -> &str {
    label.rsplit(' ').next().unwrap_or(label)
}

/// 창 길이 (초): 5시간, 주간 7일, 2일, 90분. 모르면 None
pub fn window_secs(label: &str) -> Option<f64> {
    let window = window_kind(label);
    if window == "주간" {
        return Some(7.0 * DAY);
    }
    [("시간", HOUR), ("일", DAY), ("분", MINUTE)].iter().find_map(|(suffix, unit)| {
        window
            .strip_suffix(suffix)
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse::<u32>().ok())
            .map(|n| f64::from(n) * unit)
    })
}

/// 그래프 순서: 짧은 창 먼저, 같은 창이면 이름 없는 기본 그래프 먼저
fn rank(label: &str) -> (u64, bool, &str) {
    (window_secs(label).map_or(u64::MAX, |s| s as u64), label.contains(' '), label)
}

/// 계정 이름: 붙인 이름, 없으면 공급자 이름 (같은 공급자의 이름 없는 계정이 여럿이면 번호)
fn account_names(list: &[Account]) -> Vec<String> {
    let plain = |a: &Account| -> Option<String> {
        a.label.trim().is_empty().then(||
            crate::engine::ProviderId::from_key(&a.provider).map_or_else(|| a.provider.clone(), |id| id.name().into())
        )
    };
    (0..list.len())
        .map(|i| match plain(&list[i]) {
            None => list[i].label.trim().to_string(),
            Some(name) if list.iter().filter(|a| plain(a).as_deref() == Some(name.as_str())).count() == 1 => name,
            Some(name) => format!("{name} {}", list[..=i].iter().filter(|a| plain(a).as_deref() == Some(name.as_str())).count()),
        })
        .collect()
}

/// 한 그래프의 값들 (시각 순서). 등록된 계정만
struct Series<'a> {
    account: usize,
    meter: &'a str,
    points: Vec<&'a Point>,
}

fn series_of<'a>(points: &'a [Point], accounts: &[Account]) -> Vec<Series<'a>> {
    let mut index: HashMap<(&str, &str), usize> = HashMap::new();
    let mut out: Vec<Series<'a>> = Vec::new();
    for p in points {
        let Some(account) = accounts.iter().position(|a| a.id == p.account_id) else { continue };
        let at = *index.entry((p.account_id.as_str(), p.meter.as_str())).or_insert_with(|| {
            out.push(Series { account, meter: &p.meter, points: Vec::new() });
            out.len() - 1
        });
        out[at].points.push(p);
    }
    for series in &mut out {
        series.points.sort_by(|a, b| a.ts.total_cmp(&b.ts));
        series.points = without_stale_windows(std::mem::take(&mut series.points));
    }
    out
}

/// 그래프 한 칸 (막대 하나, 또는 선 그래프의 점 하나)
struct Slot {
    start: f64,
    end: f64,
    tip: String,
    now: bool,
}

/// 그래프 틀: 막대 칸, 선 그래프에서 막대 한 칸을 나누는 수, 아래 눈금(글자, 왼쪽부터 0~1), 지금 위치
struct Frame {
    start: f64,
    end: f64,
    slots: Vec<Slot>,
    split: usize,
    ticks: Vec<(String, f64)>,
    now_at: Option<f64>,
}

/// 막대·점 길이로 쓰는 깔끔한 단위
const NICE: [f64; 13] = [
    MINUTE, 2.0 * MINUTE, 5.0 * MINUTE, 10.0 * MINUTE, 15.0 * MINUTE, 30.0 * MINUTE,
    HOUR, 2.0 * HOUR, 3.0 * HOUR, 4.0 * HOUR, 6.0 * HOUR, 12.0 * HOUR, DAY,
];
/// 이번 주기 눈금 간격 (7개 이하가 되는 가장 짧은 것)
const TICK_STEPS: [f64; 9] = [15.0 * MINUTE, 30.0 * MINUTE, HOUR, 2.0 * HOUR, 3.0 * HOUR, 6.0 * HOUR, 12.0 * HOUR, DAY, 2.0 * DAY];

/// `whole`이 `part`로 나누어떨어지는지 (초 단위 오차 허용)
fn divides(part: f64, whole: f64) -> bool {
    ((whole / part).round() * part - whole).abs() < 1.0
}

/// 오늘 / 어제 / 내일 / 12월 9일(화)
fn day_name(ts: f64, now: f64) -> String {
    match time::local(ts).day_number() - time::local(now).day_number() {
        0 => crate::tr!("오늘", "Today").into(),
        -1 => crate::tr!("어제", "Yesterday").into(),
        1 => crate::tr!("내일", "Tomorrow").into(),
        _ => texts::fmt_date(ts),
    }
}

/// 어제 오후 4시 20분 / Yesterday 4:20 PM
fn moment(ts: f64, now: f64) -> String {
    let t = time::local(ts);
    format!("{} {}", day_name(ts, now), texts::clock(t.hour, t.minute))
}

/// 칸 설명: 오늘 오후 3시 ~ 오후 4시 / 어제 오후 11시 ~ 자정 / 12월 3일(수) 오후 6시 ~ 어제 오전 2시
fn span_tip(start: f64, end: f64, now: f64) -> String {
    let (a, b) = (time::local(start), time::local(end));
    let sep = crate::tr!(" ~ ", " – ");
    let to_midnight = b.hour == 0 && b.minute == 0 && b.day_number() == a.day_number() + 1;
    if a.day_number() == b.day_number() || to_midnight {
        format!("{}{sep}{}", moment(start, now), texts::clock(b.hour, b.minute))
    } else {
        format!("{}{sep}{}", moment(start, now), moment(end, now))
    }
}

/// 하루 칸 설명: 오늘 · 12월 9일(화) / 12월 3일(수)
fn day_tip(start: f64, now: f64) -> String {
    let mid = start + HOUR;
    match time::local(now).day_number() - time::local(mid).day_number() {
        0 | 1 => format!("{} · {}", day_name(mid, now), texts::fmt_date(mid)),
        _ => texts::fmt_date(mid),
    }
}

/// 눈금 시각: 15시 / 15:30 (영어 3 PM / 3:30 PM)
fn tick_clock(ts: f64) -> String {
    let t = time::local(ts);
    if crate::i18n::is_en() {
        let h12 = if t.hour.is_multiple_of(12) { 12 } else { t.hour % 12 };
        let ampm = if t.hour < 12 { "AM" } else { "PM" };
        if t.minute == 0 {
            format!("{h12} {ampm}")
        } else {
            format!("{h12}:{:02} {ampm}", t.minute)
        }
    } else if t.minute == 0 {
        format!("{}시", t.hour)
    } else {
        format!("{}:{:02}", t.hour, t.minute)
    }
}

/// 지금 시간의 시작 (현지 정시)
fn hour_start(now: f64) -> f64 {
    let whole = now.floor();
    whole - f64::from(time::local(now).minute) * MINUTE - whole.rem_euclid(MINUTE)
}

/// 기간별 그래프 틀. 이번 주기는 창이 있을 때만
fn frame(range: Range, window: Option<(f64, f64)>, now: f64) -> Option<Frame> {
    match range {
        Range::Day => {
            let end = hour_start(now) + HOUR;
            let start = end - DAY;
            let slots = (0..24)
                .map(|i| {
                    let s = start + f64::from(i) * HOUR;
                    Slot { start: s, end: s + HOUR, tip: span_tip(s, s + HOUR, now), now: i == 23 }
                })
                .collect();
            // 4시간마다 7개, 오른쪽 끝은 지금 (지금 시간 칸)
            let ticks = (0..=6)
                .map(|j| {
                    let label = if j == 6 { crate::tr!("지금", "Now").to_string() } else { tick_clock(start + f64::from(j) * 4.0 * HOUR) };
                    (label, f64::from(j) / 6.0)
                })
                .collect();
            Some(Frame { start, end, slots, split: 6, ticks, now_at: None })
        }
        Range::Week | Range::Month => {
            let today = time::local(now);
            let n: i64 = if range == Range::Week { 7 } else { 30 };
            let mut slots = Vec::new();
            let mut ticks = Vec::new();
            for i in 0..n {
                let back = n - 1 - i;
                let (y, m, d) = time::add_days(today.year, today.month, today.day, -back);
                let (ny, nm, nd) = time::add_days(y, m, d, 1);
                let start = time::local_to_ts(y, m, d, 0, 0).unwrap_or(now - back as f64 * DAY);
                let end = time::local_to_ts(ny, nm, nd, 0, 0).unwrap_or(start + DAY);
                // 하루 안쪽 시각으로 요일·날짜를 읽음 (자정에 서머타임이 바뀌는 곳)
                let t = time::local(start + HOUR);
                if range == Range::Week || back % 5 == 0 {
                    let label = match (back, range) {
                        (0, _) => crate::tr!("오늘", "Today").to_string(),
                        (_, Range::Week) => texts::weekday(t.weekday).to_string(),
                        _ => texts::short_date(&t),
                    };
                    ticks.push((label, (i as f64 + 0.5) / n as f64));
                }
                slots.push(Slot { start, end, tip: day_tip(start, now), now: back == 0 });
            }
            let (start, end) = (slots[0].start, slots[slots.len() - 1].end);
            // 7일: 2시간씩 84점, 30일: 6시간씩 120점
            let split = if range == Range::Week { 12 } else { 4 };
            Some(Frame { start, end, slots, split, ticks, now_at: None })
        }
        Range::Quarter | Range::Year | Range::All => {
            let start = match range {
                Range::Quarter => now - 90.0 * DAY,
                Range::Year => now - 365.0 * DAY,
                Range::All => window.map_or(now - KEEP_SECS, |(first, _)| first),
                _ => unreachable!(),
            };
            long_frame(start, now, now)
        }
        Range::Cycle => {
            let (start, end) = window?;
            span_frame(start, end, now)
        }
        Range::Custom(start, end) => span_frame(start, end, now),
    }
}

fn long_frame(start: f64, end: f64, now: f64) -> Option<Frame> {
    let len = end - start;
    if !len.is_finite() || len <= 0.0 { return None; }
    let slots = (0..30).map(|i| {
        let a = start + len * i as f64 / 30.0;
        let b = start + len * (i + 1) as f64 / 30.0;
        Slot { start: a, end: b, tip: span_tip(a, b, now), now: a <= now && now <= b }
    }).collect();
    let ticks = (0..=6).map(|i| {
        let at = start + len * i as f64 / 6.0;
        let t = time::local(at);
        let label = if len > 365.0 * DAY { format!("{:02}/{:02}", t.year % 100, t.month) }
            else { format!("{:02}/{:02}", t.month, t.day) };
        (label, i as f64 / 6.0)
    }).collect();
    Some(Frame { start, end, slots, split: 5, ticks, now_at: None })
}

/// 이번 주기·직접 지정 틀: 막대는 깔끔한 단위, 선 그래프 점은 150개 안팎, 눈금 7개 이하
fn span_frame(start: f64, end: f64, now: f64) -> Option<Frame> {
    let len = end - start;
    if !(len.is_finite() && len >= MINUTE) {
        return None;
    }
    // 막대 36개 이하로 나누어떨어지는 가장 짧은 단위 (5시간 → 10분 30칸, 7일 → 6시간 28칸).
    // 없으면 72개 이하 (직접 지정 55시간 → 1시간 55칸), 그래도 없으면 30칸
    let fits = |most: f64| NICE.iter().copied().find(|b| len / b <= most + 1e-9 && divides(*b, len));
    let bucket = fits(36.0).or_else(|| fits(72.0)).unwrap_or(len / 30.0);
    let n = (len / bucket).round().max(1.0) as usize;
    // 선 그래프 점: 150개 안팎, 막대 한 칸을 나누어떨어지게
    let split = NICE
        .iter()
        .copied()
        .find(|s| *s >= len / 150.0 - 1e-9 && *s <= bucket && divides(*s, bucket))
        .map_or(4, |s| (bucket / s).round().max(1.0) as usize);
    let slots = (0..n)
        .map(|i| {
            let s = start + i as f64 * bucket;
            let e = if i + 1 == n { end } else { s + bucket };
            Slot { start: s, end: e, tip: span_tip(s, e, now), now: s <= now && now < e }
        })
        .collect();
    let step = TICK_STEPS.iter().copied().find(|s| len / s <= 7.0 + 1e-9).unwrap_or(len / 6.0);
    let count = (len / step + 1e-6).floor() as u32;
    // 하루를 넘는 기간의 시각 눈금은 날짜가 바뀌는 곳(과 처음)에 날짜를 붙임: 12/8 9시, 15시, 21시, 12/9 3시
    let days = time::local(start).day_number() != time::local(end - 1.0).day_number();
    let mut day = None;
    let ticks = (0..=count)
        .map(|k| {
            let t = start + f64::from(k) * step;
            let parts = time::local(t);
            let label = if step >= DAY {
                texts::short_date(&parts)
            } else if days && day != Some(parts.day_number()) {
                format!("{} {}", texts::short_date(&parts), tick_clock(t))
            } else {
                tick_clock(t)
            };
            day = Some(parts.day_number());
            (label, (f64::from(k) * step / len).min(1.0))
        })
        .collect();
    let now_at = (start < now && now < end).then(|| (now - start) / len);
    Some(Frame { start, end, slots, split, ticks, now_at })
}

/// 선 그래프 점: 막대 칸마다 `split`개
fn samples(frame: &Frame, now: f64) -> Vec<Slot> {
    let mut out = Vec::with_capacity(frame.slots.len() * frame.split);
    for slot in &frame.slots {
        let step = (slot.end - slot.start) / frame.split as f64;
        for j in 0..frame.split {
            let s = slot.start + j as f64 * step;
            out.push(Slot { start: s, end: s + step, tip: span_tip(s, s + step, now), now: s <= now && now < s + step });
        }
    }
    out
}

/// 한 칸에 모은 값: 값이 이어진 시간, 시간 × 사용률 합, 가장 높은 값과 그 시각
#[derive(Clone, Copy, Default)]
struct Bucket {
    covered: f64,
    weighted: f64,
    peak: f64,
    peak_at: f64,
    has: bool,
}

impl Bucket {
    fn average(&self) -> f64 {
        self.weighted / self.covered.max(1.0)
    }
}

/// 값 하나가 다음 값(또는 [`COVER_SECS`], 지금)까지 이어진다고 보고 칸마다 나눠 담음. 그사이에 리셋 시각이 지나면 리셋 뒤로는 0%
/// (한도가 풀린 것은 알고 있으므로 다음 값까지 0%로 이어짐). 앱이 꺼져 있던 동안은 이어지지 않음 (빈칸)
fn spread(points: &[&Point], slots: &[Slot], now: f64) -> Vec<Bucket> {
    spread_in(points, slots, now, f64::NEG_INFINITY, f64::INFINITY)
}

/// [`spread`]에서 `lo`~`hi` 안만 담음 (리셋마다 나눠 그리는 선 그래프)
fn spread_in(points: &[&Point], slots: &[Slot], now: f64, lo: f64, hi: f64) -> Vec<Bucket> {
    let mut buckets = vec![Bucket::default(); slots.len()];
    let (Some(first), Some(last)) = (slots.first(), slots.last()) else { return buckets };
    for (i, p) in points.iter().enumerate() {
        // 공급자 시계가 조금 앞선 값은 지금 받은 것으로
        if p.ts > now + CLOCK_SLACK {
            break;
        }
        let ts = p.ts.min(now);
        // 방금 받은 값도 그 칸에 보이게 (최소 1초)
        let end = points.get(i + 1).map_or(f64::INFINITY, |n| n.ts).min(ts + COVER_SECS).min(now).max(ts + 1.0);
        let (value_end, zero_end) = match p.resets_at {
            // 이미 지난 리셋 (예전 줄): 받은 순간만
            Some(reset) if reset <= ts => (ts + 1.0, ts + 1.0),
            Some(reset) if reset < end => (reset, end),
            _ => (end, end),
        };
        for (from, to, ratio) in [(ts, value_end, p.ratio), (value_end, zero_end, 0.0)] {
            let (from, to) = (from.max(lo), to.min(hi));
            if to <= from || to <= first.start || from >= last.end {
                continue;
            }
            let at = slots.partition_point(|s| s.end <= from);
            for (slot, bucket) in slots.iter().zip(buckets.iter_mut()).skip(at) {
                if slot.start >= to {
                    break;
                }
                let overlap = to.min(slot.end) - from.max(slot.start);
                if overlap <= 0.0 {
                    continue;
                }
                bucket.covered += overlap;
                bucket.weighted += overlap * ratio;
                if !bucket.has || ratio > bucket.peak {
                    bucket.peak = ratio;
                    bucket.peak_at = from.max(slot.start);
                }
                bucket.has = true;
            }
        }
    }
    buckets
}

/// 리셋 경계(`cuts`, 시각 순서)마다 나눠 담음: 칸 가운데가 경계 뒤면 경계 뒤의 값만 (리셋 직전 높은 값이 새 주기 첫 점이 되지 않게)
fn spread_split(points: &[&Point], slots: &[Slot], cuts: &[f64], now: f64) -> Vec<Bucket> {
    if cuts.is_empty() {
        return spread(points, slots, now);
    }
    let edges: Vec<f64> = std::iter::once(f64::NEG_INFINITY).chain(cuts.iter().copied()).chain(std::iter::once(f64::INFINITY)).collect();
    let parts: Vec<Vec<Bucket>> = edges.windows(2).map(|w| spread_in(points, slots, now, w[0], w[1])).collect();
    slots
        .iter()
        .enumerate()
        .map(|(i, s)| parts[cuts.partition_point(|c| *c <= (s.start + s.end) / 2.0)][i])
        .collect()
}

/// 한 리셋 창 (같은 리셋 시각으로 이어진 값들)
struct Cycle {
    resets_at: f64,
    first: f64,
    /// 이 주기의 값을 처음 본 시각 (시작 전 창으로 보였으면 `first`보다 이름): 앞 주기는 늦어도 이때 끝남
    seen: f64,
    last: f64,
    last_ratio: f64,
    peak: f64,
    first_hit: Option<f64>,
}

impl Cycle {
    /// 창이 열린 시각: 리셋 시각 - 창 길이 (모르면 첫 값)
    fn start(&self, meter: &str) -> f64 {
        window_secs(meter).map(|len| self.resets_at - len).filter(|b| *b <= self.first + SAME_WINDOW_SECS).unwrap_or(self.first)
    }
}

/// 한 그래프의 리셋 창들 (오래된 것부터). 리셋 시각이 없는 값(창이 열리지 않은 때)은 넣지 않음
fn cycles(points: &[&Point], now: f64) -> Vec<Cycle> {
    let mut out: Vec<Cycle> = Vec::new();
    for p in points.iter().filter(|p| p.ts <= now + CLOCK_SLACK) {
        let Some(reset) = p.resets_at.filter(|r| *r > p.ts) else { continue };
        let ts = p.ts.min(now);
        match out.last_mut() {
            Some(c) if continues(&p.meter, (c.last, c.last_ratio, c.resets_at), ts, reset) => {
                // 시작 전 창: 주기는 창이 시작된 시각부터 (그 전 0% 값은 주기 밖). 아직 시작 전이면 이번 값부터
                // (처음 본 때부터로 두면 쓰지 않은 동안 주기가 창 길이보다 계속 길어짐)
                if c.peak <= 0.0 {
                    if let Some(len) = window_secs(&p.meter) {
                        c.first = (reset - len).clamp(c.first, ts);
                    }
                }
                c.last = ts;
                c.last_ratio = p.ratio;
                c.peak = c.peak.max(p.ratio);
                if c.first_hit.is_none() && texts::spent(p.ratio) { c.first_hit = Some(ts); }
                c.resets_at = reset;
            }
            _ => out.push(Cycle { resets_at: reset, first: ts, seen: ts, last: ts, last_ratio: p.ratio, peak: p.ratio, first_hit: texts::spent(p.ratio).then_some(ts) }),
        }
    }
    out
}

fn pct(ratio: f64) -> String {
    format!("{}", (ratio * 100.0).round() as i64)
}

fn pct1(ratio: f64) -> f64 {
    (ratio * 1000.0).round() / 10.0
}

/// 색: 100% 빨강, 80% 이상 주황
fn tone(ratio: f64) -> &'static str {
    if texts::spent(ratio) {
        "danger"
    } else if ratio >= 0.8 {
        "warn"
    } else {
        ""
    }
}

fn kpi(label: &str, value: String, unit: &str, sub: String, tone: &str) -> Value {
    json!({ "label": label, "value": value, "unit": unit, "sub": sub, "tone": tone })
}

/// 리셋 경계: 앞 주기가 끝나고 다음 주기가 시작한 시각 (리셋 시각, 일찍 끝났으면 새 창이 열린 시각, 시작 전 창이면 처음 본 시각)
#[derive(Clone, Copy, Debug, PartialEq)]
struct Boundary {
    at: f64,
    /// 리필권 사용과 같은 때 (리셋 표시 대신 리필권 표시)
    refill: bool,
}

/// `start`~`end` 안의 리셋 경계 (오래된 것부터)
fn boundaries(meter: &str, windows: &[Cycle], refills: &[f64], start: f64, end: f64) -> Vec<Boundary> {
    windows.windows(2).map(|pair| boundary(meter, &pair[0], &pair[1], refills)).filter(|b| b.at > start && b.at < end).collect()
}

/// `before` 주기가 끝나고 `after` 주기가 시작한 경계
fn boundary(meter: &str, before: &Cycle, after: &Cycle, refills: &[f64]) -> Boundary {
    // 늦어도 다음 창이 열린 때 (앱이 꺼진 동안 열렸으면 처음 본 때보다 이름), 시작 전 창으로 먼저 보였으면 처음 본 때
    let at = before.resets_at.min(after.seen).min(after.start(meter)).max(before.last);
    // 리필권: 경계 근처, 아니면 앞 주기의 마지막 값과 다음 주기를 처음 본 때 사이 (앱이 꺼진 동안 쓴 리필권은 그 시각에 경계)
    let near = refills.iter().any(|r| (r - at).abs() <= REFILL_NEAR_SECS);
    let between = refills.iter().copied().filter(|r| *r > before.last && *r < after.seen).reduce(f64::max);
    match between {
        Some(r) if !near => Boundary { at: r, refill: true },
        _ => Boundary { at, refill: near },
    }
}

/// 주기가 끝난 시각: 다음 주기가 있으면 그 경계 (리필권·요금제 변경으로 일찍 끝난 주기), 없으면 리셋 시각
fn cycle_end(meter: &str, windows: &[Cycle], cycle: &Cycle, refills: &[f64]) -> f64 {
    let next = windows.iter().position(|c| std::ptr::eq(c, cycle)).and_then(|i| windows.get(i + 1));
    next.map_or(cycle.resets_at, |n| boundary(meter, cycle, n, refills).at.min(cycle.resets_at))
}

/// 시각의 가로 위치 (0~1): 칸 번호 기준 (칸 길이가 조금씩 다른 서머타임 날도 막대·점과 맞게)
fn place(slots: &[Slot], ts: f64) -> f64 {
    let Some(last) = slots.len().checked_sub(1) else { return 0.0 };
    let i = slots.partition_point(|s| s.end <= ts).min(last);
    let s = &slots[i];
    let within = ((ts - s.start) / (s.end - s.start).max(1.0)).clamp(0.0, 1.0);
    (((i as f64 + within) / slots.len() as f64).clamp(0.0, 1.0) * 100_000.0).round() / 100_000.0
}

/// 그래프의 마일스톤 하나: 시각, 종류(reset | refill | coupon), 말풍선 글자
struct Flag {
    ts: f64,
    kind: &'static str,
    text: String,
}

/// 금액: $4.20 (통화가 없으면 Codex 크레딧 수: 12.5 크레딧)
fn amount_text(e: &Event) -> String {
    let amount = e.amount.unwrap_or(0.0);
    match e.currency.as_deref() {
        Some(code) => crate::bridge::money_label(amount, code),
        None => {
            let n = format!("{:.2}", amount).trim_end_matches('0').trim_end_matches('.').to_string();
            crate::tr!(format!("{n} 크레딧"), format!("{n} credits"))
        }
    }
}

/// 말풍선 한 줄: 리필권 사용 · 오늘 오후 3시 20분 · 1장
fn event_text(e: &Event, now: f64) -> String {
    let at = moment(e.ts, now);
    match e.event {
        EventKind::Refill => {
            let n = e.count.unwrap_or(1);
            crate::tr!(format!("리필권 사용 · {at} · {n}장"), format!("Refill used · {at} · {n} {}", if n == 1 { "refill" } else { "refills" }))
        }
        EventKind::Coupon => crate::tr!(format!("쿠폰 사용 · {at} · {}", amount_text(e)), format!("Coupon used · {at} · {}", amount_text(e))),
        EventKind::Credit => crate::tr!(format!("크레딧 사용 · {at} · {}", amount_text(e)), format!("Credits used · {at} · {}", amount_text(e))),
    }
}

/// 그래프에 설정된 사용량 알림 기준(1~99%)이 있는지. 기준선 표시 여부와 무관.
pub fn has_alert_lines(at: &[f64]) -> bool {
    at.iter().any(|v| v.is_finite() && *v >= 1.0 && *v <= 99.0)
}

/// 그래프에 그릴 사용량 알림 기준선. 설정된 기준이 없으면 빈 배열.
/// 남은 양 보기에서는 100 − 기준 위치에 표시.
pub fn alert_lines(at: &[f64], show: bool, left: bool) -> Vec<Value> {
    let mut used: Vec<f64> = at.iter().copied().filter(|v| v.is_finite() && *v >= 1.0 && *v <= 99.0).map(f64::round).collect();
    used.sort_by(f64::total_cmp);
    used.dedup();
    if used.is_empty() || !show {
        return Vec::new();
    }
    used.iter()
        .map(|u| {
            let value = if left { 100.0 - u } else { *u };
            json!({ "at": value, "label": format!("{value}%"), "warn": *u >= 80.0, "default": false })
        })
        .collect()
}

/// 칸마다 값. 남은 양으로 보면 평균·최고 대신 100 - 값 (최고 사용률 → 최저 남은 양), 한도 도달은 그대로.
/// `mark`: 그 칸(과 `reach`칸 옆)의 마일스톤 글자 (말풍선)
fn cells(slots: &[Slot], buckets: &[Bucket], flags: &[Flag], reach: usize, left: bool, now: f64) -> Vec<Value> {
    let show = |ratio: f64| if left { 1.0 - ratio } else { ratio };
    let mut notes: Vec<Vec<&str>> = vec![Vec::new(); slots.len()];
    for flag in flags {
        let i = slots.partition_point(|s| s.end <= flag.ts);
        if i < slots.len() {
            for note in &mut notes[i.saturating_sub(reach)..=(i + reach).min(slots.len() - 1)] {
                note.push(&flag.text);
            }
        }
    }
    slots
        .iter()
        .zip(buckets)
        .zip(notes)
        .map(|((slot, b), note)| {
            json!({
                "tip": slot.tip,
                "avg": if b.has { pct1(show(b.average())) } else { 0.0 },
                "peak": if b.has { pct1(show(b.peak)) } else { 0.0 },
                "has": b.has,
                "hit": b.has && texts::spent(b.peak),
                "now": slot.now,
                "future": slot.start >= now,
                "mark": note.join("\n"),
            })
        })
        .collect()
}

/// 기록 페이지 JSON. 계정 하나 → 그 계정의 그래프 하나를 고르고, 기간별로
/// 요약 4개, 막대 칸(최고·평균), 선 그래프 점, 아래 눈금, 리셋 경계, 마일스톤, 최근 리셋 주기.
/// 계정이 없거나 지운 계정이면 기록이 있는 첫 계정, 그래프가 없으면 지금도 오는 그래프 중 가장 짧은 창
/// (요금제가 바뀌어 공급자가 더 주지 않는 그래프는 목록에 남지만 직접 고를 때만).
/// 선 그래프는 리셋마다 끊어 그림 (리셋 경계 `drops`): 보이는 리셋이 [`MAX_DROPS`]개 이하이고 점 하나가 창보다 짧을 때만
/// (7일·30일 × 5시간은 리셋이 너무 많아 추이만). 한도 리셋 표시도 그때만
pub fn view(points: &[Point], events: &[Event], accounts: &[Account], opts: &Options, now: f64) -> Value {
    view_with(points, events, accounts, opts, Retention::Days30, now)
}

pub fn view_with(points: &[Point], events: &[Event], accounts: &[Account], opts: &Options, retention: Retention, now: f64) -> Value {
    let oldest = points.iter().map(|p| p.ts).min_by(f64::total_cmp);
    view_with_oldest(points, events, accounts, opts, retention, oldest, now)
}

fn view_with_oldest(points: &[Point], events: &[Event], accounts: &[Account], opts: &Options, retention: Retention, oldest: Option<f64>, now: f64) -> Value {
    let initial = single_view_with_oldest(points, events, accounts, opts, retention, now, ViewHints { oldest, shared: None, multi: false, account_events: true });
    let available: Vec<String> = initial["meters"].as_array().into_iter().flatten().filter_map(|m| m["key"].as_str().map(str::to_owned)).collect();
    let mut selected: Vec<String> = available.iter().filter(|m| opts.selected_meters.contains(m)).cloned().collect();
    if selected.is_empty() && !available.is_empty() {
        selected.push(initial["meter"].as_str().unwrap_or(&available[0]).to_owned());
    }
    let mut views = Vec::new();
    let mut shared = None;
    // 이번 주기의 기준 그래프: 고른 그래프 중 `cycle_meter`, 없거나 고르지 않은 그래프면 첫 선택
    let cycle_meter = selected.iter().find(|m| **m == opts.cycle_meter).or(selected.first()).cloned().unwrap_or_default();
    if selected.len() >= 2 {
        if initial["range"] == "all" {
            let account = initial["account"].as_str().unwrap_or("");
            let first = points.iter().filter(|p| p.account_id == account && selected.contains(&p.meter) && p.ts <= now)
                .map(|p| p.ts).min_by(f64::total_cmp).unwrap_or(now - KEEP_SECS).min(now - DAY);
            shared = Some((first, now));
        } else if initial["range"] == "cycle" {
            let basis_opts = Options { meter: cycle_meter.clone(), ..opts.clone() };
            let basis = single_view_with_oldest(points, events, accounts, &basis_opts, retention, now, ViewHints { oldest, shared: None, multi: false, account_events: true });
            shared = Some((basis["frameStart"].as_f64().unwrap_or(now), basis["frameEnd"].as_f64().unwrap_or(now)));
        }
    }
    let multi = selected.len() >= 2;
    for (idx, key) in selected.iter().enumerate() {
        let meter_opts = Options { meter: key.clone(), ..opts.clone() };
        views.push(single_view_with_oldest(points, events, accounts, &meter_opts, retention, now, ViewHints { oldest, shared, multi, account_events: idx == 0 }));
    }
    let mut out = views.first().cloned().unwrap_or(initial);
    out["selectedMeters"] = json!(selected);
    out["series"] = Value::Array(views.iter().enumerate().map(|(idx, view)| json!({
        "key": selected[idx], "label": texts::meter_label(&selected[idx]), "colorIndex": idx,
        "samples": view["samples"],
        "drops": view["drops"].as_array().into_iter().flatten().map(|drop| {
            let mut drop = drop.clone();
            drop["cell"] = drop["cut"].clone();
            drop
        }).collect::<Vec<_>>(),
        "hits": view["hits"],
        "peakAt": view["peakAt"], "peakVal": view["peakVal"],
    })).collect());
    if multi {
        out["hasData"] = json!(views.iter().any(|v| v["hasData"] == true));
        if out["hasData"] == true { out["empty"] = json!(""); }
        let mut markers = Vec::new();
        let mut kpis = Vec::new();
        let mut cycles = Vec::new();
        for (idx, view) in views.iter().enumerate() {
            let label = texts::meter_label(&selected[idx]);
            for marker in view["markers"].as_array().into_iter().flatten() {
                let mut marker = marker.clone();
                let reset = marker["kind"] == "reset";
                marker["meter"] = json!(if reset { label.as_str() } else { "" });
                marker["colorIndex"] = json!(if reset { idx as i32 } else { -1 });
                markers.push(marker);
            }
            let peak = view["peakVal"].as_f64().filter(|v| *v >= 0.0);
            let avg = view["kpis"][1]["value"].as_str().and_then(|v| v.parse::<i64>().ok());
            let hits = view["hits"].as_array().map_or(0, Vec::len);
            let title = if opts.left { crate::tr!(format!("{label} 최저"), format!("{label} lowest")) }
                else { crate::tr!(format!("{label} 최고"), format!("{label} peak")) };
            let sub = match avg {
                Some(avg) if hits > 0 => crate::tr!(format!("평균 {avg}% · 도달 {hits}회"), format!("Average {avg}% · {hits} hits")),
                Some(avg) => crate::tr!(format!("평균 {avg}%"), format!("Average {avg}%")),
                None => crate::tr!("기록 없음", "No data").to_owned(),
            };
            let tone = if hits > 0 { "danger" } else if peak.is_some_and(|p| if opts.left { p <= 20.0 } else { p >= 80.0 }) { "warn" } else { "" };
            if idx < 4 {
                kpis.push(json!({ "label": title, "value": peak.map_or("—".to_owned(), |p| format!("{:.0}", p)),
                    "unit": if peak.is_some() { "%" } else { "" }, "sub": sub, "tone": tone, "colorIndex": idx as i32 }));
            }
            for cycle in view["cycles"].as_array().into_iter().flatten() {
                let mut cycle = cycle.clone();
                cycle["meter"] = json!(label);
                cycle["colorIndex"] = json!(idx as i32);
                cycles.push(cycle);
            }
        }
        cycles.sort_by(|a, b| {
            let end = |v: &Value| v["span"].as_str().and_then(|s| s.rsplit(':').next()).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
            end(b).cmp(&end(a))
        });
        cycles.truncate(6);
        markers.sort_by(|a, b| a["at"].as_f64().unwrap_or_default().total_cmp(&b["at"].as_f64().unwrap_or_default()));
        out["markers"] = json!(markers);
        out["kpis"] = json!(kpis);
        out["cycles"] = json!(cycles);
        // 이번 주기 기간 글자에 기준 그래프 이름: 5시간 주기 · 오늘 오전 10시 ~ 오후 3시
        let label = cycle_label(&cycle_meter);
        if out["range"] == "cycle" && out["span"].as_str().is_some_and(|s| !s.is_empty()) {
            let (start, end) = (out["frameStart"].as_f64().unwrap_or(now), out["frameEnd"].as_f64().unwrap_or(now));
            let tip = span_tip(start, end, now);
            out["span"] = json!(if end > now {
                format!("{label} · {tip}")
            } else {
                crate::tr!(format!("지난 {label} · {tip}"), format!("Last {} · {tip}", lower_word(&label)))
            });
        }
        out["cycleLabel"] = json!(label);
    } else {
        for item in out["kpis"].as_array_mut().into_iter().flatten() { item["colorIndex"] = json!(-1); }
        for item in out["cycles"].as_array_mut().into_iter().flatten() { item["colorIndex"] = json!(-1); item["meter"] = json!(""); }
        out["cycleLabel"] = json!("");
    }
    out["cycleMeter"] = json!(cycle_meter);
    out
}

/// 겹쳐 볼 때 이번 주기의 이름: 5시간 주기 / 5-hour cycle, 주간 주기 / Weekly cycle
fn cycle_label(meter: &str) -> String {
    let name = texts::meter_label(meter);
    crate::tr!(format!("{name} 주기"), format!("{name} cycle"))
}

/// 문장 가운데에 오는 한 낱말 이름은 소문자로: "Weekly cycle" → "weekly cycle" (모델 이름처럼 띄어 쓴 이름은 그대로)
fn lower_word(label: &str) -> String {
    match label.split_once(' ') {
        Some((first, "cycle")) => {
            let mut chars = first.chars();
            chars.next().map_or_else(String::new, |c| c.to_lowercase().chain(chars).collect::<String>()) + " cycle"
        }
        _ => label.to_owned(),
    }
}

#[derive(Clone, Copy)]
struct ViewHints {
    oldest: Option<f64>,
    shared: Option<(f64, f64)>,
    multi: bool,
    account_events: bool,
}

fn single_view_with_oldest(points: &[Point], events: &[Event], accounts: &[Account], opts: &Options, retention: Retention, now: f64, hints: ViewHints) -> Value {
    let ViewHints { oldest, shared, multi, account_events } = hints;
    let range = effective_range(opts.range, retention);
    let (left, marks) = (opts.left, opts.marks);
    let show = |ratio: f64| if left { 1.0 - ratio } else { ratio };
    let names = account_names(accounts);
    let all = series_of(points, accounts);
    let picked = accounts
        .iter()
        .position(|a| a.id == opts.account)
        .or_else(|| (0..accounts.len()).find(|i| all.iter().any(|s| s.account == *i)))
        .or((!accounts.is_empty()).then_some(0));
    let mut options: Vec<&str> = all.iter().filter(|s| Some(s.account) == picked).map(|s| s.meter).collect();
    options.sort_by(|a, b| rank(a).cmp(&rank(b)));
    let last_of = |meter: &str| all.iter().find(|s| Some(s.account) == picked && s.meter == meter).and_then(|s| s.points.last()).map(|p| p.ts);
    let latest = options.iter().filter_map(|m| last_of(m)).reduce(f64::max);
    let current = |meter: &str| matches!((last_of(meter), latest), (Some(last), Some(latest)) if last >= latest - CURRENT_METER_SECS);
    let meter = options.iter().copied().find(|m| *m == opts.meter)
        .or_else(|| options.iter().copied().find(|m| current(m)))
        .or_else(|| options.first().copied())
        .unwrap_or("");
    let series: &[&Point] = all.iter().find(|s| Some(s.account) == picked && s.meter == meter).map_or(&[], |s| &s.points);
    let windows = cycles(series, now);
    let window = windows.last().map(|c| (c.start(meter), c.resets_at));
    let frame_window = if range == Range::All { Some((series.iter().find(|p| p.ts <= now).map_or(now - KEEP_SECS, |p| p.ts.min(now - DAY)), now)) } else { window };
    let frame = match (range, shared) {
        (Range::All, Some((start, end))) => long_frame(start, end, now),
        (Range::Cycle, Some((start, end))) if end > start => span_frame(start, end, now),
        (Range::Cycle, Some(_)) => None,
        _ => frame(range, frame_window, now),
    };
    let account_id = picked.map_or("", |i| accounts[i].id.as_str());
    let mine: Vec<&Event> = events.iter().filter(|e| e.account_id == account_id).collect();
    let refills: Vec<f64> = mine.iter().filter(|e| e.event == EventKind::Refill).map(|e| e.ts).collect();
    let fine_slots = frame.as_ref().map_or(Vec::new(), |f| samples(f, now));
    let bounds = frame.as_ref().map_or(Vec::new(), |f| boundaries(meter, &windows, &refills, f.start, f.end));
    // 리셋마다 끊어 그림 (`split`): 보이는 리셋이 적고(리필권 제외), 점 하나가 창보다 짧을 때.
    // - 끊어 그릴 때: 리셋 시각을 `drops`로 보내고, 설정 창은 리셋마다 선을 끊음. 기록 없는 칸이 리셋에 걸쳐 있어도
    //   그 칸을 잇는 점선(다리)은 같은 주기 안에서만 그림 (다른 주기의 값을 잇지 않음)
    // - 추이만 그릴 때 (7일·30일 × 5시간처럼 리셋이 많거나 점 하나가 창보다 김): `drops`가 비어 점이 주기 최고값의 추이라
    //   기록 없는 칸은 리셋과 상관없이 점선으로 이음 (일부러: 리셋마다 끊으면 5시간 넘는 빈칸에 점선이 생길 수 없음)
    let sample_len = fine_slots.first().map_or(f64::INFINITY, |s| s.end - s.start);
    let split = bounds.iter().filter(|b| !b.refill).count() <= MAX_DROPS && window_secs(meter).is_some_and(|w| sample_len < w);
    let cuts: Vec<f64> = if split { bounds.iter().map(|b| b.at).collect() } else { Vec::new() };
    let buckets = frame.as_ref().map_or(Vec::new(), |f| spread(series, &f.slots, now));
    let fine_buckets = spread_split(series, &fine_slots, &cuts, now);
    let has_data = buckets.iter().any(|b| b.has);
    let start = frame.as_ref().map_or(now, |f| f.start);
    let end = frame.as_ref().map_or(now, |f| f.end);
    let normalized = |ts: f64| if end > start { ((ts - start) / (end - start)).clamp(0.0, 1.0) } else { -1.0 };
    let shown: Vec<&Cycle> = match range {
        Range::Cycle => windows.iter().collect(),
        Range::Custom(..) => windows.iter().filter(|c| c.last >= start && c.first <= end).collect(),
        _ => windows.iter().filter(|c| c.last >= start).collect(),
    };

    // 마일스톤: 한도 리셋(끊어 그릴 때만, 리필권과 겹치면 빼고), 리필권 사용, 쿠폰·크레딧 사용
    let mut flags: Vec<Flag> = Vec::new();
    if frame.is_some() {
        if split && marks.reset {
            for b in bounds.iter().filter(|b| !b.refill) {
                let text = crate::tr!(format!("한도 리셋 · {}", moment(b.at, now)), format!("Limit reset · {}", moment(b.at, now)));
                flags.push(Flag { ts: b.at, kind: "reset", text: if multi { format!("{} · {text}", texts::meter_label(meter)) } else { text } });
            }
        }
        for e in mine.iter().filter(|e| account_events && e.ts >= start && e.ts < end) {
            let (kind, on) = match e.event {
                EventKind::Refill => ("refill", marks.refill),
                EventKind::Coupon | EventKind::Credit => ("coupon", marks.coupon),
            };
            if on {
                flags.push(Flag { ts: e.ts, kind, text: event_text(e, now) });
            }
        }
        flags.sort_by(|a, b| a.ts.total_cmp(&b.ts));
    }

    let top = buckets.iter().filter(|b| b.has).max_by(|a, b| a.peak.total_cmp(&b.peak).then_with(|| a.peak_at.total_cmp(&b.peak_at)));
    let covered: f64 = buckets.iter().map(|b| b.covered).sum();
    let average = (covered > 0.0).then(|| buckets.iter().map(|b| b.weighted).sum::<f64>() / covered);
    let dash = || "–".to_string();
    let none = || crate::tr!("기록 없음", "No data").to_string();
    let (top_label, average_label) = if left {
        (crate::tr!("최저 남은 양", "Lowest remaining"), crate::tr!("평균 남은 양", "Average remaining"))
    } else {
        (crate::tr!("최고 사용률", "Peak usage"), crate::tr!("평균 사용률", "Average usage"))
    };
    let mut kpis = vec![
        match top {
            Some(b) => kpi(top_label, pct(show(b.peak)), "%", moment(b.peak_at, now), tone(b.peak)),
            None => kpi(top_label, dash(), "", none(), ""),
        },
        match average {
            Some(a) => kpi(average_label, pct(show(a)), "%", crate::tr!("기록된 시간 기준", "Over recorded time").into(), ""),
            None => kpi(average_label, dash(), "", none(), ""),
        },
    ];
    match (range, windows.last(), &frame) {
        (Range::Cycle, Some(c), Some(f)) => {
            kpis.push(kpi(crate::tr!("마지막 값", "Last reading"), pct(show(c.last_ratio)), "%", moment(c.last, now), tone(c.last_ratio)));
            kpis.push(if f.end > now {
                kpi(crate::tr!("리셋까지", "Resets in"), texts::fmt_duration(f.end - now), "", moment(f.end, now), "")
            } else {
                kpi(crate::tr!("리셋", "Reset"), crate::tr!("완료", "Done").into(), "", moment(f.end, now), "")
            });
        }
        (Range::Cycle, _, _) => {
            kpis.push(kpi(crate::tr!("마지막 값", "Last reading"), dash(), "", none(), ""));
            kpis.push(kpi(crate::tr!("리셋까지", "Resets in"), dash(), "", none(), ""));
        }
        _ => {
            let hits = shown.iter().filter(|c| texts::spent(c.peak)).count();
            let n = shown.len();
            kpis.push(kpi(
                crate::tr!("한도 도달", "Limit reached"),
                hits.to_string(),
                crate::tr!("회", ""),
                crate::tr!(format!("리셋 주기 {n}개 중"), format!("of {n} reset cycles")),
                if hits > 0 { "danger" } else { "" },
            ));
            let length = frame.as_ref().map_or(DAY, |f| (f.end.min(now) - f.start).max(1.0));
            let total = match range {
                Range::Day => crate::tr!("24시간", "24h").to_string(),
                Range::Week => crate::tr!("7일", "7d").to_string(),
                Range::Month => crate::tr!("30일", "30d").to_string(),
                _ => texts::fmt_duration(length),
            };
            kpis.push(if covered > 0.0 {
                kpi(
                    crate::tr!("기록된 시간", "Recorded time"),
                    pct((covered / length).min(1.0)),
                    "%",
                    crate::tr!(format!("{} / {total}", texts::fmt_duration(covered)), format!("{} of {total}", texts::fmt_duration(covered))),
                    "",
                )
            } else {
                kpi(crate::tr!("기록된 시간", "Recorded time"), dash(), "", none(), "")
            });
        }
    }

    let empty = if accounts.is_empty() {
        crate::tr!("등록된 계정 없음", "No accounts").to_string()
    } else if series.is_empty() {
        crate::tr!("이 계정의 기록 없음 · 다음 사용량 확인부터 표시", "No history for this account yet · Starts with the next usage check").to_string()
    } else if frame.is_none() {
        crate::tr!("리셋 주기 기록 없음", "No reset cycle recorded").to_string()
    } else {
        crate::tr!("이 기간의 기록 없음 · usAgI가 켜져 있던 동안만 기록", "Nothing recorded in this period · Recorded only while usAgI runs").to_string()
    };
    let sep = crate::tr!(" ~ ", " – ");
    let span = match (&frame, range) {
        (None, _) => String::new(),
        (Some(f), Range::Cycle) if f.end > now => crate::tr!(format!("이번 주기 · {}", span_tip(f.start, f.end, now)), format!("Current cycle · {}", span_tip(f.start, f.end, now))),
        (Some(f), Range::Cycle) => crate::tr!(format!("지난 주기 · {}", span_tip(f.start, f.end, now)), format!("Last cycle · {}", span_tip(f.start, f.end, now))),
        (Some(f), Range::Custom(..)) => span_tip(f.start, f.end, now),
        (Some(f), Range::Day) => format!("{}{sep}{}", moment(f.start, now), crate::tr!("지금", "now")),
        (Some(f), _) => format!("{}{sep}{}", texts::fmt_date(f.start + HOUR), crate::tr!("오늘", "today")),
    };

    let mut out = json!({
        "range": range.key(),
        "retention": retention.key(),
        "frameStart": start,
        "frameEnd": end,
        "account": account_id,
        "provider": picked.map_or("", |i| accounts[i].provider.as_str()),
        "meter": meter,
        "left": left,
        "accounts": accounts.iter().enumerate().map(|(i, a)| json!({
            "id": a.id, "name": names[i], "provider": a.provider,
            "has": all.iter().any(|s| s.account == i),
        })).collect::<Vec<_>>(),
        "meters": options.iter().map(|m| json!({ "key": m, "label": texts::meter_label(m) })).collect::<Vec<_>>(),
        "hasData": has_data,
        "empty": if has_data { String::new() } else { empty },
        "span": span,
        "kpis": kpis,
        "samples": cells(&fine_slots, &fine_buckets, &flags, 1, left, now),
        "ticks": frame.as_ref().map_or(Vec::new(), |f| f.ticks.iter().map(|(label, at)| json!({
            "label": label, "at": (at * 10_000.0).round() / 10_000.0,
        })).collect()),
        "nowAt": frame.as_ref().and_then(|f| f.now_at).map_or(-1.0, |a| (a * 10_000.0).round() / 10_000.0),
        "peakAt": top.map_or(-1.0, |b| normalized(b.peak_at)),
        "peakVal": top.map_or(-1.0, |b| pct1(show(b.peak))),
        "hits": shown.iter().filter_map(|c| c.first_hit.filter(|at| *at >= start && *at < end)).map(|at| json!({
            "at": normalized(at),
            "tip": crate::tr!(format!("한도 도달 · {}", moment(at, now)), format!("Limit reached · {}", moment(at, now))),
        })).collect::<Vec<_>>(),
        // 선 그래프를 끊는 리셋 경계: 가로 위치(0~1)와 새 주기의 첫 점 번호
        "drops": cuts.iter().map(|at| json!({
            "at": place(&fine_slots, *at),
            "cut": fine_slots.partition_point(|s| (s.start + s.end) / 2.0 < *at),
        })).collect::<Vec<_>>(),
        "markers": flags.iter().map(|f| {
            let mut mark = json!({ "at": place(&fine_slots, f.ts), "kind": f.kind });
            if multi { mark["text"] = json!(f.text); }
            mark
        }).collect::<Vec<_>>(),
        "cycles": shown.iter().rev().take(MAX_CYCLES).map(|c| {
            let from = c.start(meter);
            // 일찍 끝난 주기(리필권·요금제 변경)는 다음 주기가 시작한 때까지
            let to = cycle_end(meter, &windows, c, &refills);
            json!({
                "period": span_tip(from, to, now),
                "startAt": if from <= end && to >= start { normalized(from) } else { -1.0 },
                "endAt": if from <= end && to >= start { normalized(to) } else { -1.0 },
                "peak": (show(c.peak) * 100.0).round(),
                "hit": texts::spent(c.peak),
                "ongoing": to > now,
                // 누르면 이 주기만 보기 (직접 지정)
                "span": format!("{}:{}", from.round() as i64, to.round() as i64),
                "selected": matches!(range, Range::Custom(a, b) if (a - from).abs() < MINUTE && (b - to).abs() < MINUTE),
            })
        }).collect::<Vec<_>>(),
    });
    if let Range::Custom(from, to) = range {
        out["custom"] = span_picker_with(from, to, now, retention, oldest);
    }
    out
}

// ------------------------------------------------------------------ 테스트 빌드용 가짜 기록

/// 결정적인 가짜 난수 (xorshift64*)
#[cfg(any(test, feature = "mock"))]
struct Noise(u64);

#[cfg(any(test, feature = "mock"))]
impl Noise {
    fn of(text: &str, salt: u64) -> Self {
        let mut hash = 0xcbf2_9ce4_8422_2325u64 ^ salt.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        for b in text.bytes() {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        Noise(hash | 1)
    }

    fn next(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// 테스트 빌드의 가짜 30일 기록: 스냅숏의 계정·그래프마다, 평일 낮에 많이 쓰고 밤·주말은 적게.
/// 짧은 창은 쓰기 시작한 시각(정시)부터 열리고, 바쁜 날은 한도에 닿음. 앱은 오전 8시~자정에만 켜져 있고 가끔 하루 종일 꺼짐.
/// 마일스톤: Claude·Codex 계정은 한도에 닿으면 가끔 리필권을 써서 짧은 창을 새로 염 (가장 최근 오후는 바빠서 꼭 한 번),
/// Claude는 며칠마다 쿠폰, Codex는 가끔 크레딧을 씀
#[cfg(any(test, feature = "mock"))]
pub fn synthetic(snap: &Snapshot, now: f64) -> (Vec<Point>, Vec<Event>) {
    use crate::engine::ProviderId;
    let step = 15.0 * MINUTE;
    let begin = ((now - KEEP_SECS + HOUR) / step).ceil() * step;
    // 가장 최근의 바쁜 오후 (오후 1시~4시, 오늘 오후 4시 전이면 어제)
    let crunch = {
        let t = time::local(now);
        let today = time::local_to_ts(t.year, t.month, t.day, 13, 0).unwrap_or(now - DAY);
        let from = if today + 3.0 * HOUR <= now { today } else { today - DAY };
        (from, from + 3.0 * HOUR)
    };
    let mut out = Vec::new();
    let mut events = Vec::new();
    for (index, view) in snap.providers.iter().enumerate() {
        let intensity = 0.75 + 0.2 * (index % 3) as f64;
        let refills_too = matches!(view.id, ProviderId::Claude | ProviderId::Codex);
        // 그날의 쓰임 (계정마다 같은 사람: 그래프끼리 같은 패턴)
        let activity = |ts: f64, t: &time::Parts| -> f64 {
            let mut day = Noise::of(&view.account_id, t.day_number() as u64);
            let busy = if refills_too && ts >= crunch.0 && ts < crunch.1 {
                5.0
            } else if t.weekday >= 5 {
                0.2 + 0.4 * day.next()
            } else {
                0.5 + 0.8 * day.next()
            };
            let shape = match t.hour {
                9..=11 => 0.8,
                12 => 0.3,
                13..=17 => 1.0,
                18 => 0.4,
                20..=23 => 0.6,
                _ => 0.0,
            };
            let mut hour = Noise::of(&view.account_id, (t.day_number() as u64) << 8 | u64::from(t.hour));
            busy * shape * (0.5 + hour.next())
        };
        let app_on = |ts: f64, t: &time::Parts| {
            t.hour >= 8 && (Noise::of(&view.account_id, t.day_number() as u64 ^ 0xA5A5).next() > 0.07 || (ts >= crunch.0 - 6.0 * HOUR && ts < now))
        };
        // 리필권은 계정의 첫 짧은 기본 그래프에만 (5시간)
        let refill_meter = view.meters.iter().filter(|m| m.exact).find(|m| window_secs(&m.label).is_some_and(|w| w < DAY) && !m.label.contains(' ')).map(|m| m.label.clone());
        for meter in view.meters.iter().filter(|m| m.exact) {
            let length = window_secs(&meter.label).unwrap_or(5.0 * HOUR);
            let short = length < DAY;
            let grouped = meter.label.contains(' ');
            let rate = intensity * if short { 0.2 } else { 0.012 } * if grouped { 0.6 } else { 1.0 };
            let refills = refills_too && refill_meter.as_deref() == Some(meter.label.as_str());
            // 긴 창: 지금 리셋 시각에 맞춘 고정 칸
            let anchor = meter.resets_at.unwrap_or(now + 3.0 * DAY);
            let mut window: Option<f64> = None;
            let mut used = 0.0f64;
            let mut last_refill = f64::NEG_INFINITY;
            let mut t = begin;
            while t < now - step {
                let parts = time::local(t);
                if window.is_some_and(|end| t >= end) {
                    window = None;
                    used = 0.0;
                }
                // 한도에 닿으면 가끔 리필권 (이틀에 한 번까지, 바쁜 오후에는 꼭)
                let rushing = t >= crunch.0 && t < crunch.1;
                if refills && window.is_some() && used >= 1.0 && app_on(t, &parts) {
                    let roll = Noise::of(&view.account_id, (t / step) as u64 ^ 0x5EED).next();
                    if (rushing && t - last_refill > 2.0 * HOUR) || (roll < 0.3 && t - last_refill > 2.0 * DAY) {
                        events.push(Event::refill(t, &view.account_id, 1));
                        last_refill = t;
                        window = None;
                        used = 0.0;
                    }
                }
                let busy = activity(t, &parts);
                if short && t >= anchor - length && t < anchor && window != Some(anchor) {
                    window = Some(anchor);
                    used = 0.0;
                }
                if short {
                    if busy > 0.0 && window.is_none() {
                        // 리필권으로 연 창은 그 시각부터 (나머지는 정시부터).
                        // 지금 진행 중인 창(anchor - length ~ anchor)과 겹치지 않게 직전 창 끝을 anchor - length 이전으로 맞춤
                        let opened = if last_refill == t { t } else { (t / HOUR).floor() * HOUR };
                        let end = opened + length;
                        let current_start = anchor - length;
                        window = Some(if t < current_start && end > current_start { current_start } else { end });
                    }
                } else if window.is_none() {
                    let behind = ((anchor - t) / length).floor();
                    window = Some(anchor - behind * length);
                }
                if window.is_some() {
                    used = (used + busy * rate * step / HOUR).min(1.0);
                }
                if app_on(t, &parts) {
                    out.push(Point { ts: t, account_id: view.account_id.clone(), meter: meter.label.clone(), ratio: if window.is_some() { used } else { 0.0 }, resets_at: window });
                }
                t += step;
            }
        }
        // 쿠폰 (Claude)·크레딧 (Codex): 며칠마다 바쁜 시간에
        let spends: &[(f64, f64)] = match view.id {
            ProviderId::Claude => &[(0.3, 4.2), (3.6, 8.5), (8.2, 3.1), (13.5, 12.0), (19.1, 5.75), (24.8, 2.4)],
            ProviderId::Codex => &[(1.4, 12.0), (9.6, 40.0), (21.3, 7.5)],
            _ => &[],
        };
        for (back, amount) in spends {
            let ts = ((now - back * DAY) / MINUTE).floor() * MINUTE;
            events.push(match view.id {
                ProviderId::Claude => Event::money(ts, &view.account_id, EventKind::Coupon, *amount, Some("USD")),
                _ => Event::money(ts, &view.account_id, EventKind::Credit, *amount, None),
            });
        }
    }
    let mut events: Vec<Event> = events.into_iter().filter_map(|e| e.checked(now)).collect();
    events.sort_by(event_order);
    (out.into_iter().filter_map(|p| p.checked(now)).collect(), events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Meter, ProviderId, ProviderView, Trouble};

    #[test]
    fn unlabeled_accounts_use_all_provider_names() {
        let accounts: Vec<_> = ProviderId::ALL.iter().map(|id| account(id.key(), id.key(), "")).collect();
        let names = account_names(&accounts);
        assert_eq!(names.len(), ProviderId::ALL.len());
        for (id, name) in ProviderId::ALL.into_iter().zip(names) {
            assert_eq!(name, id.name(), "{}", id.key());
            if id != ProviderId::Claude { assert_ne!(name, "Claude"); }
        }
    }

    #[test]
    fn chart_metadata_has_one_first_hit_per_cycle_and_exact_peak_coordinates() {
        let from = 1_800_000_000.0;
        let now = from + 12.0 * HOUR;
        let first_reset = from + 7.0 * HOUR;
        let second_reset = now + HOUR;
        let mut points = vec![pt(from + HOUR, "claude-1", "5시간", 0.4, Some(first_reset))];
        for hour in 2..=6 {
            points.push(pt(from + f64::from(hour) * HOUR, "claude-1", "5시간", 1.0, Some(first_reset)));
        }
        points.push(pt(from + 8.0 * HOUR, "claude-1", "5시간", 0.2, Some(second_reset)));
        points.push(pt(from + 9.0 * HOUR, "claude-1", "5시간", 0.7, Some(second_reset)));
        let accounts = [account("claude-1", "claude", "")];
        let page = view(&points, &[], &accounts, &Options::new(Range::Custom(from, now)), now);
        let hits = page["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 1, "four hours at 100% create one cycle hit");
        assert!((hits[0]["at"].as_f64().unwrap() - 2.0 / 12.0).abs() < 1e-9);
        let f = frame(Range::Custom(from, now), Some((second_reset - 5.0 * HOUR, second_reset)), now).unwrap();
        let refs: Vec<&Point> = points.iter().collect();
        let buckets = spread(&refs, &f.slots, now);
        let top = buckets.iter().filter(|b| b.has).max_by(|a, b| a.peak.total_cmp(&b.peak).then_with(|| a.peak_at.total_cmp(&b.peak_at))).unwrap();
        assert!((page["peakAt"].as_f64().unwrap() - (top.peak_at - f.start) / (f.end - f.start)).abs() < 1e-9);
        assert_eq!(page["peakVal"], json!(100.0));
        let cycles = page["cycles"].as_array().unwrap();
        assert_eq!(cycles.len(), 2);
        assert!((cycles[1]["startAt"].as_f64().unwrap() - 1.0 / 12.0).abs() < 1e-9);
        assert!((cycles[1]["endAt"].as_f64().unwrap() - 7.0 / 12.0).abs() < 1e-9);
        assert!((cycles[0]["startAt"].as_f64().unwrap() - 8.0 / 12.0).abs() < 1e-9);
        assert_eq!(cycles[0]["endAt"], json!(1.0));
    }

    fn temp() -> (tempfile::TempDir, Recorder) {
        let dir = tempfile::tempdir().unwrap();
        let recorder = Recorder::new(dir.path().join(FILE));
        (dir, recorder)
    }

    fn pt(ts: f64, account: &str, meter: &str, ratio: f64, resets_at: Option<f64>) -> Point {
        Point { ts, account_id: account.into(), meter: meter.into(), ratio, resets_at }
    }

    fn account(id: &str, provider: &str, label: &str) -> Account {
        Account { id: id.into(), provider: provider.into(), dir: format!("x/{id}"), label: label.into(), show: true, chain: None, revision: 0, statusline_original: None, identity: None, key_mode: None, key_hint: None }
    }

    fn view_of(id: &str, provider: ProviderId, meters: Vec<Meter>, updated_at: f64) -> ProviderView {
        ProviderView {
            id: provider,
            account_id: id.into(),
            name: "Codex (someone)".into(),
            meters,
            updated_at: Some(updated_at),
            note: None,
            forecast: None,
            show: true,
            email: Some("someone@example.com".into()),
            workspace_id: Some("org-secret".into()),
            plan: Some("pro".into()),
            credits: None,
            refills: None,
            extra: None,
            coupons: Vec::new(),
            balance: None,
            trouble: None,
        }
    }

    fn meter(label: &str, ratio: f64, resets_at: Option<f64>) -> Meter {
        Meter { label: label.into(), ratio, resets_at, exact: true, missing: false }
    }

    fn snapshot(now: f64, providers: Vec<ProviderView>) -> Snapshot {
        Snapshot { now, claude: None, providers, logins: Default::default(), probes: Default::default(), revisions: Default::default(), claude_statuses: Default::default() }
    }

    fn file_lines(r: &Recorder) -> usize {
        std::fs::read_to_string(&r.path).map(|t| t.lines().count()).unwrap_or(0)
    }

    #[test]
    fn recording_is_opt_in() {
        let mut state = State::default();
        assert!(!enabled(&state), "기본 꺼짐");
        state.set_pref("history", json!(true));
        assert!(enabled(&state));
    }

    #[test]
    fn keeps_first_rollover_changes_and_heartbeats_only() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        let reset = now + 3.0 * HOUR;
        let mut at = |ts: f64, ratio: f64, resets: Option<f64>| r.record_points(vec![pt(ts, "claude-1", "5시간", ratio, resets)], ts);
        assert_eq!(at(now, 0.10, Some(reset)), 1, "첫 값");
        assert_eq!(at(now, 0.20, Some(reset)), 0, "같은 시각 (새로 받은 값이 아님)");
        assert_eq!(at(now + 120.0, 0.103, Some(reset + 30.0)), 0, "0.5%p 안의 변화, 리셋 시각 흔들림");
        assert_eq!(at(now + 180.0, 0.106, Some(reset)), 1, "0.5%p 이상 변화");
        assert_eq!(at(now + 200.0, 0.30, Some(reset)), 0, "1분 안에는 다시 적지 않음");
        assert_eq!(at(now + 14.0 * MINUTE, 0.106, Some(reset)), 0);
        assert_eq!(at(now + 180.0 + HEARTBEAT_SECS, 0.106, Some(reset)), 1, "15분 경과");
        let later = now + 180.0 + HEARTBEAT_SECS + 10.0;
        assert_eq!(at(later, 0.0, Some(reset + 5.0 * HOUR)), 1, "새 창은 간격과 상관없이");
        assert_eq!(at(later + 70.0, 0.0, None), 1, "창이 닫힘");
        assert_eq!(at(later - HOUR, 0.0, None), 1, "시계가 크게 뒤로 감");
        assert_eq!(file_lines(&r), 6);
    }

    #[test]
    fn same_snapshot_twice_writes_nothing() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        let snap = snapshot(now, vec![view_of("codex-1", ProviderId::Codex, vec![meter("5시간", 0.4, Some(now + HOUR)), meter("주간", 0.1, Some(now + 3.0 * DAY))], now - 30.0)]);
        assert_eq!(r.record(&snap), 2);
        let bytes = std::fs::read(&r.path).unwrap();
        let later = snapshot(now + 600.0, snap.providers.clone());
        assert_eq!(r.record(&later), 0, "받은 시각이 그대로면 다시 적지 않음");
        assert_eq!(std::fs::read(&r.path).unwrap(), bytes);
    }

    #[test]
    fn only_exact_current_values_without_personal_data() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        let mut inexact = meter("주간", 0.5, Some(now + DAY));
        inexact.exact = false;
        let mut missing = meter("Claude·GPT 5시간", 0.5, Some(now + HOUR));
        missing.missing = true;
        let mut trouble = view_of("codex-2", ProviderId::Codex, vec![meter("5시간", 0.9, Some(now + HOUR))], now);
        trouble.trouble = Some(Trouble::Connection);
        let mut snap = snapshot(now, vec![
            view_of("codex-1", ProviderId::Codex, vec![meter("5시간", 1.4, Some(now + HOUR)), inexact, meter("@evil", 0.3, None), meter("90분", 0.2, Some(now - 1.0))], now),
            view_of("antigravity", ProviderId::Antigravity, vec![missing], now),
            trouble,
            view_of("claude-1", ProviderId::Claude, vec![meter("5시간", 0.3, Some(now + HOUR))], now),
        ]);
        snap.logins.insert("claude-1".into(), crate::login::LoginStatus { logged_in: Some(false), ..Default::default() });
        assert_eq!(r.record(&snap), 1, "정확하고 지금 창인 값만: codex-1 5시간");
        let text = std::fs::read_to_string(&r.path).unwrap();
        let line: Value = serde_json::from_str(text.trim()).unwrap();
        let mut keys: Vec<&str> = line.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["account_id", "meter", "ratio", "resets_at", "ts"]);
        assert_eq!(line["ratio"], json!(1.0), "100% 넘는 값은 100%");
        for secret in ["someone", "example.com", "org-secret", "pro", "x/"] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
    }

    #[test]
    fn compaction_prunes_old_and_keeps_hourly_low_high_and_last() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        let reset = (now - 5.0 * DAY).round();
        let mut points = vec![pt(now - 31.0 * DAY, "claude-1", "5시간", 0.9, None)];
        // 사흘 전 한 시간 안의 값 넷: 가장 낮은 값(0.2), 가장 높은 값(0.6), 마지막 값(0.5)
        let hour = ((now - 3.0 * DAY) / HOUR).floor() * HOUR;
        for (i, ratio) in [0.2, 0.6, 0.4, 0.5].iter().enumerate() {
            points.push(pt(hour + i as f64 * 900.0, "claude-1", "5시간", *ratio, Some(reset)));
        }
        // 최근 값은 그대로
        for i in 0..4 {
            points.push(pt(now - HOUR + f64::from(i) * 900.0, "claude-1", "5시간", 0.1 * f64::from(i), Some(now + HOUR)));
        }
        std::fs::write(&r.path, lines(&points, &[]).unwrap()).unwrap();
        r.compact(now);
        let kept = r.points(now);
        assert_eq!(kept.len(), 7, "{kept:?}");
        assert_eq!(kept[..3].iter().map(|p| p.ratio).collect::<Vec<_>>(), [0.2, 0.6, 0.5]);
        assert!(kept.iter().all(|p| p.ts >= now - KEEP_SECS));
        // 바뀐 것이 없으면 다시 쓰지 않음
        let revision = r.revision;
        r.compact(now);
        assert_eq!(r.revision, revision);
    }

    #[test]
    fn compaction_keeps_the_trough_first_peak_and_last_reading_of_each_hour() {
        let now = 1_800_000_000.0;
        let hour = ((now - 3.0 * DAY) / HOUR).floor() * HOUR;
        let reset = hour + 4.0 * HOUR;
        let raw: Vec<Point> = [0.30, 0.80, 0.10, 0.50, 0.80, 0.40]
            .iter()
            .enumerate()
            .map(|(i, ratio)| pt(hour + i as f64 * 600.0, "claude-1", "5시간", *ratio, Some(reset)))
            .collect();
        let kept = compacted(raw.clone(), now);
        assert_eq!(kept, [raw[1].clone(), raw[2].clone(), raw[5].clone()], "먼저 닿은 최고·최저·마지막 (시각 순서)");
        assert_eq!(compacted(kept.clone(), now), kept, "정리한 결과를 다시 정리해도 그대로");
        // 값이 그대로인 시간: 처음 값과 마지막 값
        let flat: Vec<Point> = (0..4).map(|i| pt(hour + HOUR + f64::from(i) * 900.0, "claude-1", "5시간", 0.5, Some(reset))).collect();
        assert_eq!(compacted(flat.clone(), now), [flat[0].clone(), flat[3].clone()]);
        // 값 하나뿐인 시간, 같은 시간이라도 다른 창은 따로
        let other = pt(hour + 1200.0, "claude-1", "5시간", 0.9, Some(reset + DAY));
        assert_eq!(compacted(vec![other.clone(), raw[0].clone()], now), [raw[0].clone(), other]);
    }

    #[test]
    fn compacted_history_keeps_peak_average_and_last_reading() {
        let now = noon();
        // 사흘 전 끝난 5시간 창: 10분마다, 3시간 50분 동안 오르다가 마지막 한 시간은 내려감 (마지막 값 39% < 최고 69%)
        let start = ((now - 3.0 * DAY) / HOUR).floor() * HOUR;
        let reset = start + 5.0 * HOUR;
        let raw: Vec<Point> = (0..30)
            .map(|i| {
                let ratio = if i < 24 { 0.03 * f64::from(i) } else { 0.69 - 0.05 * f64::from(i - 23) };
                pt(start + f64::from(i) * 600.0, "codex-1", "5시간", ratio, Some(reset))
            })
            .map(|p| p.checked(now).unwrap())
            .collect();
        let kept = compacted(raw.clone(), now);
        assert_eq!(kept.len(), 10, "시간마다 둘");
        let accounts = [account("codex-1", "codex", "")];
        let (before, after) = (page(&raw, &accounts, Range::Month, "", "", now), page(&kept, &accounts, Range::Month, "", "", now));
        assert_eq!((kpi_value(&before, 0), kpi_value(&after, 0)), ("69%".into(), "69%".into()), "최고 사용률");
        let average = |v: &Value| v["kpis"][1]["value"].as_str().unwrap().parse::<f64>().unwrap();
        assert!((average(&before) - average(&after)).abs() <= 3.0, "{} / {}", average(&before), average(&after));
        // 지난 주기의 마지막 값은 실제 마지막 값 (가장 높은 값이 아님)
        let (before, after) = (page(&raw, &accounts, Range::Cycle, "", "", now), page(&kept, &accounts, Range::Cycle, "", "", now));
        assert_eq!((kpi_value(&before, 2), kpi_value(&after, 2)), ("39%".into(), "39%".into()), "마지막 값");
        assert_eq!(before["kpis"][2]["sub"], after["kpis"][2]["sub"], "마지막 값의 시각");
        assert_eq!((before["cycles"][0]["peak"].clone(), after["cycles"][0]["peak"].clone()), (json!(69.0), json!(69.0)));
    }

    #[test]
    fn meter_names_are_short_window_labels_only() {
        for good in [
            "5시간", "주간", "2일", "90분", "Fable 주간", "Opus 주간", "Sonnet 주간", "Haiku 주간", "Opus 4.5 주간", "Claude Sonnet 4 주간",
            "Claude·GPT 5시간", "Claude·GPT 주간", "claude-gpt 주간", "gemini-pro 5시간", "Gemini 2.5 Flash 5시간", "GPT-5-Codex 주간",
            "GPT-4o 주간", "o4-mini 주간", "GPT_5 주간",
            "Copilot 30일", "Chat 30일", "Completions 30일", "Cursor 30일", "Auto 30일", "API 30일", "Grok 주간", "Gemini Pro 5시간", "Gemini Flash 24시간",
            "월간", "프롬프트 30일", "플로우 30일", "보너스 30일",
            "크레딧", "크레딧 한도", "일간", "MCP 월간", "잔액",
        ] {
            assert!(valid_meter(good), "{good}");
        }
        // 공급자 코드가 실제로 만드는 이름은 모두 받음
        let codex: Vec<String> = [300, 10080, 1440, 2880, 60, 90, 720].map(crate::codex::window_label).into();
        let claude = ["Fable", "Sonnet", "Opus", "Haiku", "Opus 4.5"].map(|model| format!("{model} 주간"));
        let windows = [300, 10080].map(|minutes| crate::antigravity::AgyWindow { minutes, remaining: None, resets_at: None });
        let agy: Vec<String> = [("gemini", "Gemini"), ("claude-gpt", "Claude·GPT"), ("claude-gpt", "claude-gpt")]
            .iter()
            .map(|(key, name)| crate::antigravity::AgyGroup { key: (*key).into(), name: (*name).into(), windows: windows.to_vec(), missing_since: None })
            .flat_map(|g| windows.iter().map(|w| g.label(w)).collect::<Vec<_>>())
            .collect();
        for real in codex.iter().chain(&claude).chain(&agy) {
            assert!(valid_meter(real), "{real}");
        }
        let long = format!("{} 주간", ["Claude"; 6].join(" "));
        for bad in [
            "", "주간 ", " 주간", "Fable  주간", "Fable", "무엇", "5 시간", "someone@example.com 주간", "https://evil.example 5시간",
            "evil.com 주간", r"C:\Users\me 주간", "/home/me 주간", "\"quoted\" 주간", "it's 주간", "Gemini (High) 주간", "[x] 주간",
            "a:b 주간", "x;rm 주간", "<b> 주간", "Opus 4. 주간", ".5 주간", "\u{1b}[2J 주간", "é 주간", "a\t주간", &long,
            // 사람 이름·모르는 낱말·한글 이름은 받지 않음 (코드명처럼 처음 보는 낱말도 기록하지 않음)
            "John Smith 5시간", "John 주간", "Claude John 주간", "John Claude 주간", "Gemini 4 Argon 주간", "모델 주간", "Claude 모델 주간",
            // 긴 숫자·0으로 시작하는 숫자 (전화번호 같은 글자)
            "Claude 01012345678 주간", "01012345678분", "05시간", "12345분", "Claude 123 주간", "Claude 4.5.1.2 주간", "GPT 05 주간",
            // 빈 낱말
            "Claude·· 주간", "Claude- 주간", "-Claude 주간", "Claude·GPT· 5시간", "GPT--5 주간",
        ] {
            assert!(!valid_meter(bad), "{bad}");
        }
        // 이름 모양이 아닌 그래프는 저장하지 않음 (같은 계정의 다른 그래프는 그대로), 파일에 끼워 넣은 줄도 읽지 않음
        let now = 1_800_000_000.0;
        let reset = Some(now + HOUR);
        let snap = snapshot(now, vec![view_of("antigravity", ProviderId::Antigravity, vec![
            meter("Claude·GPT 5시간", 0.2, reset),
            meter("Mail me@x.dev 5시간", 0.3, reset),
            meter("https://x.dev 주간", 0.3, reset),
            meter("John Smith 5시간", 0.3, reset),
        ], now)]);
        assert_eq!(observations(&snap).iter().map(|p| p.meter.as_str()).collect::<Vec<_>>(), ["Claude·GPT 5시간"]);
        let (_dir, r) = temp();
        std::fs::write(&r.path, lines(&[pt(now, "claude-1", "evil.com 주간", 0.3, reset), pt(now, "claude-1", "주간", 0.3, reset)], &[]).unwrap()).unwrap();
        assert_eq!(r.points(now).iter().map(|p| p.meter.as_str()).collect::<Vec<_>>(), ["주간"]);
    }

    #[test]
    fn compaction_caps_the_number_of_points() {
        let now = 1_800_000_000.0;
        let many: Vec<Point> = (0..MAX_POINTS + 500).map(|i| pt(now - 3600.0 + i as f64, "codex-1", "5시간", 0.5, None)).collect();
        let kept = compacted(many, now);
        assert_eq!(kept.len(), MAX_POINTS);
        assert_eq!(kept.last().unwrap().ts, now - 3600.0 + (MAX_POINTS + 499) as f64, "새 값부터 남김");
    }

    #[test]
    fn reads_at_most_the_newest_two_mebibytes_and_skips_broken_lines() {
        let (_dir, r) = temp();
        let now = 1_800_000_000.0;
        let line = |i: usize| serde_json::to_string(&pt(now - DAY + i as f64, "claude-1", "5시간", 0.25, None)).unwrap();
        let mut text = String::new();
        let mut count = 0;
        while text.len() < (MAX_READ as usize) + 50_000 {
            text.push_str(&line(count));
            text.push('\n');
            count += 1;
        }
        text.push_str("{\"ts\":broken\n");
        std::fs::write(&r.path, &text).unwrap();
        let Stored { points, dropped, .. } = read(&r.path, now);
        assert!(dropped);
        assert!(points.len() < count && points.len() > count / 2, "{} of {count}", points.len());
        assert_eq!(points.last().unwrap().ts, now - DAY + (count - 1) as f64, "끝(새 값)부터");
    }

    #[test]
    fn append_after_a_cut_line_starts_on_a_new_line() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        std::fs::write(&r.path, "{\"ts\":1799999000,\"account_id\":\"claude-1\",\"me").unwrap();
        assert_eq!(r.record_points(vec![pt(now, "claude-1", "5시간", 0.3, None)], now), 1);
        assert_eq!(r.points(now), vec![pt(now, "claude-1", "5시간", 0.3, None)]);
    }

    #[test]
    fn clear_and_forget_account() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        r.record_points(vec![pt(now, "claude-1", "5시간", 0.3, None), pt(now, "codex-1", "5시간", 0.2, None)], now);
        assert!(r.stored());
        r.forget_account("claude-1", now).unwrap();
        assert!(r.points(now).iter().all(|p| p.account_id == "codex-1"));
        // 지운 계정 번호로 새 계정을 만들면 첫 값부터 다시
        assert_eq!(r.record_points(vec![pt(now + 1.0, "claude-1", "5시간", 0.3, None)], now + 1.0), 1);
        r.clear().unwrap();
        assert!(!r.stored() && r.points(now).is_empty());
        r.clear().unwrap();
        r.forget_account("claude-1", now).unwrap();
        assert!(!r.path.exists(), "파일이 없으면 그대로");
        assert_eq!(r.record_points(vec![pt(now + 2.0, "codex-1", "5시간", 0.2, None)], now + 2.0), 1, "지운 뒤 첫 값");
    }

    #[test]
    fn forget_account_scans_the_whole_file() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        let line = |p: Point| format!("{}\n", serde_json::to_string(&p).unwrap());
        // 지울 계정은 앞부분(읽기 한도 밖)에만. 깨진 줄, 너무 긴 줄, 보관 기간 지난 줄도
        let mut text: String = (0..50).map(|i| line(pt(now - 2.0 * DAY + f64::from(i), "claude-1", "5시간", 0.4, None))).collect();
        text.push_str("{\"ts\":broken\n");
        text.push_str(&format!("{}\n", "x".repeat(10_000)));
        text.push_str(&line(pt(now - 40.0 * DAY, "codex-1", "5시간", 0.4, None)));
        let mut codex = 0usize;
        while text.len() < MAX_READ as usize + 100_000 {
            text.push_str(&line(pt(now - DAY + codex as f64, "codex-1", "5시간", 0.25, None)));
            codex += 1;
        }
        std::fs::write(&r.path, &text).unwrap();
        assert!(r.points(now).iter().all(|p| p.account_id == "codex-1"), "읽기 한도 안에는 지울 계정 없음");
        let accounts = [account("codex-1", "codex", "")];
        r.view(&accounts, &Options::new(Range::Day), now);
        let revision = r.revision;
        r.forget_account("claude-1", now).unwrap();
        assert!(r.cache.borrow().is_none(), "화면 계산 캐시도 비움");
        assert!(r.revision > revision);
        let after = std::fs::read_to_string(&r.path).unwrap();
        assert!(!after.contains("claude-1") && !after.contains("broken") && !after.contains("xxx"));
        assert_eq!(after.lines().count(), codex, "다른 계정의 값은 모두 남음");
        assert!(after.lines().all(|l| serde_json::from_str::<Point>(l).is_ok_and(|p| p.account_id == "codex-1")));
        // 뺄 줄이 없으면 다시 쓰지 않음
        let revision = r.revision;
        r.forget_account("claude-1", now).unwrap();
        assert_eq!(r.revision, revision);
        assert_eq!(std::fs::read_to_string(&r.path).unwrap(), after);
        // 남는 값이 없으면 파일을 지움
        r.forget_account("codex-1", now).unwrap();
        assert!(!r.stored() && !r.path.exists());
    }

    #[test]
    fn window_lengths_and_order() {
        assert_eq!(window_secs("5시간"), Some(5.0 * HOUR));
        assert_eq!(window_secs("Fable 주간"), Some(7.0 * DAY));
        assert_eq!(window_secs("Claude·GPT 5시간"), Some(5.0 * HOUR));
        assert_eq!(window_secs("90분"), Some(90.0 * MINUTE));
        assert_eq!(window_secs("2일"), Some(2.0 * DAY));
        assert_eq!(window_secs("무엇"), None);
        let mut labels = vec!["Fable 주간", "주간", "Claude·GPT 5시간", "5시간", "90분"];
        labels.sort_by(|a, b| rank(a).cmp(&rank(b)));
        assert_eq!(labels, ["90분", "5시간", "Claude·GPT 5시간", "주간", "Fable 주간"]);
    }

    #[test]
    fn selected_meters_share_a_frame_and_keep_single_meter_fallback() {
        let now = noon() + HOUR;
        let account = account("claude-1", "claude", "");
        let points = vec![
            pt(now - 3.0 * DAY, "claude-1", "주간", 0.35, Some(now + DAY)),
            pt(now - HOUR, "claude-1", "5시간", 0.92, Some(now + HOUR)),
            pt(now - HOUR, "claude-1", "주간", 0.50, Some(now + DAY)),
        ];
        let opts = Options { meter: "주간".into(), selected_meters: vec!["주간".into(), "5시간".into()], ..Options::new(Range::All) };
        let page = view_with(&points, &[], std::slice::from_ref(&account), &opts, Retention::Unlimited, now);
        assert_eq!(page["selectedMeters"], json!(["5시간", "주간"]));
        assert_eq!(page["series"][0]["colorIndex"], 0);
        assert_eq!(page["series"][1]["colorIndex"], 1);
        assert_eq!(page["series"][0]["samples"].as_array().unwrap().len(), page["series"][1]["samples"].as_array().unwrap().len());
        assert_eq!(page["samples"], page["series"][0]["samples"]);
        assert!(page["frameStart"].as_f64().unwrap() <= now - 3.0 * DAY);
        assert_eq!(page["kpis"].as_array().unwrap().len(), 2);
        let single = view(&points, &[], &[account], &Options { meter: "5시간".into(), ..Options::new(Range::Day) }, now);
        assert_eq!(single["selectedMeters"], json!(["5시간"]));
        assert_eq!(single["samples"], single["series"][0]["samples"]);
        assert_eq!(single["kpis"][0]["colorIndex"], -1);
    }

    /// 이번 주기 + 그래프 여러 개: 기준 그래프(`cycle_meter`)의 창이 틀. 기본·고르지 않은 그래프면 첫 선택(창이 짧은 것)
    #[test]
    fn current_cycle_with_several_meters_follows_the_chosen_cycle_meter() {
        let now = noon() + HOUR;
        let accounts = [account("claude-1", "claude", "")];
        let points = vec![
            pt(now - 2.5 * DAY, "claude-1", "주간", 0.2, Some(now + 4.0 * DAY)),
            pt(now - 2.0 * HOUR, "claude-1", "5시간", 0.3, Some(now + 2.0 * HOUR)),
            pt(now - HOUR, "claude-1", "주간", 0.38, Some(now + 4.0 * DAY)),
            pt(now - 10.0 * MINUTE, "claude-1", "5시간", 0.62, Some(now + 2.0 * HOUR)),
        ];
        let both = Options { meter: "5시간".into(), selected_meters: vec!["5시간".into(), "주간".into()], ..Options::new(Range::Cycle) };
        let frame = |page: &Value| (page["frameStart"].as_f64().unwrap(), page["frameEnd"].as_f64().unwrap());
        let span = |page: &Value| page["span"].as_str().unwrap().to_owned();
        let five = (now - 3.0 * HOUR, now + 2.0 * HOUR);
        let week = (now - 3.0 * DAY, now + 4.0 * DAY);

        crate::i18n::set(crate::i18n::Lang::Ko);
        // 기본: 첫 선택 5시간
        let page = view(&points, &[], &accounts, &both, now);
        assert_eq!(frame(&page), five);
        assert_eq!((page["cycleMeter"].clone(), page["cycleLabel"].clone()), (json!("5시간"), json!("5시간 주기")));
        assert!(span(&page).starts_with("5시간 주기 · 오늘"), "{}", span(&page));
        // 주간을 기준으로: 두 계열 모두 주간 창의 같은 칸
        let weekly = Options { cycle_meter: "주간".into(), ..both.clone() };
        let page = view(&points, &[], &accounts, &weekly, now);
        assert_eq!(frame(&page), week);
        assert_eq!((page["cycleMeter"].clone(), page["cycleLabel"].clone()), (json!("주간"), json!("주간 주기")));
        assert!(span(&page).starts_with("주간 주기 · "), "{}", span(&page));
        assert_eq!(page["series"][0]["samples"].as_array().unwrap().len(), page["series"][1]["samples"].as_array().unwrap().len());
        assert!(page["series"][1]["samples"].as_array().unwrap().iter().any(|s| s["has"] == true), "주간 계열 값이 주간 창 안에");
        // 고르지 않은 그래프가 기준이면 첫 선택
        let stale = Options { cycle_meter: "Fable 주간".into(), ..both.clone() };
        let page = view(&points, &[], &accounts, &stale, now);
        assert_eq!((frame(&page), page["cycleMeter"].clone()), (five, json!("5시간")));
        // 하나만 보면 기준 이름 없음, 기간 글자는 그대로 이번 주기
        let single = Options { selected_meters: vec!["주간".into()], meter: "주간".into(), cycle_meter: "5시간".into(), ..Options::new(Range::Cycle) };
        let page = view(&points, &[], &accounts, &single, now);
        assert_eq!((frame(&page), page["cycleMeter"].clone(), page["cycleLabel"].clone()), (week, json!("주간"), json!("")));
        assert!(span(&page).starts_with("이번 주기 · "), "{}", span(&page));
        // 다른 기간에서도 기준 이름은 보내고 (기간 칸 글자), 기간 글자는 바꾸지 않음
        let day = view(&points, &[], &accounts, &Options { range: Range::Day, ..weekly.clone() }, now);
        assert_eq!(day["cycleLabel"], "주간 주기");
        assert!(!span(&day).contains("주기"), "{}", span(&day));
        // 창이 끝난 뒤에는 지난 주기
        let later = now + 5.0 * DAY;
        let ended = view(&points, &[], &accounts, &weekly, later);
        assert_eq!(frame(&ended), week);
        assert!(span(&ended).starts_with("지난 주간 주기 · "), "{}", span(&ended));
    }

    #[test]
    fn current_cycle_meter_labels_in_english() {
        let now = noon() + HOUR;
        let accounts = [account("claude-1", "claude", "")];
        let points = vec![
            pt(now - HOUR, "claude-1", "주간", 0.38, Some(now + 4.0 * DAY)),
            pt(now - HOUR, "claude-1", "Fable 주간", 0.15, Some(now + 4.0 * DAY)),
            pt(now - 10.0 * MINUTE, "claude-1", "5시간", 0.62, Some(now + 2.0 * HOUR)),
        ];
        let all = Options { selected_meters: vec!["5시간".into(), "주간".into(), "Fable 주간".into()], ..Options::new(Range::Cycle) };
        crate::i18n::set(crate::i18n::Lang::En);
        let label = |meter: &str, at: f64| {
            let page = view(&points, &[], &accounts, &Options { cycle_meter: meter.into(), ..all.clone() }, at);
            (page["cycleLabel"].as_str().unwrap().to_owned(), page["span"].as_str().unwrap().to_owned())
        };
        let (five, span) = label("5시간", now);
        assert_eq!(five, "5-hour cycle");
        assert!(span.starts_with("5-hour cycle · Today"), "{span}");
        let (weekly, span) = label("주간", now);
        assert_eq!(weekly, "Weekly cycle");
        assert!(span.starts_with("Weekly cycle · "), "{span}");
        let (fable, _) = label("Fable 주간", now);
        assert_eq!(fable, "Fable weekly cycle");
        // 끝난 주기: 한 낱말 이름만 소문자
        assert!(label("주간", now + 5.0 * DAY).1.starts_with("Last weekly cycle · "));
        assert!(label("Fable 주간", now + 5.0 * DAY).1.starts_with("Last Fable weekly cycle · "));
        crate::i18n::set(crate::i18n::Lang::Ko);
        assert_eq!(lower_word("5-hour cycle"), "5-hour cycle");
    }

    #[test]
    fn multi_meter_milestones_keep_account_events_once_and_reset_labels_per_meter() {
        let now = noon() + HOUR;
        let points = vec![
            pt(now - 5.0 * HOUR, "claude-1", "5시간", 0.8, Some(now - 3.0 * HOUR)),
            pt(now - HOUR, "claude-1", "5시간", 0.2, Some(now + 4.0 * HOUR)),
            pt(now - 5.0 * HOUR, "claude-1", "주간", 0.3, Some(now + DAY)),
            pt(now - HOUR, "claude-1", "주간", 0.4, Some(now + DAY)),
        ];
        let events = vec![
            Event::refill(now - 0.5 * HOUR, "claude-1", 1),
            Event::money(now - 1.5 * HOUR, "claude-1", EventKind::Coupon, 4.2, Some("USD")),
        ];
        let accounts = [account("claude-1", "claude", "")];
        let opts = Options { meter: "5시간".into(), selected_meters: vec!["5시간".into(), "주간".into()], ..Options::new(Range::Day) };
        let verify_locale = |lang, expected_meter: &str, refill: &str, coupon: &str| {
            crate::i18n::set(lang);
            let page = view(&points, &events, &accounts, &opts, now);
            let markers = page["markers"].as_array().unwrap();
            for kind in ["refill", "coupon"] {
                let matches: Vec<&Value> = markers.iter().filter(|m| m["kind"] == kind).collect();
                assert_eq!(matches.len(), 1, "{kind} must be account-wide");
                assert_eq!(matches[0]["meter"], "");
                assert_eq!(matches[0]["colorIndex"], -1);
                assert!(!matches[0]["text"].as_str().unwrap().starts_with(&format!("{expected_meter} · ")));
            }
            let resets: Vec<&Value> = markers.iter().filter(|m| m["kind"] == "reset").collect();
            assert!(!resets.is_empty());
            for reset in resets {
                assert_eq!(reset["meter"], expected_meter);
                assert!(reset["text"].as_str().unwrap().starts_with(&format!("{expected_meter} · ")));
            }
            let second_marks = page["series"][1]["samples"].as_array().unwrap().iter()
                .filter_map(|s| s["mark"].as_str()).collect::<Vec<_>>().join("\n");
            assert!(!second_marks.contains(refill));
            assert!(!second_marks.contains(coupon));
        };
        verify_locale(crate::i18n::Lang::Ko, "5시간", "리필권", "쿠폰");
        verify_locale(crate::i18n::Lang::En, "5-hour", "Refill", "Coupon");
        crate::i18n::set(crate::i18n::Lang::Ko);

        let stale = Options { selected_meters: vec!["5시간".into(), "없는 그래프".into()], ..opts };
        let single = view(&points, &events, &accounts, &stale, now);
        assert_eq!(single["selectedMeters"], json!(["5시간"]));
        assert!(single["markers"].as_array().unwrap().iter().all(|m| m.get("text").is_none()));
    }

    #[test]
    fn retention_clamps_all_before_full_scan_selection() {
        assert_eq!(effective_range(Range::All, Retention::Days30), Range::Month);
        assert_eq!(effective_range(Range::All, Retention::Days90), Range::Quarter);
        assert_eq!(effective_range(Range::All, Retention::Year1), Range::Year);
        assert_eq!(effective_range(Range::All, Retention::Unlimited), Range::All);
    }

    /// 오늘 정오 (현지)
    fn noon() -> f64 {
        let t = time::local(time::now());
        time::local_to_ts(t.year, t.month, t.day, 12, 0).unwrap()
    }

    /// 기본 보기 설정 (사용량, 마일스톤 모두 켜짐, 마일스톤 기록 없음)
    fn page(points: &[Point], accounts: &[Account], range: Range, account: &str, meter: &str, now: f64) -> Value {
        view(points, &[], accounts, &Options { account: account.into(), meter: meter.into(), ..Options::new(range) }, now)
    }

    // Legacy bucket aggregation remains useful to verify gap and KPI math, but is no longer sent in page JSON.
    fn bucket_cells(page: &Value, points: &[Point], now: f64) -> Vec<Value> {
        let account = page["account"].as_str().unwrap();
        let meter = page["meter"].as_str().unwrap();
        let series: Vec<&Point> = points.iter().filter(|p| p.account_id == account && p.meter == meter).collect();
        let range = if page["range"] == "custom" {
            Range::Custom(page["frameStart"].as_f64().unwrap(), page["frameEnd"].as_f64().unwrap())
        } else {
            Range::of(page["range"].as_str().unwrap()).unwrap()
        };
        let windows = cycles(&series, now);
        let window = windows.last().map(|c| (c.start(meter), c.resets_at));
        let Some(frame) = frame(range, window, now) else { return Vec::new() };
        let buckets = spread(&series, &frame.slots, now);
        cells(&frame.slots, &buckets, &[], 0, page["left"] == true, now)
    }

    fn kpi_value(v: &Value, i: usize) -> String {
        format!("{}{}", v["kpis"][i]["value"].as_str().unwrap(), v["kpis"][i]["unit"].as_str().unwrap())
    }

    #[test]
    fn day_view_has_hourly_buckets_fixed_ticks_and_gaps() {
        let now = noon() + 30.0 * MINUTE;
        let reset = now + 2.0 * HOUR;
        let mut points = Vec::new();
        // 3시간 전부터 15분마다 9%p씩 오름 (마지막 값 100%)
        for i in 0..12 {
            points.push(pt(now - 3.0 * HOUR + f64::from(i) * 900.0, "claude-1", "5시간", (0.09 * f64::from(i + 1)).min(1.0), Some(reset)));
        }
        // 10시간 전 값 하나 (75분만 이어짐, 앱이 꺼진 뒤는 빈칸)
        points.push(pt(now - 10.0 * HOUR, "claude-1", "5시간", 0.4, Some(now - 6.0 * HOUR)));
        points.push(pt(now - 2.0 * HOUR, "codex-1", "5시간", 0.7, Some(now + HOUR)));
        let accounts = [account("claude-1", "claude", ""), account("codex-1", "codex", "")];
        let v = page(&points, &accounts, Range::Day, "", "", now);
        assert_eq!(v["account"], "claude-1", "기록이 있는 첫 계정");
        assert_eq!(v["meter"], "5시간", "가장 짧은 창");
        let bucket_values = bucket_cells(&v, &points, now);
        let buckets = bucket_values.as_slice();
        assert_eq!(buckets.len(), 24);
        assert_eq!(buckets[23]["now"], true);
        assert_eq!(buckets[19]["has"], false, "오전 8시대: 값 없음");
        assert!((20..23).all(|i| buckets[i]["has"] == true), "오전 9시 30분부터");
        assert_eq!(buckets[23]["peak"], json!(100.0));
        assert_eq!(buckets[23]["hit"], true);
        assert!(buckets[23]["avg"].as_f64().unwrap() < 100.0);
        assert_eq!(buckets[13]["peak"], json!(40.0));
        assert_eq!(buckets[14]["has"], true, "75분 동안 이어짐");
        assert_eq!(buckets[15]["has"], false);
        // 눈금: 4시간마다 7개, 오른쪽 끝은 지금
        let ticks = v["ticks"].as_array().unwrap();
        assert_eq!(ticks.len(), 7);
        assert_eq!((ticks[0]["at"].clone(), ticks[0]["label"].clone()), (json!(0.0), json!("13시")));
        assert_eq!((ticks[6]["at"].clone(), ticks[6]["label"].clone()), (json!(1.0), json!("지금")));
        assert_eq!(ticks[3]["label"], "1시");
        // 선 그래프: 10분씩, 지금 뒤는 미래
        let samples = v["samples"].as_array().unwrap();
        assert_eq!(samples.len(), 144);
        assert_eq!(samples[143]["future"], true);
        assert_eq!(samples[141]["now"], true);
        assert_eq!(v["kpis"].as_array().unwrap().len(), 4);
        assert_eq!(kpi_value(&v, 0), "100%");
        assert_eq!(v["kpis"][0]["tone"], "danger");
        assert_eq!(kpi_value(&v, 2), "1회");
        assert_eq!(v["kpis"][2]["sub"], "리셋 주기 2개 중");
        let cycles = v["cycles"].as_array().unwrap();
        assert_eq!(cycles.len(), 2);
        assert_eq!((cycles[0]["ongoing"].clone(), cycles[0]["hit"].clone(), cycles[0]["peak"].clone()), (json!(true), json!(true), json!(100.0)));
        assert_eq!((cycles[1]["ongoing"].clone(), cycles[1]["peak"].clone()), (json!(false), json!(40.0)));
        assert_eq!(v["accounts"].as_array().unwrap().len(), 2);
        assert_eq!(v["meters"], json!([{"key": "5시간", "label": "5시간"}]));
        // 다른 계정은 그 계정의 값만
        let codex = page(&points, &accounts, Range::Day, "codex-1", "5시간", now);
        assert_eq!(kpi_value(&codex, 0), "70%");
        assert_eq!(codex["kpis"][0]["tone"], "");
        assert_eq!(codex["cycles"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn current_cycle_spans_the_open_window() {
        let now = noon() + 20.0 * MINUTE;
        let reset = noon() + 3.0 * HOUR;
        let points = vec![
            pt(now - 6.0 * HOUR, "codex-1", "5시간", 0.9, Some(now - 3.0 * HOUR)),
            pt(noon() - 2.0 * HOUR + 60.0, "codex-1", "5시간", 0.1, Some(reset)),
            pt(noon() - HOUR, "codex-1", "5시간", 0.35, Some(reset)),
            pt(now - 60.0, "codex-1", "5시간", 0.42, Some(reset)),
        ];
        let accounts = [account("codex-1", "codex", "")];
        let v = page(&points, &accounts, Range::Cycle, "codex-1", "5시간", now);
        assert_eq!(v["range"], "cycle");
        assert!(v["span"].as_str().unwrap().starts_with("이번 주기 · 오늘 오전 10시"), "{}", v["span"]);
        assert_eq!(bucket_cells(&v, &points, now).len(), 30, "5시간 → 10분 30칸");
        assert_eq!(v["samples"].as_array().unwrap().len(), 150, "2분씩");
        let ticks = v["ticks"].as_array().unwrap();
        assert_eq!(ticks.len(), 6, "1시간마다");
        assert_eq!((ticks[0]["label"].clone(), ticks[5]["label"].clone()), (json!("10시"), json!("15시")));
        let now_at = v["nowAt"].as_f64().unwrap();
        assert!((now_at - (140.0 / 300.0)).abs() < 1e-3, "{now_at}");
        assert_eq!(kpi_value(&v, 0), "42%");
        assert_eq!(kpi_value(&v, 2), "42%");
        assert_eq!(v["kpis"][3]["value"], "2시간 40분");
        assert_eq!(v["cycles"].as_array().unwrap().len(), 2, "이번 주기 화면의 목록은 30일 전체");
        // 창이 닫힌 뒤에는 지난 주기
        let later = reset + HOUR;
        let ended = page(&points, &accounts, Range::Cycle, "codex-1", "5시간", later);
        assert!(ended["span"].as_str().unwrap().starts_with("지난 주기"));
        assert_eq!(ended["nowAt"], json!(-1.0));
        assert_eq!(ended["kpis"][3]["value"], "완료");
        // 창이 없으면 빈 화면
        let none = page(&[pt(now - 60.0, "codex-1", "5시간", 0.0, None)], &accounts, Range::Cycle, "", "", now);
        assert_eq!((none["hasData"].clone(), none["empty"].clone()), (json!(false), json!("리셋 주기 기록 없음")));
        assert!(none.get("buckets").is_none());
    }

    #[test]
    fn weekly_cycle_uses_six_hour_bars_and_daily_ticks() {
        let now = noon();
        let reset = now + 2.0 * DAY;
        let points = vec![pt(now - 4.0 * DAY, "claude-1", "주간", 0.2, Some(reset)), pt(now - HOUR, "claude-1", "주간", 0.5, Some(reset))];
        let v = page(&points, &[account("claude-1", "claude", "")], Range::Cycle, "", "", now);
        assert_eq!(bucket_cells(&v, &points, now).len(), 28);
        assert_eq!(v["ticks"].as_array().unwrap().len(), 8);
        assert_eq!(v["samples"].as_array().unwrap().len(), 84);
    }

    #[test]
    fn values_a_little_ahead_of_now_still_show() {
        let now = noon() + 0.3;
        // 받은 시각은 초 단위로 내림 → 지금보다 뒤가 되지 않음
        let fresh = pt(now, "codex-1", "5시간", 0.4, Some(now + HOUR)).checked(now).unwrap();
        assert!(fresh.ts <= now);
        // 공급자 시계가 앞선 값도 지금 받은 값으로 표시
        let ahead = [pt(now + 90.0, "codex-1", "5시간", 0.4, Some(now + HOUR))];
        let accounts = [account("codex-1", "codex", "")];
        for range in [Range::Cycle, Range::Day, Range::Week, Range::Month] {
            let v = page(&ahead, &accounts, range, "", "", now);
            assert_eq!(v["hasData"], true, "{range:?}");
            assert_eq!(v["cycles"].as_array().unwrap().len(), 1, "{range:?}");
        }
    }

    #[test]
    fn week_and_month_views_have_daily_buckets() {
        let now = noon();
        let points = vec![
            pt(now - 2.0 * DAY, "codex-1", "주간", 0.3, Some(now + 2.0 * DAY)),
            pt(now - 2.0 * DAY + 30.0 * MINUTE, "codex-1", "주간", 0.5, Some(now + 2.0 * DAY)),
            pt(now - 20.0 * DAY, "codex-1", "주간", 0.8, Some(now - 15.0 * DAY)),
            pt(now - HOUR, "codex-1", "5시간", 0.2, Some(now + HOUR)),
        ];
        let accounts = [account("codex-1", "codex", "회사")];
        let week = page(&points, &accounts, Range::Week, "codex-1", "주간", now);
        let bucket_values = bucket_cells(&week, &points, now);
        let days = bucket_values.as_slice();
        assert_eq!(days.len(), 7);
        assert_eq!(days[6]["now"], true);
        assert_eq!(days[4]["peak"], json!(50.0));
        assert_eq!(week["ticks"].as_array().unwrap().len(), 7);
        assert_eq!(week["ticks"][6]["label"], "오늘");
        assert_eq!(week["samples"].as_array().unwrap().len(), 84);
        assert_eq!(week["kpis"][2]["sub"], "리셋 주기 1개 중", "20일 전 창은 이번 주 밖");
        assert_eq!(week["meters"], json!([{"key": "5시간", "label": "5시간"}, {"key": "주간", "label": "주간"}]));
        assert_eq!(week["accounts"][0]["name"], "회사");
        let month = page(&points, &accounts, Range::Month, "codex-1", "주간", now);
        assert_eq!(bucket_cells(&month, &points, now).len(), 30);
        let ticks = month["ticks"].as_array().unwrap();
        assert_eq!(ticks.len(), 6, "5일마다");
        assert_eq!(ticks[5]["label"], "오늘");
        assert_eq!(month["kpis"][2]["sub"], "리셋 주기 2개 중");
        assert_eq!(kpi_value(&month, 0), "80%");
        assert_eq!(bucket_cells(&month, &points, now)[9]["has"], true);
        // 없는 그래프를 고르면 가장 짧은 창
        assert_eq!(page(&points, &accounts, Range::Week, "codex-1", "없음", now)["meter"], "5시간");
        // 지운 계정(목록에 없음)은 보이지 않음
        let gone = page(&points, &[], Range::Week, "codex-1", "", now);
        assert_eq!((gone["hasData"].clone(), gone["account"].clone(), gone["empty"].clone()), (json!(false), json!(""), json!("등록된 계정 없음")));
    }

    #[test]
    fn english_labels() {
        crate::i18n::set(crate::i18n::Lang::En);
        let now = noon();
        let v = page(&[pt(now - HOUR, "claude-1", "주간", 0.5, Some(now + DAY))], &[account("claude-1", "claude", "")], Range::Day, "", "", now);
        assert_eq!(v["ticks"][0]["label"], "1 PM");
        assert_eq!(v["ticks"][6]["label"], "Now");
        assert_eq!(v["meters"][0]["label"], "Weekly");
        assert!(v["span"].as_str().unwrap().ends_with("– now"));
        crate::i18n::set(crate::i18n::Lang::Ko);
    }

    #[test]
    fn names_follow_the_settings_tabs() {
        let list = [account("claude-1", "claude", ""), account("codex-1", "codex", ""), account("claude-2", "claude", "회사"), account("claude-3", "claude", "")];
        assert_eq!(account_names(&list), ["Claude 1", "Codex", "회사", "Claude 2"]);
    }

    #[test]
    fn view_is_cached_until_something_changes() {
        let (_dir, mut r) = temp();
        let now = noon();
        let accounts = [account("claude-1", "claude", "")];
        r.record_points(vec![pt(now - 60.0, "claude-1", "5시간", 0.3, Some(now + HOUR))], now);
        let first = r.view(&accounts, &Options::new(Range::Day), now);
        std::fs::write(&r.path, "").unwrap();
        assert_eq!(r.view(&accounts, &Options::new(Range::Day), now + 1.0), first, "같은 분·같은 파일 버전");
        // 보기 설정(남은 양·마일스톤·직접 지정 기간)이 바뀌면 다시 계산
        let left = Options { left: true, ..Options::new(Range::Day) };
        assert_eq!(r.view(&accounts, &left, now + 1.0)["hasData"], false);
        let quiet = Options { marks: Marks { alerts: false, ..Marks::default() }, ..Options::new(Range::Day) };
        assert_eq!(r.view(&accounts, &quiet, now + 1.0)["hasData"], false);
        let span = Options::new(Range::Custom(now - DAY, now));
        assert_eq!(r.view(&accounts, &span, now + 1.0)["range"], "custom");
        assert_eq!(r.view(&accounts, &Options::new(Range::Custom(now - 2.0 * DAY, now)), now + 1.0)["custom"]["fromDay"], json!(2));
        r.record_points(vec![pt(now + 120.0, "claude-1", "5시간", 0.5, Some(now + HOUR))], now + 120.0);
        assert_ne!(r.view(&accounts, &Options::new(Range::Day), now + 121.0), first);
    }

    #[test]
    fn cache_key_includes_the_full_meter_selection() {
        let (_dir, mut recorder) = temp();
        let now = noon();
        let accounts = [account("claude-1", "claude", "")];
        recorder.record_points(vec![
            pt(now - 60.0, "claude-1", "5시간", 0.3, Some(now + HOUR)),
            pt(now - 60.0, "claude-1", "주간", 0.4, Some(now + DAY)),
        ], now);
        let single = Options { meter: "5시간".into(), selected_meters: vec!["5시간".into()], ..Options::new(Range::Day) };
        let multiple = Options { selected_meters: vec!["5시간".into(), "주간".into()], ..single.clone() };
        assert_eq!(recorder.view(&accounts, &single, now)["series"].as_array().unwrap().len(), 1);
        assert_eq!(recorder.view(&accounts, &multiple, now)["series"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn synthetic_mock_history_is_rich_and_bounded() {
        let now = noon();
        let reset = now + 2.0 * HOUR;
        let snap = snapshot(now, vec![
            view_of("claude-1", ProviderId::Claude, vec![meter("5시간", 0.6, Some(reset)), meter("주간", 0.4, Some(now + 4.0 * DAY)), meter("Fable 주간", 0.1, Some(now + 4.0 * DAY))], now),
            view_of("antigravity", ProviderId::Antigravity, vec![meter("Claude·GPT 5시간", 0.7, Some(now + HOUR))], now),
        ]);
        let (points, events) = synthetic(&snap, now);
        let points = compacted(points, now);
        assert!(points.len() < MAX_POINTS && !points.is_empty());
        // 마일스톤: Claude만 리필권(가장 최근 오후에 꼭 한 번)·쿠폰, 모두 저장할 수 있는 모양
        assert!(events.iter().all(|e| e.account_id == "claude-1" && e.clone().checked(now).is_some()), "{events:?}");
        assert!(events.iter().any(|e| e.event == EventKind::Refill && e.ts > now - DAY), "최근 하루 안의 리필권");
        assert!(events.iter().any(|e| e.event == EventKind::Coupon && e.currency.as_deref() == Some("USD")));
        assert!(events.windows(2).all(|w| w[0].ts <= w[1].ts));
        assert!(points.first().unwrap().ts < now - 28.0 * DAY && points.last().unwrap().ts < now);
        let accounts = [account("claude-1", "claude", ""), account("antigravity", "antigravity", "")];
        let month = page(&points, &accounts, Range::Month, "claude-1", "5시간", now);
        let hits: u32 = month["kpis"][2]["value"].as_str().unwrap().parse().unwrap();
        assert!(hits > 0, "바쁜 날은 한도 도달");
        let days_with_data = bucket_cells(&month, &points, now).iter().filter(|b| b["has"] == true).count();
        assert!(days_with_data >= 24, "{days_with_data}");
        let weekly = page(&points, &accounts, Range::Month, "claude-1", "주간", now);
        let peak: f64 = weekly["kpis"][0]["value"].as_str().unwrap().parse().unwrap();
        assert!((20.0..=100.0).contains(&peak), "{peak}");
        assert!(lines(&points, &[]).unwrap().len() < MAX_READ as usize);
        let cycle = page(&points, &accounts, Range::Cycle, "antigravity", "", now);
        assert_eq!(cycle["meter"], "Claude·GPT 5시간");
        assert_eq!(bucket_cells(&cycle, &points, now).len(), 30);
        // 넣은 뒤 다시 넣지 않음
        let (_dir, mut r) = temp();
        r.seed_mock(&snap);
        let count = r.points(now).len();
        assert!(count > 0);
        r.clear().unwrap();
        r.seed_mock(&snap);
        assert!(!r.stored(), "지운 뒤 다시 넣지 않음 (켜기를 다시 누를 때까지)");
        r.unload();
        r.seed_mock(&snap);
        assert_eq!(r.points(now).len(), count);
        assert!(!r.events(now).is_empty(), "마일스톤도 함께");
    }

    // ------------------------------------------------------------------ 마일스톤 저장

    fn event_of(line: &Value, now: f64) -> Option<Event> {
        match parse_line(line.to_string().as_bytes(), now) {
            Some(Line::Event(e)) => Some(e),
            _ => None,
        }
    }

    #[test]
    fn milestone_lines_are_whitelisted_and_free_of_personal_data() {
        let now = 1_800_000_000.0;
        let events = [
            Event::refill(now - 60.5, "claude-1", 1),
            Event::money(now - 30.0, "claude-1", EventKind::Coupon, 4.204, Some("USD")),
            Event::money(now - 10.0, "codex-1", EventKind::Credit, 12.0, None),
        ];
        let text = String::from_utf8(lines(&[], &events).unwrap()).unwrap();
        let rows: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(rows[0], json!({"kind": "event", "ts": now - 60.5, "account_id": "claude-1", "event": "refill", "count": 1}));
        assert_eq!(rows[1], json!({"kind": "event", "ts": now - 30.0, "account_id": "claude-1", "event": "coupon", "amount": 4.204, "currency": "USD"}));
        assert_eq!(rows[2], json!({"kind": "event", "ts": now - 10.0, "account_id": "codex-1", "event": "credit", "amount": 12.0}));
        // 읽을 때 확인하고 다듬음 (초 단위, 소수 둘째 자리)
        let parsed: Vec<Event> = rows.iter().filter_map(|r| event_of(r, now)).collect();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].ts, (now - 60.5).floor());
        assert_eq!(parsed[1].amount, Some(4.2));
        let ok = json!({"kind": "event", "ts": now, "account_id": "claude-1", "event": "coupon", "amount": 5.0, "currency": "EUR"});
        assert!(event_of(&ok, now).is_some());
        let with = |key: &str, value: Value| {
            let mut line = ok.clone();
            line[key] = value;
            line
        };
        let without = |key: &str| {
            let mut line = ok.clone();
            line.as_object_mut().unwrap().remove(key);
            line
        };
        let refill = |count: Value| json!({"kind": "event", "ts": now, "account_id": "claude-1", "event": "refill", "count": count});
        let bad = [
            with("currency", json!("usd")),
            with("currency", json!("US")),
            with("currency", json!("USDT")),
            with("currency", json!("$$$")),
            with("currency", json!("한국원")),
            without("currency"),
            without("amount"),
            with("amount", json!(0.001)),
            with("amount", json!(-5.0)),
            with("amount", json!(1e9)),
            with("count", json!(2)),
            with("name", json!("Welcome gift")),
            with("email", json!("someone@example.com")),
            with("account_id", json!("someone@example.com")),
            with("account_id", json!("")),
            with("event", json!("limit")),
            with("event", json!("429")),
            with("event", json!("Coupon")),
            with("kind", json!("note")),
            with("ts", json!(now - 31.0 * DAY)),
            with("ts", json!(now + DAY)),
            refill(json!(0)),
            refill(json!(101)),
            refill(json!(-1)),
            refill(json!(1.5)),
            {
                let mut line = refill(json!(1));
                line["amount"] = json!(3.0);
                line
            },
        ];
        for line in bad {
            assert!(event_of(&line, now).is_none(), "{line}");
        }
    }

    #[test]
    fn old_point_only_files_still_read_and_events_round_trip() {
        let (_dir, r) = temp();
        let now = 1_800_000_000.0;
        let points = vec![pt(now - HOUR, "claude-1", "5시간", 0.2, Some(now + HOUR)), pt(now - 60.0, "claude-1", "5시간", 0.3, Some(now + HOUR))];
        std::fs::write(&r.path, lines(&points, &[]).unwrap()).unwrap();
        let stored = read(&r.path, now);
        assert_eq!((stored.points.len(), stored.events.len(), stored.dropped), (2, 0, false), "예전 파일 (사용률 줄만)");
        // 마일스톤은 시각 순서로 읽음
        let events = vec![Event::refill(now - 120.0, "claude-1", 2), Event::money(now - 1800.0, "claude-1", EventKind::Coupon, 5.0, Some("USD"))];
        std::fs::write(&r.path, lines(&points, &events).unwrap()).unwrap();
        assert_eq!(r.points(now), points);
        assert_eq!(r.events(now).iter().map(|e| e.event).collect::<Vec<_>>(), [EventKind::Coupon, EventKind::Refill]);
        assert!(!read(&r.path, now).dropped);
    }

    fn wallet_view(id: &str, provider: ProviderId, updated_at: f64) -> ProviderView {
        view_of(id, provider, Vec::new(), updated_at)
    }

    fn coupon(amount: f64, currency: &str, expires_at: f64) -> crate::bridge::Coupon {
        crate::bridge::Coupon { amount, currency: currency.into(), expires_at, name: Some("Welcome gift".into()) }
    }

    fn balance(amount: f64, currency: &str) -> Option<crate::bridge::Balance> {
        Some(crate::bridge::Balance { amount, currency: currency.into(), auto_reload: None })
    }

    fn credits(balance: f64, unlimited: bool) -> Option<crate::codex::Credits> {
        Some(crate::codex::Credits { has: true, unlimited, balance })
    }

    fn refills(available: u32, expires_at: Option<f64>) -> Option<crate::codex::Refills> {
        Some(crate::codex::Refills { available, expires_at })
    }

    #[test]
    fn used_refills_coupons_and_credits_become_milestones() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        let wallets = |at: f64, refill: u32, coupon_left: f64, paid: f64, codex: f64| {
            let mut claude = wallet_view("claude-1", ProviderId::Claude, at - 10.0);
            claude.refills = refills(refill, Some(now + 5.0 * DAY));
            claude.coupons = vec![coupon(coupon_left, "USD", now + 10.0 * DAY)];
            claude.balance = balance(coupon_left + paid, "USD");
            let mut other = wallet_view("codex-1", ProviderId::Codex, at - 10.0);
            other.credits = credits(codex, false);
            snapshot(at, vec![claude, other])
        };
        assert_eq!(r.record(&wallets(now, 3, 50.0, 12.5, 100.0)), 0, "처음 본 값은 비교할 것이 없음");
        assert!(!r.stored());
        // 리필권 1장, 쿠폰 $4.20, 잔액은 $7.20 줄었지만 쿠폰 몫을 빼면 크레딧 $3, Codex 크레딧 12
        assert_eq!(r.record(&wallets(now + 600.0, 2, 45.8, 9.5, 88.0)), 4);
        let events = r.events(now + 600.0);
        let at = now + 590.0;
        assert_eq!(events, [
            Event::refill(at, "claude-1", 1),
            Event::money(at, "claude-1", EventKind::Coupon, 4.2, Some("USD")),
            Event::money(at, "claude-1", EventKind::Credit, 3.0, Some("USD")),
            Event::money(at, "codex-1", EventKind::Credit, 12.0, None),
        ]);
        let text = std::fs::read_to_string(&r.path).unwrap();
        for secret in ["Welcome", "someone", "example.com", "org-secret", "pro"] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
        // 같은 값이면 더 적지 않음, 늘어난 것(충전·새 쿠폰)은 마일스톤이 아님
        assert_eq!(r.record(&wallets(now + 1200.0, 2, 45.8, 9.5, 88.0)), 0);
        assert_eq!(r.record(&wallets(now + 1800.0, 5, 95.8, 20.0, 200.0)), 0);
    }

    /// 시작 전 창(사용률 0, 리셋 시각이 확인할 때마다 지금 + 7일로 밀림)은 한 주기이고 매번 새 창으로 적지 않음.
    /// 진짜로 끝나고 새로 시작한 창은 그대로 나눔 (Codex·Antigravity 주간이 확인마다 새 주기로 쪼개지던 문제)
    #[test]
    fn unstarted_windows_stay_one_cycle_and_are_not_stored_every_check() {
        let (_dir, mut r) = temp();
        let t = 1_800_000_000.0;
        let week = 7.0 * DAY;
        // 2시간 동안 1분마다 0%, 리셋 시각은 확인 시각 + 7일 (Antigravity는 몇 초 더)
        let mut seen: Vec<Point> = (0..120).map(|i| {
            let ts = t + f64::from(i) * MINUTE;
            pt(ts, "codex-1", "주간", 0.0, Some(ts + week + 4.0))
        }).collect();
        // 2시간 3분에 첫 사용: 그때 창이 시작되고 리셋 시각이 고정됨
        let started = t + 123.0 * MINUTE;
        seen.extend((0..30).map(|i| pt(started + 60.0 + f64::from(i) * MINUTE, "codex-1", "주간", 0.01 + f64::from(i) * 0.01, Some(started + week))));
        for p in &seen {
            r.record_points(vec![p.clone()], p.ts);
        }
        let stored = r.points(started + DAY);
        let unstarted = stored.iter().filter(|p| p.ratio == 0.0).count();
        assert!(unstarted <= 10, "시작 전 창은 15분마다만 ({unstarted}개)");
        let refs: Vec<&Point> = stored.iter().collect();
        let windows = cycles(&refs, started + DAY);
        assert_eq!(windows.len(), 1, "{:?}", windows.iter().map(|c| c.first).collect::<Vec<_>>());
        assert_eq!(windows[0].resets_at, started + week);
        assert_eq!((windows[0].first, windows[0].start("주간")), (started, started), "주기는 창이 시작된 첫 사용부터");
        // 창이 끝난 뒤 새로 시작한 창은 다음 주기 (리셋 시각 지난 뒤 첫 값)
        let next = started + week + HOUR;
        let more = [pt(next, "codex-1", "주간", 0.0, Some(next + week)), pt(next + HOUR, "codex-1", "주간", 0.2, Some(next + 10.0 * MINUTE + week))];
        let mut all = refs.clone();
        all.extend(more.iter());
        assert_eq!(cycles(&all, next + DAY).len(), 2);
        // 사용 중인 창이 일찍 리셋되면(리필권) 새 주기
        let early = [pt(started + DAY, "codex-1", "주간", 0.0, Some(started + DAY + week))];
        let mut with_reset = refs.clone();
        with_reset.extend(early.iter());
        assert_eq!(cycles(&with_reset, started + 2.0 * DAY).len(), 2);
    }

    /// 리셋 직후 옛 창의 값이 한 번 섞여 오면 적지 않고, 이미 적힌 것은 화면에서 뺌 (주기가 가짜로 쪼개지지 않게).
    /// 잘못 본 새 창 하나 때문에 기록이 계속 막히지는 않음
    #[test]
    fn a_stale_window_right_after_a_reset_is_dropped() {
        let (_dir, mut r) = temp();
        let t = 1_800_000_000.0;
        let week = 7.0 * DAY;
        let old = t + 2.0 * DAY;
        let before = pt(t - HOUR, "codex-1", "주간", 0.69, Some(old));
        let reset = pt(t, "codex-1", "주간", 0.0, Some(t + week));
        let stale = pt(t + MINUTE, "codex-1", "주간", 0.69, Some(old));
        let after = pt(t + 2.0 * MINUTE, "codex-1", "주간", 0.0, Some(t + 2.0 * MINUTE + week));
        for p in [&before, &reset, &stale, &after] {
            r.record_points(vec![p.clone()], p.ts);
        }
        assert_eq!(r.points(t + HOUR), [before.clone(), reset.clone()], "옛 창의 값과 밀려 온 시작 전 창은 적지 않음");
        // 이미 적힌 옛 창의 값 (전에 저장된 기록): 화면의 그래프·주기에서 뺌
        let accounts = [account("codex-1", "codex", "")];
        let stored = [before.clone(), reset.clone(), stale.clone(), after.clone()];
        let series = series_of(&stored, &accounts);
        assert_eq!(series[0].points, [&before, &reset, &after]);
        assert_eq!(cycles(&series[0].points, t + HOUR).len(), 2, "리셋 앞뒤 두 주기만");
        // 맨 끝 값은 다음 값을 보기 전까지 그대로 (진짜로 바뀐 것인지 모름)
        assert_eq!(series_of(&stored[..3], &accounts)[0].points.len(), 3);
        // 새 창을 본 지 10분이 지나도 계속 옛 창이면 적음 (잘못 본 새 창에 막히지 않게)
        let (_dir2, mut r2) = temp();
        let later = pt(t + 11.0 * MINUTE, "codex-1", "주간", 0.7, Some(old));
        for p in [&before, &reset, &later] {
            r2.record_points(vec![p.clone()], p.ts);
        }
        assert_eq!(r2.points(t + HOUR).len(), 3);
    }

    /// 앱이 꺼진 동안 쓴 리필권: 마지막으로 본 장 수를 파일에 두고, 다시 켰을 때 줄었고 그사이 일찍 리셋된 창이 있으면 그 창이 시작된 시각에 기록.
    /// 때를 모르면(일찍 리셋된 창이 없음) 적지 않고, 만료로 줄어든 것도 적지 않음. 화면에서는 리셋 대신 리필권으로 표시
    #[test]
    fn refills_used_while_the_app_was_off_are_recorded_at_the_early_reset() {
        let t0 = 1_800_000_000.0;
        let week = 7.0 * DAY;
        let codex = |at: f64, ratio: f64, resets_at: f64, left: u32, expires: Option<f64>| {
            let mut v = view_of("codex-1", ProviderId::Codex, vec![meter("주간", ratio, Some(resets_at))], at);
            v.refills = refills(left, expires);
            snapshot(at, vec![v])
        };
        let refill_at = t0 + 3.0 * HOUR;
        let back = t0 + 10.0 * HOUR;
        let run = |left_after: u32, expires: Option<f64>, new_reset: f64| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(FILE);
            let mut first = Recorder::new(path.clone());
            first.record(&codex(t0, 0.8, t0 + 2.0 * DAY, 1, expires));
            let saved = std::fs::read_to_string(dir.path().join("history-refills.json")).unwrap();
            assert!(saved.contains("codex-1") && !saved.contains("someone") && !saved.contains("example.com"), "{saved}");
            drop(first);
            let mut again = Recorder::new(path);
            again.record(&codex(back, 0.05, new_reset, left_after, None));
            (dir, again)
        };
        // 줄었고 그사이 일찍 리셋된 창: 그 창이 시작된 시각에 1장
        let (_dir, r) = run(0, Some(t0 + 20.0 * DAY), refill_at + week);
        let events = r.events(back);
        assert_eq!(events, [Event::refill(refill_at, "codex-1", 1)]);
        let points = r.points(back);
        let refs: Vec<&Point> = points.iter().collect();
        let windows = cycles(&refs, back);
        assert_eq!(boundaries("주간", &windows, &[refill_at], t0 - DAY, back + DAY), [Boundary { at: refill_at, refill: true }]);
        // 창이 그대로면 언제 썼는지 몰라 적지 않음
        let (_dir, r) = run(0, Some(t0 + 20.0 * DAY), t0 + 2.0 * DAY);
        assert!(r.events(back).is_empty());
        // 가장 먼저 만료되는 리필권이 그사이 만료: 만료로 줄어든 것
        let (_dir, r) = run(0, Some(t0 + 5.0 * HOUR), refill_at + week);
        assert!(r.events(back).is_empty());
        // 계정을 지우면 그 계정의 장 수도 잊고, 기록 전체 삭제는 파일도 지움
        let (dir, mut r) = run(0, Some(t0 + 20.0 * DAY), refill_at + week);
        r.forget_account("codex-1", back).unwrap();
        assert!(!dir.path().join("history-refills.json").exists());
        r.record(&codex(back + HOUR, 0.1, refill_at + week, 2, None));
        assert!(dir.path().join("history-refills.json").exists());
        r.clear().unwrap();
        assert!(!dir.path().join("history-refills.json").exists());
    }

    #[test]
    fn default_meter_skips_a_meter_the_provider_stopped_sending() {
        // 요금제가 바뀌어 5시간 창이 13일 전에 끊기고 주간만 계속 옴 (Codex 2026-12-15)
        let now = noon();
        let keys = |v: &Value| v["meters"].as_array().unwrap().iter().map(|m| m["key"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        let labels = |v: &Value| v["meters"].as_array().unwrap().iter().map(|m| m["label"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        for id in ProviderId::ALL {
            let acc = format!("{}-1", id.key());
            let accounts = [account(&acc, id.key(), "")];
            let mut points = Vec::new();
            for i in 0..8 {
                points.push(pt(now - 13.0 * DAY + f64::from(i) * 900.0, &acc, "5시간", 0.1 * f64::from(i + 1), Some(now - 13.0 * DAY + 5.0 * HOUR)));
            }
            for i in 0..96 {
                points.push(pt(now - DAY + f64::from(i) * 900.0, &acc, "주간", 0.2, Some(now + 3.0 * DAY)));
            }
            for range in [Range::Day, Range::Cycle, Range::Week] {
                let v = page(&points, &accounts, range, &acc, "", now);
                assert_eq!((v["meter"].clone(), v["hasData"].clone()), (json!("주간"), json!(true)), "{id:?} {range:?}: 지금도 오는 그래프");
                assert_eq!(keys(&v), ["5시간", "주간"], "{id:?} {range:?}: 끊긴 그래프도 목록에 남음");
            }
            // 직접 고른 그래프는 그대로
            assert_eq!(page(&points, &accounts, Range::Day, &acc, "5시간", now)["meter"], "5시간", "{id:?}");
            // 두 그래프가 다 오면 가장 짧은 창
            let mut both = points.clone();
            both.push(pt(now - 50.0 * MINUTE, &acc, "5시간", 0.3, Some(now + HOUR)));
            assert_eq!(page(&both, &accounts, Range::Day, &acc, "", now)["meter"], "5시간", "{id:?}");
        }
        let accounts = [account("codex-1", "codex", "")];
        let points: Vec<Point> = (0..8).map(|i| pt(now - 13.0 * DAY + f64::from(i) * 900.0, "codex-1", "5시간", 0.1, Some(now - 12.0 * DAY)))
            .chain((0..8).map(|i| pt(now - HOUR + f64::from(i) * 450.0, "codex-1", "주간", 0.2, Some(now + DAY))))
            .collect();
        crate::i18n::set(crate::i18n::Lang::Ko);
        let ko = page(&points, &accounts, Range::Day, "codex-1", "", now);
        assert_eq!((ko["meter"].clone(), labels(&ko)), (json!("주간"), vec!["5시간".to_owned(), "주간".to_owned()]), "ko");
        crate::i18n::set(crate::i18n::Lang::En);
        let en = page(&points, &accounts, Range::Day, "codex-1", "", now);
        crate::i18n::set(crate::i18n::Lang::Ko);
        assert_eq!((en["meter"].clone(), labels(&en)), (json!("주간"), vec!["5-hour".to_owned(), "Weekly".to_owned()]), "en");
    }

    #[test]
    fn a_cycle_cut_short_by_a_new_window_is_not_ongoing() {
        // 주간 창이 6시간 만에 새로 시작함 (요금제 변경, Codex 2026-12-28 18:08)
        let now = noon();
        let week = 7.0 * DAY;
        let first = now - 6.0 * HOUR;
        let switch = now - 20.0 * MINUTE;
        let mut points: Vec<Point> = (0..22).map(|i| pt(first + f64::from(i) * 900.0, "codex-1", "주간", 0.01 * f64::from(i + 1), Some(first + week))).collect();
        points.push(pt(switch + 17.0, "codex-1", "주간", 0.0, Some(switch + week)));
        points.extend((1..4).map(|i| pt(switch + f64::from(i) * 300.0, "codex-1", "주간", 0.01 * f64::from(i), Some(switch + week))));
        let accounts = [account("codex-1", "codex", "")];
        let span = |a: f64, b: f64| format!("{}:{}", a.round() as i64, b.round() as i64);
        for range in [Range::Day, Range::Week, Range::Cycle] {
            let v = page(&points, &accounts, range, "codex-1", "주간", now);
            let cycles = v["cycles"].as_array().unwrap();
            assert_eq!(cycles.len(), 2, "{range:?}");
            assert_eq!((cycles[0]["ongoing"].clone(), cycles[0]["span"].clone()), (json!(true), json!(span(switch, switch + week))), "{range:?}: 새 주기");
            assert_eq!((cycles[1]["ongoing"].clone(), cycles[1]["span"].clone()), (json!(false), json!(span(first, switch))), "{range:?}: 일찍 끝난 주기는 다음 창이 열린 때까지");
            if range != Range::Cycle {
                assert!(cycles[1]["endAt"].as_f64().unwrap() < 1.0, "{range:?}");
            }
        }
        // 앱이 꺼진 동안 리셋되고 새 창이 시작 전(0%)으로 먼저 보임: 앞 주기는 새 창을 처음 본 때까지, 새 주기는 첫 사용부터
        let seen = switch - 40.0 * MINUTE;
        let used = switch - 20.0 * MINUTE;
        let mut late: Vec<Point> = points.iter().filter(|p| p.ts < first + 2.0 * HOUR).cloned().collect();
        late.push(pt(seen, "codex-1", "주간", 0.0, Some(seen + week)));
        late.push(pt(seen + 15.0 * MINUTE, "codex-1", "주간", 0.0, Some(seen + 15.0 * MINUTE + week)));
        late.extend((1..5).map(|i| pt(used + f64::from(i) * 300.0, "codex-1", "주간", 0.01 * f64::from(i), Some(used + week))));
        let v = page(&late, &accounts, Range::Day, "codex-1", "주간", now);
        assert_eq!((v["cycles"][0]["ongoing"].clone(), v["cycles"][0]["span"].clone()), (json!(true), json!(span(used, used + week))), "첫 사용부터");
        assert_eq!((v["cycles"][1]["ongoing"].clone(), v["cycles"][1]["span"].clone()), (json!(false), json!(span(first, seen))), "새 창을 처음 본 때까지");
        // 앱이 꺼진 동안 리필권으로 끝난 주기는 리필권 시각까지
        let gap: Vec<Point> = points.iter().filter(|p| p.ts < first + 2.0 * HOUR || p.ts > switch).cloned().collect();
        let refill_at = switch - HOUR;
        let opts = Options { account: "codex-1".into(), meter: "주간".into(), ..Options::new(Range::Day) };
        let v = view(&gap, &[Event::refill(refill_at, "codex-1", 1)], &accounts, &opts, now);
        assert_eq!((v["cycles"][1]["ongoing"].clone(), v["cycles"][1]["span"].clone()), (json!(false), json!(span(first, refill_at))));
    }

    #[test]
    fn an_unused_window_stays_one_window_long() {
        // 쓰지 않는 동안 리셋 시각이 확인할 때마다 밀림 (Antigravity 5시간 51시간, 주간 290시간으로 늘어나던 결함)
        let now = noon();
        for (meter, len, days) in [("5시간", 5.0 * HOUR, 2.0), ("주간", 7.0 * DAY, 4.0)] {
            let accounts = [account("antigravity-1", "antigravity", "")];
            let idle_from = now - days * DAY;
            // 다 쓰고 제때 리셋된 앞 주기, 그 뒤로는 0%
            let mut points: Vec<Point> = (1..5).map(|i| pt(idle_from - f64::from(i) * 900.0, "antigravity-1", meter, 0.3, Some(idle_from))).collect();
            points.reverse();
            let mut ts = idle_from + 60.0;
            while ts <= now {
                points.push(pt(ts, "antigravity-1", meter, 0.0, Some(ts + len + 5.0)));
                ts += 900.0;
            }
            let last = points.last().unwrap().ts;
            for range in [Range::Cycle, Range::Day, Range::Week] {
                let v = page(&points, &accounts, range, "antigravity-1", meter, now);
                let newest = v["cycles"][0]["span"].as_str().unwrap().split_once(':').map(|(a, b)| (a.parse::<f64>().unwrap(), b.parse::<f64>().unwrap())).unwrap();
                assert!((newest.1 - newest.0 - len).abs() <= 10.0, "{meter} {range:?}: 창 길이 그대로 {newest:?}");
                assert!((newest.0 - last).abs() <= 10.0, "{meter} {range:?}: 마지막 확인부터");
                assert_eq!(v["cycles"][0]["ongoing"], true, "{meter} {range:?}");
                if range == Range::Cycle {
                    assert_eq!(v["hasData"], true, "{meter}: 이번 주기에 마지막 값이 보임");
                    assert!((v["frameEnd"].as_f64().unwrap() - v["frameStart"].as_f64().unwrap() - len).abs() <= 10.0, "{meter}: 틀도 창 길이");
                    assert_eq!(v["cycles"][1]["span"].as_str().unwrap().split_once(':').unwrap().1, format!("{}", idle_from.round() as i64), "{meter}: 앞 주기는 제때 리셋");
                }
            }
        }
    }

    #[test]
    fn a_cycle_ends_when_the_next_window_opened_while_the_app_was_off() {
        // 앱이 꺼진 동안 창이 새로 열리고 3시간 뒤 켬 (Codex 2026-12-27 07:33 → 10:37): 앞 주기는 켠 때가 아니라 새 창이 열린 때까지
        let now = noon();
        let week = 7.0 * DAY;
        let first = now - 20.0 * HOUR;
        let opened = now - 5.0 * HOUR;
        let on_again = now - 2.0 * HOUR;
        let mut points: Vec<Point> = (0..20).map(|i| pt(first + f64::from(i) * 900.0, "codex-1", "주간", 0.02 * f64::from(i + 1), Some(first + week))).collect();
        points.extend((0..8).map(|i| pt(on_again + f64::from(i) * 900.0, "codex-1", "주간", 0.05 + 0.01 * f64::from(i), Some(opened + week))));
        let accounts = [account("codex-1", "codex", "")];
        let v = page(&points, &accounts, Range::Day, "codex-1", "주간", now);
        let span = |a: f64, b: f64| json!(format!("{}:{}", a.round() as i64, b.round() as i64));
        assert_eq!((v["cycles"][0]["span"].clone(), v["cycles"][1]["span"].clone()), (span(opened, opened + week), span(first, opened)), "겹치지 않음");
        let (a, b) = (v["frameStart"].as_f64().unwrap(), v["frameEnd"].as_f64().unwrap());
        let drops = v["drops"].as_array().unwrap();
        assert_eq!(drops.len(), 1);
        assert!((a + drops[0]["at"].as_f64().unwrap() * (b - a) - opened).abs() < 5.0, "선도 새 창이 열린 때 끊음");
    }

    #[test]
    fn expiry_and_unknown_wallets_are_not_milestones() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        let mut claude = wallet_view("claude-1", ProviderId::Claude, now);
        claude.refills = refills(2, Some(now + 100.0));
        claude.coupons = vec![coupon(10.0, "USD", now + 100.0), coupon(20.0, "USD", now + 10.0 * DAY)];
        claude.balance = balance(30.0, "USD");
        let mut codex = wallet_view("codex-1", ProviderId::Codex, now);
        codex.credits = credits(0.0, true);
        assert_eq!(r.record(&snapshot(now, vec![claude.clone(), codex.clone()])), 0);
        // 10분 뒤: 리필권 1장과 $10 쿠폰이 만료로 사라짐, 잔액도 그만큼. Codex는 무제한이라 크레딧을 보지 않음
        let later = now + 600.0;
        claude.updated_at = Some(later);
        claude.refills = refills(1, None);
        claude.coupons = vec![coupon(20.0, "USD", now + 10.0 * DAY)];
        claude.balance = balance(20.0, "USD");
        codex.credits = credits(-5.0, true);
        assert_eq!(r.record(&snapshot(later, vec![claude.clone(), codex])), 0, "만료는 사용이 아님");
        // 확인 실패 동안 줄어든 것은 엉뚱한 시각에 적지 않음 (다시 보일 때 처음부터 비교)
        let mut trouble = claude.clone();
        trouble.trouble = Some(Trouble::Connection);
        assert_eq!(r.record(&snapshot(later + 600.0, vec![trouble])), 0);
        claude.refills = refills(0, None);
        claude.balance = balance(5.0, "USD");
        claude.coupons = vec![coupon(5.0, "USD", now + 10.0 * DAY)];
        assert_eq!(r.record(&snapshot(later + 1200.0, vec![claude.clone()])), 0);
        // 통화가 바뀐 잔액은 비교하지 않음 (쿠폰은 통화마다)
        claude.balance = balance(1.0, "EUR");
        assert_eq!(r.record(&snapshot(later + 1800.0, vec![claude.clone()])), 0);
        // 쿠폰·잔액 조회 전(빈 목록)으로 바뀌면 비교하지 않음
        claude.coupons.clear();
        claude.balance = None;
        assert_eq!(r.record(&snapshot(later + 2400.0, vec![claude])), 0);
        assert!(r.events(later + 2400.0).is_empty());
    }

    #[test]
    fn forgetting_an_account_drops_its_milestones_too() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        let points = vec![pt(now - 60.0, "claude-1", "5시간", 0.2, None), pt(now - 50.0, "codex-1", "5시간", 0.3, None)];
        let events = vec![Event::refill(now - 40.0, "claude-1", 1), Event::money(now - 30.0, "codex-1", EventKind::Credit, 2.0, None)];
        std::fs::write(&r.path, lines(&points, &events).unwrap()).unwrap();
        r.forget_account("claude-1", now).unwrap();
        assert_eq!(r.events(now).iter().map(|e| e.account_id.as_str()).collect::<Vec<_>>(), ["codex-1"]);
        assert_eq!(r.points(now).len(), 1);
        assert!(!std::fs::read_to_string(&r.path).unwrap().contains("claude-1"));
        r.forget_account("codex-1", now).unwrap();
        assert!(!r.stored(), "남는 줄이 없으면 파일을 지움");
    }

    #[test]
    fn milestone_compaction_keeps_thirty_days_and_the_newest() {
        let now = 1_800_000_000.0;
        let mut events: Vec<Event> = (0..MAX_EVENTS + 10).map(|i| Event::refill(now - i as f64 * 60.0, "claude-1", 1)).collect();
        events.push(Event::refill(now - 31.0 * DAY, "claude-1", 1));
        events.push(events[0].clone());
        let kept = compacted_events(events, now);
        assert_eq!(kept.len(), MAX_EVENTS);
        assert_eq!((kept[0].ts, kept[kept.len() - 1].ts), (now - (MAX_EVENTS - 1) as f64 * 60.0, now), "새것부터 남김");
        assert!(kept.windows(2).all(|w| w[0].ts < w[1].ts), "시각 순서, 같은 줄은 하나");
        // 파일 정리도 마일스톤을 함께 (보관 기간 지난 줄은 지움)
        let (_dir, mut r) = temp();
        let old = json!({"kind": "event", "ts": now - 31.0 * DAY, "account_id": "claude-1", "event": "refill", "count": 1});
        let mut text = String::from_utf8(lines(&[pt(now - 60.0, "claude-1", "5시간", 0.2, None)], &[Event::refill(now - 30.0, "claude-1", 1)]).unwrap()).unwrap();
        text.push_str(&format!("{old}\n"));
        std::fs::write(&r.path, text).unwrap();
        r.compact(now);
        assert_eq!(file_lines(&r), 2);
        assert_eq!(r.events(now).len(), 1);
    }

    #[test]
    fn compaction_keeps_valid_lines_beyond_the_read_limit() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        // 앞부분(읽기 한도 밖)에만 있는 값과 마일스톤
        let old = [pt(now - 10.0 * DAY, "claude-1", "주간", 0.4, Some(now - 6.0 * DAY)), pt(now - 3.0 * DAY, "claude-1", "5시간", 0.7, Some(now - 3.0 * DAY + HOUR))];
        let old_events = [Event::refill(now - 9.0 * DAY, "claude-1", 1), Event::money(now - 3.0 * DAY, "codex-1", EventKind::Credit, 2.0, None)];
        let mut text = String::from_utf8(lines(&old, &old_events).unwrap()).unwrap();
        text.push_str("{\"ts\":broken\n");
        text.push_str(&format!("{}\n", "x".repeat(10_000)));
        // 채우기: 보관 기간 지난 줄과, 닷새 전 몇 시간 동안의 같은 그래프 값 (정리하면 시간마다 몇 개만)
        let line = |p: Point| format!("{}\n", serde_json::to_string(&p).unwrap());
        let mut i = 0usize;
        while text.len() < MAX_READ as usize + 100_000 {
            text.push_str(&line(pt(now - 40.0 * DAY + i as f64, "codex-2", "5시간", 0.1, None)));
            text.push_str(&line(pt(now - 5.0 * DAY + i as f64, "codex-1", "5시간", (i % 7) as f64 / 10.0, None)));
            i += 1;
        }
        let recent = pt(now - 60.0, "codex-1", "5시간", 0.3, None);
        text.push_str(&line(recent.clone()));
        std::fs::write(&r.path, &text).unwrap();
        let before = read(&r.path, now);
        assert!(!before.points.contains(&old[0]) && before.events.is_empty(), "화면용 읽기는 끝부분만 (이 테스트의 전제)");

        r.compact(now);
        let after = std::fs::read_to_string(&r.path).unwrap();
        assert!(after.len() < MAX_READ as usize);
        assert!(!after.contains("broken") && !after.contains("xxx") && !after.contains("codex-2"), "깨진 줄·보관 기간 지난 줄만 빠짐");
        let points = r.points(now);
        for p in old.iter().chain([&recent]) {
            assert!(points.contains(p), "{p:?}");
        }
        assert_eq!(r.events(now), old_events);
        let busy = points.iter().filter(|p| p.ts >= now - 5.0 * DAY && p.ts < now - 4.0 * DAY).count();
        assert!(busy > 0 && busy <= 3 * 8, "닷새 전 값은 시간마다 셋까지: {busy}");
        let key: SeriesKey = ("claude-1".into(), "주간".into());
        assert_eq!(r.tails.as_ref().unwrap().get(&key).map(|t| t.ts), Some(old[0].ts), "앞부분의 그래프도 마지막 값을 앎");
        // 다시 정리해도 그대로
        let revision = r.revision;
        r.compact(now);
        assert_eq!((r.revision, std::fs::read_to_string(&r.path).unwrap()), (revision, after));
    }

    #[test]
    fn whole_file_scan_shrinks_early_but_ends_the_same() {
        let (_dir, r) = temp();
        let now = 1_800_000_000.0;
        // 모으는 상한보다 많은 값 (이틀 지난 값만, 30초마다): 중간에 줄여도 한 번에 줄인 것과 같음
        let all: Vec<Point> = (0..SCAN_POINTS + 1_000)
            .map(|i| pt(now - 25.0 * DAY + i as f64 * 30.0, "codex-1", "주간", ((i * 37) % 100) as f64 / 100.0, Some(now - 20.0 * DAY)))
            .collect();
        let events: Vec<Event> = (0..SCAN_EVENTS + 10).map(|i| Event::refill(now - 20.0 * DAY + i as f64 * 60.0, "claude-1", 1)).collect();
        std::fs::write(&r.path, lines(&all, &events).unwrap()).unwrap();
        let stored = read_all(&r.path, now).unwrap();
        assert!(stored.dropped, "중간에 줄였으면 다시 씀");
        assert_eq!(compacted(stored.points, now), compacted(all, now));
        assert_eq!(compacted_events(stored.events, now), compacted_events(events, now));
        assert!(read_all(&r.path.with_extension("missing"), now).is_ok_and(|s| s.points.is_empty() && !s.dropped));
    }

    #[test]
    fn clearing_or_forgetting_also_forgets_the_last_wallets() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        let wallets = |at: f64, refill: u32, left: f64| {
            let mut claude = wallet_view("claude-1", ProviderId::Claude, at);
            claude.refills = refills(refill, Some(now + 5.0 * DAY));
            claude.coupons = vec![coupon(left, "USD", now + 10.0 * DAY)];
            claude.balance = balance(left, "USD");
            let mut codex = wallet_view("codex-1", ProviderId::Codex, at);
            codex.credits = credits(left, false);
            snapshot(at, vec![claude, codex])
        };
        assert_eq!(r.record(&wallets(now, 5, 50.0)), 0);
        r.clear().unwrap();
        // 지운 뒤 첫 스냅숏: 지우기 전 값과 비교하지 않음 (리필권 2장·쿠폰 $30·크레딧 30이 사라진 것처럼 적지 않음)
        assert_eq!(r.record(&wallets(now + 600.0, 3, 20.0)), 0);
        assert!(!r.stored() && r.events(now + 600.0).is_empty());
        // 그다음부터는 다시 비교
        assert_eq!(r.record(&wallets(now + 1200.0, 2, 20.0)), 1);
        assert_eq!(r.events(now + 1200.0), [Event::refill(now + 1200.0, "claude-1", 1)]);
        // 계정을 지우면 그 계정의 직전 값만 잊음
        r.forget_account("claude-1", now + 1200.0).unwrap();
        assert_eq!(r.record(&wallets(now + 1800.0, 0, 10.0)), 1, "Codex 크레딧만");
        assert_eq!(r.events(now + 1800.0), [Event::money(now + 1800.0, "codex-1", EventKind::Credit, 10.0, None)]);
        // 기록을 끄면 모두 잊음
        r.unload();
        assert_eq!(r.record(&wallets(now + 2400.0, 0, 1.0)), 0);
        assert_eq!(r.events(now + 2400.0).len(), 1);
    }

    #[test]
    fn history_off_prunes_old_lines_every_six_hours_without_recording() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        // 켠 적이 없으면 (파일 없음) 아무것도 만들지 않음
        r.prune_if_due(now);
        assert!(!r.path.exists());
        // 켰다가 끈 뒤 남은 파일
        let kept = [pt(now - 20.0 * DAY, "claude-1", "주간", 0.4, None), pt(now - HOUR, "claude-1", "5시간", 0.2, None)];
        let event = Event::refill(now - 2.0 * HOUR, "claude-1", 1);
        let mut text = String::from_utf8(lines(&kept, std::slice::from_ref(&event)).unwrap()).unwrap();
        text.push_str(&format!("{}\n", serde_json::to_string(&pt(now - 31.0 * DAY, "codex-1", "5시간", 0.9, None)).unwrap()));
        text.push_str(&format!("{}\n", json!({"kind": "event", "ts": now - 31.0 * DAY, "account_id": "codex-1", "event": "refill", "count": 1})));
        std::fs::write(&r.path, &text).unwrap();
        r.prune_if_due(now + HOUR);
        assert_eq!(std::fs::read_to_string(&r.path).unwrap(), text, "6시간에 한 번");
        let later = now + COMPACT_EVERY;
        r.prune_if_due(later);
        let after = std::fs::read_to_string(&r.path).unwrap();
        assert!(!after.contains("codex-1"), "30일 지난 값·마일스톤은 지움: {after}");
        assert_eq!(r.points(later), kept);
        assert_eq!(r.events(later), [event]);
        assert_eq!(file_lines(&r), 3, "새 값은 적지 않음");
        assert!(r.tails.is_none() && r.wallets.is_empty() && r.cache.borrow().is_none(), "메모리에 남기지 않음");
        // 모두 30일이 지나면 파일을 지움
        r.prune_if_due(now + 31.0 * DAY);
        assert!(!r.stored() && !r.path.exists());
    }

    // ------------------------------------------------------------------ 보기 설정

    #[test]
    fn remaining_basis_flips_values_but_not_limit_hits() {
        let now = noon() + 30.0 * MINUTE;
        let reset = now + 2.0 * HOUR;
        let points: Vec<Point> = (0..12)
            .map(|i| pt(now - 3.0 * HOUR + f64::from(i) * 900.0, "claude-1", "5시간", (0.09 * f64::from(i + 1)).min(1.0), Some(reset)))
            .collect();
        let accounts = [account("claude-1", "claude", "")];
        let opts = |range, left| Options { left, ..Options::new(range) };
        let used = view(&points, &[], &accounts, &opts(Range::Day, false), now);
        let left = view(&points, &[], &accounts, &opts(Range::Day, true), now);
        assert_eq!((used["left"].clone(), left["left"].clone()), (json!(false), json!(true)));
        assert_eq!((used["kpis"][0]["label"].clone(), left["kpis"][0]["label"].clone()), (json!("최고 사용률"), json!("최저 남은 양")));
        assert_eq!((kpi_value(&left, 0), left["kpis"][0]["tone"].clone()), ("0%".to_string(), json!("danger")), "0% 남음은 빨강");
        assert_eq!(left["kpis"][0]["sub"], used["kpis"][0]["sub"], "같은 시각");
        assert_eq!(left["kpis"][1]["label"], "평균 남은 양");
        let avg = |v: &Value| v["kpis"][1]["value"].as_str().unwrap().parse::<i64>().unwrap();
        assert!((avg(&used) + avg(&left) - 100).abs() <= 1);
        assert_eq!(left["kpis"][2], used["kpis"][2], "한도 도달 횟수는 그대로");
        for key in ["samples"] {
            for (u, l) in used[key].as_array().unwrap().iter().zip(left[key].as_array().unwrap()) {
                assert_eq!((&u["has"], &u["hit"]), (&l["has"], &l["hit"]), "한도 도달은 그대로");
                if u["has"] == true {
                    for v in ["peak", "avg"] {
                        assert!((u[v].as_f64().unwrap() + l[v].as_f64().unwrap() - 100.0).abs() < 0.11, "{key} {v}: {u} {l}");
                    }
                }
            }
        }
        let left_buckets = bucket_cells(&left, &points, now);
        assert_eq!((left_buckets[23]["peak"].clone(), left_buckets[23]["hit"].clone()), (json!(0.0), json!(true)));
        assert_eq!(left["cycles"][0]["peak"], json!(0.0), "주기마다 최저 남은 양");
        let cycle = view(&points, &[], &accounts, &opts(Range::Cycle, true), now);
        assert_eq!(kpi_value(&cycle, 2), "0%", "마지막 값도 남은 양");
    }

    #[test]
    fn alert_lines_follow_the_graph_settings() {
        assert!(!has_alert_lines(&[]));
        assert!(alert_lines(&[], true, false).is_empty());
        assert!(alert_lines(&[], true, true).is_empty());
        assert!(!has_alert_lines(&[0.0, 100.0, f64::NAN, f64::INFINITY]));

        let at = [90.0, 50.0, 0.0, 100.0, 50.0, f64::NAN];
        assert!(has_alert_lines(&at));
        assert!(alert_lines(&at, false, false).is_empty());
        let lines = alert_lines(&at, true, false);
        assert_eq!(lines, [
            json!({"at": 50.0, "label": "50%", "warn": false, "default": false}),
            json!({"at": 90.0, "label": "90%", "warn": true, "default": false}),
        ]);
        let left = alert_lines(&[90.0, 50.0], true, true);
        assert_eq!(left.iter().map(|l| l["label"].as_str().unwrap()).collect::<Vec<_>>(), ["50%", "10%"]);
    }

    #[test]
    fn custom_span_input_is_clamped_and_kept_at_least_an_hour() {
        let now = noon() + 30.0 * MINUTE;
        let end = hour_start(now) + HOUR;
        assert_eq!(default_span(now), (end - DAY, end), "지금 시간 칸까지 24시간");
        assert_eq!(saved_span(None, Some(end), now), None);
        assert_eq!(saved_span(Some(end - 2.0 * HOUR), Some(end), now), Some((end - 2.0 * HOUR, end)));
        assert_eq!(saved_span(Some(now - 40.0 * DAY), Some(end + 5.0 * DAY), now), Some((now - KEEP_SECS, end)), "범위 밖은 잘라 냄");
        assert_eq!(saved_span(Some(now - 40.0 * DAY), Some(now - 35.0 * DAY), now), None, "30일 넘게 지난 기간");
        assert_eq!(saved_span(Some(end - 600.0), Some(end), now), None, "1시간보다 짧음");
        assert_eq!(saved_span(Some(f64::NAN), Some(end), now), None);
        // 시작:끝 epoch (최근 리셋 주기를 누름)
        let current = default_span(now);
        let epoch = |a: f64, b: f64| format!("{a}:{b}");
        assert_eq!(span_input(&epoch(end - 5.0 * HOUR, end - HOUR), current, now), Some((end - 5.0 * HOUR, end - HOUR)));
        assert_eq!(span_input(&epoch(end, end - HOUR), current, now), None, "거꾸로");
        assert_eq!(span_input(&epoch(now - 60.0 * DAY, end + DAY), current, now), Some(((now - KEEP_SECS).round(), end)));
        assert_eq!(span_input(&epoch(now - 60.0 * DAY, now - 40.0 * DAY), current, now), None, "범위와 겹치지 않음");
        assert_eq!(span_input(&epoch(end - 3.0 * HOUR, end - 3.0 * HOUR + 600.0), current, now), Some((end - 3.0 * HOUR, end - 2.0 * HOUR)), "1시간으로 늘림");
        // 날짜·시각 고르기: 다른 쪽은 그대로, 거꾸로 되면 다른 쪽을 1시간 옆으로
        let today = |h: u32| day_hour(0, h, now).unwrap();
        let yesterday = |h: u32| day_hour(1, h, now).unwrap();
        assert_eq!(span_input("from:0:3", current, now), Some((today(3), end)));
        assert_eq!(span_input("to:0:6", (today(3), end), now), Some((today(3), today(6))));
        assert_eq!(span_input("from:0:10", (today(3), today(6)), now), Some((today(10), today(11))), "끝을 시작 1시간 뒤로");
        assert_eq!(span_input("to:0:2", (today(3), today(6)), now), Some((today(1), today(2))), "시작을 끝 1시간 앞으로");
        assert_eq!(span_input("to:1:24", (yesterday(3), end), now), Some((yesterday(3), today(0))), "24시는 다음 날 0시");
        assert_eq!(span_input("to:0:24", (today(3), today(6)), now), Some((today(3), end)), "지금 시간 칸까지");
        assert_eq!(span_input("from:0:12", (today(3), end), now), Some((today(12), end)));
        assert_eq!(span_input("from:30:0", (today(3), end), now), Some((hour_ceil(now - KEEP_SECS), end)), "30일 전까지");
        for bad in ["from:31:0", "from:0:24", "to:0:0", "to:-1:5", "mid:0:5", "from:0", "", "from:x:1", "1:2:3:4", "a:b", "NaN:5"] {
            assert_eq!(span_input(bad, current, now), None, "{bad}");
        }
    }

    #[test]
    fn custom_range_uses_nice_bars_date_ticks_and_overlapping_cycles() {
        let now = noon() + 30.0 * MINUTE;
        let to = hour_start(now) + HOUR;
        let from = to - 55.0 * HOUR;
        let reset = now + 2.0 * HOUR;
        let points = vec![
            pt(from - 3.0 * DAY, "claude-1", "5시간", 0.9, Some(from - 3.0 * DAY + HOUR)),
            pt(from + HOUR, "claude-1", "5시간", 0.3, Some(from + 3.0 * HOUR)),
            pt(now - HOUR, "claude-1", "5시간", 0.5, Some(reset)),
        ];
        let accounts = [account("claude-1", "claude", "")];
        let v = view(&points, &[], &accounts, &Options::new(Range::Custom(from, to)), now);
        assert_eq!(v["range"], "custom");
        assert_eq!(bucket_cells(&v, &points, now).len(), 55, "55시간 → 1시간씩");
        assert_eq!(v["samples"].as_array().unwrap().len(), 110, "30분씩");
        let ticks = v["ticks"].as_array().unwrap();
        assert_eq!(ticks.len(), 5, "12시간마다");
        let date_tick = |ts: f64| format!("{} {}", texts::short_date(&time::local(ts)), tick_clock(ts));
        assert_eq!(ticks[0]["label"], json!(date_tick(from)), "처음은 날짜와 함께");
        assert_eq!(ticks[1]["label"], json!(tick_clock(from + 12.0 * HOUR)));
        assert_eq!(v["span"], json!(span_tip(from, to, now)));
        assert!(v["kpis"][3]["sub"].as_str().unwrap().ends_with(&format!("/ {}", texts::fmt_duration(now - from))), "{}", v["kpis"][3]);
        let cycles = v["cycles"].as_array().unwrap();
        assert_eq!(cycles.len(), 2, "기간과 겹치는 주기만");
        assert!(cycles.iter().all(|c| c["selected"] == false));
        let picker = &v["custom"];
        assert_eq!(picker["days"].as_array().unwrap().len(), 31);
        assert_eq!((picker["days"][0].clone(), picker["days"][1].clone()), (json!("오늘"), json!("어제")));
        assert_eq!((picker["startHours"][0].clone(), picker["endHours"][23].clone()), (json!("0시"), json!("24시")));
        let local_from = time::local(from);
        assert_eq!((picker["fromDay"].clone(), picker["fromHour"].clone()), (json!(time::local(now).day_number() - local_from.day_number()), json!(local_from.hour)));
        assert_eq!((picker["toDay"].clone(), picker["toHour"].clone()), (json!(0), json!(time::local(to - 1.0).hour + 1)));
        // 주기를 누르면 그 주기만 (그 줄이 골라짐)
        let span: Vec<f64> = cycles[0]["span"].as_str().unwrap().split(':').map(|n| n.parse().unwrap()).collect();
        assert_eq!(span[1], reset);
        let picked = view(&points, &[], &accounts, &Options::new(Range::Custom(span[0], span[1])), now);
        assert_eq!(picked["cycles"][0]["selected"], true);
        assert_eq!(bucket_cells(&picked, &points, now).len(), 30, "5시간 → 10분씩");
        assert!(view(&points, &[], &accounts, &Options::new(Range::Day), now).get("custom").is_none());
    }

    /// 5시간 창이 쉬지 않고 이어진 기록: 30분마다, 창마다 10%에서 오름
    fn back_to_back(meter: &str, window: f64, days: f64, now: f64) -> Vec<Point> {
        let base = hour_start(now) - days * DAY;
        let mut points = Vec::new();
        let mut t = base;
        while t < now {
            let k = ((t - base) / window).floor();
            let reset = base + (k + 1.0) * window;
            let into = (t - (reset - window)) / (30.0 * MINUTE);
            points.push(pt(t, "claude-1", meter, (0.1 + 0.15 * into).min(1.0), Some(reset)));
            t += 30.0 * MINUTE;
        }
        points
    }

    fn kinds(v: &Value) -> Vec<String> {
        v["markers"].as_array().unwrap().iter().map(|m| m["kind"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn line_breaks_at_resets_only_when_few_and_finer_than_the_window() {
        let now = noon() + 30.0 * MINUTE;
        let accounts = [account("claude-1", "claude", "")];
        let five = back_to_back("5시간", 5.0 * HOUR, 8.0, now);
        // 24시간 × 5시간: 리셋 4~5번 → 끊어 그림, 한도 리셋 표시
        let day = page(&five, &accounts, Range::Day, "", "", now);
        let drops = day["drops"].as_array().unwrap();
        assert!((4..=5).contains(&drops.len()), "{drops:?}");
        assert_eq!(kinds(&day).iter().filter(|k| *k == "reset").count(), drops.len());
        let samples = day["samples"].as_array().unwrap();
        for d in drops {
            let cut = d["cut"].as_u64().unwrap() as usize;
            let (before, after) = (samples[cut - 1]["peak"].as_f64().unwrap(), samples[cut]["peak"].as_f64().unwrap());
            assert!(after < before && after <= 10.0, "새 주기는 낮은 값부터: {before} → {after}");
            assert!((d["at"].as_f64().unwrap() - cut as f64 / samples.len() as f64).abs() < 1e-4, "경계는 점 사이");
        }
        assert!(day["markers"].as_array().unwrap().iter().zip(drops).all(|(m, d)| m["at"] == d["at"]), "표시는 경계 위");
        // 한도 리셋 표시를 꺼도 선은 끊어 그림
        let quiet = view(&five, &[], &accounts, &Options { marks: Marks { reset: false, ..Marks::default() }, ..Options::new(Range::Day) }, now);
        assert_eq!(quiet["drops"], day["drops"]);
        assert!(kinds(&quiet).is_empty());
        // 7일 × 5시간: 리셋이 너무 많음, 30일 × 5시간: 점(6시간)이 창보다 김 → 추이만
        for range in [Range::Week, Range::Month] {
            let v = page(&five, &accounts, range, "", "", now);
            assert!(v["drops"].as_array().unwrap().is_empty() && kinds(&v).is_empty(), "{range:?}");
        }
        // 30일 × 주간: 리셋 4~5번 → 끊어 그림
        let weekly = back_to_back("주간", 7.0 * DAY, 29.0, now);
        let month = page(&weekly, &accounts, Range::Month, "", "", now);
        assert!((3..=5).contains(&month["drops"].as_array().unwrap().len()), "{}", month["drops"]);
    }

    #[test]
    fn line_after_a_reset_starts_from_zero() {
        let now = noon() + 30.0 * MINUTE;
        let reset = now - 4.5 * HOUR;
        let points = vec![pt(now - 5.0 * HOUR, "claude-1", "5시간", 0.9, Some(reset)), pt(now - 3.0 * HOUR, "claude-1", "5시간", 0.1, Some(now + 2.0 * HOUR))];
        let accounts = [account("claude-1", "claude", "")];
        let v = page(&points, &accounts, Range::Day, "", "", now);
        let samples = v["samples"].as_array().unwrap();
        let cut = v["drops"][0]["cut"].as_u64().unwrap() as usize;
        assert_eq!(samples[cut - 1]["peak"], json!(90.0));
        assert_eq!((samples[cut]["has"].clone(), samples[cut]["peak"].clone()), (json!(true), json!(0.0)), "리셋 뒤는 0%부터");
        // 값이 75분까지만 이어지고 그 뒤는 빈칸 (앱이 꺼져 있던 동안)
        assert_eq!(samples[cut + 4]["has"], true);
        assert_eq!(samples[cut + 6]["has"], false);
        assert_eq!(v["cycles"][1]["peak"], json!(90.0));
    }

    #[test]
    fn milestones_follow_their_switches_and_a_refill_replaces_the_reset() {
        let now = noon() + 30.0 * MINUTE;
        let refill_at = now - 2.5 * HOUR;
        let points = vec![
            pt(now - 4.0 * HOUR, "claude-1", "5시간", 0.6, Some(now - HOUR)),
            pt(now - 3.0 * HOUR, "claude-1", "5시간", 1.0, Some(now - HOUR)),
            pt(refill_at, "claude-1", "5시간", 0.0, Some(refill_at + 5.0 * HOUR)),
            pt(now - HOUR, "claude-1", "5시간", 0.3, Some(refill_at + 5.0 * HOUR)),
        ];
        let events = vec![
            Event::refill(refill_at - 60.0, "claude-1", 1),
            Event::money(now - 1.5 * HOUR, "claude-1", EventKind::Coupon, 4.2, Some("USD")),
            Event::refill(now - 1.4 * HOUR, "codex-1", 1),
            Event::money(now - 3.0 * DAY, "claude-1", EventKind::Coupon, 9.0, Some("USD")),
        ];
        let accounts = [account("claude-1", "claude", ""), account("codex-1", "codex", "")];
        let with = |marks: Marks| view(&points, &events, &accounts, &Options { marks, ..Options::new(Range::Day) }, now);
        let all = with(Marks::default());
        assert_eq!(all["drops"].as_array().unwrap().len(), 1, "리필권으로 일찍 끝난 주기도 끊어 그림");
        assert_eq!(kinds(&all), ["refill", "coupon"], "리필권과 겹친 리셋은 리필권만, 다른 계정·기간 밖은 빼고");
        let samples = all["samples"].as_array().unwrap();
        let marks: Vec<&str> = samples.iter().filter_map(|s| s["mark"].as_str()).filter(|m| !m.is_empty()).collect();
        assert!(marks.iter().any(|m| m.starts_with("리필권 사용 · ") && m.ends_with(" · 1장")), "{marks:?}");
        assert!(marks.iter().any(|m| m.starts_with("쿠폰 사용 · ") && m.ends_with(" · $4.20")), "{marks:?}");
        assert!(all.get("buckets").is_none());
        assert_eq!(kinds(&with(Marks { coupon: false, ..Marks::default() })), ["refill"]);
        assert_eq!(kinds(&with(Marks { refill: false, ..Marks::default() })), ["coupon"]);
        let none = with(Marks { reset: false, refill: false, coupon: false, alerts: false });
        assert!(kinds(&none).is_empty());
        assert!(none["samples"].as_array().unwrap().iter().all(|s| s["mark"] == ""));
        assert_eq!(none["drops"], all["drops"]);
        // Codex 크레딧은 통화 없이 크레딧 수
        let credit = Event::money(now, "codex-1", EventKind::Credit, 12.5, None);
        assert!(event_text(&credit, now).ends_with(" · 12.5 크레딧"));
    }

    #[test]
    fn retention_tiers_expiry_and_idempotence() {
        let now = 1_800_000_000.0;
        let hourly = ((now - 5.0 * DAY) / HOUR).floor() * HOUR;
        let daily = ((now - 45.0 * DAY) / DAY).floor() * DAY;
        let raw = now - HOUR;
        let make = |start: f64, step: f64| [0.2, 0.8, 0.4, 0.5].into_iter().enumerate()
            .map(|(i, ratio)| pt(start + i as f64 * step, "claude-1", "5시간", ratio, None)).collect::<Vec<_>>();
        let mut points = make(raw, 600.0);
        points.extend(make(hourly, 600.0));
        points.extend(make(daily, 4.0 * HOUR));
        points.push(pt(now - 400.0 * DAY, "claude-1", "5시간", 0.1, None));
        let events = vec![Event::refill(now - 45.0 * DAY, "claude-1", 1), Event::refill(now - 400.0 * DAY, "claude-1", 1)];
        for (retention, count, event_count) in [
            (Retention::Days30, 7, 0), (Retention::Days90, 10, 1),
            (Retention::Year1, 10, 1), (Retention::Unlimited, 11, 2),
        ] {
            let (kept, marks) = compacted_with(points.clone(), events.clone(), retention, now);
            assert_eq!((kept.len(), marks.len()), (count, event_count), "{retention:?}");
            assert_eq!(kept.iter().filter(|p| p.ts >= raw).count(), 4, "raw tier");
            assert_eq!(kept.iter().filter(|p| p.ts >= hourly && p.ts < raw).count(), 3, "hourly tier");
            assert_eq!(compacted_with(kept.clone(), marks.clone(), retention, now), (kept, marks), "idempotent: {retention:?}");
        }
        assert_eq!(Retention::of("all"), Some(Retention::Unlimited));
        assert_eq!(Retention::default().key(), "30d");
        let refill = Event::refill(now, "claude-1", 1);
        let coupon = Event::money(now, "claude-1", EventKind::Coupon, 1.0, Some("USD"));
        let (_, marks) = compacted_with(Vec::new(), vec![refill.clone(), coupon, refill], Retention::Unlimited, now);
        assert_eq!(marks.len(), 2, "duplicate events stay adjacent under total ordering");
    }

    #[test]
    fn storage_quick_stats_without_scanning_then_uses_full_preview_cache() {
        let (_dir, r) = temp();
        let now = 1_800_000_000.0;
        let point = pt(now - HOUR, "claude-1", "5시간", 0.5, None);
        std::fs::write(&r.path, lines(&[point], &[]).unwrap()).unwrap();
        let bytes = std::fs::metadata(&r.path).unwrap().len();

        let quick = r.storage_quick(Retention::Days30, now);
        assert_eq!(quick["bytes"], json!(bytes));
        assert_eq!(quick["sizeText"], size_text(bytes));
        assert_eq!(quick["ready"], false);
        assert_eq!(quick["afterSizeText"], "");
        assert!(r.storage_cache.borrow().is_none(), "quick lookup must not populate the scan cache");

        let full = r.storage_summary(Retention::Days30, now);
        assert_eq!(full["ready"], true);
        assert_eq!(full["points"], 1);
        assert_eq!(r.storage_quick(Retention::Days30, now), full);
        assert_eq!(r.storage_quick(Retention::Days90, now)["ready"], false, "a different retention needs its own preview");
    }

    #[test]
    fn normal_chart_ranges_do_not_compute_storage_preview() {
        let (_dir, r) = temp();
        let now = 1_800_000_000.0;
        let point = pt(now - HOUR, "claude-1", "5시간", 0.5, None);
        std::fs::write(&r.path, lines(&[point], &[]).unwrap()).unwrap();
        let accounts = [account("claude-1", "claude", "")];
        for range in [Range::Cycle, Range::Day, Range::Week, Range::Month, Range::Quarter, Range::Year, Range::All] {
            r.view_with(&accounts, &Options::new(range), Retention::Unlimited, now);
            assert!(r.storage_cache.borrow().is_none(), "{range:?} should not scan for the custom picker");
        }
    }

    #[test]
    fn storage_preview_is_cached_and_manual_compaction_shrinks_file() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        let hour = ((now - 3.0 * DAY) / HOUR).floor() * HOUR;
        let raw: Vec<Point> = (0..8).map(|i| pt(hour + i as f64 * 300.0, "claude-1", "5시간", i as f64 / 10.0, None)).collect();
        std::fs::write(&r.path, lines(&raw, &[]).unwrap()).unwrap();
        let before = r.storage_summary(Retention::Days30, now);
        assert_eq!(before["bytes"], json!(std::fs::metadata(&r.path).unwrap().len()));
        assert_eq!(before["points"], 8);
        assert!(before["afterBytes"].as_u64().unwrap() < before["bytes"].as_u64().unwrap());
        assert_eq!(before["savedBytes"], json!(before["bytes"].as_u64().unwrap() - before["afterBytes"].as_u64().unwrap()));
        assert_eq!(before["canCompact"], true);
        std::fs::write(&r.path, b"externally changed").unwrap();
        assert_eq!(r.storage_summary(Retention::Days30, now + 1.0), before, "same revision and hour uses cache");
        std::fs::write(&r.path, lines(&raw, &[]).unwrap()).unwrap();
        r.compact_now(Retention::Days30, now).unwrap();
        let after = r.storage_summary(Retention::Days30, now);
        assert!(after["bytes"].as_u64().unwrap() < before["bytes"].as_u64().unwrap());
        assert_eq!(after["canCompact"], false);
        assert_eq!(after["savedBytes"], 0);
    }

    #[test]
    fn changing_retention_previews_expiry_without_deleting_until_compact() {
        let (_dir, mut r) = temp();
        let now = 1_800_000_000.0;
        let old = pt(now - 45.0 * DAY, "claude-1", "주간", 0.5, None);
        std::fs::write(&r.path, lines(&[old], &[]).unwrap()).unwrap();
        let bytes = std::fs::metadata(&r.path).unwrap().len();
        assert!(!r.storage_summary(Retention::Days90, now)["canCompact"].as_bool().unwrap());
        let preview = r.storage_summary(Retention::Days30, now);
        assert_eq!(preview["savedBytes"], bytes);
        assert_eq!(preview["removed"], 1);
        assert_eq!(std::fs::metadata(&r.path).unwrap().len(), bytes, "changing policy only previews");
        r.compact_now(Retention::Days30, now).unwrap();
        assert!(!r.path.exists());
    }

    #[test]
    fn long_ranges_emit_timestamp_bounds_and_limit_custom_spans() {
        let now = 1_800_000_000.0;
        let points = vec![pt(now - 500.0 * DAY, "claude-1", "주간", 0.5, None)];
        let accounts = [account("claude-1", "claude", "")];
        for (range, key) in [(Range::Quarter, "90d"), (Range::Year, "1y"), (Range::All, "all")] {
            let page = view_with(&points, &[], &accounts, &Options::new(range), Retention::Unlimited, now);
            assert_eq!(page["range"], key);
            assert_eq!(page["frameEnd"], json!(now));
            assert_eq!(page["samples"].as_array().unwrap().len(), 150);
            assert_eq!(page["ticks"].as_array().unwrap().len(), 7);
        }
        let all = view_with(&points, &[], &accounts, &Options::new(Range::All), Retention::Unlimited, now);
        assert_eq!(all["frameStart"], json!(now - 500.0 * DAY));
        assert_eq!(view_with(&points, &[], &accounts, &Options::new(Range::Year), Retention::Days90, now)["range"], "90d");
        let (from, to) = saved_span_with(Some(now - 300.0 * DAY), Some(now), now, Retention::Year1).unwrap();
        assert_eq!((from, to), (now - 300.0 * DAY, now));
        let oldest = now - 6.0 * 365.0 * DAY;
        let oldest_day = span_limits_with(now, Retention::Unlimited, Some(oldest)).0;
        assert!(oldest_day <= oldest);
        assert_eq!(saved_span_with_oldest(Some(oldest), Some(now), now, Retention::Unlimited, Some(oldest)).unwrap().0, oldest);
        let back = time::local(now).day_number() - time::local(oldest).day_number();
        let selected = span_input_with_oldest(&format!("from:{back}:0"), (now - DAY, now), now, Retention::Unlimited, Some(oldest)).unwrap();
        assert_eq!(selected.0, oldest_day);
        let old_points = vec![pt(oldest, "claude-1", "주간", 0.5, None)];
        let picker = view_with(&old_points, &[], &accounts, &Options::new(Range::Custom(oldest_day, now)), Retention::Unlimited, now);
        assert!(picker["custom"]["days"].as_array().unwrap().len() > 1826);
        let (_dir, r) = temp();
        std::fs::write(&r.path, lines(&old_points, &[]).unwrap()).unwrap();
        assert_eq!(r.oldest_stored_point(Retention::Unlimited, now), Some(oldest));
        let stored_picker = r.view_with(&accounts, &Options::new(Range::Custom(oldest_day, now)), Retention::Unlimited, now);
        assert_eq!(stored_picker["custom"]["days"], picker["custom"]["days"]);
    }

    #[test]
    fn unlimited_picker_uses_stored_oldest_day_and_young_all_chart_spans_a_day() {
        let (_dir, r) = temp();
        let now = 1_800_000_000.0;
        let young = pt(now - 10.0 * MINUTE, "claude-1", "주간", 0.5, None);
        std::fs::write(&r.path, lines(&[young], &[]).unwrap()).unwrap();
        let accounts = [account("claude-1", "claude", "")];
        let custom = r.view_with(&accounts, &Options::new(Range::Custom(now - DAY, now)), Retention::Unlimited, now);
        assert!((31..=32).contains(&custom["custom"]["days"].as_array().unwrap().len()));
        assert!(r.oldest_stored_point(Retention::Unlimited, now).is_some());
        let all = r.view_with(&accounts, &Options::new(Range::All), Retention::Unlimited, now);
        assert_eq!(all["frameStart"], json!(now - DAY));
        assert_eq!(all["frameEnd"], json!(now));
        assert!(all.get("buckets").is_none());
    }
}
