//! 설정 창 크기: Slint가 parley의 complex-scripts(중국어·일본어·동남아 단어 사전, 약 3 MB)를 항상 켜서
//! 그 기능을 비운 parley 사본(vendor/parley)으로 바꿔 씀. Slint를 올려 parley 버전이 바뀌면
//! Cargo는 경고만 내고 원래 판(사전 포함)을 씀. 그때 이 테스트가 실패해서 사본을 새 버전으로 다시 만들게 함.
//! CI와 릴리스가 usagi-core 테스트를 돌리므로 여기에 둠 (설정 창 크레이트의 테스트는 CI에서 돌지 않음)

use std::path::Path;

fn package<'a>(lock: &'a str, name: &str) -> Vec<&'a str> {
    let line = format!("name = \"{name}\"\n");
    lock.split("[[package]]").filter(|block| block.replace('\r', "").contains(&line)).collect()
}

#[test]
fn parley_comes_from_the_vendored_copy_without_dictionaries() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
    let parley = package(&lock, "parley");
    assert_eq!(parley.len(), 1, "parley가 하나만 있어야 함 (버전이 둘이면 사본이 안 쓰이는 쪽이 있음)");
    assert!(!parley[0].contains("source ="), "parley가 원래 판으로 빌드됨. vendor/parley를 새 버전으로 다시 만들어야 함 (vendor/parley/USAGI.md)");

    let manifest = std::fs::read_to_string(root.join("vendor/parley/Cargo.toml")).unwrap();
    // 주석을 뺀 줄만 봄 (사본의 주석에 원본 값이 적혀 있음)
    let lines: Vec<&str> = manifest.lines().map(str::trim).filter(|line| !line.starts_with('#')).collect();
    let version = lines.iter().find_map(|line| line.strip_prefix("version = ")).unwrap();
    assert!(parley[0].contains(&format!("version = {version}")), "Cargo.lock과 사본의 버전이 다름");
    // 사본에서 바꾼 곳 1: 사전 기능을 비움
    assert!(lines.contains(&"complex-scripts = []"), "사본에서 사전 기능이 비어 있어야 함");
    assert!(!lines.iter().any(|line| line.contains("parley_engine/complex-scripts")), "사본이 사전 기능을 다시 켬");
    // 사본에서 바꾼 곳 2: [lints] 표를 뺌 (경로 의존성에는 경고 제한이 걸리지 않아, 새 Rust에서 원본의 forbid 경고가 빌드를 막을 수 있음)
    assert!(!lines.iter().any(|line| line.starts_with("[lints")), "사본의 [lints] 표는 빼야 함");
    // 사전을 직접 쓰는 쪽은 원래 판 그대로 (crates.io에서 받고 체크섬 확인)
    let engine = package(&lock, "parley_engine");
    assert_eq!(engine.len(), 1);
    assert!(engine[0].contains("source = \"registry+"), "parley_engine은 crates.io 원래 판이어야 함");
}

#[test]
fn software_renderer_comes_from_the_vendored_copy() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
    let renderer = package(&lock, "i-slint-renderer-software");
    assert_eq!(renderer.len(), 1, "software renderer가 하나만 있어야 함");
    assert!(!renderer[0].contains("source ="), "software renderer 사본이 쓰여야 함");

    let manifest = std::fs::read_to_string(root.join("vendor/i-slint-renderer-software/Cargo.toml")).unwrap();
    let lines: Vec<&str> = manifest.lines().map(str::trim).filter(|line| !line.starts_with('#')).collect();
    let version = lines.iter().find_map(|line| line.strip_prefix("version = ")).unwrap();
    assert!(renderer[0].contains(&format!("version = {version}")));
    assert!(lines.contains(&"[lints.rust.unexpected_cfgs]"), "upstream의 check-cfg 표가 있어야 함");
    assert!(lines.contains(&"level = \"warn\""));
    assert!(lines.contains(&"\"cfg(cbindgen)\","));
    assert!(lines.contains(&"\"cfg(slint_nightly_test)\","));
    assert!(!lines.iter().any(|line| line.starts_with("[lints.") && *line != "[lints.rust.unexpected_cfgs]"));
    let path = std::fs::read_to_string(root.join("vendor/i-slint-renderer-software/path.rs")).unwrap();
    assert!(path.contains("fn disjoint_boxes(region: &PhysicalRegion)"));
    assert!(path.contains("for clip_geometry in disjoint_boxes(region)"));
}
