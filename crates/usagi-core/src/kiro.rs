//! Official Kiro CLI usage reader. No browser or credential files are opened.
use crate::provider_quota::{self, Usage};
use std::process::Stdio;
use std::time::Duration;

fn strip_ansi(input: &str) -> String {
    let mut out = String::new();
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    for ch in chars.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ch == '\u{7}' || (ch == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if !c.is_control() || c == '\n' {
            out.push(c);
        }
    }
    out
}

fn first_number(line: &str) -> Option<f64> {
    line.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter(|s| !s.is_empty())
        .find_map(|s| s.parse::<f64>().ok().filter(|n| n.is_finite()))
}

fn last_number(line: &str) -> Option<f64> {
    line.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f64>().ok().filter(|n| n.is_finite()))
        .next_back()
}

fn line_timestamp(line: &str) -> Option<f64> {
    line.split_whitespace().find_map(|word| {
        provider_quota::timestamp(&serde_json::Value::String(
            word.trim_matches(|c: char| c == ',' || c == '.').to_string(),
        ))
    })
}

fn parse(text: &str) -> Option<Usage> {
    let clean = strip_ansi(text);
    let lower_report = clean.to_ascii_lowercase();
    if !lower_report.contains("estimated usage")
        && !lower_report.contains("monthly credits")
        && !lower_report.contains("credits (")
    {
        return None;
    }
    let mut plan = None;
    let mut meters = Vec::new();
    let mut reset = None;
    for line in clean.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("kiro free") {
            plan = Some("Kiro Free".to_string());
        } else if lower.contains("kiro pro max") {
            plan = Some("Kiro Pro Max".to_string());
        } else if lower.contains("kiro pro+") {
            plan = Some("Kiro Pro+".to_string());
        } else if lower.contains("kiro pro") {
            plan = Some("Kiro Pro".to_string());
        } else if lower.contains("kiro power") {
            plan = Some("Kiro Power".to_string());
        }
        if lower.contains("reset") || lower.contains("renew") {
            reset = line_timestamp(line).or(reset);
        }
        if !(lower.contains("credit") || lower.contains("usage")) {
            continue;
        }
        let label = if lower.contains("bonus") {
            "보너스 30일"
        } else {
            "월간"
        };
        let ratio = if let Some((used, total)) = line.split_once('/') {
            let used = used
                .rsplit([':', ' '])
                .find_map(|s| s.parse::<f64>().ok())
                .or_else(|| first_number(used));
            let total = first_number(total);
            match (used, total) {
                (Some(u), Some(t)) if t > 0.0 && u.is_finite() && t.is_finite() => {
                    Some((u / t).clamp(0.0, 1.0))
                }
                _ => None,
            }
        } else if let Some(at) = lower.find(" of ") {
            let used = last_number(&line[..at]);
            let total = first_number(&line[at + 4..]);
            match (used, total) {
                (Some(u), Some(t)) if t > 0.0 && u >= 0.0 => Some((u / t).clamp(0.0, 1.0)),
                _ => None,
            }
        } else if lower.contains('%') {
            last_number(line.split_once('%')?.0).map(|n| (n / 100.0).clamp(0.0, 1.0))
        } else {
            None
        };
        let meter_reset = (label == "보너스 30일")
            .then(|| line_timestamp(line))
            .flatten();
        if let Some(ratio) = ratio.and_then(|r| provider_quota::meter(label, r, meter_reset)) {
            if !meters
                .iter()
                .any(|m: &crate::engine::Meter| m.label == label)
            {
                meters.push(ratio);
            }
        }
    }
    if meters.is_empty() {
        return None;
    }
    for meter in &mut meters {
        if meter.label == "월간" {
            meter.resets_at = reset;
        }
    }
    Some(Usage {
        ts: crate::time::now(),
        meters,
        plan,
        balance: None,
    })
}

pub(crate) fn read_usage() -> Result<Usage, &'static str> {
    let program = crate::login::installed_programs("kiro")
        .into_iter()
        .next()
        .ok_or("Kiro CLI not installed")?;
    let mut command = crate::login::quiet_command(&program);
    command
        .args(["chat", "--no-interactive", "/usage"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = command.spawn().map_err(|_| "Kiro CLI unavailable")?;
    let (stdout, stderr) = crate::login::capture_child_output(child, Duration::from_secs(10))
        .map_err(|_| "Kiro CLI timed out")?;
    let text = format!("{stdout}\n{stderr}");
    if let Some(usage) = parse(&text) {
        return Ok(usage);
    }
    let lower = strip_ansi(&text).to_ascii_lowercase();
    if lower.contains("sign in") || lower.contains("login") || lower.contains("authenticate") {
        return Err("Kiro sign-in required");
    }
    if lower.contains("rate limit") || lower.contains("too many requests") {
        return Err("Kiro usage rate limited");
    }
    Err("Kiro usage unavailable")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_usage_without_terminal_codes() {
        let usage = parse("\u{1b}[32mKIRO PRO\u{1b}[0m\nMonthly credits: 34 / 100 used\nBonus credits: 2 / 10 used").unwrap();
        assert_eq!(usage.plan.as_deref(), Some("Kiro Pro"));
        assert_eq!(usage.meters[0].ratio, 0.34);
        assert_eq!(usage.meters[1].ratio, 0.2);
        let actual = parse("Estimated Usage | resets on 2026-11-01 | KIRO PRO+\nCredits (1470.38 of 2000 covered in plan), 73.5%\nBonus Credits: Welcome bonus 0.03/500 (expires in 29 days)").unwrap();
        assert_eq!(actual.plan.as_deref(), Some("Kiro Pro+"));
        assert!((actual.meters[0].ratio - 0.73519).abs() < 0.00001);
        assert!(actual.meters[0].resets_at.is_some());
        assert_eq!(actual.meters[1].resets_at, None);
    }

    #[test]
    fn strips_osc_sequences_and_keeps_valid_login_word() {
        assert_eq!(strip_ansi("A\u{1b}]0;hidden\u{7}B\u{1b}]8;;https://example.com\u{1b}\\C"), "ABC");
        let usage = parse("KIRO PRO\nMonthly credits: 34 / 100 used\nVisit login page for account details").unwrap();
        assert_eq!(usage.meters[0].ratio, 0.34);
    }

    #[test]
    fn bonus_uses_own_reset_only() {
        let usage = parse("Estimated Usage | resets on 2026-11-01\nMonthly credits: 34 / 100 used\nBonus credits: 2 / 10 used").unwrap();
        assert!(usage.meters[0].resets_at.is_some());
        assert_eq!(usage.meters[1].resets_at, None);
        let usage = parse("Estimated Usage | resets on 2026-11-01\nMonthly credits: 34 / 100 used\nBonus credits: 2 / 10 used | expires 2026-12-01").unwrap();
        assert!(usage.meters[1].resets_at.is_some());
    }
}
