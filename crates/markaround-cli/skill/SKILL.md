---
name: markaround
description: Read and edit Markdown documents open in the MarkAround editor with the `markaround` command. Use when the user mentions MarkAround, the document they have open or are looking at ("active", "this doc"), or their selection in it.
---

# MarkAround

`markaround` works on the **open Document**: the text in the user's window, unsaved changes included. Your edits appear live, the user can undo each one, and nothing reaches disk until a save.

## Find the Document

- `markaround list` shows the open Documents and marks the **active** one: the one the user is looking at. Name a Document by its path, by `active`, or by the `untitled:N` id `list` gives.
- `markaround selection` gives the active Document's caret and selected text: read it when the user says "this", "here" or "the selected part".
- For a file that is not open, use your own file tools, or `markaround open <path>` first when the user wants to watch the change.

## Edit

1. `markaround read <doc>` right before editing. The user may have typed since your last read, and the open text wins over the file on disk.
2. Make each `old` text an exact copy of the current text, long enough to occur once. A failed edit changes nothing and says why: not found, or the number of matches. Re-read and widen `old`, or pass `--all` when every occurrence should change.
3. One replacement:

   ```sh
   markaround edit active --old 'teh' --new 'the'
   ```

   Several replacements, or any multi-line Markdown: send JSON on stdin through a quoted heredoc, so the shell leaves backticks, `$` and quotes alone. All of them apply, or none do.

   ```sh
   markaround edit notes.md --stdin <<'EOF'
   {"edits": [
     {"old": "## Todo\n", "new": "## Todo\n\n- [ ] Ship it\n"},
     {"old": "draft", "new": "final", "all": true}
   ]}
   EOF
   ```

   Several replacements match the text before the edit and must not overlap.
4. Write line breaks as `\n`: they take the Document's own line ending (CRLF included). An empty `old` works only in an empty Document.

Each `edit` is one undo step, tinted briefly where it lands, and leaves the Document unsaved.

## Save

Leave saving to the user unless they ask, or a later step needs the file on disk (a build, a commit). Then run `markaround save <doc>`. It fails rather than open a dialog: an Untitled Document, a read-only one, or a file changed on disk. Tell the user which.

## Output

Every command takes `--json`. `read` prints the text exactly, with no added newline. Errors go to stderr with a non-zero exit; "MarkAround is not running" means no Document is open.
