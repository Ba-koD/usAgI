//! JetBrains AI quota cache reader. The IDE owns this file; this module only reads it.
use crate::provider_quota::{self, Usage};
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

const FILE: &str = "AIAssistantQuotaManager2.xml";
static CACHE: Mutex<Option<(PathBuf, SystemTime, u64, Usage)>> = Mutex::new(None);

fn root() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("JetBrains"))
    } else {
        crate::logs::home_dir().map(|p| {
            if cfg!(target_os = "macos") {
                p.join("Library/Application Support/JetBrains")
            } else {
                p.join(".config/JetBrains")
            }
        })
    }
}

fn xml_value(text: &str, name: &str) -> Option<String> {
    text.split("<option")
        .skip(1)
        .filter_map(|part| part.split_once('>').map(|(tag, _)| tag))
        .find_map(|tag| {
            (attribute(tag, "name")?.as_str() == name)
                .then(|| attribute(tag, "value"))
                .flatten()
        })
}

fn attribute(tag: &str, key: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let start = tag[at..].find(key)? + at;
        let before = start.checked_sub(1).and_then(|i| bytes.get(i)).copied();
        let after = start + key.len();
        if before.is_none_or(|b| b.is_ascii_whitespace()) && bytes.get(after) == Some(&b'=') {
            let quote = *bytes.get(after + 1)?;
            if quote == b'"' || quote == b'\'' {
                let value = &tag[after + 2..];
                return xml_unescape(value.split_once(quote as char)?.0);
            }
        }
        at = after;
    }
    None
}

fn xml_unescape(value: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = value;
    while let Some((head, tail)) = rest.split_once('&') {
        out.push_str(head);
        let (entity, next) = tail.split_once(';')?;
        let ch = match entity {
            "quot" => '"',
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "apos" | "#39" => '\'',
            _ if entity.starts_with("#x") => {
                char::from_u32(u32::from_str_radix(&entity[2..], 16).ok()?)?
            }
            _ if entity.starts_with('#') => char::from_u32(entity[1..].parse().ok()?)?,
            _ => return None,
        };
        out.push(ch);
        rest = next;
    }
    out.push_str(rest);
    Some(out)
}

fn number(v: &Value, key: &str) -> Option<f64> {
    v.get(key)
        .and_then(|n| n.as_f64().or_else(|| n.as_str()?.parse().ok()))
        .filter(|n| n.is_finite())
}

fn parse(text: &str) -> Option<Usage> {
    let quota: Value = serde_json::from_str(&xml_value(text, "quotaInfo")?).ok()?;
    let quota = quota.get("quotaInfo").unwrap_or(&quota);
    let current = number(quota, "current")?;
    let maximum = number(quota, "maximum")?;
    if current < 0.0 || maximum <= 0.0 {
        return None;
    }
    let refill: Option<Value> =
        xml_value(text, "nextRefill").and_then(|s| serde_json::from_str(&s).ok());
    let reset = refill
        .as_ref()
        .and_then(|v| v.get("next"))
        .and_then(provider_quota::timestamp);
    let meter = provider_quota::meter("월간", (current / maximum).clamp(0.0, 1.0), reset)?;
    let mut meters = vec![meter];
    for key in ["topUp", "extraCredits", "topUpCredits"] {
        let Some(extra) = quota.get(key) else {
            continue;
        };
        let (Some(current), Some(maximum)) = (number(extra, "current"), number(extra, "maximum"))
        else {
            continue;
        };
        if current >= 0.0 && maximum > 0.0 {
            if let Some(meter) =
                provider_quota::meter("보너스 30일", (current / maximum).clamp(0.0, 1.0), reset)
            {
                meters.push(meter);
            }
            break;
        }
    }
    let valid_plan = |s: &str| s.len() <= 64 && !s.chars().any(char::is_control);
    let plan = ["tariff", "planName", "subscriptionType"]
        .iter()
        .find_map(|key| quota.get(*key).and_then(Value::as_str).filter(|s| valid_plan(s)))
        .or_else(|| {
            quota.get("type").and_then(Value::as_str).filter(|s| {
                valid_plan(s)
                    && !["available", "exceeded", "unknown", "disabled", "unlimited"]
                        .iter()
                        .any(|status| s.eq_ignore_ascii_case(status))
            })
        })
        .map(str::to_owned);
    Some(Usage {
        ts: crate::time::now(),
        meters,
        plan,
        balance: None,
    })
}

/// Scan an explicit JetBrains config root. Tests pass a temporary directory here.
fn newest(root: &Path) -> Vec<(PathBuf, SystemTime, u64)> {
    let mut files = Vec::new();
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path().join("options").join(FILE);
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > 256 * 1024 {
            continue;
        }
        files.push((
            path,
            meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            meta.len(),
        ));
    }
    files.sort_by_key(|a| std::cmp::Reverse(a.1));
    files
}

pub(crate) fn read_at(root: &Path) -> Result<Usage, &'static str> {
    for (path, mtime, len) in newest(root) {
        if let Some(usage) = CACHE.lock().ok().and_then(|cache| {
            cache
                .as_ref()
                .filter(|(p, t, n, _)| *p == path && *t == mtime && *n == len)
                .map(|(_, _, _, u)| u.clone())
        }) {
            return Ok(usage);
        }
        let Ok(file) = fs::File::open(&path) else {
            continue;
        };
        let mut bytes = Vec::new();
        if file.take(256 * 1024 + 1).read_to_end(&mut bytes).is_err() || bytes.len() > 256 * 1024 {
            continue;
        }
        let Some(usage) = std::str::from_utf8(&bytes).ok().and_then(parse) else {
            continue;
        };
        if let Ok(mut cache) = CACHE.lock() {
            *cache = Some((path, mtime, len, usage.clone()));
        }
        return Ok(usage);
    }
    Err("JetBrains AI quota cache unavailable")
}

pub(crate) fn read_usage() -> Result<Usage, &'static str> {
    read_at(&root().ok_or("JetBrains AI quota cache unavailable")?)
}

pub(crate) fn available() -> bool {
    root().is_some_and(|r| !newest(&r).is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_entity_encoded_quota_from_fixture_root() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("IntelliJIdea2026.1/options");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(FILE), r#"<application><option name="quotaInfo" value="{&quot;current&quot;:25,&quot;maximum&quot;:100,&quot;type&quot;:&quot;PRO&quot;}"/><option name="nextRefill" value="{&quot;next&quot;:&quot;2026-12-31T00:00:00Z&quot;}"/></application>"#).unwrap();
        let usage = read_at(tmp.path()).unwrap();
        assert_eq!(usage.meters[0].ratio, 0.25);
        assert_eq!(usage.plan.as_deref(), Some("PRO"));
        assert!(usage.meters[0].resets_at.is_some());
        let status = r#"<option name="quotaInfo" value="{&quot;current&quot;:25,&quot;maximum&quot;:100,&quot;type&quot;:&quot;Available&quot;}"/>"#;
        assert_eq!(parse(status).unwrap().plan, None);
        let tariff = r#"<option name="quotaInfo" value="{&quot;current&quot;:25,&quot;maximum&quot;:100,&quot;type&quot;:&quot;Exceeded&quot;,&quot;tariff&quot;:&quot;Pro&quot;}"/>"#;
        assert_eq!(parse(tariff).unwrap().plan.as_deref(), Some("Pro"));
    }
}
