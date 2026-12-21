//! The Ribbon's commands as one list, for the Command Palette (PRD 4.5:
//! every Ribbon button dispatches the same Action as its shortcut and its
//! Command Palette entry).
//!
//! `Ribbon::commands` reads the same button tables the Ribbon draws from,
//! and decides on and off as the buttons do, so the palette offers exactly
//! what the Ribbon offers. A new table of buttons is one more line in it;
//! `every_ribbon_button_has_a_palette_entry_in_the_same_state` fails until
//! that line is there.

use super::*;

/// A Ribbon command as the Command Palette lists it.
pub(crate) struct RibbonCommand {
    /// The Ribbon tab it is on.
    pub(crate) tab: &'static str,
    /// The button's name (its tooltip and accessible name).
    pub(crate) label: &'static str,
    /// What its button, shortcut and palette entry dispatch.
    pub(crate) action: Box<dyn Action>,
    /// Whether its button is on now.
    pub(crate) enabled: bool,
}

fn cmd(
    tab: &'static str,
    label: &'static str,
    action: Box<dyn Action>,
    enabled: bool,
) -> RibbonCommand {
    RibbonCommand {
        tab,
        label,
        action,
        enabled,
    }
}

impl Ribbon {
    /// Every Ribbon command, in Ribbon order, each on or off as its button
    /// is now. `convertible`: CSV/TSV to Table has text to convert (the
    /// Ribbon reads that only while its Insert tab shows, so the caller asks
    /// the Editor).
    pub(crate) fn commands(&self, convertible: bool) -> Vec<RibbonCommand> {
        let on = self.enabled;
        let home = FONT_BUTTONS
            .iter()
            .chain(PARAGRAPH_BUTTONS)
            .map(|b| cmd("Home", b.label, (b.action)(), self.home_enabled(b)));
        // The heading dropdown: block commands, off in a table cell.
        let headings = HEADING_LEVELS.map(|l| {
            cmd(
                "Home",
                heading_label(l),
                heading_action(l),
                on && self.table.is_none(),
            )
        });
        let alerts = Alert::ALL.map(|a| {
            cmd(
                "Home",
                alert_command_label(a),
                alert_action(a),
                self.alert_enabled(),
            )
        });
        let tables = [
            cmd("Insert", "Insert Table", Box::new(InsertTable), on),
            cmd(
                "Insert",
                CSV_TO_TABLE.label,
                (CSV_TO_TABLE.action)(),
                on && convertible,
            ),
        ];
        // The rest of the Insert tab, with the code block's and the
        // diagram's lists (their Actions are a block with no language and
        // the first type) after the
        // rule, where the tab shows it.
        let insert = INSERT_GROUPS.iter().flat_map(|g| g.2.iter()).flat_map(|b| {
            let code = (b.id == "insert-rule").then(|| {
                [
                    cmd("Insert", "Insert Code Block", Box::new(InsertCodeBlock), on),
                    cmd("Insert", "Insert Diagram", Box::new(InsertDiagram), on),
                ]
            });
            std::iter::once(cmd("Insert", b.label, (b.action)(), on))
                .chain(code.into_iter().flatten())
        });
        // The View Modes: each runs the Action that leads to it from the
        // current mode, as its button does; the current one does nothing.
        let modes = VIEW_MODES.iter().map(|(_, _, _, mode)| {
            let action: Box<dyn Action> = if *mode == self.mode {
                Box::new(NoAction)
            } else {
                mode_action(self.mode, *mode)
            };
            cmd("View", mode.label(), action, self.has_editor)
        });
        let toggles = [
            // Off in a Loose Document's window: no Folder to show.
            cmd(
                "View",
                "File Tree",
                Box::new(ToggleFileTree),
                self.tree.is_some(),
            ),
            cmd("View", "Outline", Box::new(ToggleOutline), self.has_editor),
            cmd(
                "View",
                "Focus Mode",
                Box::new(ToggleFocusMode),
                self.has_editor,
            ),
            cmd(
                "View",
                "Split Right",
                pane_action("split-right"),
                self.has_editor,
            ),
            cmd(
                "View",
                "Split Down",
                pane_action("split-down"),
                self.has_editor,
            ),
            cmd(
                "View",
                "Close Split",
                pane_action("close-split"),
                self.split,
            ),
        ];
        // The Appearance dropdown: always on.
        let appearance =
            AppearanceSetting::ALL.map(|a| cmd("View", a.command_label(), a.action(), true));
        let table = TABLE_GROUPS.iter().flat_map(|g| g.2.iter()).map(|b| {
            let enabled = on && self.table.is_some_and(|t| (b.enabled)(&t));
            cmd("Table Tools", b.label, (b.action)(), enabled)
        });
        home.chain(headings)
            .chain(alerts)
            .chain(tables)
            .chain(insert)
            .chain(modes)
            .chain(toggles)
            .chain(appearance)
            .chain(table)
            .collect()
    }
}

impl Ribbon {
    /// The Ribbon's own commands, which are not buttons in a tab: the next
    /// Display Mode and KeyTips, each with its shortcut; and each Display
    /// Mode by name, as the switcher's menu has them (the way back from
    /// Hidden without KeyTips). Always on.
    pub(crate) fn options(&self) -> Vec<RibbonCommand> {
        let mut all = vec![
            cmd(
                "Ribbon",
                "Next Ribbon Display Mode",
                Box::new(CycleRibbonDisplayMode),
                true,
            ),
            cmd("Ribbon", "Show KeyTips", Box::new(ShowKeyTips), true),
        ];
        all.extend(DisplayMode::ALL.map(|m| cmd("Ribbon", m.command_label(), m.action(), true)));
        all
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Ribbon, RibbonTab};
    use crate::live::ViewMode;

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Role, TestAppContext};

    /// Every Ribbon tab. The match stops compiling when a tab is added, so
    /// the parity test below cannot miss one.
    fn every_tab() -> [RibbonTab; 4] {
        let all = [
            RibbonTab::Home,
            RibbonTab::Insert,
            RibbonTab::View,
            RibbonTab::Table,
        ];
        for t in all {
            match t {
                RibbonTab::Home | RibbonTab::Insert | RibbonTab::View | RibbonTab::Table => {}
            }
        }
        all
    }

    /// Every button the Ribbon draws, on every tab, has a palette command of
    /// the same name that is on exactly when the button is: outside a
    /// table, in one, read-only, in each View Mode (Reading Mode turns the
    /// edit commands off), and in a Folder's window and a Loose Document's
    /// (which has no File Tree). The heading dropdown is one button for
    /// seven commands, checked by name.
    #[gpui_kit::test]
    fn every_ribbon_button_has_a_palette_entry_in_the_same_state(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let doc = "para\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        crate::ribbon::init_for_tests(cx);
        crate::ribbon::bind_keys_for_tests(cx);
        let mut checked = std::collections::BTreeSet::new();
        // A Document opens in one window only: one each.
        for (name, folder) in [("a.md", None), ("b.md", Some(d.path().to_path_buf()))] {
            let path = d.path().join(name);
            std::fs::write(&path, doc).unwrap();
            check_window(cx, folder, path, doc, &mut checked);
        }
    }

    fn check_window(
        cx: &mut TestAppContext,
        folder: Option<std::path::PathBuf>,
        path: std::path::PathBuf,
        doc: &str,
        checked: &mut std::collections::BTreeSet<String>,
    ) {
        let loose = folder.is_none();
        let (ws, mut vcx) = crate::test_support::open_workspace(cx, folder, vec![path]);
        let (ribbon, editor) = ws.read_with(&vcx, |ws, _| {
            (ws.ribbon().clone(), ws.active_editor().cloned().unwrap())
        });
        let in_table = doc.find("1 |").unwrap() + 1;
        let states = [
            (2, false, ViewMode::Live),
            (in_table, false, ViewMode::Live),
            (in_table, true, ViewMode::Live),
            (2, false, ViewMode::Source),
            (in_table, false, ViewMode::Reading),
            (2, false, ViewMode::Reading),
        ];
        let mut seen_reading = false;
        for (caret, read_only, mode) in states {
            editor.update(&mut vcx, |e, cx| {
                e.set_view_mode(mode);
                e.move_to(caret, false, false);
                e.read_only = read_only.then(|| "test".to_string());
                cx.notify();
            });
            vcx.run_until_parked();
            for tab in every_tab() {
                ribbon.update(&mut vcx, |r, cx| r.show_tab(tab, cx));
                if ribbon.read_with(&vcx, |r, _| r.tab()) != tab {
                    continue; // no Table Tools outside a table
                }
                vcx.run_until_parked();
                let convertible = editor.update(&mut vcx, |e, _| e.can_convert_to_table());
                let commands = ribbon.read_with(&vcx, |r: &Ribbon, _| r.commands(convertible));
                let buttons = vcx.update(|window, _| {
                    window
                        .within("ribbon-tab")
                        .find_all_by_role(Role::Button)
                        .into_iter()
                        .map(|b| (b.label().unwrap_or_default().to_string(), b.disabled()))
                        .collect::<Vec<_>>()
                });
                assert!(buttons.len() > 1, "{tab:?}: the Ribbon's buttons are seen");
                for (label, disabled) in buttons {
                    let disabled = disabled.unwrap_or(false);
                    if label.starts_with("Appearance") {
                        for a in crate::appearance::AppearanceSetting::ALL {
                            let c = commands.iter().find(|c| c.label == a.command_label());
                            assert!(c.is_some_and(|c| c.enabled), "{}", a.command_label());
                        }
                        continue;
                    }
                    if label.starts_with("Heading level") {
                        for l in super::HEADING_LEVELS {
                            let c = commands
                                .iter()
                                .find(|c| c.label == super::heading_label(l))
                                .unwrap();
                            assert_eq!(c.enabled, !disabled, "{}", c.label);
                        }
                        continue;
                    }
                    if label == "Alert" {
                        for a in super::Alert::ALL {
                            let name = super::alert_command_label(a);
                            let c = commands.iter().find(|c| c.label == name).unwrap();
                            assert_eq!(c.enabled, !disabled, "{name}");
                        }
                        continue;
                    }
                    let Some(c) = commands.iter().find(|c| c.label == label) else {
                        panic!("{tab:?}: the Ribbon's {label:?} has no palette command");
                    };
                    let at = format!("{label} at {caret}, {mode:?}, loose {loose} ({tab:?})");
                    assert_eq!(c.enabled, !disabled, "{at}");
                    if mode == ViewMode::Reading && label == "Link" {
                        assert!(!c.enabled, "{at}: Reading Mode turns editing off");
                        seen_reading = true;
                    }
                    checked.insert(label);
                }
            }
            // A View Mode entry runs what its button runs; the current
            // one runs nothing.
            let commands = ribbon.read_with(&vcx, |r: &Ribbon, _| r.commands(false));
            for (_, _, _, to) in super::VIEW_MODES {
                let label = to.label();
                let c = commands.iter().find(|c| c.label == label).unwrap();
                if *to == mode {
                    assert!(gpui_kit::is_no_action(&*c.action), "{label}");
                } else {
                    let want = super::mode_action(mode, *to);
                    assert_eq!(c.action.name(), want.name(), "{label} from {mode:?}");
                }
            }
        }
        assert!(seen_reading);
        let all = ribbon.read_with(&vcx, |r, _| r.commands(false));
        let tree = all.iter().find(|c| c.label == "File Tree").unwrap();
        assert_eq!(tree.enabled, !loose, "the File Tree needs a Folder");
        // Every palette command was seen as a button (or heading entry).
        for c in &all {
            assert!(
                checked.contains(c.label)
                    || c.label.starts_with("Heading")
                    || c.label.starts_with("Appearance")
                    || c.label.starts_with("Alert: ")
                    || c.label == "Paragraph",
                "{} is not on the Ribbon",
                c.label
            );
        }
        // Home, headings, alerts, Insert, View (with the Appearance's three),
        // Table Tools.
        assert_eq!(all.len(), 11 + 7 + 5 + 10 + 9 + 3 + 12);
    }
}
