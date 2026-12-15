//! 설정 화면에 보낼 계정 정보와, 플랫폼에 상관없는 설정 변경.
//! Windows·macOS 앱이 같이 써서 화면에 보이는 값이 같음.

use crate::accounts::{self, Account};
use crate::config::State;
use crate::engine::{alert_key, alert_set, lead_in_range, pct_in_range, reset_lead_max, AlertSet, Snapshot};
use crate::login::LoginSession;
use crate::pace::Paces;
use crate::widget_graphs::{account_shown, graph_shown, Target};
use crate::{codex, texts, widget_look};
use serde_json::{json, Value};

/// 그래프별 기준: 남은 양으로 볼지 (따로 정하지 않았으면 전체 기준)
pub fn meter_left(state: &State, key: &str) -> bool {
    state
        .0
        .get("prefs")
        .and_then(|p| p.get("basis_meters"))
        .and_then(|m| m.get(key))
        .and_then(|v| v.as_str())
        .map(|v| v == "left")
        .unwrap_or_else(|| state.pref_str("basis", "used") == "left")
}

/// 위젯·메뉴 막대 글자 색
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextInk {
    /// 기본: 작업 표시줄·메뉴 막대 밝기에 맞춘 흰색·검은색
    Plain,
    /// 자동: AI 플랫폼 대표 색
    Brand,
    /// 직접 입력한 색
    Custom(u8, u8, u8),
}

/// 색 값 정리: "plain" | "brand" | "#RRGGBB" (3자리와 # 생략도 받음). 잘못된 값은 None
pub fn ink_value(text: &str) -> Option<String> {
    let text = text.trim();
    if matches!(text, "plain" | "brand") {
        return Some(text.into());
    }
    let hex = text.strip_prefix('#').unwrap_or(text);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let hex: String = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 => hex.into(),
        _ => return None,
    };
    Some(format!("#{}", hex.to_ascii_uppercase()))
}

/// "#RRGGBB" → (r, g, b)
pub fn ink_rgb(value: &str) -> Option<(u8, u8, u8)> {
    let n = u32::from_str_radix(value.strip_prefix('#').filter(|h| h.len() == 6)?, 16).ok()?;
    Some(((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

/// 글자 색이 위젯 바탕색과 비슷해 잘 안 보이는지.
/// 명암비(WCAG) 2.5 미만. 플랫폼 대표 색은 기본 바탕(screen_widget::background)에서 이보다 높음
pub fn hard_to_see(text: (u8, u8, u8), back: (u8, u8, u8)) -> bool {
    contrast(text, back) < 2.5
}

/// 두 색의 명암비 (WCAG, 1..=21)
pub(crate) fn contrast(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
    let luminance = |(r, g, b): (u8, u8, u8)| {
        let [r, g, b] = [r, g, b].map(|c| {
            let c = c as f64 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (a, b) = (luminance(a), luminance(b));
    a.max(b) / a.min(b)
}

/// 저장된 글자 색 값 → 색. 모르는 값은 기본
pub(crate) fn text_ink(value: &str) -> TextInk {
    match ink_rgb(value) {
        Some((r, g, b)) => TextInk::Custom(r, g, b),
        None if value == "brand" => TextInk::Brand,
        None => TextInk::Plain,
    }
}

/// 위젯마다 이 계정이나 그래프에 따로 정한 모양
fn looks(state: &State, id: &str) -> Value {
    json!({ "bar": widget_look::json(state, Target::Bar, id), "screen": widget_look::json(state, Target::Screen, id) })
}

/// 설정 화면의 계정 카드 정보
pub(crate) fn accounts_json(state: &State, snap: Option<&Snapshot>, paces: &Paces, login_checking: bool, now: f64) -> Vec<Value> {
    let list = accounts::load(state);
    // 계정 이메일 (Claude는 로그인 상태, Codex는 app-server)
    let email_of = |a: &Account| -> Option<String> {
        let snap = snap?;
        snap.providers
            .iter()
            .find(|p| p.account_id == a.id)
            .and_then(|v| v.email.clone())
            .or_else(|| snap.logins.get(&a.id).and_then(|l| l.email.clone()))
    };
    list.iter()
        .map(|a| {
            let view = snap.and_then(|s| s.providers.iter().find(|p| p.account_id == a.id));
            let email = email_of(a);
            // Codex에서는 같은 이메일의 여러 워크스페이스를 연결할 수 있음.
            let workspace = view.and_then(|v| v.workspace_id.as_deref());
            let login_info = snap.and_then(|s| s.logins.get(&a.id));
            let dup = email.as_ref().is_some_and(|e| {
                list.iter().any(|b| {
                    b.id != a.id && b.provider == a.provider && email_of(b).is_some_and(|x| x.eq_ignore_ascii_case(e))
                        && if a.is_claude() {
                            login_info.zip(snap.and_then(|s| s.logins.get(&b.id)))
                                .is_some_and(|(first, second)| crate::fallback::same_claude_identity(first, second))
                        } else { workspace.is_some_and(|id| {
                            snap.and_then(|s| s.providers.iter().find(|p| p.account_id == b.id))
                                .and_then(|p| p.workspace_id.as_deref()) == Some(id)
                        }) }
                })
            });
            let login = json!({
                "state": match login_info.and_then(|l| l.logged_in) { Some(true) => "in", Some(false) => "out", None => "unknown" },
                "email": login_info.and_then(|l| l.email.clone()),
                "org": login_info.and_then(|l| l.org.clone()),
                "plan": login_info.and_then(|l| l.plan.clone()),
                "ends": login_info.and_then(|l| l.ends.clone()),
                "reconnectSoon": login_info.is_some_and(|l| l.logged_in == Some(true)
                    && l.sign_in_expiry.is_some_and(|expiry| expiry.needs_reconnect(now))),
                "error": login_info.and_then(|l| l.error.clone()),
                // 주 폴더 로그인이 끊겨 대신 쓰는 폴더 (같은 계정)
                "fallback": login_info.and_then(|l| l.fallback.clone()),
                "checking": login_checking,
            });
            let probe = snap.and_then(|s| s.probes.get(&a.id)).cloned().unwrap_or_default();
            let logged_out = login_info.and_then(|l| l.logged_in) == Some(false);
            let meters: Vec<Value> = view
                .map(|v| {
                    v.meters
                        .iter()
                        .map(|m| {
                            // 확인 결과에 빠진 묶음: 리셋 시각 대신 이유를 보임
                            let reset = m.resets_at.filter(|&r| r > now && !m.missing);
                            let hint: String = if !m.exact {
                                if logged_out {
                                    crate::tr!("로그인하면 정확한 값 표시", "Sign in to see exact values").into()
                                } else if probe.running {
                                    crate::tr!("확인하는 중…", "Checking…").into()
                                } else if let Some(e) = &probe.error {
                                    crate::tr!(format!("확인 실패: {e}"), format!("Check failed: {e}"))
                                } else if m.missing {
                                    crate::tr!("마지막 확인 결과에 없는 묶음", "Not in the last check").into()
                                } else {
                                    crate::tr!("곧 확인", "Checking soon").into()
                                }
                            } else if m.ratio == 0.0 {
                                crate::tr!("리셋 완료 · 다음 사용부터 다시 집계", "Reset · starts with next use").into()
                            } else {
                                crate::tr!("리셋 시각 정보 없음", "Reset time not received").into()
                            };
                            let key = alert_key(&a.id, &m.label);
                            let alert = alert_set(state, &key);
                            // 지금 속도로 언제 다 쓰는지. 값을 못 받는 동안은 예전 값이라 빼 둠
                            let pace = view.filter(|v| v.trouble.is_none()).and_then(|_| paces.line(&key, m, now));
                            json!({
                                "alertKey": key,
                                "alertOn": alert.on,
                                // 켜 둔 사용량 기준 (막대 위 표시), 꺼 둔 기준, 리셋 임박 시점(리셋 몇 분 전) 켜짐·꺼짐
                                "alertAt": alert.at,
                                "alertRules": crate::alert_rules::rules(state, &key),
                                "alertAtOff": alert.at_off,
                                "before": alert.before,
                                "beforeOff": alert.before_off,
                                "left": meter_left(state, &key),
                                // 작업 표시줄 위젯(메뉴 막대)과 화면 위젯에 표시하는지
                                "bar": a.show && graph_shown(state, Target::Bar, &key),
                                "screen": a.show && graph_shown(state, Target::Screen, &key),
                                "looks": looks(state, &key),
                                "pace": pace.as_ref().map(|p| &p.0),
                                "runsOut": pace.as_ref().is_some_and(|p| p.1),
                                "hasOwnBasis": state.0.get("prefs").and_then(|p| p.get("basis_meters")).and_then(|m| m.get(&key)).is_some(),
                                "label": texts::meter_label(&m.label),
                                "ratio": m.ratio,
                                "pct": texts::fmt_pct(m.ratio),
                                "hint": hint,
                                "exact": m.exact,
                                // 다 썼는지 (숫자 대신 "소진"으로 보임)
                                "spent": m.exact && texts::spent(m.ratio),
                                "level": texts::level(m.ratio),
                                "resetAt": reset.map(|r| texts::fmt_clock(r, now)),
                                "remaining": reset.map(|r| texts::fmt_duration(r - now)),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            // 위젯별로 표시하는 그래프: 0 없음, 1 일부, 2 전부
            let [bar, screen] = Target::BOTH
                .map(|t| if a.show { account_shown(state, t, &a.id, view.into_iter().flat_map(|v| &v.meters).map(|m| m.label.as_str())) as u8 } else { 0 });
            let mut item = json!({
                "id": a.id, "provider": a.provider, "dir": a.dir, "label": a.label,
                "bar": bar, "screen": screen,
                "looks": looks(state, &a.id),
                "email": email, "plan": view.and_then(|v| v.plan.as_deref())
                    .map(|p| plan_badge(&a.provider, p))
                    .filter(|p| !p.is_empty()), "dup": dup,
                "collapsed": state.0.get("prefs").and_then(|p| p.get("collapsed")).and_then(|c| c.as_array())
                    .is_some_and(|c| c.iter().any(|x| x.as_str() == Some(a.id.as_str()))),
                "credits": view.and_then(|v| v.credits.as_ref()).map(|c| json!({ "has": c.has, "unlimited": c.unlimited, "balance": c.balance })),
                // Claude 추가 사용량·지출 한도 (보일 글자)
                "extra": view.and_then(|v| v.extra.clone()),
                // 만료 알림 종류 (계정 종류에 있는 것만): 켜짐, 며칠 전, 끝나는 날(아는 경우만)
                "expiry": crate::expiry::Kind::for_provider(&a.provider).iter().map(|&kind| {
                    let rule = crate::expiry::rule(state, &a.id, kind);
                    json!({ "kind": kind.key(), "on": rule.on, "days": rule.days, "ends": expiry_end(kind, view, login_info, now).map(texts::fmt_date) })
                }).collect::<Vec<_>>(),
                // 구독 기간 (끝나는 날을 알 때만)
                "subscription": login_info.and_then(|l| l.subscription_until).filter(|&t| t > now)
                    .map(|t| json!({
                        "ends": texts::fmt_date(t),
                        "endsAt": texts::fmt_date_time(t),
                        "remaining": texts::fmt_duration(t - now),
                    })),
                "refills": view.and_then(|v| v.refills.as_ref()).map(|r| json!({
                    "available": r.available,
                    "expires": r.expires_at.filter(|&t| t > now).map(|t| texts::fmt_clock(t, now)),
                })),
                // Claude 쿠폰: 가장 먼저 만료되는 것과 나머지 개수
                "coupons": view.and_then(|v| {
                    let live: Vec<_> = v.coupons.iter().filter(|c| c.expires_at > now).collect();
                    live.first().map(|c| json!({
                        "amount": c.amount_label(),
                        "expires": texts::fmt_clock(c.expires_at, now),
                        "more": live.len() - 1,
                    }))
                }),
                // Claude 사용 크레딧 잔액·자동 충전. 잔액이 없고 자동 충전도 꺼져 있으면 보이지 않음
                "balance": view.and_then(|v| v.balance.as_ref())
                    .filter(|b| b.amount > 0.0 || b.auto_reload == Some(true) || crate::api_keys::is_api_key(&a.provider))
                    .map(|b| json!({ "amount": b.amount_label(), "autoReload": b.auto_reload })),
                "managed": accounts::is_managed(a),
                "name": view.map(|v| v.name.clone())
                    .unwrap_or_else(|| if !a.label.trim().is_empty() { a.label.trim().to_owned() } else { crate::engine::ProviderId::of(&a.provider).map_or_else(|| a.provider.clone(), |id| id.name().into()) }),
                "exact": view.is_some_and(has_exact_data),
                "note": view.and_then(|v| v.note.clone()),
                // 마지막 확인이 실패해 값이 정확하지 않은 이유 (연결 오류·조회 제한·다시 연결 필요)
                "trouble": view.and_then(|v| v.trouble).map(|t| t.text()),
                "login": login,
                "route": route_json(&probe.route, view, logged_out, now),
                "probe": {
                    "running": probe.running, "error": probe.error,
                    "triedAt": probe.tried_at.map(|t| texts::fmt_clock(t, now)),
                    "retryAt": probe.retry_at.filter(|t| *t > now).map(|t| texts::fmt_clock(t, now)),
                    "nextAt": probe.next_at.filter(|t| *t > now && !logged_out).map(|t| texts::fmt_clock(t, now)),
                },
                "meters": meters,
            });
            if crate::api_keys::is_api_key(&a.provider) {
                item["authKind"] = json!("apiKey");
                let env = crate::api_keys::env_var(&a.provider).unwrap_or_default();
                item["keySource"] = json!(match a.key_mode.as_deref() {
                    Some("env") => crate::tr!(format!("환경 변수 · {env}"), format!("Env var · {env}")),
                    Some("secret") => {
                        let hint = a.key_hint.as_deref().unwrap_or("••••");
                        crate::tr!(format!("암호화 저장 · {hint}"), format!("Encrypted · {hint}"))
                    }
                    _ => String::new(),
                });
            }
            item
        })
        .collect()
}

fn plan_badge(provider: &str, plan: &str) -> String {
    if provider == "codex" { codex::plan_label(plan) } else { plan.trim().to_owned() }
}

fn has_exact_data(view: &crate::engine::ProviderView) -> bool {
    view.balance.is_some() || view.meters.iter().any(|meter| meter.exact)
}

/// 만료 알림 한 종류가 끝나는 시각 (지금 알 수 있고 아직 지나지 않은 것만)
fn expiry_end(kind: crate::expiry::Kind, view: Option<&crate::engine::ProviderView>, login: Option<&crate::login::LoginStatus>, now: f64) -> Option<f64> {
    use crate::expiry::Kind;
    let at = match kind {
        Kind::Login => login.filter(|l| l.logged_in == Some(true)).and_then(|l| l.sign_in_expiry).map(|e| e.expires_at),
        Kind::Refill => view.and_then(|v| v.refills.as_ref()).filter(|r| r.available > 0).and_then(|r| r.expires_at),
        Kind::Coupon => view.and_then(|v| v.coupons.iter().map(|c| c.expires_at).filter(|&t| t > now).min_by(f64::total_cmp)),
        Kind::Subscription => login.and_then(|l| l.subscription_until),
    };
    at.filter(|&t| t > now)
}

/// 카드 상태 점의 말풍선: 지금 값을 받은 경로와 경로별 상태 (조회 순서대로).
/// 그래프가 정확한 값을 보일 때만 "사용 중" 표시
fn route_json(report: &crate::routes::RouteReport, view: Option<&crate::engine::ProviderView>, logged_out: bool, now: f64) -> Value {
    let trouble = view.and_then(|v| v.trouble).map(|t| t.text());
    let reason = if logged_out { Some(crate::tr!("로그인 필요", "Sign-in needed")) } else { trouble };
    let shows_values = reason.is_none() && view.is_some_and(has_exact_data);
    let used = report.used.filter(|_| shows_values).map(|(route, _)| route);
    json!({
        "head": crate::routes::headline(report, shows_values, reason, now),
        "rows": report.rows.iter().map(|row| json!({
            "name": row.name,
            "detail": row.detail,
            "status": row.status.text(now),
            "tone": match row.status.tone() {
                crate::routes::Tone::Good => "good",
                crate::routes::Tone::Off => "off",
                crate::routes::Tone::Bad => "bad",
            },
            "used": used == Some(row.route),
        })).collect::<Vec<_>>(),
    })
}

/// 진행 중인 공식 로그인
pub fn login_session_json(session: Option<&LoginSession>) -> Value {
    session
        .map(|s| {
            let v = s.view();
            json!({
                "id": v.account_id, "canOpen": v.url.is_some(), "acceptsCode": v.accepts_code,
                "done": v.done, "message": v.message, "codeSent": v.code_sent,
            })
        })
        .unwrap_or(Value::Null)
}

/// 알림 항목 종류: 사용량 기준(%) / 리셋 임박(리셋 몇 분 전)
#[derive(Clone, Copy, PartialEq, Eq)]
enum AlertKind {
    Pct,
    Reset,
}

impl AlertKind {
    /// "kind": "pct"(없으면 이것) | "reset". 그 밖의 값은 None
    fn of(msg: &Value) -> Option<Self> {
        match msg.get("kind").and_then(|k| k.as_str()) {
            None | Some("pct") => Some(Self::Pct),
            Some("reset") => Some(Self::Reset),
            Some(_) => None,
        }
    }

    /// 받는 값 범위: 1~100% / 리셋 1분~해당 그래프 주기 전
    fn valid(self, v: f64, key: &str) -> bool {
        match self {
            Self::Pct => pct_in_range(v),
            Self::Reset => lead_in_range(v, reset_lead_max(key)),
        }
    }

    /// (켜 둔 목록, 꺼 둔 목록)
    fn lists(self, s: &mut AlertSet) -> (&mut Vec<f64>, &mut Vec<f64>) {
        match self {
            Self::Pct => (&mut s.at, &mut s.at_off),
            Self::Reset => (&mut s.before, &mut s.before_off),
        }
    }
}

/// 그래프 알림 설정 저장. 빈 목록은 지우고 ("at"은 예전 형식대로 남김), 규칙의 다른 값은 그대로 둠
fn save_alert_set(state: &mut State, key: &str, s: &AlertSet) {
    let alerts = state.0.entry("alerts").or_insert_with(|| json!({}));
    if !alerts.is_object() {
        *alerts = json!({});
    }
    if let Some(map) = alerts.as_object_mut() {
        let rule = map.entry(key).or_insert_with(|| json!({}));
        if !rule.is_object() {
            *rule = json!({});
        }
        if let Some(r) = rule.as_object_mut() {
            r.insert("on".into(), json!(s.on));
            for (field, list) in [("at", &s.at), ("at_off", &s.at_off), ("before", &s.before), ("before_off", &s.before_off)] {
                let mut v = list.clone();
                v.sort_by(|a, b| a.total_cmp(b));
                v.dedup();
                if v.is_empty() && field != "at" {
                    r.remove(field);
                } else {
                    r.insert(field.into(), json!(v));
                }
            }
        }
    }
}

/// 그래프·카드 설정 변경 (알림 기준, 그래프별 기준, 위젯 표시, 접기). 처리했으면 true.
pub fn apply_meter_ipc(state: &mut State, cmd: &str, msg: &Value) -> bool {
    let key = msg.get("key").and_then(|k| k.as_str()).unwrap_or("").to_string();
    let id = msg.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    match cmd {
        "alertRule" if key.split_once(':').is_some_and(|(id, label)| !label.is_empty()
            && accounts::load(state).iter().any(|account| account.id == id)) => {
            crate::alert_rules::apply(state, &key, msg);
        }
        // 알림 항목 추가·바꾸기·지우기. kind: "pct"(사용량 %, 기본) | "reset"(리셋 몇 분 전)
        "threshold" if !key.is_empty() => {
            // 다음 스냅숏이 설정 창에 닿기 전에 여러 번 바꿔도 저장된 최신 목록에 적용
            let Some(kind) = AlertKind::of(msg) else { return true };
            let mut set = alert_set(state, &key);
            let old = msg.get("old").and_then(|v| v.as_f64());
            let new = msg.get("new").and_then(|v| v.as_f64()).map(f64::round).filter(|&v| kind.valid(v, &key));
            let (en, off) = kind.lists(&mut set);
            // 이미 있는 값(켜짐·꺼짐 어느 쪽이든)으로는 추가·바꾸기 안 함
            let new = new.filter(|v| !en.contains(v) && !off.contains(v));
            let mut turn_on = false;
            match msg["op"].as_str() {
                Some("add") => {
                    let Some(v) = new else { return true };
                    en.push(v);
                    turn_on = true;
                }
                Some("replace") => {
                    let (Some(v), Some(old)) = (new, old) else { return true };
                    let Some(slot) = en.iter_mut().chain(off.iter_mut()).find(|x| **x == old) else { return true };
                    *slot = v;
                }
                Some("delete") => {
                    let Some(old) = old else { return true };
                    en.retain(|x| *x != old);
                    off.retain(|x| *x != old);
                }
                _ => return true,
            }
            if turn_on {
                set.on = true; // 기준을 새로 넣으면 그래프 알림도 켬
            }
            save_alert_set(state, &key, &set);
        }
        // 알림 항목 하나 켜기·끄기 (지우지 않고 꺼 둔 목록으로 옮김)
        "alertItem" if !key.is_empty() => {
            let kind = AlertKind::of(msg);
            let value = msg.get("value").and_then(|v| v.as_f64());
            let want = msg.get("on").and_then(|v| v.as_bool());
            let (Some(kind), Some(value), Some(want)) = (kind, value, want) else { return true };
            let mut set = alert_set(state, &key);
            let (en, off) = kind.lists(&mut set);
            let (from, to) = if want { (off, en) } else { (en, off) };
            let Some(i) = from.iter().position(|x| *x == value) else { return true };
            from.remove(i);
            to.push(value);
            save_alert_set(state, &key, &set);
        }
        "alert" if !key.is_empty() => {
            let alerts = state.0.entry("alerts").or_insert_with(|| json!({}));
            if let Some(map) = alerts.as_object_mut() {
                let rule = map.entry(key).or_insert_with(|| json!({}));
                if let Some(r) = rule.as_object_mut() {
                    if let Some(on) = msg.get("on").and_then(|v| v.as_bool()) {
                        r.insert("on".into(), json!(on));
                    }
                    match msg.get("at") {
                        Some(Value::Array(list)) => {
                            let mut v: Vec<f64> = list.iter().filter_map(|x| x.as_f64()).map(|x| x.clamp(1.0, 100.0)).collect();
                            v.sort_by(|a, b| a.total_cmp(b));
                            v.dedup();
                            r.insert("at".into(), json!(v));
                        }
                        Some(x) => {
                            if let Some(at) = x.as_f64() {
                                r.insert("at".into(), json!([at.clamp(1.0, 100.0)]));
                            }
                        }
                        None => {}
                    }
                }
            }
        }
        "meterWidget" => crate::widget_graphs::apply(state, msg),
        // 그래프 하나(key) 또는 여러 그래프(graphs: 위젯 설정에서 계정 전체)
        "meterBasis" => {
            // 값이 없으면 "default" (전체 설정을 따라감), 모르는 값은 무시
            let value = match msg.get("value").and_then(Value::as_str) {
                None => Some("default"),
                Some(v) => ["used", "left", "default"].into_iter().find(|known| *known == v),
            };
            let keys: Vec<String> = match msg.get("graphs").and_then(Value::as_array) {
                Some(list) => list.iter().filter_map(Value::as_str).filter(|k| k.contains(':')).map(str::to_string).collect(),
                None => vec![key],
            };
            let prefs = state.0.entry("prefs").or_insert_with(|| json!({}));
            if let (Some(value), Some(m)) = (value, prefs.as_object_mut().map(|p| p.entry("basis_meters").or_insert_with(|| json!({}))).and_then(|m| m.as_object_mut())) {
                for key in keys {
                    if value == "default" {
                        m.remove(&key);
                    } else {
                        m.insert(key, json!(value));
                    }
                }
            }
        }
        "accountLook" => widget_look::apply(state, msg),
        "collapse" => {
            let on = msg.get("value").and_then(|v| v.as_bool()).unwrap_or(false);
            let mut list: Vec<String> = state
                .0
                .get("prefs")
                .and_then(|p| p.get("collapsed"))
                .and_then(|c| c.as_array())
                .map(|c| c.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            list.retain(|x| *x != id);
            if on {
                list.push(id);
            }
            state.set_pref("collapsed", json!(list));
        }
        _ => return false,
    }
    true
}

pub fn clear_usage(a: &Account) {
    let key = a.usage_key();
    remove_usage_files(&usage_paths(&key));
    crate::usage_retry::forget(&key);
}

fn usage_paths(key: &str) -> [std::path::PathBuf; 4] {
    [crate::codex::saved_path(key), crate::bridge::path(key),
        crate::antigravity::saved_path(key), crate::provider_quota::saved_path(key)]
}

fn remove_usage_files(paths: &[std::path::PathBuf]) {
    for path in paths { let _ = std::fs::remove_file(path); }
}

/// 계정 제거와 함께 저장할 알림·그래프 설정 정리.
pub fn forget_account_settings(state: &mut State, a: &Account) {
    let prefix = format!("{}:", a.id);
    for kind in ["login", "login-expiry", "refill", "coupon", "subscription", "nap"] {
        state.0.remove(&format!("{kind}:{}", a.id));
    }
    crate::expiry::forget(state, &a.id);
    crate::widget_graphs::forget(state, &a.id);
    state.0.retain(|k, _| !["soon:", "tired:"].iter().any(|p| k.strip_prefix(p).is_some_and(|rest| rest.starts_with(&prefix))));
    if let Some(rules) = state.0.get_mut("refill_rules").and_then(Value::as_object_mut) {
        rules.remove(&a.id);
    }
    if let Some(map) = state.0.get_mut("alerts").and_then(|v| v.as_object_mut()) {
        map.retain(|k, _| !k.starts_with(&prefix));
    }
    if let Some(prefs) = state.0.get_mut("prefs").and_then(|p| p.as_object_mut()) {
        if let Some(map) = prefs.get_mut("basis_meters").and_then(|v| v.as_object_mut()) {
            map.retain(|k, _| !k.starts_with(&prefix));
        }
        if let Some(list) = prefs.get_mut("collapsed").and_then(|v| v.as_array_mut()) {
            list.retain(|x| x.as_str() != Some(a.id.as_str()));
        }
    }
}

#[cfg(test)]
mod provider_audit_tests {
    use super::*;
    use crate::engine::ProviderId;

    fn account(id: ProviderId) -> Account {
        Account {
            id: format!("{}-1", id.key()), provider: id.key().into(), dir: format!("fixture/{}", id.key()),
            label: String::new(), show: true, chain: None, revision: 0,
            statusline_original: None, identity: None, key_mode: None, key_hint: None,
        }
    }

    #[test]
    fn subscription_details_reach_the_codex_card_in_both_languages() {
        let expected_providers = [
            (ProviderId::Claude, false), (ProviderId::Codex, true), (ProviderId::Antigravity, false),
            (ProviderId::Copilot, false), (ProviderId::Cursor, false), (ProviderId::Grok, false),
            (ProviderId::Gemini, false), (ProviderId::Windsurf, false), (ProviderId::JetBrains, false),
            (ProviderId::Kiro, false), (ProviderId::OpenRouter, false), (ProviderId::DeepSeek, false),
            (ProviderId::Kimi, false), (ProviderId::Zai, false),
        ];
        assert_eq!(expected_providers.map(|(id, _)| id), ProviderId::ALL);
        let accounts = ProviderId::ALL.map(|id| {
            let mut acc = account(id);
            if crate::api_keys::is_api_key(id.key()) {
                acc.dir = "api-key".into();
                acc.key_mode = Some("env".into());
            }
            acc
        });
        let state = State(json!({ "accounts": accounts }).as_object().unwrap().clone());
        let expiry = crate::time::local_to_ts(2026, 12, 23, 9, 0).unwrap();
        let now = expiry - (7.0 * crate::time::DAY + 2.0 * crate::time::HOUR);
        let mut snap = crate::engine::mock_snapshot_for(&accounts, now);
        let paces = Paces::default();
        for (lang, day, ends_at, remaining) in [
            (crate::i18n::Lang::Ko, "12월 23일(수)", "2026년 12월 23일(수) 오전 9시", "7일 2시간"),
            (crate::i18n::Lang::En, "Dec 23 (Wed)", "Dec 23, 2026 (Wed) 9:00 AM", "7d 2h"),
        ] {
            crate::i18n::set(lang);
            snap.logins.get_mut("codex-1").unwrap().subscription_until = Some(expiry);
            let cards = accounts_json(&state, Some(&snap), &paces, false, now);
            assert_eq!(cards.len(), expected_providers.len());
            for (card, (id, has_subscription)) in cards.iter().zip(expected_providers) {
                assert_eq!(card["provider"], id.key());
                let expected = if has_subscription {
                    json!({ "ends": day, "endsAt": ends_at, "remaining": remaining })
                } else {
                    Value::Null
                };
                assert_eq!(card["subscription"], expected, "{} {lang:?}", id.key());
            }
            for unknown_or_expired in [None, Some(now - 1.0), Some(now)] {
                snap.logins.get_mut("codex-1").unwrap().subscription_until = unknown_or_expired;
                let cards = accounts_json(&state, Some(&snap), &paces, false, now);
                let codex = cards.iter().find(|card| card["provider"] == "codex").unwrap();
                assert!(codex["subscription"].is_null(), "{lang:?} {unknown_or_expired:?}");
            }
        }
    }

    #[test]
    fn plan_badges_are_provider_specific_for_every_variant() {
        for id in ProviderId::ALL {
            for plan in ["Pro", "PRO", "Kiro Pro Max", "SuperGrok Heavy"] {
                let shown = plan_badge(id.key(), plan);
                if id == ProviderId::Codex {
                    if plan.eq_ignore_ascii_case("pro") { assert_eq!(shown, "Pro 200"); }
                    else { assert!(!shown.is_empty()); }
                } else {
                    assert_eq!(shown, plan, "{} {plan}", id.key());
                }
            }
        }
    }

    #[test]
    fn every_provider_removal_includes_quota_cache_and_deletes_files() {
        for id in ProviderId::ALL {
            let account = account(id);
            let key = account.usage_key();
            let paths = usage_paths(&key);
            let quota = crate::provider_quota::saved_path(&key);
            assert!(paths.contains(&quota), "{}", id.key());
            std::fs::create_dir_all(quota.parent().unwrap()).unwrap();
            std::fs::write(&quota, b"fixture").unwrap();
            clear_usage(&account);
            assert!(!quota.exists(), "{}", id.key());
        }
    }

    #[test]
    fn balance_only_accounts_are_exact_and_connected_in_both_languages() {
        let now = 1_800_000_000.0;
        for id in [ProviderId::OpenRouter, ProviderId::DeepSeek, ProviderId::Kimi] {
            let mut snap = crate::engine::mock_snapshot_for(&[account(id)], now);
            let view = &mut snap.providers[0];
            view.meters.clear();
            view.balance = Some(crate::bridge::Balance { amount: 24.5, currency: "USD".into(), auto_reload: None });
            assert!(has_exact_data(view));
            let report = crate::routes::RouteReport {
                used: Some((crate::routes::Route::Api, now)),
                rows: vec![crate::routes::RouteRow {
                    route: crate::routes::Route::Api, name: "API".into(), detail: "fixture".into(),
                    status: crate::routes::RouteStatus::Received(now),
                }],
            };
            for lang in [crate::i18n::Lang::Ko, crate::i18n::Lang::En] {
                crate::i18n::set(lang);
                assert_eq!(crate::texts::provider_line(view), format!("{} · $24.50", id.name()));
                let route = route_json(&report, Some(view), false, now);
                assert_eq!(route["rows"][0]["used"], true);
                assert_eq!(route["head"], if lang == crate::i18n::Lang::Ko { "지금 값: API · 방금" } else { "Current values: API · just now" });
            }
        }
        crate::i18n::set(crate::i18n::Lang::Ko);
    }
}
