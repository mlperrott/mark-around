//! The Ribbon's buttons: each one's label, icon and Action, by group.

use super::*;

pub(crate) fn heading_action(level: u8) -> Box<dyn Action> {
    match level {
        1 => Box::new(Heading1),
        2 => Box::new(Heading2),
        3 => Box::new(Heading3),
        4 => Box::new(Heading4),
        5 => Box::new(Heading5),
        6 => Box::new(Heading6),
        _ => Box::new(Paragraph),
    }
}

pub(crate) fn heading_label(level: u8) -> &'static str {
    match level {
        1 => "Heading 1",
        2 => "Heading 2",
        3 => "Heading 3",
        4 => "Heading 4",
        5 => "Heading 5",
        6 => "Heading 6",
        _ => "Paragraph",
    }
}

pub(crate) fn alert_action(kind: Alert) -> Box<dyn Action> {
    match kind {
        Alert::Note => Box::new(AlertNote),
        Alert::Tip => Box::new(AlertTip),
        Alert::Important => Box::new(AlertImportant),
        Alert::Warning => Box::new(AlertWarning),
        Alert::Caution => Box::new(AlertCaution),
    }
}

/// An alert kind's name in the Alert menu.
pub(crate) fn alert_label(kind: Alert) -> &'static str {
    match kind {
        Alert::Note => "Note",
        Alert::Tip => "Tip",
        Alert::Important => "Important",
        Alert::Warning => "Warning",
        Alert::Caution => "Caution",
    }
}

/// Its name in the Command Palette, where no menu says what it is.
pub(crate) fn alert_command_label(kind: Alert) -> &'static str {
    match kind {
        Alert::Note => "Alert: Note",
        Alert::Tip => "Alert: Tip",
        Alert::Important => "Alert: Important",
        Alert::Warning => "Alert: Warning",
        Alert::Caution => "Alert: Caution",
    }
}

/// One Table Tools button: its Action is the one its shortcut runs.
pub(crate) struct TableButton {
    pub(super) id: &'static str,
    pub(super) icon: assets::IconName,
    /// The icon is drawn turned a quarter turn clockwise.
    pub(super) turned: bool,
    pub(crate) label: &'static str,
    pub(crate) action: fn() -> Box<dyn Action>,
    pub(crate) enabled: fn(&TableState) -> bool,
    /// Shown pressed when this returns `Some(true)`.
    pub(super) active: fn(&TableState) -> Option<bool>,
}

const fn tb(
    id: &'static str,
    icon: assets::IconName,
    label: &'static str,
    action: fn() -> Box<dyn Action>,
    enabled: fn(&TableState) -> bool,
    active: fn(&TableState) -> Option<bool>,
) -> TableButton {
    TableButton {
        id,
        icon,
        turned: false,
        label,
        action,
        enabled,
        active,
    }
}

impl TableButton {
    /// This button with its icon turned a quarter turn.
    const fn turned(self) -> Self {
        TableButton {
            turned: true,
            ..self
        }
    }
}

/// The View tab's Split Right and Split Down icons, which no Table Tools
/// command shares.
pub(super) const SPLIT_RIGHT_ICON: assets::IconName = assets::IconName::Columns2;
pub(super) const SPLIT_DOWN_ICON: assets::IconName = assets::IconName::Rows2;

/// The Insert tab's CSV/TSV to Table button: the selection, or the
/// paragraph at the caret, as a table. On only when that text is tabular.
pub(crate) const CSV_TO_TABLE: TableButton = tb(
    "csv-to-table",
    assets::IconName::FileSpreadsheet,
    "CSV or TSV to Table",
    || Box::new(CsvToTable),
    |_| true,
    |_| None,
);

/// An Insert tab button: its Action is the one its shortcut runs.
pub(crate) struct CommandButton {
    pub(super) id: &'static str,
    pub(super) icon: assets::IconName,
    pub(crate) label: &'static str,
    pub(crate) action: fn() -> Box<dyn Action>,
}

const fn cb(
    id: &'static str,
    icon: assets::IconName,
    label: &'static str,
    action: fn() -> Box<dyn Action>,
) -> CommandButton {
    CommandButton {
        id,
        icon,
        label,
        action,
    }
}

/// The Insert tab's groups after Tables, in order: (group id, label,
/// buttons). The Blocks group also holds the code block's language list.
pub(crate) const INSERT_GROUPS: &[(&str, &str, &[CommandButton])] = &[
    (
        "links",
        "Links",
        &[
            cb("insert-link", assets::IconName::Link, "Link", || {
                Box::new(InsertLink)
            }),
            cb("insert-image", assets::IconName::Image, "Image", || {
                Box::new(InsertImage)
            }),
        ],
    ),
    (
        "blocks",
        "Blocks",
        &[
            cb(
                "insert-rule",
                assets::IconName::SeparatorHorizontal,
                "Horizontal Rule",
                || Box::new(InsertRule),
            ),
            cb(
                "insert-math-block",
                assets::IconName::Sigma,
                "Math Block",
                || Box::new(InsertMathBlock),
            ),
        ],
    ),
    (
        "notes",
        "Inline",
        &[
            cb(
                "insert-inline-math",
                assets::IconName::DollarSign,
                "Inline Math",
                || Box::new(InsertInlineMath),
            ),
            cb(
                "insert-footnote",
                assets::IconName::Superscript,
                "Footnote",
                || Box::new(InsertFootnote),
            ),
        ],
    ),
];

/// The View Modes, in the View tab's order: (id, the button's text, icon,
/// mode). Elsewhere a mode goes by its full name (`ViewMode::label`).
pub(super) const VIEW_MODES: &[(&str, &str, assets::IconName, ViewMode)] = &[
    (
        "mode-live",
        "Live Preview",
        assets::IconName::FilePenLine,
        ViewMode::Live,
    ),
    (
        "mode-source",
        "Source",
        assets::IconName::CodeXml,
        ViewMode::Source,
    ),
    (
        "mode-reading",
        "Reading",
        assets::IconName::BookOpen,
        ViewMode::Reading,
    ),
];

/// The Action of a split pane button, by its id (`Ribbon::view_panes`).
pub(super) fn pane_action(id: &str) -> Box<dyn Action> {
    match id {
        "split-right" => Box::new(crate::workspace::SplitRight),
        "split-down" => Box::new(crate::workspace::SplitDown),
        "close-split" => Box::new(crate::workspace::CloseSplit),
        _ => Box::new(NoAction),
    }
}

/// The shortcut Action that goes from View Mode `from` to `to`: Source
/// Mode's toggle or Reading Mode's, which both lead back to Live Preview.
pub(super) fn mode_action(from: ViewMode, to: ViewMode) -> Box<dyn Action> {
    match (from, to) {
        (_, ViewMode::Source) | (ViewMode::Source, ViewMode::Live) => Box::new(ToggleSourceMode),
        _ => Box::new(ToggleReadingMode),
    }
}

/// The Table Tools tab's groups, in order: (group id, label, buttons).
pub(crate) const TABLE_GROUPS: &[(&str, &str, &[TableButton])] = &[
    (
        "rows",
        "Rows",
        &[
            tb(
                "row-above",
                assets::IconName::BetweenHorizontalStart,
                "Insert Row Above",
                || Box::new(InsertRowAbove),
                |_| true,
                |_| None,
            ),
            tb(
                "row-below",
                assets::IconName::BetweenHorizontalEnd,
                "Insert Row Below",
                || Box::new(InsertRowBelow),
                |_| true,
                |_| None,
            ),
            tb(
                "row-delete",
                assets::IconName::ListX,
                "Delete Row",
                || Box::new(DeleteRow),
                |t| t.can_delete_rows,
                |_| None,
            ),
        ],
    ),
    (
        "columns",
        "Columns",
        &[
            tb(
                "col-left",
                assets::IconName::BetweenVerticalStart,
                "Insert Column Left",
                || Box::new(InsertColumnLeft),
                |_| true,
                |_| None,
            ),
            tb(
                "col-right",
                assets::IconName::BetweenVerticalEnd,
                "Insert Column Right",
                || Box::new(InsertColumnRight),
                |_| true,
                |_| None,
            ),
            tb(
                "col-delete",
                assets::IconName::ListX,
                "Delete Column",
                || Box::new(DeleteColumn),
                |t| t.can_delete_cols,
                |_| None,
            )
            // Delete Row's rows turned into columns.
            .turned(),
        ],
    ),
    (
        "align",
        "Alignment",
        &[
            tb(
                "align-left",
                assets::IconName::TextAlignStart,
                "Align Left",
                || Box::new(AlignColumnLeft),
                |_| true,
                |t| Some(t.align == Some(Align::Left)),
            ),
            tb(
                "align-center",
                assets::IconName::TextAlignCenter,
                "Align Center",
                || Box::new(AlignColumnCenter),
                |_| true,
                |t| Some(t.align == Some(Align::Center)),
            ),
            tb(
                "align-right",
                assets::IconName::TextAlignEnd,
                "Align Right",
                || Box::new(AlignColumnRight),
                |_| true,
                |t| Some(t.align == Some(Align::Right)),
            ),
        ],
    ),
    (
        "sort",
        "Sort",
        &[
            tb(
                "sort-up",
                assets::IconName::ArrowDownAZ,
                "Sort Ascending",
                || Box::new(SortAscending),
                |t| t.rows > 2,
                |_| None,
            ),
            tb(
                "sort-down",
                assets::IconName::ArrowDownZA,
                "Sort Descending",
                || Box::new(SortDescending),
                |t| t.rows > 2,
                |_| None,
            ),
        ],
    ),
    (
        "table",
        "Table",
        &[tb(
            "table-delete",
            assets::IconName::Trash,
            "Delete Table",
            || Box::new(DeleteTable),
            |_| true,
            |_| None,
        )],
    ),
];

/// One Home-tab button: its Action is the one its shortcut runs.
pub(crate) struct HomeButton {
    pub(super) id: &'static str,
    pub(super) icon: assets::IconName,
    pub(crate) label: &'static str,
    pub(crate) action: fn() -> Box<dyn Action>,
    /// Shown pressed when this returns `Some(true)`; `None` for a plain button.
    pub(super) active: fn(F) -> Option<bool>,
    /// A block command, off in a table cell.
    pub(super) block: bool,
}

const fn home(
    id: &'static str,
    icon: assets::IconName,
    label: &'static str,
    action: fn() -> Box<dyn Action>,
    active: fn(F) -> Option<bool>,
) -> HomeButton {
    HomeButton {
        id,
        icon,
        label,
        action,
        active,
        block: false,
    }
}

/// A block command's button (see `HomeButton::block`).
const fn block(b: HomeButton) -> HomeButton {
    HomeButton { block: true, ..b }
}

/// The Font group, in order.
pub(crate) const FONT_BUTTONS: &[HomeButton] = &[
    home(
        "bold",
        assets::IconName::Bold,
        "Bold",
        || Box::new(Bold),
        |f| Some(f.contains(F::BOLD)),
    ),
    home(
        "italic",
        assets::IconName::Italic,
        "Italic",
        || Box::new(Italic),
        |f| Some(f.contains(F::ITALIC)),
    ),
    home(
        "strike",
        assets::IconName::Strikethrough,
        "Strikethrough",
        || Box::new(Strikethrough),
        |f| Some(f.contains(F::STRIKETHROUGH)),
    ),
    home(
        "code",
        assets::IconName::Code,
        "Inline Code",
        || Box::new(InlineCode),
        |f| Some(f.contains(F::CODE)),
    ),
    home(
        "clear",
        assets::IconName::RemoveFormatting,
        "Clear Formatting",
        || Box::new(ClearFormatting),
        |_| None,
    ),
];

/// The Paragraph group after the heading dropdown, then the Lists group, in
/// order. The Alert menu follows Blockquote.
pub(crate) const PARAGRAPH_BUTTONS: &[HomeButton] = &[
    block(home(
        "quote",
        assets::IconName::TextQuote,
        "Blockquote",
        || Box::new(Blockquote),
        |f| Some(f.contains(F::BLOCKQUOTE)),
    )),
    block(home(
        "bullets",
        assets::IconName::List,
        "Bulleted List",
        || Box::new(BulletedList),
        |f| Some(f.contains(F::BULLETED_LIST) && !f.contains(F::TASK_LIST)),
    )),
    block(home(
        "numbers",
        assets::IconName::ListOrdered,
        "Numbered List",
        || Box::new(NumberedList),
        |f| Some(f.contains(F::NUMBERED_LIST) && !f.contains(F::TASK_LIST)),
    )),
    block(home(
        "tasks",
        assets::IconName::ListTodo,
        "Task List",
        || Box::new(TaskList),
        |f| Some(f.contains(F::TASK_LIST)),
    )),
    block(home(
        "outdent",
        assets::IconName::ListIndentDecrease,
        "Outdent",
        || Box::new(Outdent),
        |_| None,
    )),
    block(home(
        "indent",
        assets::IconName::ListIndentIncrease,
        "Indent",
        || Box::new(Indent),
        |_| None,
    )),
];

/// The heading dropdown's entries, in order: Paragraph, then Heading 1-6.
pub(crate) const HEADING_LEVELS: std::ops::RangeInclusive<u8> = 0..=6;
