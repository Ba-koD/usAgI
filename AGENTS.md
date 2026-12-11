# usAgI repository rules

## Commands first
- Windows gate: .\scripts\check.ps1 (locked tests, build, PE check; creates and removes target/tmp-test).
- Mock gate: .\scripts\check-mock.ps1 (runs cargo test -p usagi-core --features mock --locked with workspace-local TEMP/TMP and removes target/tmp-test).
- Settings UI contract: cargo test -p usagi-settings --locked --test ui_contract.
- Lint: cargo clippy --workspace --all-targets --locked (zero new warnings).
- macOS target: cargo check -p usagi-mac --target aarch64-apple-darwin --locked (zero warnings).
- Whitespace: git diff --check.
- Settings render: cargo build -p usagi-settings --locked; inspect actual PNGs at 1000×700, 640×700, and opened popup states after height freezes.
- Read crates/usagi-settings/AGENTS.md before Slint work.
- Inspect the active branch and edits before testing: git branch --show-current; git status --short.
- Read root and relevant nested AGENTS.md before editing each area.

## Intent and verification
- Read task intent and expected user behavior before edits. Verify every trigger, click, scroll, submit, IPC route, and error state with executable checks.
- For an escaped bug, add a permanent automated test or script check for its defect class.
- Test every ProviderId::ALL variant and both en and ko explicitly. Never hide locale regression behind a || b or silent wildcard arms.
- If one approach fails twice on the same bug, reread ground truth and redesign.
- Never let tests touch real ~/.claude, ~/.codex, or real app data. Use fake relative directories and Engine::idle().
- Keep provider route and display assertions table driven over ProviderId::ALL so a new variant requires an explicit expected value.
- Assert en and ko outputs in separate cases, including route names and fallback account labels.
- On Windows, use workspace-local target/tmp-test for TEMP and TMP and delete it after tests.
- Stop and reread the source data if the same attempted fix fails twice.
- Do not close or replace a running installed usagi.exe; build and test copies separately. GUI test copies must not spam dialogs or notifications.
- Portable QA: keep usagi-settings.exe beside the exe, verify --autostart or use a hidden desktop, and check the usAgIMockHost marker for mock builds.

## Product and security
- Windows usagi-win and macOS usagi-mac share usagi-core and child-process usagi-settings; keep JSON stdin/stdout compatible on both.
- Read provider usage through official CLIs or documented local read-only state. Never access browser cookies or persist or refresh provider session tokens.
- Keep the child-process command names, payload fields, and response fields aligned across both desktop apps.
- Never silently clamp, floor, or ignore a chosen setting, including refresh interval. Warn and ask before restricting it.
- Validate history fields before persistence. history.jsonl may contain only validated short meter keys, account IDs, ratios, timestamps, positive amounts, and three-letter currency codes; never PII.
- For secret rotation, preserve the old secret until state persistence succeeds; remove secrets only after an account deletion persists.

## Platform parity and widgets
- Put user-visible display features on both Windows taskbar/screen widgets and macOS menu bar/widget. State present and missing features upfront when verifying a platform.
- Show full remaining time as n일 n시간 or n시간 n분, never 2:13.
- Keep widget bars uniformly longer than the widest value text.
- Double-click opens settings; right-click toggles percent/time without a widget context menu.

## Wording
- Every user-facing Korean string in Slint, Rust, notifications, menus, tooltips, README, GUIDE, and CHANGELOG uses plain noun-ending Korean.
- Avoid polite endings (~습니다, ~합니다, ~됩니다, ~해요, ~세요, ~할까요?), slogans, and cute metaphors. Confirmation titles end in 확인.
- Alert descriptions name only limit reached, sign-in expiry, refill, or coupon, without provider names.
- Keep saved meter keys separate from localized display labels.

## Slint and assets
- A PopupWindow freezes height at show(). Keep view swaps constant height and popup transient state inside it or reset state on every show/close.
- Never expand a Fold or add rows inside an open popup; use fixed slots or a bounded ScrollView.
- Button-anchored popups inherit UiButton directly; never wrap one in a preferred-size Rectangle.
- Preserve 34×34 compact square buttons and a 6px popup gap (y: root.height + 6px).
- Do not draw fake/default indicators such as an 80% graph alert with no configured 1–99% threshold.
- Use official SVG assets from Simple Icons or @lobehub/icons-static-svg; never approximate brand gradients.
- Monochrome brands use Theme.ink; multicolor antigravity and gemini SVGs use colorize: transparent.
- Compare UI designs in inline HTML before implementation. Derive labels from engine.rs mock, texts::meter_label, or --widget-preview-json, cite that source, and use the same data across candidates.
- After implementation inspect built-app PNGs at 1000×700 and 640×700, including open interactive popups; check geometry after opening.
- Exercise the provider picker at the top and bottom; prove that the final row can be reached and clicked.
- Check scrollbar gutters and content-y bounds after list contents change.

## Git and release
- Commits use Type: English title plus exactly one blank line and Korean - body bullets. Type is Feat, Fix, Refactor, Perf, Docs, Style, Test, Build, CI, Chore, Revert, Rename, Remove, or Security.
- English title text after Type: is 25–30 characters, first word capitalized, without trailing period. Each body bullet ends in a pure Korean noun, without blank lines.
- Use exactly two -m flags: one title and one full body. Never add AI markers, tool names, or Co-authored-by trailers.
- This is a solo repository: do not open pull requests.
- Push a work branch and verify green ci.yml, then fast-forward main only when asked to push.
- A version-bump push to main triggers public signing and release. Treat every main release push as production.
- If a release fix omits Cargo.toml and Cargo.lock, run gh workflow run release.yml --ref main -f publish=true.
