# Product Requirements Document: MarkAround

**A lightning-fast native Markdown editor built with Rust and GPUI**

| Metadata | Details |
| --- | --- |
| **Application name** | MarkAround |
| **Document status** | Draft v1.2 (post-design review) |
| **Release platforms** | macOS (Apple Silicon and Intel), Windows (x64 and ARM64) |
| **Development platforms** | macOS, Windows, Linux (Linux builds and runs, but is not a release target) |
| **Core stack** | Rust, GPUI, gpui-kit |
| **Brand mascot** | The Bouncy Hash (`#`) Critter (monoline vector style) |
| **Distribution** | Native binaries working on plain-text `.md` files; Apache-2.0, with attribution to Mark Perrott in `NOTICE` |

Vocabulary is defined in [GLOSSARY.md](../GLOSSARY.md). Key decisions are recorded in [docs/adr/](./adr/).

### Changes from v1.1

- The audience is reframed around quickly opening and editing Markdown files. The PKM/vault persona and Obsidian-vault compatibility are removed, and **Vault** is replaced by **Folder**.
- The **Dialect** is "what GitHub renders", and the Highlight command is removed.
- Saving is **explicit**, with a crash-recovery journal. Autosave is opt-in.
- "Lossless" is defined precisely ([ADR-0002](./adr/0002-lossless-save-policy.md)).
- The parser is pulldown-cmark for structure, with tree-sitter for code highlighting only ([ADR-0003](./adr/0003-pulldown-cmark-for-structure.md)).
- The UI uses gpui-kit for the shell and a custom canvas on core GPUI ([ADR-0001](./adr/0001-gpui-kit-shell-custom-canvas.md)).
- The default Ribbon Display Mode is **Compact**.
- The roadmap is restructured around a small **v0.1**.

---

## 1. Product vision

MarkAround is a local, native Markdown editor for macOS and Windows. It opens instantly, edits in a clean rendered view, and never changes bytes the user didn't touch. Electron editors are slow to start and heavy on memory. Fast native text editors make users read raw syntax and hand-align table pipes. MarkAround combines:

1. **Instant startup and 120 fps rendering** with a small memory footprint.
2. **Live Preview**: editing in a rendered view, with raw syntax revealed only at the cursor.
3. **Word-like table editing** that saves as standard GFM pipe tables.
4. **A Word-style Ribbon**, so formatting is easy to discover without slowing keyboard users.

## 2. Users

**Primary: the quick editor.** Someone who double-clicks a `.md` file (a README, a doc, a note someone sent them), wants it open now, edits it, saves it and closes it.

**Secondary: the folder editor.** Someone working with several Markdown files in a folder tree, such as a docs directory or a repo, who wants to browse and switch between them quickly.

Most files these users open belong to other tools and people, often under Git. Unrequested changes to a file are unacceptable.

## 3. Non-functional requirements

| Metric | Budget (v1.0) | How it is enforced |
| --- | --- | --- |
| Cold startup | < 250 ms to an interactive cursor (v0.1.4: about 212 ms to the first window on an Apple Silicon Mac) | Reference hardware, before each release ([measuring on macOS](./measuring-on-macos.md)) |
| Input-to-photon latency | < 8 ms | Reference hardware, before each release |
| Large-file scrolling | 120 fps steady, 50,000 lines / 5 MB | Reference hardware, before each release |
| Idle memory | < 80 MB physical footprint (macOS `footprint`), one Document open (v0.1.4: about 71 MB) | Reference hardware, before each release; growth is a CI gate (headless) |
| Folder responsiveness | Tree stays responsive with 5,000 files | CI gate (headless) |
| Incremental parse and layout | Per-edit and per-frame budgets (defined in Phase 1) | CI gate (headless benchmarks) |
| Binary size | < 100 MB uncompressed (raised from 30 MB to 80 MB for the compiled-in code grammars, 25.6 MB before and 69.9 MB after on Linux x86_64, then to 100 MB for Diagrams, 70.4 MB before and 91.6 MB after) | CI gate |
| Fidelity | Untouched Text is byte-identical on save | CI gate (property and round-trip tests) |

The idle-memory gate is `scripts/budget-memory`: it opens a Document with a fenced block in every highlighted language in the shipped build, on Linux under Xvfb, and fails when its idle `Private_Dirty` memory (pages only the process wrote, so none of the clean file-backed pages, such as code and read-only data, that RSS counts) grows more than 8 MiB past a committed baseline, as the median of 3 launches. The binary is written back to disk first (`sync`): until then its mapped pages are dirty and would count too. The baseline is CI's runner's (about 72 MiB), and a reading outside its bounds fails only under CI, since other machines read differently (about 84 MiB on a Mesa 26.0 desktop). It catches growth, not the 80 MB figure: under software Vulkan (lavapipe) a one-line Document already takes most of the baseline, and every grammar built adds about 3 MiB more. Disabling #75's fix reads +18 MiB.

## 4. Functional requirements

### 4.1 Documents, saving and files

- **Dialect:** CommonMark + GFM (tables, task lists, strikethrough, autolinks), plus GitHub alerts (`> [!NOTE]`), footnotes and math (`$…$`, `$$…$$`). Anything outside the Dialect is kept as literal text and never rewritten.
  - **Front Matter:** a YAML (`---` … `---` or `...`) or TOML (`+++` … `+++`) block at the very start of the file, or right after its BOM, as SKILL.md, Jekyll, Astro and Obsidian files have. Only there: a `---` block anywhere else parses as it always has (a rule, then a paragraph or setext heading). It is not in the Outline, and its bytes are never touched.
- **Lossless save ([ADR-0002](./adr/0002-lossless-save-policy.md)):**
  - Opening and saving with no edits produces an identical file.
  - Line endings, BOM, trailing whitespace and the final newline are preserved.
  - Pressing Enter inserts the file's predominant line ending.
- **Encoding:**
  - UTF-8 with or without a BOM is fully supported.
  - UTF-16 and invalid-UTF-8 files open **read-only** in Source Mode, with an explanatory banner.
  - New files are UTF-8 with LF line endings.
- **Saving:**
  - Explicit `Cmd/Ctrl+S`.
  - A Dirty indicator on the tab.
  - "Save changes?" on close.
  - A crash-recovery journal keeps unsaved work without touching the real file. Opening the file after a crash brings the work back as unsaved changes. If the file changed or was deleted in the meantime, the banner for external changes shows above them.
    - The next launch reopens every Document left with unsaved work, Untitled ones included, as tabs; a file named on the launch is the one shown. It leaves alone the work of another MarkAround still running. If the app ends while reopening the work, the next launch leaves it and says so, and the one after tries again.
  - Autosave as an optional setting is planned, not built.
- **External changes:** a clean Document reloads silently. A Dirty Document shows a non-modal banner above it with *Reload / Keep mine / Compare*, which has no **×**: the user must choose. Its buttons are in the focus order, so Shift+Tab from the Document reaches them. *Compare* shows in a dialog, line by line, how the file and the Document's text differ, with the same two choices; if the file changes again meanwhile, choosing shows the new comparison first.
- **Undo:**
  - Undo history survives saves within a session.
  - An external reload is one undoable step.
  - History is not kept across restarts.
  - Typing is grouped by word and by pauses of about 300 ms.
  - Deleting a word or to a line's edge (the platforms' text keys, section 4.3) is one undo step of its own, never merged with typing or another deletion.
  - Each Cell Edit or Structural Table Edit is one undo step.
  - Each Enter that continues or ends a list or block quote (section 4.3) is one undo step of its own, never merged with the typing after it.

### 4.2 Windows, Folders and opening files

- **Open File** (`Cmd/Ctrl+O`) opens the file the user picks, whatever its extension.
- **Open Folder** (`Cmd/Ctrl+Shift+O`) gives a live-watched file tree. It shows all files except `.git` and `.DS_Store`, but only Markdown files (`.md`, `.markdown`, `.mdown` and `.mkd`, in any case) open in the editor; the Quick Switcher, full-text search, drag-and-drop and links use the same rule.
  - The tree works from the keyboard as the Outline panel does: *Focus File Tree* (`Cmd/Ctrl+Alt+Shift+X`, or the Command Palette) gives it the keyboard, showing it if hidden; Up, Down, Home and End move; Right expands a folder or goes into it, Left collapses it or goes to its parent; `Enter` opens a file or toggles a folder; `Escape` returns to the Document. For assistive technology it is a tree whose active descendant is the keyboard's row.
- **Open Recent** (the File menu) lists the last 12 files and Folders opened, most recent first, across launches, and *Clear Recent* empties it. A Folder's window with no Document open offers the last five. One that is gone is said to be, and dropped from the list. The list is kept on this computer only.
- **Quick Switcher** (`Cmd/Ctrl+P`): fuzzy search over the Folder's Markdown files by name.
- **Command Palette** (`Cmd/Ctrl+Shift+P`): fuzzy search over commands.
- **Full-text search** (`Cmd/Ctrl+Shift+F`): across the Folder's Markdown files, with match previews: the first 200 in all and the first 20 in a file, then a row that opens the file at its next match.
- **OS file open:** if the file is inside a Folder already open in a window, it opens as a tab there. Otherwise it opens as a tab in the window used most recently, whether or not that window has a Folder, as a **Loose Document**. A new window opens only when there is none. The command line and Agents follow the same rule, and several files opened at once share a window.
- Documents open in tabs. A **+** after each Pane's tabs opens an Untitled Document in that Pane, as *New File* (`Cmd/Ctrl+N`) does in the focused one. A middle click on a tab closes it, as its **×** does. *Next Tab* and *Previous Tab* are `Ctrl+Tab` and `Ctrl+Shift+Tab`, and on macOS also `Cmd+Shift+]` and `Cmd+Shift+[`. No shortcut is one macOS keeps for itself.
- **New Window** (the File menu or the Command Palette) opens a window on an Untitled Document. It is then the window used most recently, so the next file opened goes there.
- **Window placement:** the first window of a launch opens where the window last used was: its size, place, state (windowed, maximized or full screen) and display. If that display is gone, or the window would lie off its screen, it opens on the primary display, moved and shrunk to lie wholly in its usable area. With no place kept yet, it opens centred on the primary display, about 80% of each side of the usable area, up to about 1200 × 900. On macOS a window within 2 points of filling the usable area counts as maximized. Later windows cascade from the active one. Wayland compositors place windows themselves, so there only the size and state come back. The place is kept in `window.conf` in the state directory, never in the settings file. A window is never made smaller than 480 × 320 px.
- **Status bar:** each Pane has a slim bar under its Document, in the shell's font, on one line: the Document's name and Dirty state, the caret's line and column, the Pane's View Mode, the line count and the line endings. A narrow Pane cuts the name short first, then the items at the end. A problem (a read-only Document, a failed save) takes a line of its own above, never cut short, and is a status for assistive technology.
- **Notices:** a message in a Pane's status bar or under the window's tabs is a Notice. Each has a **×** that dismisses it, which Shift+Tab from the Document reaches (from anywhere but a nested list item, where Shift+Tab outdents) and which a narrow Pane never cuts off. An informational Notice (recovered changes, a link target not found, a file no longer in the Folder) clears itself about 5 s after it is shown; an error (a failed or refused save, a failed attach or drop) stays until dismissed or resolved, and is an alert for assistive technology. A newer Notice replaces the shown one and restarts its time.
- **Split panes:** the editor area splits into two Panes, side by side (*Split Right*, `Cmd/Ctrl+Alt+Shift+S`) or one above the other (*Split Down*, `Cmd/Ctrl+Alt+Shift+U`), from the View tab, the Command Palette or the shortcut; *Close Split* (`Cmd/Ctrl+Alt+Shift+W`) returns to one Pane, keeping every tab. A divider between them resizes them.
  - Each Pane has its own tabs and active tab. Splitting opens the active Document in the new Pane, which gets focus.
  - A Document can be open in both Panes: one text, undo history and Dirty state, with edits shown live in both, and a View of its own in each (caret, selection, scroll position, View Mode, Focus mode). It is parsed once, whatever the Views (section 3).
  - Clicking in a Pane focuses it. *Focus Other Pane* (`Cmd/Ctrl+Alt+Shift+P`) moves the keyboard there; *Move Tab to Other Pane* (`Cmd/Ctrl+Alt+Shift+V`) moves the active tab, splitting first if needed. Open, the Quick Switcher, the Ribbon and Close Tab act on the focused Pane; opening a Document the other Pane shows adds a View of it here.
  - Files dragged from the OS act on the Pane under the pointer: only it shows the drop caret, dropped images go into its View, and dropped Markdown files open as tabs in it, which gets focus. Pasted image files go into the View that pasted, though focus moved to the other Pane while they were copied.
  - Closing a tab whose Document the other Pane also shows closes only that View, without asking. Closing a Document's last View asks "Save changes?" if it is Dirty. A Pane left without tabs closes.
  - For assistive technology, each Pane is a region named by its place (Left, Right, Top or Bottom pane).
- **Outline panel** (`Cmd/Ctrl+Alt+Shift+G`, the View tab's Outline, or the Command Palette): the focused Pane's active Document's headings as a tree, docked on the right of the window (the Folder tree is on the left), in every View Mode. In a narrow window this panel and the Folder tree get narrower, and then the one asked for last is shown alone, so the Document always keeps at least 320 px; both are back when there is room.
  - Top-level ATX and setext headings only, read from the block index ([ADR-0003](./adr/0003-pulldown-cmark-for-structure.md)); a heading inside a blockquote, list or alert is not listed. Titles show the rendered text: inline markup stripped, links and images as their text, escapes and entities resolved.
  - Indented by level; a skipped level (`#` then `###`) indents one step, not two. Any heading with headings below it collapses and expands its section; a section stays collapsed while its heading's text is edited. Collapsed sections are the Document's, the same in both Panes.
  - It updates as the Document is edited and when it reloads. Typing re-reads only the headings it touches, so it stays within the section 3 budgets on a 50,000-line, 5 MB Document.
  - A click on a heading, or `Enter`, puts the caret of the focused Pane's View at its start, scrolled to the top of that View, and returns the keyboard to it; a View of the Document in the other Pane does not move. The heading whose section holds that View's caret is highlighted and scrolled into view as the caret moves. Focusing the other Pane shows its Document and View.
  - From the keyboard: Up and Down, Home and End move between rows; Left collapses or goes to the parent; Right expands or goes to the first child; Space shows a heading without leaving the panel; Escape returns to the Document. Assistive technology sees a tree of tree items with their levels.
  - Showing the panel is per window and takes the keyboard. The last choice is remembered as the default for new windows. With no Document open the panel is not drawn.

### 4.3 Live Preview engine

- **Syntax reveal:**
  - Inline syntax (`**bold**`, `*italic*`, `~~strike~~`, `` `code` ``, `[label](url)`) renders styled, with delimiters hidden. The delimiters appear when the cursor enters the token or a selection crosses it.
  - Block prefixes (`# `, `> `, `- [ ] `) are hidden or dimmed except on the cursor's line.
- **Block rendering:**
  - Headings H1–H6 at variable heights.
  - Clickable task checkboxes, which toggle the character in the text.
  - Fenced code blocks with a language badge, a copy button and highlighting. Away from the caret both fences are hidden: the opening fence's row becomes the block's header, showing the first word of the info string as a small badge (none without an info string), and the closing fence's row is padding; line heights never change. With the caret or a selection anywhere in the block, both fences show dimmed, so the info string can be edited. Reading Mode always shows the header. Indented code blocks have no fences and no header.
  - Hovering a fenced block shows a **Copy** button on its header row; it and the *Copy Code Block* command (Command Palette, Edit menu) copy the code between the fences exactly as the file has it, line endings included. Copying never moves the caret or changes the Document.
  - A fenced block's code is syntax-highlighted in Live Preview, Reading Mode and Source Mode, when the first word of its info string names one of the compiled-in languages or a common alias (`rs`, `py`, `sh`, `yml`, `c++`, ...), in any case. Indented code blocks and unknown languages stay plain monospace. Each syntax role's colour comes from the Appearance's Theme, with WCAG AA contrast (4.5:1, comments 3:1) on the code block's background. Highlighting never holds up typing: a block is highlighted again only when its own code changes, and only while it is in view; a long block, or the first in a language, is highlighted in the background and drawn plain until done; code over 512 KB stays plain.
  - **Diagrams ([ADR-0005](./adr/0005-native-mermaid-rendering-with-merman.md)):** a fenced block whose info string's first word is `mermaid`, in any case, draws as a picture in Live Preview and Reading Mode, wherever a fenced block can be (lists, quotes). Source Mode shows its text.
    - Away from the caret only the header row and the picture show. With the caret or a selection in the block, its source shows as in any code block with the picture under it, redrawn after a short pause in typing. Clicking the picture puts the caret in the source. Reading Mode never shows the source of a Diagram it can draw.
    - A source that cannot be drawn shows as a code block with a one-line reason under it. While it is being edited, the last picture stays, dimmed.
    - Its colours are the Appearance's Theme, unless the source sets its own theme. It is drawn at its natural size, shrunk to the column's width and never enlarged.
    - A picture wider than the text column shrinks to fit, but never below three quarters of its size, so its labels stay readable; one still too wide is cut off at the block's sides and scrolls sideways as a wide code block does (trackpad, `Shift`+wheel, or the slim scrollbar under it).
    - Only Diagrams in or near view are drawn, off the UI thread and with a time limit; until then the source shows. Typing never waits on one, and one that fails cannot take the app down.
    - *Open Diagram* (the *Open* button beside *Copy*, its menu, the View menu and the Command Palette) shows the Diagram at the caret in a dialog of its own, fitted to it, to zoom (pinch, `Cmd/Ctrl`+wheel, `+` and `-`, its buttons) and pan (drag, wheel, arrow keys); `0` fits it again and `1` shows it at its own size. Only the part in view is drawn, at the screen's pixels, so it stays sharp at any zoom without holding more than a view's worth of pixels.
    - *Copy* copies the source. *Copy Diagram as PNG* (at twice its size) and *Copy Diagram as SVG* are in a menu beside it, the Edit menu and the Command Palette, and act on the Diagram at the caret.
    - In Reading Mode a Find match in a hidden source tints the whole picture. Assistive technology reads a Diagram as an image named by its type, described by its source.
  - Front Matter is drawn as a dimmed code block in its language, highlighted with the YAML or TOML grammar: monospace, both fences always shown dimmed (nothing hides, line heights never change), and a small `YAML` or `TOML` badge after the opening fence, in Live Preview and Reading Mode. The Ribbon treats the caret in it as in a code block, rich paste into it is plain text, and assistive technology sees a code node named "Front matter (YAML)" or "Front matter (TOML)".
  - Blockquotes, alerts and horizontal rules.
  - Reference links and images (`[text][label]`, `[label][]`, `[label]`) are drawn and followed as inline ones, wherever in the Document the label is defined. The first definition of a label counts, and one with none is text, as on GitHub. The definition itself shows as written.
  - Footnotes: a reference (`[^1]`) and the start of its definition (`[^1]:`) are drawn as a raised number in the link colour, or as the label in brackets when it is not a number, until the caret reaches them. The number is the one written, not GitHub's order of first use. As on GitHub, a reference with no definition in the Document is text. Following one, as a link is followed, puts the caret at the footnote's text, and from the definition at its first reference; its tooltip shows the footnote. The context menu has *Go to Footnote* and *Go to Reference*.
  - **Math ([ADR-0006](./adr/0006-native-math-with-ratex-and-katex-fonts.md)):** `$…$` and `$$…$$` are drawn as KaTeX draws them in Live Preview and Reading Mode, in the colour of the text around them. Source Mode shows the source.
    - Math in a line stands in the text as one character, never taller than its row, so line heights don't change. With the caret or a selection in it, its source shows.
    - `$$…$$` on lines of its own is drawn centered in place of its lines. With the caret or a selection there, its source shows with the picture under it, as for a Diagram, redrawn as it is edited. Clicking the picture puts the caret in the source.
    - Math that cannot be drawn, or that uses a character the math fonts lack, shows as its source, dollar signs included; on lines of its own, with a one-line reason under it.
    - Typing and scrolling never wait long on math: what takes longer is drawn in the background, with a time limit, and one that fails cannot take the app down.
    - Not drawn: ```` ```math ```` blocks (they are code blocks) and chemistry (`\ce`).
- **Links:**
  - In Live Preview, a click places the cursor and **Cmd/Ctrl+Click** follows the link, with a tooltip saying so and where the link goes.
  - In Reading Mode, a click follows the link.
  - Relative links to Markdown files open as tabs.
- **Images:**
  - Local relative images render automatically: PNG, JPEG, GIF, WebP, BMP, TIFF, ICO and SVG. A file of another format shows an error chip, whatever decoders GPUI builds in; a file that breaks its decoder fails alone.
  - **Remote images stay blocked** behind a "Load remote images" placeholder until the user allows them, once or always for that file or Folder. There is also a global setting.
  - While any are blocked, a one-row bar above the Document, in each Pane that shows it, offers the same answers: *Load*, *Always for this file*, *Always for this Folder* and *Always*. In a narrow Pane the answers at its end are cut off, never its **×**, which hides the bar for that Document until it is opened again; the images stay blocked and the placeholders still load them. *Block Remote Images* shows the bar again.
  - Images are cached on disk with a size cap.
- **View Modes:** Live Preview (default), Source Mode (`Cmd/Ctrl+E`) and Reading Mode.
- **Soft wrapping:** wrapping is visual only; the file's lines are never changed.
  - Prose (paragraphs, headings, list items, blockquotes, alerts, footnotes) wraps to the text column in every View Mode and Pane. A list item's later visual lines start under its text, not its marker. So does a line right under a list, with no blank line between, in Live Preview and Reading Mode: as on GitHub, it is part of the last item.
  - Live Preview and Reading Mode keep prose to a readable measure (about 80 characters), centred in a wide window. Source Mode uses the full width.
  - Source Mode shows the raw text with its Markdown coloured: syntax characters dimmed, headings, emphasis, links, inline code, math, quotes and alert kinds in their own look, a table's pipes dimmed and its header bold. The colours come from the same pulldown-cmark parse as Live Preview ([ADR-0003](./adr/0003-pulldown-cmark-for-structure.md)). A single block over 64 KB stays plain, apart from its fenced code.
  - Table cells wrap inside their columns (section 4.4). Code blocks don't wrap in Live Preview and Reading Mode: a block with a line wider than the text column scrolls sideways as a whole, as a wide table does: with the trackpad, `Shift`+wheel, the slim scrollbar in its last row, or by following the caret. A fade marks each side that has more. A block's **Wrap** button (shown beside Copy while a line is too wide, or the block wraps) or *Wrap Code Block* wraps it instead, its later visual lines starting under the line's indentation; the same again unwraps it. Each view of a Document keeps its own sideways scroll and wrapped blocks, and they are never saved. A table shown as raw text while a selection reaches across its cells scrolls sideways the same way, keeping its grid's scroll and following the caret. Source Mode wraps every line, code included.
  - Up and Down move by visual line, keeping the caret's x. Home and End go to the start and end of the caret's visual line (a wrapped visual line ends before the space it broke at; one broken inside a word too long for the column ends before its last character, as the offset at the break is drawn at the next visual line's start); `Cmd/Ctrl+Home/End` go to the Document's start and end.
  - The platforms' standard text keys, with Shift extending the selection for the moves. On macOS, `Cmd+Left/Right` go to the start and end of the caret's visual line, as Home and End do; `Cmd+Up/Down` go to the Document's start and end; `Option+Left/Right` move by a word; `Option+Backspace/Delete` delete the previous or next word; `Cmd+Backspace/Delete` delete to the visual line's start or end (at its start or end, they delete a character, joining lines as Backspace and Delete do). On Windows and Linux, `Ctrl+Left/Right` move by a word and `Ctrl+Backspace/Delete` delete the previous or next word. With a selection, every delete key deletes the selection. Each word or line-edge deletion is one undo step of its own (section 4.1). In Live Preview a word or line-edge deletion acts on the text as drawn: the word is found in the drawn text; a token whose drawn text all goes goes whole, its hidden delimiters and a link's destination included; a token partly deleted keeps its hidden delimiters; and revealed delimiters (the caret's token) are deleted as text, but when one goes the token's others go too, so none is left orphaned. Source Mode deletes the raw text. These are caret keys, not commands: they have no Action, menu item or Command Palette entry.
- **Lists and quotes:** in a list item, task item or block quote line, in Live Preview and Source Mode alike (Reading Mode is locked):
  - `Enter` at the end of an item with text starts a new one: the line ending is the Document's, and the new line starts with the same quote markers and indentation, then the same bullet (`-`, `*`, `+`), the next number keeping `.` or `)` (`9.` then `10.`), or an unchecked `- [ ] ` for a task; a quote line gets its `>` markers (`> > `, `> - ` for a list in a quote). The caret lands after the new prefix, which is hidden or dimmed off the caret's line as markers are.
  - `Enter` inside an item's text splits it: the text after the caret, less the spaces just after it, moves to a new item with that prefix. A caret in the prefix splits where the text starts. A selection on one line is replaced (never the prefix); one over several lines gets a plain line break.
  - `Enter` on an empty item (only its marker) leaves the list: a nested item moves out a level, as Outdent does; otherwise the marker goes and the caret starts a new paragraph, in the quote around the list if there is one, with a blank line between (unless there is one already), or the paragraph would belong to the last item as GitHub reads it. An empty quote line loses its innermost `>` in the same way.
  - Ordered lists are never renumbered below the caret: only the caret's line changes ([ADR-0002](./adr/0002-lossless-save-policy.md)).
  - `Shift+Enter` is a plain line break. In a table cell, `Enter` and `Shift+Enter` keep their table behaviour (section 4.4).
  - Whether the caret's line is a list item or quote line comes from pulldown-cmark through the block index ([ADR-0003](./adr/0003-pulldown-cmark-for-structure.md)), at any nesting depth and the same in both View Modes: a list item continues only where one starts on the line; a quote line with no item starting on it continues only its `>` markers (`> 2. not a list` after a paragraph line gets `> `); and a `- ` in a fenced or indented code block, math, an HTML block, a table, a heading (a setext underline included) or Front Matter (section 4.1) is text, so Enter there is a plain line break. A line with no list or quote marker is never looked up, and in a long list only the lines around the caret are parsed, so the lookup costs the same in a 5 MB list as in a short one.
  - `Tab` and `Shift+Tab` with the selection starting on a line where a list item starts run Indent and Outdent (section 4.5). Where they change nothing (off a list, or `Shift+Tab` on a top-level item), `Tab` inserts a tab and `Shift+Tab` moves the keyboard out of the Document, so the controls before it stay reachable. In a table cell they move between cells first.
- **Find and Replace:** each Pane has a **Find Bar** across the top of its Document, with state of its own, for the Pane's active Document.
  - *Find* (`Cmd/Ctrl+F`) opens it, seeded with the selection when that is on one line, and focuses the field. *Find and Replace* (`Cmd+Alt+F` on macOS, `Ctrl+H` on Windows and Linux) opens it with the replace row shown. Both are also in the Edit menu and the Command Palette.
  - `Enter` and `Shift+Enter` in the field go to the next and previous match, as *Find Next* (`Cmd/Ctrl+G`) and *Find Previous* (`Cmd/Ctrl+Shift+G`) do anywhere in the Pane; both wrap. `Enter` in the replace field is *Replace*. `Escape` closes the bar and returns the keyboard to the Document with the current match selected.
  - *Match Case*, *Whole Word* and *Regular Expression* are toggle buttons (`Cmd+Alt+C/W/R` on macOS, where Option alone types a character; `Alt+C/W/R` on Windows and Linux). Whole Word means the match is not next to a Unicode letter, digit or underscore. An invalid regular expression is shown in the field, never as a Notice. An empty match is never a match, and a match never takes the CR of a CRLF.
  - The bar shows "3 of 17", "17 matches" when the selection is not a match, or "No results", and the count is announced to assistive technology. Over 10,000 matches it shows "10,000+", and every match past the 10,000th is still gone to and tinted.
  - Search runs over the raw Markdown in every View Mode. All matches are tinted dimly and the current one strongly, in the Theme's colours, with text contrast kept (WCAG AA). The current match is the selection, so in Live Preview its syntax reveals.
  - In Regex mode the replacement expands `$1`, `$name` and `${name}`, and `$$` is a literal `$`; otherwise it is literal. *Replace* replaces the current match and goes to the next; *Replace All* is one undo step and reports "Replaced N". Both make the Document Dirty and leave every other byte as it was (ADR-0002).
  - A match inside one table cell is replaced as a Cell Edit, escaping any `|` it brings, in every View Mode. A match that spans cells, or takes a structural pipe or a cell's padding, is found but not replaced, and is reported ("2 skipped in tables").
  - Reading Mode is find-only: the replace row is hidden. A read-only Document refuses Replace with its read-only message.
  - Typing never waits on the search: on a large Document it runs in the background after a short pause, and a newer query cancels it. After any edit (typing, Undo, an Agent Edit, a reload) the matches are found again, and a match an edit touched is never shown or replaced. Replace All builds its edit in one pass (section 3).
- **Scrollbar:** a slim vertical scrollbar at the canvas's right edge. Drag the thumb to scroll; click the track to scroll a page.

### 4.4 Table editor

- **Rendering:**
  - Valid GFM tables render as a styled grid.
  - Missing cells render empty.
  - A table is no wider than the text column. Columns shrink in proportion to their content and cells wrap, breaking a word too long for its column (a URL). A table too wide even then scrolls sideways by itself: with the trackpad, `Shift`+wheel, the slim scrollbar under it, or by following the caret. Each view of a Document keeps its own sideways scroll, and it is never saved.
  - `<br>` in a cell is drawn as a line break, and as raw `<br>` in the cell holding the caret.
  - **Overflow Cells** are hidden but kept in the text.
- **Keyboard:**
  - `Tab` / `Shift+Tab` moves between cells. `Tab` in the last cell appends a row.
  - Arrow keys cross cell boundaries. In a cell of several visual lines, Up and Down move through them before changing row.
  - The text keys act within the cell: Home and End (and `Cmd+Left/Right` on macOS) go to the cell's text's start and end, and deleting a word or to the line's edge stops at the cell's text, as a Cell Edit.
  - `Enter` moves down a row. `Shift+Enter` inserts `<br>`; this is configurable.
- **Live Preview inside cells:** bold, links and inline code render inside cells.
- **Structure:** row and column grips, `+` buttons to append, drag to reorder, and rectangular multi-cell selection.
- **Smart paste:** TSV/CSV copied from spreadsheets creates or fills a table.
- **Serialization ([ADR-0002](./adr/0002-lossless-save-policy.md)):**
  - A **Cell Edit** rewrites only its row and keeps that row's pipe style, padding and Overflow Cells.
  - A **Structural Table Edit** rewrites the whole table in padded, rectangular form. It asks for confirmation before dropping any Overflow Cells, quoting their text.
  - A typed `|` is written as `\|`.

### 4.5 Ribbon

- The Ribbon spans the window, above the file tree, the Outline and every Pane's tabs. In a window too narrow for a tab's commands, a button at their end opens them all over the Document, as the Collapsed Ribbon does; KeyTips open them the same way.
- **File menu (Windows, Linux):** with no menu bar, the tab strip starts with a *File* button opening a menu of New File, New Window, Open File, Open Folder, Open Recent, Save, Save As, Close Tab, Settings, About and Quit, each running the same Action as its shortcut. It works from the keyboard (Up, Down, Enter, Escape) and KeyTips open it with `F`.
- **Tabs:**
  - **Home:** Bold, Italic, Strikethrough, Inline Code and Clear Formatting; a heading dropdown; Blockquote; Alert; bulleted, numbered and task lists; Indent and Outdent. With nothing selected, Bold, Italic, Strikethrough and Inline Code act on the word at the caret. At the end of text that has the style, they end it instead: the text keeps it, and what is typed next does not have it.
  - **Insert:** a table grid picker; CSV/TSV to table (it acts on text that is not yet a table, so it cannot live on Table Tools); Link; Image; Horizontal Rule; Footnote; Code Block (with a language picker); Diagram (a type picker, each inserting a short working example); inline and block Math.
  - **View:** View Modes; file tree; Outline; Focus mode; Split pane; Appearance (System, Light or Dark).
  - **Table Tools (Contextual Tab):** insert or delete rows and columns, delete the table, alignment and sorting. It is the last tab, so the tabs before it never move, and no space is kept for it while no table is at the cursor.
- **Alert:** a menu of GitHub's five kinds on the Home tab, each with a KeyTip, and in the Format menu and the Command Palette. It makes the selected lines, or the whole quote at the caret, an alert; changes an alert's kind; and the kind it already has, picked again, makes it a plain quote. Off in a table cell and in code.
- **Ribbon Display Modes:** **Compact (default)**, Classic, Collapsed and Hidden. Hidden takes no height: KeyTips show the tab strip as Collapsed does, a tab's KeyTip opens its commands as an overlay, and the Ribbon hides again when they end (it stays shown while the File menu is open). The mode is chosen from the switcher, the cycling shortcut or a Command Palette entry per mode, and remembered per user.
- **Live state:** buttons show the formatting at the cursor in the same frame. The Ribbon re-renders only when that state changes.
- **Parity:** every Ribbon button dispatches the same GPUI Action as its shortcut, Command Palette entry and menu item. Tooltips show the shortcut. The core commands (Save, Save As, Undo, Redo, the clipboard and Select All) are Actions too, so the Command Palette lists them with their shortcuts and the menus run them.
- **Context menu:** a right click in the Document (Control-click too on macOS), or `Shift+F10` and the Menu key at the caret, opens a menu of Cut, Copy, Paste, Paste as Plain Text and Select All, with the commands for what is there: *Open Link* and *Copy Link Address* on a link, *Copy Code Block* and *Wrap Code Block* in a code block, the Diagram's in a Diagram, and inserting and deleting rows and columns in a table cell. A click outside the selection moves the caret there first. On a Diagram whose source is hidden it is the Diagram's own menu, and the caret stays. What would edit is off, or left out, in Reading Mode and a read-only Document.
- **KeyTips:** `Alt` on Windows, or a configurable shortcut, shows key badges for mouse-free use.

### 4.6 OS integration

- Native text shaping (Core Text, DirectWrite) and IME, including CJK input, macOS press-and-hold accents and the Windows emoji picker.
- Rich HTML paste converts to Markdown as minimal text inserts. `Cmd/Ctrl+Shift+V` pastes plain text. Code, tables and Source Mode always take plain text. On Linux it needs X11: under Wayland, GPUI keeps the clipboard and pastes are plain text.
- Dropping an image copies it to a configurable attachments folder and inserts a link. An image pasted from the clipboard (a screenshot, a browser's Copy Image) is written there too, as `pasted-YYYYMMDD-HHMMSS.png` (BMP and TIFF re-encoded as PNG; PNG, JPEG, GIF and WebP as they are), and linked the same way; it needs a saved Document. When the clipboard also holds text or HTML that says more than the image (a spreadsheet's cells), the text pastes. On macOS GPUI gives no image when the pasteboard also holds text.
- **Appearance:** the app follows the system's light and dark appearance live, in every window: the Document, the Ribbon, tabs, panels, dialogs and status bar together. The user can pick Light or Dark instead (System is the default) from the View tab's Appearance menu, its KeyTips, the View menu or the Command Palette; the choice is remembered per user and applies to every window. MarkAround ships one Theme per Appearance; more themes are later work.
- MarkAround registers as a handler for `.md` files.
- **Settings** (`Cmd/Ctrl+,`, the app menu on macOS, the File menu elsewhere, or the Command Palette) opens the user's settings file, `settings.conf`, as a Document in Source Mode, with a note on each setting. Saving it puts the changes to use at once. The file's own lines and comments are never lost.
- **macOS menu bar:** the app menu, File, Edit, Format, Insert, View, Window and Help. Every item dispatches the Action its shortcut, Ribbon button and Command Palette entry run, so the menus hold no command logic; the Edit menu's items also work in text fields. Window has Minimize (`Cmd+M`) and Zoom.

### 4.7 Accessibility

- **v0.1:**
  - The shell (tabs, tree, Ribbon, dialogs) is accessible through gpui-kit.
  - The canvas exposes the Document text, caret and selection to AccessKit.
  - Every Ribbon command is reachable from the keyboard.
- **v0.2:** per-block roles (heading levels, list items, table cells).
- **Before v1.0:** an audit with VoiceOver, Narrator and NVDA.

### 4.8 Branding

- The **Bouncy Hash Critter** is a rounded, slightly tilted `#` with dot eyes and a small smile.
- **Drawing rules:**
  - Monoline SVG with round caps and joins, and no gradients or shadows.
  - Legible at 16 px and 1024 px.
  - At most 2–3 colours, plus a monochrome variant that adapts to light and dark modes.
- **v0.1** ships a simple monoline `#` glyph icon. The full Critter, empty-state art, the About dialog and the `.icns`/`.ico` pipeline arrive with signed installers.

### 4.9 Agents ([ADR-0004](./adr/0004-agents-through-a-cli-into-the-live-document.md))

An Agent (Claude Code, Codex, Gemini CLI, Cursor and other coding harnesses) works with the Documents open in MarkAround through the `markaround` command-line tool. Edits appear live in the user's window.

- **Commands:**
  - *(no arguments)*: opens MarkAround, or brings its most recently active window to the front (opening a new Untitled Document window only if none is open).
  - `list`: the open Documents, with path, Dirty state and the Active Document. It exits 0 when MarkAround is not running, printing nothing, or `[]` with `--json`.
  - `open <path>...`: opens the paths as OS file open does, starting MarkAround if it is not running. It returns once they are open, so the next command finds them, and reports each path that failed.
  - `read <doc>`: the Document's current text, unsaved changes included, exactly as it is, without a BOM.
  - `edit <doc>`: one Agent Edit. The replacement is given as `--old`/`--new` text (with `--all` to replace every occurrence), or with `--stdin` as JSON: `{"edits": [{"old", "new", "all"}]}`. All the replacements in one call are one Agent Edit: all of them apply, or none do. Every old text is matched against the Document as it was before the call, and the matches must not overlap; a replacement never sees another's new text.
  - `save <doc>`: saves the Document losslessly, as `Cmd/Ctrl+S` does, but never opens a dialog. It fails, with a non-zero exit, on an Untitled Document, a read-only Document, or a file changed on disk since it was loaded.
  - `selection`: the Active Document, its caret and selection as line, column and byte offsets, and the selected text.
  - `skill install`: writes the bundled Agent Skill for this CLI version where the user's harnesses will find it:
    - `~/.claude/skills/markaround` when `~/.claude` exists;
    - `~/.agents/skills/markaround` when another harness's folder exists (`~/.codex`, `~/.gemini`, `~/.cursor`), or when no harness's folder is found.
    - `--target claude|agents` forces one location, and `--project` writes into the current repo instead. It prints what it wrote. `skill uninstall` removes it, and `skill print` writes it to stdout.
- **Addressing:** `<doc>` is a file path in any form, resolved against the CLI's working directory and matched as OS file open matches it; `active`, for the Active Document; or the short id `list` gives an Untitled Document. `./active` is a path. A Document whose path is not UTF-8 is listed with the bad bytes replaced and flagged, and is named as `active`.
- **Output:** plain text by default. Every command takes `--json`, which for `list` and `read` adds whether each Document is read-only, has changed on disk, and its line ending.
- **Agent Edits:**
  - They act only on open Documents. For other files the Agent uses its own tools, or runs `open` first.
  - An Agent Edit changes the buffer, never the file. It makes the Document Dirty and is one undo step, never merged with the user's typing. Nothing is saved unless something asks.
  - It needs no lock. Each old text must occur exactly once, whatever else the user has changed, unless `all` is given. Otherwise the edit fails and reports the match count. An empty old text is allowed only in an empty Document.
  - Line endings: old text matches whatever the Document's line endings are, line breaks in new text take the Document's line ending, and a match that would split a `\r\n` is refused.
  - It touches only the matched bytes, so Untouched Text, and the user's caret and selection elsewhere, are unaffected. An IME composition in progress is committed first.
  - It applies in Reading Mode and shows live there. Undo and Redo work in Reading Mode, so the user can take it back where they saw it.
  - It is refused for a read-only Document (UTF-16 or invalid UTF-8), and while a dialog is open on the Document (Save As, Save changes?).
  - The replaced text gets a tinted background, in every View of the Document, that fades over about 2 s. The tint moves with later edits.
- **Active Document:** the focused Pane's tab in the MarkAround window the user activated most recently, frontmost or not. When that window has no tab, a command for `active` fails rather than choosing another window.
- **Single instance:** a second launch of MarkAround itself, from a double-click, the OS or the command line, hands its paths to the running app and exits. The CLI's `open` uses the same route.
- **Not running:** bare `markaround` and `open` launch the app. `list` reports no Documents. Every other command fails with "MarkAround is not running".
- **Transport and security:**
  - The app listens on a per-user local socket and never on a TCP port. On macOS and Linux the socket is in a directory only the user can open. On Windows a named pipe is named for the user, opened only by the user's account, and closed to remote clients.
  - It is on by default. A setting turns off Agent access: the app then refuses every request except `open` and `focus`, so a second launch and bare `markaround` still work.
  - A socket left behind by a crash is detected and replaced safely.
  - Messages are one JSON object per line, and each request carries a protocol version. The app refuses an incompatible version with a message saying which side to update.
  - `MARKAROUND_SOCKET` names another socket, so development and test runs leave the user's running app alone.
- **Packaging:**
  - The CLI is a small console binary, separate from the app and signed with it. Installers put it on `PATH`; on macOS the app offers *Install Command-Line Tool*.
  - The protocol and CLI crates never depend on GPUI.
- **Later:**
  - `markaround mcp`, a stdio MCP server over the same protocol, for the ChatGPT and Claude desktop apps, which cannot run a shell.
  - `new`, `reveal` and `close`, if users ask for them.

## 5. Technical architecture

- **UI ([ADR-0001](./adr/0001-gpui-kit-shell-custom-canvas.md)):**
  - gpui-kit is pinned to an exact version and upgraded deliberately. It provides windows, tabs, tree, dialogs, palettes and Ribbon widgets.
  - The document canvas is a custom GPUI `Element` that uses only core GPUI APIs. `gpui-kit-markdown-editor` is reference code only.
- **Text:**
  - The buffer is a rope (`ropey`).
  - The file's bytes are the Document. The editor edits text in place and never re-serializes from a tree.
- **Structure ([ADR-0003](./adr/0003-pulldown-cmark-for-structure.md)):**
  - pulldown-cmark provides byte ranges.
  - It reparses from the edited top-level block to the next stable boundary, or the whole text when an edit has no such bound. A property test holds the result to a full parse.
  - tree-sitter highlights code blocks only. The grammars are compiled into the binary; each language's parser and highlight configuration is built only the first time a block in that language is seen.
- **Layout:**
  - Block layout is virtualized over a sum tree of line heights (a Fenwick tree). A line's height is its visual lines (soft wrapping) times its text's height. Off-screen lines use rows estimated from their length; only the lines in view are shaped and measured, so a resize costs the same in a long Document as in a short one. The line at the top of the view holds its place while lines above it change height; while typing, the caret's line does.
  - A two-way `byte offset ↔ visual point` mapping accounts for hidden syntax, for caret movement and hit-testing.
- **Tables:**
  - The text stays the single source of truth.
  - A table range mounts a grid model. Edits update the grid immediately and emit one transactional text patch, which is one undo entry.
- **Ribbon state:** on a selection change, the app queries the block index at the cursor to build an `ActiveFormatFlags` bitmask. The Ribbon re-renders only when the bitmask changes.
- **Background services:**
  - Files are polled for outside changes: the open Documents every second, a Folder window's tree every 2 seconds.
  - Full-text search uses `ignore` + `grep-searcher`.
  - `nucleo` does fuzzy matching.
- **Assets:** SVG icons are embedded through GPUI's `AssetSource`. Platform icon bundles are generated from the master SVG by `scripts/make-icons` and committed; a test fails while they are stale.
- **Workspace crates:**

| Crate | Responsibility | Depends on GPUI? |
| --- | --- | --- |
| `markaround-text` | Buffer, edits, undo, line endings and BOM | No |
| `markaround-syntax` | Dialect parser wrapper, block index | No |
| `markaround-highlight` | Fenced code blocks' syntax highlighting (tree-sitter) | No |
| `markaround-mermaid` | Diagrams: Mermaid source to SVG and pixels (merman, resvg) | No |
| `markaround-math` | Math: TeX to pixels (RaTeX, KaTeX's fonts) | No |
| `markaround-table` | Grid model, row and whole-table serialization | No |
| `markaround-search` | Fuzzy matching, the Folder's file index, full-text search, Find in a Document | No |
| `markaround-html` | Pasted HTML to Markdown | No |
| `markaround-ipc` | The Agent CLI's protocol, socket path and transport (section 4.9) | No |
| `markaround-cli` | The `markaround` command-line tool | No |
| `markaround-icons` | Renders the app icon into the platform icon files | No |
| `markaround-app` | Shell, Ribbon, canvas `Element` | Yes |

- **Testing:**
  - Core crates use `cargo test`, plus property-based round-trip tests for lossless saving.
  - The UI uses gpui-kit's headless test harness, with 100+ scenarios covering the caret, selection, IME and undo around hidden syntax and table boundaries.
- **Licensing:** the project is Apache-2.0 (`LICENSE`), with attribution to Mark Perrott in `NOTICE`. Dependencies are permissive or MPL-2.0 only, with no GPL or AGPL and one exception, the KaTeX fonts (OFL-1.1, [ADR-0006](./adr/0006-native-math-with-ratex-and-katex-fonts.md)), enforced in CI with `cargo-deny`.

## 6. Roadmap

### v0.1: Daily-drivable quick editor

- The Cargo workspace above, with CI on macOS, Windows and Linux, and the headless budget gates.
- Cold start under 250 ms and `.md` file association.
- Tabs, Open Folder (tree only) and Loose Document windows.
- A rope-backed canvas with virtualized scrolling, selection, undo, clipboard and IME.
- **Live Preview** and **Source Mode**.
- Explicit save, the crash-recovery journal, the external-change banner and lossless round-trips.
- A Home-tab Ribbon in Compact mode, with live state.
- Tables render, and switch to raw text editing when the cursor enters them.
- The baseline accessibility listed in section 4.7, and a simple `#` glyph icon.

### v0.2: Table editor

- The grid model, Cell Edit and Structural Table Edit serialization, and Overflow Cell handling.
- Cell navigation, grips, `+` buttons, reordering, multi-cell selection and TSV/CSV smart paste.
- The Table Tools Contextual Tab and the Insert-tab grid picker.
- Per-block accessibility roles.

### v0.3: Ribbon and navigation

- The Insert and View tabs, Reading Mode, Classic and Collapsed display modes, and KeyTips.
- Quick Switcher, Command Palette and full-text Folder search.
- Local images and the remote-image consent flow.

### v1.0: Polish and launch

- HTML-to-Markdown paste, image drag-and-drop, split panes and the Outline panel.
- The full Hash Critter, empty states and the About dialog.
- The accessibility audit, and the release checks on reference hardware.
- Signed and notarized `.dmg`, plus Authenticode-signed `.msi`/`.exe`, with generated `.icns`/`.ico`.
- The Agent CLI and its Agent Skill (section 4.9), and single-instance forwarding of a second launch on Linux and Windows.

## 7. Risks and mitigations

| Risk | Severity | Mitigation |
| --- | --- | --- |
| GPUI is pre-1.0 and changes often; the crates.io release is stale | High | Use GPUI through gpui-kit's pinned snapshot; keep the canvas on core GPUI APIs only; keep the core crates UI-free |
| gpui-kit churn or abandonment | Medium | Only the shell depends on it ([ADR-0001](./adr/0001-gpui-kit-shell-custom-canvas.md)); upgrade deliberately, not weekly |
| Live Preview disagrees with GitHub's rendering | Medium | Use a spec-compliant parser ([ADR-0003](./adr/0003-pulldown-cmark-for-structure.md)); run conformance tests against the CommonMark and GFM spec suites |
| Unrequested changes to users' files | High | ADR-0002; property-based round-trip tests as a CI gate |
| Caret and selection edge cases around hidden syntax and tables | High | A headless scenario suite of 100+ cases |
| Accessibility of the custom canvas | High | Text, caret and selection in v0.1; block roles in v0.2; an audit before v1.0 |
| IME bugs in GPUI (Windows IMM32 composition, candidate placement) | Medium | Track upstream issues; add IME cases to the scenario suite |
| Differences between Windows and macOS | Medium | CI on both platforms from week 1; layout regression tests |

## 8. Out of scope for v1.0

- Mobile apps.
- Plugins and extensions. The Agent CLI (section 4.9) is not one: its command set is fixed, and no third-party code runs in the app.
- Cloud sync and real-time collaboration. Files work with iCloud, Dropbox, OneDrive, Syncthing or Git.
- Vault semantics: wikilinks, backlinks, graph view and canvas.
- Syntax outside the Dialect, such as `==highlight==`, `[[links]]` and `%%comments%%`. It is kept as literal text.
- PDF and DOCX export. v1.0 supports HTML copy and export.
- Linux release packaging.
