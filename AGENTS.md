# AGENTS.md

Guidance for AI agents (and humans) working in this repository.

## What this is

MarkAround is a native Markdown editor in Rust on GPUI. Read these before changing anything:

- [docs/PRD.md](docs/PRD.md): requirements and roadmap.
- [GLOSSARY.md](GLOSSARY.md): the vocabulary. Use these terms in code and docs (Document, Dialect, Folder, Live Preview, Cell Edit, ...).
- [docs/adr/](docs/adr/): decisions that must not be broken casually.

## Rules that matter

- **Lossless save (ADR-0002).** Untouched Text is saved byte for byte, including BOM, line endings, trailing whitespace and the final newline. Never re-serialize a document from a parsed tree. Tables are the only deliberate exception.
- **Crate boundaries.** `markaround-text`, `markaround-syntax` and `markaround-table` must not depend on GPUI or gpui-kit. Only `markaround-app` does. The document canvas uses core GPUI APIs only (ADR-0001).
- **Structure comes from pulldown-cmark (ADR-0003).** tree-sitter is for code highlighting only.
- **Licences.** Permissive dependencies only. `cargo deny check` runs in CI.
- Add property or round-trip tests for anything that touches saved bytes.

## Build, test, lint

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

CI runs the same on Linux, macOS and Windows. Linux needs the GPUI system libraries (see `.github/workflows/ci.yml`: Wayland, xkbcommon, X11/xcb, Vulkan, fontconfig, and so on).

The incremental-reparse property test honours `PROPTEST_CASES`. When you change `BlockIndex::reparse`, run it with a large count, for example `PROPTEST_CASES=3000000 cargo test -p markaround-syntax --release incremental_matches_full`.

### Seeing the app without a display

Run it under a virtual display with software Vulkan, then screenshot:

```sh
Xvfb :99 -screen 0 1280x800x24 &
DISPLAY=:99 VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json target/debug/markaround-app some.md &
DISPLAY=:99 import -window root shot.png      # ImageMagick
DISPLAY=:99 xdotool key ctrl+z                # drive input
```

Match the app process by exact name when cleaning up (`pkill -x markaround-app`), not with `pkill -f`, which can kill your own shell.

## Before raising a pull request: Neon review

Every pull request gets an independent code and architecture review from the Neon model **before it is opened**. This caught real data-loss bugs on the first PR (a stale journal overwriting newer file content, unchecked byte ranges, non-atomic save), so do not skip it for code changes. A docs-only change may skip it.

1. Get the work green locally first: fmt, clippy, tests.
2. Delegate a **read-only** review with `delegate_task`:
   - provider `antigravity`, model `gemini-4-neon`, thought level `high`, role `review`.
   - Check `orchestrator_capabilities` first if the model id may have changed.
   - Tell it to read the PRD, glossary and ADRs, review the diff against `main` for correctness bugs and ADR violations, verify each finding against the code, and report severity, `file:line`, failure scenario and a recommended fix. Tell it not to edit, commit or push.
   - Point it at the risky areas of the change: byte and char boundaries, CRLF handling, undo and dirty state, journal and save safety, table edge cases, panics and `unwrap`.
3. Fix the findings that are valid. Add a regression test for each bug. For anything you decline or defer, say why in the PR description.
4. Re-run fmt, clippy and tests, then open the PR and mention that the Neon review was done and what it found.

If Neon is unavailable, say so and ask before substituting another reviewer.

## Pull requests

- Branch from `main`. Keep PRs focused.
- Do not merge until all CI checks are green. Do not merge unless asked.
- Commit messages and PR bodies follow the attribution lines given by your harness.
