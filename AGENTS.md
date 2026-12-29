# AGENTS.md

MarkAround: a native Markdown editor in Rust on GPUI.

## Read first

- [docs/PRD.md](docs/PRD.md): requirements and roadmap.
- [GLOSSARY.md](GLOSSARY.md): the vocabulary; use these terms.
- [docs/adr/](docs/adr/): decisions that must not be broken casually.
- [CODING_STANDARDS.md](CODING_STANDARDS.md): the judgement calls reviewers apply.

## Rules

- **Lossless save (ADR-0002).** Untouched Text is saved byte for byte. Never re-serialize a document from a parsed tree; tables are the one exception.
- **Crate boundaries.** `markaround-text`, `-syntax`, `-highlight`, `-mermaid`, `-math`, `-table`, `-search`, `-html`, `-ipc`, `-cli` and `-icons` never depend on GPUI or gpui-kit. Only `markaround-app` does, and its canvas uses core GPUI only (ADR-0001). `scripts/test_crate_boundaries.py` checks the first part.
- **Structure comes from pulldown-cmark** (ADR-0003). tree-sitter only highlights code.
- **Licensing.** MarkAround is Apache-2.0 with attribution to Mark Perrott in `NOTICE`: keep both files intact. Dependencies must be permissive or MPL-2.0; never GPL or AGPL. The one exception is the KaTeX fonts math is drawn with (OFL-1.1, ADR-0006): ship them unmodified, and add no other. `deny.toml` is the list cargo-deny enforces; `packaging/licenses/about.toml` repeats it.

## Commands

- `scripts/check`: fmt, clippy, tests, cargo-deny; the same as CI. Run it before every push: it is the cheap place to find failures.
- `scripts/serial <command>`: run any other cargo command through it. It holds a machine-wide build lock so parallel worktrees and agents don't run out of RAM; `scripts/check` takes the lock itself.
- `scripts/setup-linux-dev.sh`: system libraries GPUI needs on Debian/Ubuntu.
- `scripts/ui-drive`: run the app under Xvfb, send input, screenshot (see its header).
- [docs/measuring-on-macos.md](docs/measuring-on-macos.md): read before measuring startup, memory or drawing on a Mac.
- `scripts/make-icons`: regenerate the committed `packaging/icons`, Store images and `site/` favicons after changing `assets/icon.svg`; a test fails while they are stale.
- `scripts/make-licenses`: regenerate the committed third-party licence list (`packaging/licenses`) after changing `Cargo.lock`; a test fails while it is stale. Needs cargo-about (see `packaging/README.md`).
- `scripts/package-macos`, `scripts/package-windows.ps1`: build the signed installers (see `packaging/README.md`). CI runs them only in the `release` workflow, by hand or on a `v*` tag.
- `PROPTEST_CASES=3000000 scripts/serial cargo test --release -p markaround-syntax`: soak the reparse property test after changing `BlockIndex::reparse`.

## Releasing

1. Merge a PR that bumps the version in `Cargo.toml`, `Cargo.lock`, `README.md` and `site/` (see the last "Prepare v… release" commit).
2. Push an annotated `v*` tag on main. The `release` workflow builds and signs the installers into a **draft** GitHub Release.
3. Publishing the draft is the release: it triggers `homebrew.yml` (updates the `pezzasoft/homebrew-tap` cask) and `microsoft-store.yml` (submits the MSIX for Store certification). Nothing else is manual. Details: `packaging/README.md`.

A repository rule makes `v*` tags undeletable: a tag cut from the wrong commit is replaced by the next version. The draft's notes start at the previous tag, published or not, so check the "Full Changelog" range before publishing.

## Pull requests

When a PR makes major changes (new user-facing features, CLI or platform changes, workspace crate changes, or build and packaging changes), update `README.md` to match.

Before opening a PR that changes code, run the two-pass review and fix what it finds: Neon, then a second model family on the fixed diff. [docs/code-review.md](docs/code-review.md) says which PRs need both passes and what the PR description records.

No review bot is required on open PRs. If anyone comments on a PR (a person, Greptile or another bot), verify each comment against the code: fix what holds up (a bug fix gets a regression test), reply with the reason for what doesn't, and resolve the thread. A bot that is out of credits or rate-limited never blocks a merge.

A PR is ready to merge when CI is green, the reviews docs/code-review.md asks for are done and recorded in the description, and every review thread is resolved; merge only when asked.

macOS and Windows runners are slow, so PR CI runs on Ubuntu only. Add the `full-ci` label to also test macOS and Windows when a change touches platform code (windows, file paths, IME, fonts, OS integration). The weekly workflow runs all three on main.
