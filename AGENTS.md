# usAgI repository rules

## Product and security
- usAgI is a lightweight Rust desktop usage tracker for Windows (`usagi-win`) and macOS (`usagi-mac`).
- Both apps share `usagi-core` and use a child-process Slint UI (`usagi-settings`, `--settings-ui`) with JSON over stdin/stdout.
- Keep that child-process protocol compatible across both desktop apps.
- Never access browser cookies or store or refresh provider session tokens ourselves.
- Read provider usage only through official CLIs or documented local read-only state.
- Never silently clamp, floor, or ignore a user-chosen setting such as a refresh interval.
- Warn when a setting needs restriction and ask the user before restricting it.
- Never record PII in `history.jsonl`.
- History may contain only validated short meter keys, account IDs, ratios, timestamps, positive amounts, and three-letter currency codes.
- Validate history fields before persistence.

## Platform parity and widgets
- User-visible display features belong on both Windows taskbar/screen widgets and macOS menu bar/widget.
- When verifying a platform, state upfront which features are present and which are missing.
- Show full remaining time as `n일 n시간` or `n시간 n분`; never abbreviate it as `2:13`.
- Keep widget bars uniformly longer than the widest value text.
- Double-click opens settings; right-click toggles percent/time without a widget context menu.

## Copy and wording
- Use plain noun-ending Korean (`설명식/명사형 종결`) in every user-facing string.
- This covers Slint UI, Rust errors, notifications, menus, tooltips, README, GUIDE, and CHANGELOG.
- Avoid polite sentence endings (`~습니다`, `~합니다`, `~됩니다`, `~해요`, `~세요`, `~할까요?`).
- Avoid slogans and cute metaphors; confirmation dialogs use `… 확인`.
- Alert descriptions name the alert kind only: limit reached, sign-in expiry, refill, or coupon.
- Keep alert descriptions provider-neutral; do not name Claude, Codex, or another provider.
- Keep saved meter keys separate from localized display labels.

## Slint UI and popups
- `PopupWindow` height freezes at `show()`.
- Never expand a `Fold` or dynamically add rows inside an open `PopupWindow`.
- Use constant-height view swaps, fixed-height slots, or pre-show row snapshots with bounded `ScrollView`.
- Keep popup-only transient state inside `PopupWindow` so `close-on-click-outside` clears it.
- Button-anchored popups inherit `UiButton` directly.
- Never wrap `UiButton` in `Rectangle { width: button.preferred-width; height: button.preferred-height; }`.
- Preserve 34×34 compact square buttons and a 6px popup gap (`y: root.height + 6px`).
- Do not show fake/default indicators, such as an 80% line when no 1–99% graph alert is configured.

## Icons and visual verification
- Use official SVG assets from Simple Icons or `@lobehub/icons-static-svg` only.
- Never hand-approximate brand gradients.
- Monochrome brands use `Theme.ink`; multicolor `antigravity` and `gemini` SVGs use `colorize: transparent`.
- Before implementation, compare UI designs with inline HTML through `orca-chat-visuals`.
- Derive real domain labels strictly from `engine.rs` mock, `texts::meter_label`, or `--widget-preview-json`.
- Cite the label data source and never invent fake domain labels.
- Use the same domain data when comparing candidate layouts.
- After implementation, inspect actual rendered PNG screenshots from the built app.
- Include 1000×700 and narrow 640×700 views and open interactive popup states.
- Check popup geometry after opening it, while the height is frozen.

## Tests and local safety
- Never let tests touch real user profiles (`~/.claude`, `~/.codex`) or real app data.
- Seed fake relative directories and use `Engine::idle()`.
- Never close or replace the user's running installed `usagi.exe`; build and test copies separately.
- Windows GUI test copies must not spam `MessageBox` dialogs or notifications.
- Verify a portable folder with `usagi-settings.exe` beside the exe and `--autostart`, or use a hidden desktop.
- Verify the `usAgIMockHost` marker for mock builds.
- On Windows run `scripts/check.ps1`, which uses `--locked` and workspace-local `target/tmp-test` for `TEMP`/`TMP`.
- Remove `target/tmp-test` after tests.
- Localized tests assert explicit `en` and `ko` expectations separately.
- Never use loose `a || b` assertions that hide locale regressions.

## Git and release
- Follow https://git.intp.me for every commit.
- Title: `Type: English title`, 25–30 characters after `Type: `, capitalized first word, no final period.
- Types: Feat, Fix, Refactor, Perf, Docs, Style, Test, Build, CI, Chore, Revert, Rename, Remove, Security.
- Use one blank line, then Korean `- ` bullets with noun endings and no blank lines between bullets.
- Use exactly two `-m` flags: one for the title and one for the complete body.
- Never add AI markers, tool names, or `Co-authored-by` trailers.
- This is a solo repository: do not open pull requests.
- Push the work branch, verify `ci.yml` is green, then fast-forward `main` only when the user asks to push.
- A version-bump push to `main` triggers automatic public signing and release without manual approval.
- Treat every `main` release push as production.
- If a release fix omits `Cargo.toml` and `Cargo.lock`, run `gh workflow run release.yml --ref main -f publish=true`.
