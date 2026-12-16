# MarkAround

A fast native editor for opening and editing Markdown files, alone or a few at a time within a folder. The file on disk is plain Markdown and is the only record of the content.

## Documents

**Document**:
A single Markdown file opened for editing. Its text is exactly the file's bytes; MarkAround adds nothing to the file. A Markdown file is one whose extension is `.md`, `.markdown`, `.mdown` or `.mkd`, in any case. Only Markdown files open from the Folder tree, Quick Switcher, Folder search, drops and links; a file the user opens by name opens whatever its extension.
_Avoid_: Note, page, file (when meaning the open thing being edited)

**Dialect**:
The Markdown syntax MarkAround understands and renders, defined as "what GitHub renders": CommonMark, GitHub Flavored Markdown, alerts (`> [!NOTE]`), footnotes, math, and Diagrams, plus Front Matter at the Document's start. Anything outside the Dialect is kept as literal text, never rewritten.
_Avoid_: Flavor, syntax mode

**Front Matter**:
A YAML (`---` … `---`) or TOML (`+++` … `+++`) block at the very start of a Document, or right after its BOM, holding metadata for other tools. It is part of the Dialect only there, is drawn as a dimmed code block, and is not in the Outline.
_Avoid_: Metadata block, header, preamble, properties

**Diagram**:
A fenced code block whose info string's first word is `mermaid`, in any case. In Live Preview and Reading Mode it is drawn as the picture its Mermaid source describes. Its source is the only thing saved; the picture is drawn fresh and never stored. A source that cannot be drawn shows as code with the reason beside it.
_Avoid_: Chart, graph, figure, Mermaid block

**Dirty**:
A Document with edits that have not been saved to its file. Content only reaches disk when the user saves.
_Avoid_: Modified, unsaved (as a state name)

**Folder**:
A directory the user has opened in a window, so its Markdown files can be browsed and switched between. A Folder holds no settings or metadata of its own.
_Avoid_: Vault, workspace, project

**Untitled Document**:
A Document with no file yet, made by New File. It is called `Untitled.md` wherever it is named (its tab, the window title, the status bar), the name Save suggests.
_Avoid_: New document, unsaved file, "Untitled" without the extension

**Loose Document**:
A Document outside its window's Folder, or in a window with no Folder. It can share a window with other Documents, including a Folder's.
_Avoid_: Standalone file, single-file mode

**Outline**:
A Document's headings, as the Outline panel shows them: a collapsible tree beside the Document, for finding and jumping to a section.
_Avoid_: Table of contents, TOC, navigator

**Untouched Text**:
Every part of a Document the user has not edited since it was opened. Saving must reproduce Untouched Text byte for byte.
_Avoid_: Unchanged region, original text

**Pane**:
One of the two areas a window's editor area is split into, side by side or one above the other. Each Pane has its own tabs and active tab; one Pane at a time is focused, and Open, the Quick Switcher and the Ribbon act on it.
_Avoid_: Group, split (for the area)

**View**:
One Pane's presentation of a Document: its caret, selection, scroll position, View Mode and Focus mode. A Document open in both Panes has two Views but one text, one undo history and one Dirty state.
_Avoid_: Editor (for one Pane's state), cursor set

**Find Bar**:
The bar across the top of a Pane's Document that finds text in the raw Markdown of that Pane's active Document and replaces it. Each Pane has its own, with its own query and toggles; Reading Mode shows it without its replace row.
_Avoid_: Search (that is Folder search), find panel, find widget

**Active Document**:
The Document in the focused Pane of the MarkAround window the user activated most recently, whether or not MarkAround is frontmost: the one the user was last looking at, and the one an Agent means when it says "active".
_Avoid_: Current document, focused file

**Notice**:
A one-line message MarkAround shows the user: in a Pane's status bar about its Document, or under the window's tabs. A Notice is informational, and clears itself after a few seconds, or an error, which stays until dismissed or resolved. Either can be dismissed with its **×**. The external-change banner and the remote images bar are not Notices: they ask a question.
_Avoid_: Toast, status message, alert (an alert is what assistive technology hears for an error)

## View Modes

**View Mode**:
How a Document is presented for editing. A Document is always in exactly one View Mode: Live Preview, Source Mode, or Reading Mode.

**Live Preview**:
The default View Mode. It shows the Document rendered, and reveals raw Markdown syntax only where the cursor or selection is.
_Avoid_: WYSIWYG, rich mode, hybrid mode

**Source Mode**:
A View Mode showing the Document's raw Markdown text with syntax highlighting.
_Avoid_: Raw mode, code view

**Reading Mode**:
A View Mode showing the Document fully rendered, with typing locked; Undo and Redo still work.
_Avoid_: Preview, view-only mode

## Appearance

**Appearance**:
Whether MarkAround is drawn Light or Dark. It follows the system's appearance unless the user picks Light or Dark, which applies to every window.
_Avoid_: Theme (a Theme is a set of colours for an Appearance; MarkAround ships one per Appearance), color scheme, night mode

## Tables

**Cell Edit**:
A change to the text inside one table cell. A Cell Edit rewrites only that cell's row.

**Structural Table Edit**:
A change to a table's shape or column alignment: adding, deleting or moving a row or column, or changing alignment. A Structural Table Edit rewrites the whole table in padded form.
_Avoid_: Table reformat

**Overflow Cell**:
A cell in a table row beyond the header's column count. GFM hides it from rendering, but it remains part of the Document's text and is never dropped without the user confirming.
_Avoid_: Extra cell, hidden cell

## Ribbon

**Ribbon**:
The tabbed command bar docked at the top of the window. Every Ribbon command is also reachable from the keyboard.
_Avoid_: Toolbar, menu bar

**Ribbon Display Mode**:
How much of the Ribbon is shown: Compact (one row, the default), Classic (full labelled groups), Collapsed (tab strip only, opening as an overlay), or Hidden (nothing until KeyTips show the tab strip). Chosen per user.

**Contextual Tab**:
A Ribbon tab that appears only while the cursor is in a particular kind of content. Table Tools is the first one.

## Agents

**Agent**:
A program, usually an AI coding assistant, that lists, opens, reads, changes and saves open Documents on the user's behalf through MarkAround's command line. An Agent sees each Document's current text, including unsaved changes.
_Avoid_: Bot, AI, assistant, harness (the harness is what runs the Agent)

**Agent Edit**:
One change an Agent makes to an open Document: one or more pieces of exact text, each replaced with new text, all applied together or not at all. It changes the Document as typing would, making it Dirty as one undo step of its own, and it can be undone even in Reading Mode. It never reaches disk unless the Agent or the user saves, and is briefly highlighted where it lands.
_Avoid_: Patch, external change (that is a change made to the file on disk)
