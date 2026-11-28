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
        let insert = [
            cmd("Insert", "Insert Table", Box::new(InsertTable), on),
            cmd(
                "Insert",
                CSV_TO_TABLE.label,
                (CSV_TO_TABLE.action)(),
                on && convertible,
            ),
        ];
        let table = TABLE_GROUPS.iter().flat_map(|g| g.2.iter()).map(|b| {
            let enabled = on && self.table.is_some_and(|t| (b.enabled)(&t));
            cmd("Table Tools", b.label, (b.action)(), enabled)
        });
        home.chain(headings).chain(insert).chain(table).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Ribbon, RibbonTab};
    use crate::workspace::Workspace;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Entity, Role, TestAppContext, VisualTestContext};

    /// Every Ribbon tab. The match stops compiling when a tab is added, so
    /// the parity test below cannot miss one.
    fn every_tab() -> [RibbonTab; 3] {
        let all = [RibbonTab::Home, RibbonTab::Insert, RibbonTab::Table];
        for t in all {
            match t {
                RibbonTab::Home | RibbonTab::Insert | RibbonTab::Table => {}
            }
        }
        all
    }

    /// Every button the Ribbon draws, on every tab, has a palette command of
    /// the same name that is on exactly when the button is: outside a
    /// table, in one, and with no Document. The heading dropdown is one
    /// button for seven commands, checked by name.
    #[gpui_kit::test]
    fn every_ribbon_button_has_a_palette_entry_in_the_same_state(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let doc = "para\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let path = d.path().join("a.md");
        std::fs::write(&path, doc).unwrap();
        crate::ribbon::init_for_tests(cx);
        crate::ribbon::bind_keys_for_tests(cx);
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let w = cx.add_window(move |window, cx| {
            let ws = cx.new(|cx| Workspace::new(None, vec![path], window, cx));
            *keep.borrow_mut() = Some(ws.clone());
            gpui_kit::base::Root::new(ws, window, cx)
        });
        let ws: Entity<Workspace> = slot.borrow().clone().unwrap();
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        vcx.run_until_parked();
        let (ribbon, editor) = ws.read_with(&vcx, |ws, _| {
            (ws.ribbon().clone(), ws.active_editor().cloned().unwrap())
        });
        let mut checked = std::collections::BTreeSet::new();
        let in_table = doc.find("1 |").unwrap() + 1;
        for (caret, read_only) in [(2, false), (in_table, false), (in_table, true)] {
            editor.update(&mut vcx, |e, cx| {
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
                    let Some(c) = commands.iter().find(|c| c.label == label) else {
                        panic!("{tab:?}: the Ribbon's {label:?} has no palette command");
                    };
                    assert_eq!(c.enabled, !disabled, "{label} at {caret} ({tab:?})");
                    checked.insert(label);
                }
            }
        }
        // Every palette command was seen as a button (or heading entry).
        let all = ribbon.read_with(&vcx, |r, _| r.commands(false));
        for c in &all {
            assert!(
                checked.contains(c.label)
                    || c.label.starts_with("Heading")
                    || c.label == "Paragraph",
                "{} is not on the Ribbon",
                c.label
            );
        }
        assert_eq!(all.len(), 11 + 7 + 2 + 12);
    }
}
