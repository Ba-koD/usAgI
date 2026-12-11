use std::collections::BTreeSet;

const SOURCES: [&str; 5] = [
    include_str!("../ui/settings.slint"),
    include_str!("../ui/components.slint"),
    include_str!("../ui/history.slint"),
    include_str!("../ui/rule-editor.slint"),
    include_str!("../ui/style.slint"),
];
const PO: &str = include_str!("../lang/en/LC_MESSAGES/usagi-settings.po");

fn quoted(source: &str, start: usize) -> (String, usize) {
    let bytes = source.as_bytes();
    assert_eq!(bytes[start], b'"');
    let mut end = start + 1;
    while end < bytes.len() {
        if bytes[end] == b'\\' { end += 2; continue; }
        if bytes[end] == b'"' { return (source[start + 1..end].into(), end + 1); }
        end += 1;
    }
    panic!("unterminated translation string");
}

fn source_msgids(source: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let mut rest = source;
    while let Some(at) = rest.find("@tr(") {
        rest = &rest[at + 4..];
        let start = rest.find('"').expect("translation string");
        let (first, next) = quoted(rest, start);
        let tail = rest[next..].trim_start();
        let id = if let Some(after) = tail.strip_prefix("=>") {
            let second = after.find('"').expect("context translation string");
            quoted(after, second).0
        } else {
            first
        };
        ids.insert(id);
    }
    ids
}

fn visible_strings(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut strings = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at..].starts_with(b"//") {
            at = bytes[at..].iter().position(|byte| *byte == b'\n').map_or(bytes.len(), |end| at + end + 1);
        } else if bytes[at..].starts_with(b"/*") {
            at = bytes[at + 2..].windows(2).position(|pair| pair == b"*/").map_or(bytes.len(), |end| at + end + 4);
        } else if bytes[at] == b'"' && at > 0 && bytes[at - 1] == b'\\' {
            at += 1;
            continue;
        } else if bytes[at] == b'"' {
            let (literal, end) = quoted(source, at);
            strings.push(literal);
            at = end;
        } else {
            at += 1;
        }
    }
    strings
}

fn rust_sources(path: &std::path::Path, strings: &mut Vec<String>) {
    for entry in std::fs::read_dir(path).expect("source directory") {
        let path = entry.expect("source entry").path();
        if path.is_dir() { rust_sources(&path, strings); }
        else if path.extension().is_some_and(|ext| ext == "rs") {
            let source = std::fs::read_to_string(&path).expect("Rust source");
            let production = source.split("mod tests {").next().unwrap();
            // Read only tr! call sites outside line and block comments, excluding test fixtures.
            let mut offset = 0;
            let mut in_block = false;
            for line in production.split_inclusive('\n') {
                let mut visible = line;
                let mut prefix = 0;
                if in_block {
                    if let Some(end) = line.find("*/") {
                        prefix = end + 2;
                        visible = &line[prefix..];
                        in_block = false;
                    } else { offset += line.len(); continue; }
                }
                if let Some(start) = visible.find("/*") {
                    visible = &visible[..start];
                    in_block = true;
                }
                if let Some(start) = visible.find("//") { visible = &visible[..start]; }
                let mut cursor = 0;
                while let Some(at) = visible[cursor..].find("tr!(") {
                    let after = &production[offset + prefix + cursor + at + 4..];
                    let start = after.find('"').expect("translated Rust string");
                    let (literal, _) = quoted(after, start);
                    if literal.chars().any(|c| ('가'..='힣').contains(&c)) { strings.push(literal); }
                    cursor += at + 4;
                }
                offset += line.len();
            }
        }
    }
}

#[test]
fn translations_cover_every_slint_message_without_obsolete_entries() {
    assert!(!PO.lines().any(|line| line.starts_with("#~")), "obsolete PO entry");
    let source_ids: BTreeSet<_> = SOURCES.iter().flat_map(|s| source_msgids(s)).collect();
    let mut translated = BTreeSet::new();
    let mut current = String::new();
    for line in PO.lines() {
        if let Some(value) = line.strip_prefix("msgid ") {
            current = quoted(value, 0).0;
        } else if let Some(value) = line.strip_prefix("msgstr ") {
            if current.is_empty() { continue; }
            let english = quoted(value, 0).0;
            assert!(!english.is_empty(), "missing English translation: {current}");
            assert_eq!(current.matches("{}").count(), english.matches("{}").count(), "placeholder: {current}");
            translated.insert(current.clone());
        }
    }
    assert_eq!(source_ids.difference(&translated).collect::<Vec<_>>(), Vec::<&String>::new(), "missing msgids");
    assert_eq!(translated.difference(&source_ids).collect::<Vec<_>>(), Vec::<&String>::new(), "obsolete msgids");
    let mut strings: Vec<_> = SOURCES.iter().flat_map(|source| visible_strings(source)).collect();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    rust_sources(&repo.join("crates/usagi-core/src"), &mut strings);
    rust_sources(&repo.join("apps"), &mut strings);
    for literal in strings {
        for ending in ["습니다", "합니다", "됩니다", "해요", "할까요", "세요", "에요", "예요", "십시오"] {
            assert!(!literal.contains(ending), "polite Korean ending {ending} in {literal}");
        }
    }
}

#[test]
fn provider_popup_has_a_measured_scroll_area_and_bottom_trigger() {
    let source = SOURCES[1];
    let popup = source.split("export component AddAccount").nth(1).unwrap();
    assert!(popup.contains("providers-more-bottom"));
    assert!(popup.contains("property <bool> more-open: root.popup-mode == \"providers-more\" || root.popup-mode == \"providers-more-bottom\""));
    assert!(popup.contains("property <bool> bottom-pending: root.popup-mode == \"providers-more-bottom\""));
    assert!(!popup.contains("changed generation"));
    assert!(!popup.contains("open-generation"));
    assert!(popup.contains("search := TextField"));
    let list = popup.split("more-list := ScrollView {").nth(1).unwrap();
    let before_rows = list.split("more-rows := VerticalLayout").next().unwrap();
    assert!(before_rows.contains("content-height: max(self.visible-height, more-rows.preferred-height)"));
    assert!(before_rows.contains("vertical-scrollbar-policy: as-needed"));
    assert!(!before_rows.contains('{'), "the ScrollView needs a direct builtin VerticalLayout child");
    assert!(list.contains("more-rows := VerticalLayout"));
    assert!(list.contains("padding-right: 14px"));
    assert!(popup.contains("more-list.content-y = min(0px, more-list.visible-height - more-list.content-height)"));
    assert!(popup.contains("if providers.query != \"\" && !providers.search-found"));
    assert!(popup.contains("text: @tr(\"검색 결과 없음\")"));
    assert!(popup.contains("Brand.matches(Brand.primary[4], self.query)"));
    assert!(popup.contains("Brand.matches(Brand.more[8], self.query)"));
    let more = source.split("out property <[ProviderInfo]> more: [").nth(1).unwrap().split("];").next().unwrap();
    let provider_count = more.matches("id: ").count();
    assert_eq!(provider_count, 9);
    assert!(more.contains("id: \"zai\", name: \"Z.ai\""));
    let viewport: isize = 214 - 34 - 34 - 4;
    let content = (provider_count * 34) as isize;
    assert!(content > viewport, "provider list must scroll");
    assert!(include_str!("../ui/settings.slint").contains("room: root.pane-width - 2 * root.gutter"));
    assert!(source.contains("compact: root.small || root.room -"));
}

#[test]
fn alert_popups_reset_transient_state_before_show() {
    let source = SOURCES[1];
    let chip = source.split("component AlertChip inherits").nth(1).unwrap().split("component KindSwitch inherits").next().unwrap();
    let pct = chip.find("root.edit-pct = root.shown;").unwrap();
    let lead = chip.find("root.edit-lead = root.item.value;").unwrap();
    let show = chip.find("editor.show();").unwrap();
    assert!(pct < lead && lead < show);
    assert!(!chip.contains("changed generation"));
    let add = source.split("component AddAlert inherits").nth(1).unwrap().split("component AccountPlaces inherits").next().unwrap();
    assert!(add.contains("root.kind = 0; pop.show();"));
    assert!(add.contains("root.kind = 1; pop.show();"));
    assert!(!add.contains("changed generation"));
}
