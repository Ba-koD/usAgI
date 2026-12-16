//! usAgI for Windows — 작업 표시줄 위젯 + 트레이 토끼.
//!
//!   usagi.exe                               앱 실행 (이미 떠 있으면 설정 창을 엶)
//!   usagi.exe --autostart                   로그인할 때 자동 실행 (이미 떠 있으면 조용히 끝냄)
//!   usagi.exe --installed <pid> <예전 exe>  설치 위치 사본의 이어받기 (예전 프로세스를 기다린 뒤 등록·예전 exe 정리, 설정 창)
//!   usagi.exe statusline --account <id>     Claude Code 상태 표시줄 브리지 (stdin JSON → 사용량 기록)
//!   usagi.exe --status                      현재 상태를 출력 (확인용)
//!   usagi.exe --monitors                    모니터 목록 출력 (확인용)

#![windows_subsystem = "windows"]

mod app;
mod autostart;
mod install;
mod registration;
mod screen_widget;
mod settings;
mod toast;
mod tray;
mod uia;
mod updater;
mod widget;
mod win;

use std::process::Command;
use usagi_core::{bridge, engine, texts};

fn main() {
    // 가장 먼저: 실행 중에 읽는 DLL은 System32에서만 찾음. 이 exe의 폴더(내려받기 등)와 작업 폴더는 찾지 않음.
    // exe가 가져다 쓰는 DLL은 링크 설정(/DEPENDENTLOADFLAG, build.rs)이 같은 규칙을 적용
    unsafe {
        use windows_sys::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|arg| arg == uia::HELPER_ARG) {
        if uia::run_helper(&args[2..]).is_err() {
            std::process::exit(1);
        }
        return;
    }
    install_panic_log();
    match args.get(1).map(String::as_str) {
        Some(registration::HELPER_ARG) => registration::run(),
        Some("--settings-ui") => settings::run_standalone(),
        Some("statusline") => bridge::statusline_main(&args, run_chain),
        Some("--widget-preview") => widget_preview(args.get(2).map(String::as_str).unwrap_or("widget-preview.bmp")),
        // 디자인 확인용: 설정 창 미리 보기에 보내는 것과 같은 자료를 예시 값으로 출력
        Some("--widget-preview-json") => widget_preview_json(&args[2..]),
        Some("--test-notify") => {
            // 알림 확인용: 설정의 "방해 금지 중에도 알림"을 따라 한 번 보냄
            toast::refresh_icon();
            unsafe { windows_sys::Win32::System::Ole::OleInitialize(std::ptr::null_mut()) };
            let urgent = usagi_core::config::State::load().pref_bool("urgent", true);
            match toast::show("사용량 알림", "알림 미리 보기 · Claude 5시간 한도의 80% 사용.", urgent, (std::ptr::null_mut(), 0)) {
                Ok(()) => println!("알림 전송 완료 (중요 알림: {})", urgent && toast::urgent_supported()),
                Err(e) => println!("알림 전송 실패: {e}"),
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        Some("--monitors") => {
            for (i, m) in win::monitors().iter().enumerate() {
                println!(
                    "모니터 {} · {} · {}×{}{}  [{}]",
                    i + 1,
                    m.name,
                    m.rect.right - m.rect.left,
                    m.rect.bottom - m.rect.top,
                    if m.primary { " (주 모니터)" } else { "" },
                    m.device
                );
            }
        }
        Some("--status") => {
            let snap = engine::snapshot_once();
            println!("{}", texts::tooltip(Some(&snap)));
            for line in texts::menu_lines(Some(&snap)) {
                println!("{line}");
            }
        }
        Some("--after-update") => {
            // 업데이트로 다시 시작: 예전 프로세스가 끝나길 기다린 뒤 평소처럼 실행
            if let Some(pid) = args.get(2).and_then(|p| p.parse().ok()) {
                updater::wait_for(pid);
            }
            app::run(app::Start::Normal);
        }
        Some(install::ARG) => {
            // 설치 위치 사본의 이어받기: 예전 사본(옮기기 전 exe 또는 넘겨준 내려받기 사본)이 끝나길 기다린 뒤
            // 시작 시 실행 등록을 넘겨받고 예전 exe를 정리. 로그인 때 넘겨받았으면 조용히, 아니면 설정 창을 열어 이어서 설정
            let rest = &args[2..];
            if let Some(pid) = rest.first().and_then(|p| p.parse().ok()) {
                updater::wait_for(pid);
            }
            if let Some(old) = rest.get(1).filter(|arg| *arg != autostart::ARG) {
                install::take_over(std::path::Path::new(old));
            }
            let from_autostart = rest.iter().any(|arg| arg == autostart::ARG);
            app::run(if from_autostart { app::Start::Autostart } else { app::Start::Installed });
        }
        Some(autostart::ARG) => app::run(app::Start::Autostart),
        // 설정의 베타 포함을 따름 (정하지 않았으면 베타 빌드만 베타 포함)
        Some("--check-update") => match updater::check(usagi_core::update::beta_updates(&usagi_core::config::State::load())) {
            Ok(checked) => {
                match checked.newest {
                    Some(r) => println!("새 버전 v{} (지금 v{}) · {}", r.version, usagi_core::VERSION, r.page),
                    None => println!("최신 버전 (v{}) · {}", usagi_core::VERSION, updater::REPO),
                }
                let versions: Vec<&str> = checked.choices.iter().map(|r| r.version.as_str()).collect();
                println!("설치할 수 있는 버전: {}", versions.join(", "));
            }
            Err(e) => println!("확인 실패: {e} · {}", updater::REPO),
        },
        #[cfg(debug_assertions)]
        Some("--sha256") => {
            // 개발용: 업데이트 검증과 같은 방식으로 파일 해시
            let data = std::fs::read(args.get(2).map(String::as_str).unwrap_or("")).unwrap_or_default();
            println!("{}", usagi_core::sha256::hex(&data));
        }
        #[cfg(debug_assertions)]
        Some("--apply-staged") => {
            // 개발용: exe 옆 usagi.exe.new 로 바꾸고 다시 시작
            let staged = std::env::current_exe().map(|e| e.with_extension("exe.new")).unwrap_or_default();
            match updater::apply(&staged) {
                Ok(()) => println!("적용 완료. 새 버전 시작"),
                Err(e) => println!("{e}"),
            }
        }
        _ => app::run(app::Start::Normal),
    }
}

/// 원래 쓰던 상태 표시줄 실행 (`statusline` 명령 본문은 코어의 [`bridge::statusline_main`])
fn run_chain(cmd: &str, input: &str) -> Option<String> {
    // Claude Code는 Windows에서 Git Bash로 상태 표시줄을 실행하므로 bash 우선, 없으면 cmd.
    // 셸은 절대 경로로만 (이름만 주면 Windows가 이 exe의 폴더를 먼저 찾음)
    let system = std::env::var_os("SystemRoot").map(std::path::PathBuf::from).unwrap_or_else(|| r"C:\Windows".into()).join("System32");
    let attempts: [(Option<std::path::PathBuf>, &[&str]); 2] = [(git_bash(&system), &["-c"]), (Some(system.join("cmd.exe")), &["/C"])];
    for (shell, flag) in attempts {
        let Some(shell) = shell else { continue };
        let mut command = Command::new(shell);
        command.args(flag).arg(cmd);
        if let Some(out) = usagi_core::login::run_statusline_chain(command, input) {
            return Some(out);
        }
        return None;
    }
    None
}

/// Git Bash 찾기: Claude Code가 쓰는 설정(CLAUDE_CODE_GIT_BASH_PATH) → Git 기본 설치 위치 → PATH.
/// System32의 bash.exe(WSL)와 이 exe 폴더는 건너뜀
fn git_bash(system: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    let own = std::env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from));
    let same = |a: &std::path::Path, b: &std::path::Path| a.to_string_lossy().trim_end_matches('\\').eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches('\\'));
    let fixed = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from).into_iter().chain(
        ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"].into_iter().filter_map(|v| std::env::var_os(v)).map(|base| {
            let base = PathBuf::from(base);
            if base.to_string_lossy().to_lowercase().ends_with("local") { base.join(r"Programs\Git\bin\bash.exe") } else { base.join(r"Git\bin\bash.exe") }
        }),
    );
    let in_path = std::env::var_os("PATH").into_iter().flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).filter(|dir| {
        dir.is_absolute() && !same(dir, system) && !own.as_deref().is_some_and(|o| same(dir, o))
    }).map(|dir| dir.join("bash.exe"));
    fixed.chain(in_path).find(|p| p.is_absolute() && p.is_file())
}

/// 패닉은 조회 기록(usagi.log)에 위치와 가린 문구만 (빌드한 컴퓨터의 경로·이메일 등은 남기지 않음)
fn install_panic_log() {
    std::panic::set_hook(Box::new(usagi_core::event_log::record_panic));
}

/// 디자인 확인용: 예시 값으로 그린 위젯 미리 보기 자료(JSON) 출력. 인자: nobars · time · both · timefirst · brand · light · spent · loggedout · antigravity · bar=<px> · lines=<줄 수> · mixed(계정마다 다른 모양) · graphs(그래프마다 다른 모양) · screen(화면 위젯) · across(옆으로) · page=<계정 번호>(하나씩 보기) · named(계정 이름) · focus=<고른 계정이나 그래프> · scale=<배율>
fn widget_preview_json(flags: &[String]) {
    use usagi_core::engine::ProviderId;
    use usagi_core::widget_look::{Look, Show};
    use widget::{Content, Row, Section};
    let has = |f: &str| flags.iter().any(|a| a == f);
    let (both, light, spent) = (has("both"), has("light"), has("spent"));
    let time = has("time") || has("timefirst");
    let number = |name: &str| flags.iter().find_map(|a| a.strip_prefix(name)).and_then(|v| v.parse::<f64>().ok());
    let look = Look {
        show: if both { Show::Both { time_first: time } } else if time { Show::Time } else { Show::Percent },
        bars: !has("nobars"),
        lines: number("lines=").map_or(2, |n| n as usize),
        bar_px: number("bar="),
        ..Look::default()
    };
    // 값은 아래에서 계정마다의 모양에 맞춰 채움 (second에 남은 시간을 넣어 둠)
    let row = |key: &str, label: &str, ratio: f64, remaining: f64| {
        let (usage, left) = (usagi_core::texts::fmt_usage(ratio, false), usagi_core::texts::fmt_hm(remaining));
        Row { key: key.into(), label: label.into(), value: usage, ratio, known: true, left: false, percent: true, second: Some(left), short: None, own: None }
    };
    let ink = |id: ProviderId| has("brand").then(|| usagi_core::logos::brand_color(id)).flatten();
    let mut content = Content {
        sections: vec![
            if has("loggedout") {
                // 로그아웃된 계정: 그래프 대신 안내 글자
                Section { id: ProviderId::Claude, key: "claude-1".into(), rows: vec![], note: Some(usagi_core::texts::login_needed().into()), ink: None, look }
            } else {
                Section {
                    id: ProviderId::Claude,
                    key: "claude-1".into(),
                    rows: vec![row("5시간", "5시간", if spent { 1.0 } else { 0.62 }, 8000.0), row("주간", "주간", 0.38, 410000.0), row("Fable 주간", "Fable", 0.03, 560000.0)],
                    note: None,
                    ink: ink(ProviderId::Claude),
                    look,
                }
            },
            Section { id: ProviderId::Codex, key: "codex-1".into(), rows: vec![row("5시간", "5시간", 0.47, 8000.0), row("주간", "주간", 0.12, 500000.0)], note: None, ink: ink(ProviderId::Codex), look },
        ],
        pages: None, across: has("across"), rabbit: None,
        ink: if light { win::INK_ON_LIGHT } else { win::INK_ON_DARK },
    };
    if has("antigravity") {
        // 긴 라벨이 있는 계정
        let rows = vec![row("5시간", "5시간", 0.41, 5000.0), row("주간", "주간", 0.26, 520000.0), row("Claude·GPT 5시간", "C/G 5시간", 0.68, 13000.0), row("Claude·GPT 주간", "C/G 주간", 0.36, 520000.0)];
        content.sections.push(Section { id: ProviderId::Antigravity, key: "antigravity-1".into(), rows, note: None, ink: ink(ProviderId::Antigravity), look });
    }
    if has("mixed") {
        for (i, s) in content.sections.iter_mut().enumerate() {
            match i % 3 {
                1 => s.look = Look { show: Show::Both { time_first: true }, lines: 1, ..look },
                2 => s.look = Look { bars: false, lines: 4, show: Show::Time, ..look },
                _ => {}
            }
        }
    }
    if has("graphs") {
        for s in &mut content.sections {
            let (look, orange) = (s.look, Some((255, 176, 32)));
            let own = [(look, orange), (Look { show: Show::Both { time_first: false }, ..look }, None), (Look { bars: false, show: Show::Time, ..look }, None), (Look { bar_px: Some(40.0), ..look }, None)];
            let first = if s.id == ProviderId::Codex { 2 } else { 0 };
            s.rows.iter_mut().zip(&own[first..]).for_each(|(r, own)| r.own = Some(*own));
        }
    }
    for s in &mut content.sections {
        let shows: Vec<Show> = s.rows.iter().map(|r| s.look_of(r).show).collect();
        for (r, show) in s.rows.iter_mut().zip(shows) {
            let left = r.second.take().unwrap_or_default();
            r.percent = !show.time_first();
            let usage = std::mem::take(&mut r.value);
            let (value, second) = if r.percent { (usage, left) } else { (left, usage) };
            r.value = value;
            r.second = matches!(show, Show::Both { .. }).then_some(second);
        }
    }
    // 하나씩 보기: page=<지금 계정 번호>
    if let Some(current) = flags.iter().find_map(|a| a.strip_prefix("page=")).and_then(|v| v.parse::<usize>().ok()).filter(|p| *p < content.sections.len()) {
        content.pages = Some(usagi_core::widget_graphs::Pages { current, name: if has("named") { "업무용 계정".into() } else { String::new() }, levels: content.sections.iter().map(Section::level).collect() });
        if !has("screen") {
            content.sections = vec![content.sections.swap_remove(current)];
        }
    }
    let scale = flags.iter().find_map(|a| a.strip_prefix("scale=")).and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let focus = flags.iter().find_map(|a| a.strip_prefix("focus=")).unwrap_or_default().to_string();
    if has("screen") {
        // 바탕 색: back=light | dark | clear | #RRGGBB
        let mut state = usagi_core::config::State(serde_json::Map::new());
        state.set_pref("screenWidgetBack", serde_json::json!(flags.iter().find_map(|a| a.strip_prefix("back=")).unwrap_or("auto")));
        let paper = usagi_core::screen_widget::paper(&state, light);
        content.ink = if paper.light { win::INK_ON_LIGHT } else { win::INK_ON_DARK };
        println!("{}", widget::image_json(&screen_widget::preview(&content, scale, paper, &focus), scale, paper));
        return;
    }
    println!("{}", widget::preview_json(&content, scale, light, &focus));
}

/// 디자인 확인용: 위젯을 어두운/밝은 작업 표시줄 배경에 그려 BMP로 저장
fn widget_preview(path: &str) {
    use usagi_core::engine::ProviderId;
    use usagi_core::widget_look::{Look, Show};
    use widget::{Content, Row, Section};
    let row = |label: &str, ratio: f64| Row { key: label.into(), label: label.into(), value: usagi_core::texts::fmt_pct(ratio), ratio, known: true, left: false, percent: true, second: None, short: None, own: None };
    let mut tiles = Vec::new();
    for (bg, ink) in [((32u8, 32u8, 32u8), win::INK_ON_DARK), ((238, 238, 238), win::INK_ON_LIGHT)] {
        for scale in [1.0f32, 1.5] {
            let content = Content {
                sections: vec![
                    Section { id: ProviderId::Claude, key: "claude-1".into(), rows: vec![row("5시간", 0.15), row("주간", 0.58), row("Fable", 0.03)], note: None, ink: None, look: Look::default() },
                    Section { id: ProviderId::Codex, key: "codex-1".into(), rows: vec![row("주간", 0.07)], note: None, ink: None, look: Look::default() },
                    Section { id: ProviderId::Antigravity, key: "antigravity-1".into(), rows: vec![row("5시간", 0.21), row("주간", 0.09)], note: None, ink: None, look: Look::default() },
                    // 마지막 확인이 실패한 계정: 그래프 대신 이유
                    Section { id: ProviderId::Antigravity, key: "antigravity-2".into(), rows: vec![], note: Some(usagi_core::engine::Trouble::Connection.text().into()), ink: None, look: Look::default() },
                ],
                // 실제 위젯과 같게 (위젯에는 토끼를 그리지 않음. 토끼는 알림 영역 아이콘)
                pages: None, across: false, rabbit: None,
                ink,
            };
            for level in [0u8, 1, 2] {
                let img = widget::preview(&content, scale, (48.0 * scale) as i32, level);
                tiles.push((img, bg));
            }
        }
    }
    // 퍼센트 → 남은 시간 전환 장면들 (어두운 배경, 150%)
    {
        let rows = |v: [&str; 2]| vec![
            Row { key: "5시간".into(), label: "5시간".into(), value: v[0].into(), ratio: 0.15, known: true, left: false, percent: false, second: None, short: Some("2h13m".into()), own: None },
            Row { key: "주간".into(), label: "주간".into(), value: v[1].into(), ratio: 0.58, known: true, left: false, percent: false, second: None, short: Some("6d23h".into()), own: None },
        ];
        let content = Content {
            sections: vec![Section { id: ProviderId::Claude, key: "claude-1".into(), rows: rows(["2시간 13분", "6일 23시간"]), note: None, ink: None, look: Look { show: Show::Time, ..Look::default() } }],
            pages: None, across: false, rabbit: None,
            ink: win::INK_ON_DARK,
        };
        let from: widget::OldValues =
            [((0, "5시간".to_string()), ("15%".to_string(), None)), ((0, "주간".to_string()), ("58%".to_string(), None))].into_iter().collect();
        // 남은 시간 + 아주 좁은 모양 (짧은 값)
        for level in [1u8, 2] {
            tiles.push((widget::preview(&content, 1.5, 72, level), (32, 32, 32)));
        }
        for t in [0.0f32, 0.15, 0.3, 0.45, 0.6, 0.8, 1.0] {
            let img = widget::preview_switch(&content, 1.5, 72, 0, Some((&from, t)));
            tiles.push((img, (32, 32, 32)));
        }
    }
    // 막대 길이 설정: 가장 짧게(0) · 기본 · 중간 · 최대, 각각 남은 시간 / 퍼센트 (어두운 배경, 100%)
    {
        let time = |v: &str, ratio: f64| Row { key: "5시간".into(), label: "5시간".into(), value: v.into(), ratio, known: true, left: false, percent: false, second: None, short: None, own: None };
        for bar_px in [None, Some(0.0), Some(160.0), Some(240.0)] {
            for time_mode in [true, false] {
                let rows = if time_mode {
                    vec![time("23시간 59분", 0.15), Row { key: "주간".into(), label: "주간".into(), ..time("6일 23시간", 0.58) }]
                } else {
                    vec![row("5시간", 0.15), row("주간", 0.58)]
                };
                let content = Content {
                    sections: vec![Section { id: ProviderId::Claude, key: "claude-1".into(), rows, note: None, ink: None, look: Look { show: if time_mode { Show::Time } else { Show::Percent }, bar_px, ..Look::default() } }],
                    pages: None, across: false, rabbit: None,
                    ink: win::INK_ON_DARK,
                };
                tiles.push((widget::preview(&content, 1.0, 48, 0), (32, 32, 32)));
            }
        }
    }
    // 둘 다 보기: 퍼센트 먼저 · 시간 먼저, 넓음 · 좁음 · 아주 좁음, 글자 색 (어두운·밝은 배경, 100%·150%)
    for (bg, ink) in [((32u8, 32u8, 32u8), win::INK_ON_DARK), ((238, 238, 238), win::INK_ON_LIGHT)] {
        for scale in [1.0f32, 1.5] {
            for time_first in [false, true] {
                let both = |label: &str, ratio: f64, time: &str, short: &str| {
                    let usage = usagi_core::texts::fmt_usage(ratio, false);
                    let (value, second) = if time_first { (time.to_string(), usage) } else { (usage, time.to_string()) };
                    Row { key: label.into(), label: label.into(), value, ratio, known: true, left: false, percent: !time_first, second: Some(second), short: Some(short.into()), own: None }
                };
                let look = Look { show: Show::Both { time_first }, ..Look::default() };
                let content = Content {
                    sections: vec![
                        Section { id: ProviderId::Claude, key: "claude-1".into(), rows: vec![both("5시간", 0.15, "2시간 13분", "2h13m"), both("주간", 1.0, "6일 23시간", "6d23h")], note: None, ink: usagi_core::logos::brand_color(ProviderId::Claude), look },
                        Section { id: ProviderId::Codex, key: "codex-1".into(), rows: vec![both("5시간", 0.47, "23시간 59분", "23h59m"), both("주간", 0.07, "4일 0시간", "4d0h")], note: None, ink: None, look },
                    ],
                    pages: None, across: false, rabbit: None,
                    ink,
                };
                for level in [0u8, 1, 2] {
                    tiles.push((widget::preview(&content, scale, (48.0 * scale) as i32, level), bg));
                }
            }
        }
    }
    let w = tiles.iter().map(|(i, _)| i.w).max().unwrap_or(1);
    let h: u32 = tiles.iter().map(|(i, _)| i.h).sum();
    let mut px = vec![0u8; (w * h * 4) as usize];
    let mut y0 = 0;
    for (img, (r, g, b)) in &tiles {
        for y in 0..img.h {
            for x in 0..w {
                let o = (((y0 + y) * w + x) * 4) as usize;
                let (mut pb, mut pg, mut pr) = (*b as u32, *g as u32, *r as u32);
                if x < img.w {
                    let i = ((y * img.w + x) * 4) as usize;
                    let a = img.px[i + 3] as u32;
                    pb = img.px[i] as u32 + pb * (255 - a) / 255;
                    pg = img.px[i + 1] as u32 + pg * (255 - a) / 255;
                    pr = img.px[i + 2] as u32 + pr * (255 - a) / 255;
                }
                px[o..o + 4].copy_from_slice(&[pb.min(255) as u8, pg.min(255) as u8, pr.min(255) as u8, 255]);
            }
        }
        y0 += img.h;
    }
    let mut out = Vec::new();
    let size = 54 + px.len() as u32;
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(-(h as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    out.extend_from_slice(&px);
    let _ = std::fs::write(path, out);
}
