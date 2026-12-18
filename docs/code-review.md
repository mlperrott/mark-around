# Code review

Every code PR is reviewed before it is opened, by two models from different families, each starting cold. The first PRs showed why one review is not enough:

- Neon caught a stale journal overwriting newer file content, unchecked byte ranges, a non-atomic save, and canvas panics from a stale layout.
- After Neon, a second reviewer (Greptile, while it had credits) still caught real bugs: non-UTF-8 paths breaking every list, `canonical_path` folding `..` before resolving links, paging into an unpainted soft-wrap row, and a race in pasted folders.

The bugs came from a different model reading the final diff, not from a bot on GitHub. So both passes run locally with `delegate_task`, and no paid PR bot is needed.

## Which passes

- **Pass 1, Neon:** every code PR.
- **Pass 2, a second family:** every code PR that touches editing, save, the journal, layout or the canvas, IPC or the CLI, or platform code. A mechanical move or a test-only change may skip it; say so in the PR description.
- **Docs-only changes** skip both.

## Steps

1. Get the work green: `scripts/check`.
2. **Pass 1.** Start the review with `delegate_task`: provider `antigravity`, model `gemini-4-neon`, `thought_level` `high`, role `review`, async. If the model id has changed, find it with `orchestrator_capabilities`.
3. Use the prompt below, filling in the three gaps.
4. When it finishes, read the result with `task_status`. Verify each finding against the code, then fix the valid ones and add a regression test for each. Re-run `scripts/check`.
5. **Pass 2**, after the Pass 1 fixes are committed, so it reviews the final diff. Start a new `delegate_task` with the same prompt, role `review`, on a model family different from both the author and Neon: provider `codex` when Claude wrote the change, `claudeAgent` when Codex did. Handle its findings as in step 4.
6. Open the PR. Its description lists, for each pass, the reviewer and every finding with what you did: fixed (with its test), declined (with the reason) or deferred.

If a reviewer is unavailable, say so and ask before using another one.

## Prompt template

```
Review the change on branch <BRANCH> versus origin/main in <WORKTREE PATH>
(run `git diff origin/main...HEAD`). READ-ONLY: do not edit, commit or push.
First read AGENTS.md, CODING_STANDARDS.md, docs/PRD.md, GLOSSARY.md and docs/adr/*.md.

The change: <ONE PARAGRAPH SAYING WHAT IT DOES AND WHERE>.

Review for correctness bugs and ADR violations. Check in particular: byte and
char boundaries, CRLF handling, undo and dirty state, journal and save safety,
stale cached state after edits, unvalidated offsets, panics, and anything that
could change bytes the user did not edit. Note performance problems against
PRD section 3.

Run: scripts/check (it waits for other builds on this machine); run any other
cargo command as `scripts/serial cargo ...`. Throwaway files only under /tmp.

Report a prioritized list: severity (high/medium/low), file:line, concrete
failure scenario, recommended fix. Verify each claim against the code first.
Skip style nits. Be concise.
```
