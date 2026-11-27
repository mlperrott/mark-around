# Coding standards

Read during review. Mechanical rules are not listed here: they are enforced by `scripts/check` (rustfmt, clippy `-D warnings` with the workspace lints for `string_slice`, `unwrap_used` and `expect_used`, tests, `cargo-deny`). This file holds only the judgement calls no check can make.

- **Saved bytes need a round-trip test.** Code that changes what gets written (buffer edits, journal, save, table serialization) comes with a property or round-trip test showing Untouched Text is unchanged (ADR-0002).
- **Drop derived state when its source changes.** A cache built from the text (painted layout, block index, shaped lines) is invalidated or re-validated on every edit, undo and redo. A stale cache must not be reachable from an event handler.
- **Validate offsets at the boundary.** Offsets that arrive from outside the module (mouse positions, journal contents, caller-supplied ranges) are checked against the current text and char boundaries before use, and bad input is refused, not clamped silently into corruption.
- **Fast paths prove themselves.** An incremental or cached path states the condition it relies on and falls back to the full computation when unsure. Back it with a property test against the full computation.
- **Failure is visible.** A failed save, read or recovery shows in the UI. It is never swallowed with `let _ =` when the user's data is involved.
- **Match the glossary.** Use the terms in `GLOSSARY.md` (Document, Dialect, Cell Edit, ...) in names and comments.
