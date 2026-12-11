# Neon review

Every code PR is reviewed by the Neon model before it is opened. The first PRs showed why: the review caught a stale journal overwriting newer file content, unchecked byte ranges, a non-atomic save, and canvas panics from a stale layout.

## Steps

1. Get the work green: `scripts/check`.
2. Start the review with `delegate_task`: provider `antigravity`, model `gemini-4-neon`, `thought_level` `high`, role `review`, async. If the model id has changed, find it with `orchestrator_capabilities`.
3. Use the prompt below, filling in the three gaps.
4. When it finishes, read the result with `task_status`. Verify each finding against the code, then fix the valid ones and add a regression test for each. Record what you decline or defer in the PR description.
5. Re-run `scripts/check`, open the PR, and list the findings and what you did with each.

If Neon is unavailable, say so and ask before using another reviewer. Docs-only changes skip the review.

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
