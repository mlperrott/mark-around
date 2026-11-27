//! MarkAround app shell. Source Mode editor (v0.1 step): typing, caret,
//! selection, undo/redo, clipboard, explicit save and crash-recovery journal.

use gpui_kit::*;
use markaround_text::journal::Journal;
use markaround_text::Buffer;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const GROUP_PAUSE: Duration = Duration::from_millis(300);
const LINE_H: f32 = 22.0;

struct Editor {
    path: Option<PathBuf>,
    buffer: Buffer,
    /// Caret byte offset, and selection anchor (== caret when no selection).
    caret: usize,
    anchor: usize,
    /// Preferred column for vertical movement.
    goal_col: Option<usize>,
    dirty: bool,
    read_only: Option<&'static str>,
    journal: Option<Journal>,
    last_edit: Instant,
    focus: FocusHandle,
}

fn journal_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("markaround").join("journal")
}

impl Editor {
    fn open(path: Option<PathBuf>, focus: FocusHandle) -> Self {
        let mut read_only = None;
        let mut dirty = false;
        let mut buffer = Buffer::new();
        let journal = path.as_ref().map(|p| {
            Journal::new(
                &journal_dir(),
                &std::fs::canonicalize(p).unwrap_or(p.clone()),
            )
        });
        if let Some(p) = &path {
            match std::fs::read(p) {
                Ok(bytes) => match Buffer::open(&bytes) {
                    Ok(b) => {
                        buffer = b;
                        // Recover unsaved work if a journal differs from the file.
                        if let Some(Ok(Some(rec))) = journal.as_ref().map(|j| j.read()) {
                            if rec != bytes {
                                if let Ok(b) = Buffer::open(&rec) {
                                    buffer = b;
                                    dirty = true;
                                }
                            }
                        }
                    }
                    Err(_) => {
                        buffer = Buffer::open(String::from_utf8_lossy(&bytes).as_bytes()).unwrap();
                        read_only = Some("Not UTF-8 text: opened read-only.");
                    }
                },
                Err(e) => {
                    eprintln!("cannot open {}: {e}", p.display());
                }
            }
        }
        Self {
            path,
            buffer,
            caret: 0,
            anchor: 0,
            goal_col: None,
            dirty,
            read_only,
            journal,
            last_edit: Instant::now(),
            focus,
        }
    }

    fn sel(&self) -> std::ops::Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    fn selected_text(&self) -> String {
        let r = self.sel();
        self.buffer.text()[r].to_string()
    }

    fn after_edit(&mut self) {
        self.dirty = true;
        self.last_edit = Instant::now();
        if let Some(j) = &self.journal {
            let _ = j.write(&self.buffer.save_bytes());
        }
    }

    /// Replace the selection with `text`. `boundary` closes the undo group first.
    fn insert(&mut self, text: &str, boundary: bool) {
        if self.read_only.is_some() {
            return;
        }
        if boundary || self.last_edit.elapsed() > GROUP_PAUSE {
            self.buffer.commit_group();
        }
        let r = self.sel();
        self.buffer.replace(r.clone(), text);
        self.caret = r.start + text.len();
        self.anchor = self.caret;
        self.goal_col = None;
        self.after_edit();
    }

    fn delete(&mut self, forward: bool) {
        if self.read_only.is_some() {
            return;
        }
        if self.caret == self.anchor {
            let other = if forward {
                self.buffer.next_char(self.caret)
            } else {
                self.buffer.prev_char(self.caret)
            };
            self.anchor = other;
        }
        if self.sel().is_empty() {
            return;
        }
        self.insert("", false);
    }

    fn move_to(&mut self, to: usize, extend: bool, keep_goal: bool) {
        self.caret = to;
        if !extend {
            self.anchor = to;
        }
        if !keep_goal {
            self.goal_col = None;
        }
    }

    fn vertical(&mut self, dir: isize, extend: bool) {
        let line = self.buffer.line_of(self.caret) as isize + dir;
        if line < 0 || line as usize >= self.buffer.len_lines() {
            let to = if dir < 0 { 0 } else { self.buffer.len_bytes() };
            self.move_to(to, extend, false);
            return;
        }
        let col = *self
            .goal_col
            .get_or_insert_with(|| self.buffer.column_of(self.caret));
        let to = self.buffer.offset_at(line as usize, col);
        self.move_to(to, extend, true);
    }

    fn save(&mut self) {
        if self.read_only.is_some() {
            return;
        }
        if let Some(p) = &self.path {
            if std::fs::write(p, self.buffer.save_bytes()).is_ok() {
                self.dirty = false;
                if let Some(j) = &self.journal {
                    let _ = j.clear();
                }
            }
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let m = k.modifiers;
        let cmd = m.control || m.platform;
        let shift = m.shift;
        match (cmd, k.key.as_str()) {
            (true, "s") => self.save(),
            (true, "z") if shift => {
                if let Some(c) = self.buffer.redo() {
                    self.move_to(c, false, false);
                    self.after_edit();
                }
            }
            (true, "z") => {
                if let Some(c) = self.buffer.undo() {
                    self.move_to(c, false, false);
                    self.after_edit();
                }
            }
            (true, "y") => {
                if let Some(c) = self.buffer.redo() {
                    self.move_to(c, false, false);
                    self.after_edit();
                }
            }
            (true, "a") => {
                self.anchor = 0;
                self.caret = self.buffer.len_bytes();
            }
            (true, "c") => cx.write_to_clipboard(ClipboardItem::new_string(self.selected_text())),
            (true, "x") => {
                cx.write_to_clipboard(ClipboardItem::new_string(self.selected_text()));
                self.insert("", true);
            }
            (true, "v") => {
                if let Some(t) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    self.insert(&t, true);
                }
            }
            (true, _) => return,
            (false, "left") => {
                let to = if !self.sel().is_empty() && !shift {
                    self.sel().start
                } else {
                    self.buffer.prev_char(self.caret)
                };
                self.move_to(to, shift, false);
            }
            (false, "right") => {
                let to = if !self.sel().is_empty() && !shift {
                    self.sel().end
                } else {
                    self.buffer.next_char(self.caret)
                };
                self.move_to(to, shift, false);
            }
            (false, "up") => self.vertical(-1, shift),
            (false, "down") => self.vertical(1, shift),
            (false, "home") => {
                let l = self.buffer.line_of(self.caret);
                self.move_to(self.buffer.line_start(l), shift, false);
            }
            (false, "end") => {
                let l = self.buffer.line_of(self.caret);
                self.move_to(self.buffer.line_end(l), shift, false);
            }
            (false, "backspace") => self.delete(false),
            (false, "delete") => self.delete(true),
            (false, "enter") => {
                let nl = self.buffer.line_ending().as_str();
                self.insert(nl, true);
            }
            (false, "tab") => self.insert("\t", true),
            (false, _) => match &k.key_char {
                Some(c) if !m.alt || !c.is_empty() => {
                    let boundary = c.chars().any(char::is_whitespace);
                    self.insert(c, boundary);
                }
                _ => return,
            },
        }
        cx.notify();
    }

    fn line_element(&self, line: usize) -> Div {
        let text = self.buffer.line_text(line);
        let start = self.buffer.line_start(line);
        let end = start + text.len();
        let sel = self.sel();
        let (a, b) = (
            sel.start.clamp(start, end) - start,
            sel.end.clamp(start, end) - start,
        );
        let caret_here = self.caret >= start && self.caret <= end;
        let caret_col = self.caret.clamp(start, end) - start;
        // Cut the line at the selection edges and the caret.
        let mut cuts = vec![0, a, b, text.len()];
        if caret_here {
            cuts.push(caret_col);
        }
        cuts.sort_unstable();
        cuts.dedup();
        let caret_bar = || div().w(px(2.0)).h(px(LINE_H)).bg(rgb(0x2563eb));
        let mut row = div().flex().flex_row().h(px(LINE_H));
        for (i, &c) in cuts.iter().enumerate() {
            if caret_here && c == caret_col {
                row = row.child(caret_bar());
            }
            if let Some(&next) = cuts.get(i + 1) {
                let mut seg = div().child(text[c..next].to_string()).whitespace_nowrap();
                if c >= a && next <= b && a < b {
                    seg = seg.bg(rgba(0x2563eb55));
                }
                row = row.child(seg);
            }
        }
        // A selected line break shows as a small highlighted stub.
        if sel.start <= end && sel.end > end {
            row = row.child(div().w(px(6.0)).h(px(LINE_H)).bg(rgba(0x2563eb55)));
        }
        row
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "Untitled".into());
        let title = format!(
            "{}{} — MarkAround",
            name,
            if self.dirty { " •" } else { "" }
        );
        window.set_window_title(&title);
        let (line, col) = (
            self.buffer.line_of(self.caret) + 1,
            self.buffer.column_of(self.caret) + 1,
        );
        let lines = (0..self.buffer.len_lines()).map(|l| self.line_element(l));
        div()
            .id("editor")
            .key_context("Editor")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev, _, cx| this.on_key(ev, cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0xffffff))
            .text_color(rgb(0x1f2328))
            .font_family("DejaVu Sans Mono")
            .text_size(px(14.0))
            .child(
                div()
                    .px_3()
                    .py_1()
                    .bg(rgb(0xf3f4f6))
                    .text_size(px(12.0))
                    .child(format!(
                        "{}{}   Ln {line}, Col {col}   Source Mode",
                        name,
                        if self.dirty { " (modified)" } else { "" }
                    ))
                    .children(
                        self.read_only
                            .map(|n| div().text_color(rgb(0xb91c1c)).child(n)),
                    ),
            )
            .child(
                div()
                    .id("text")
                    .flex_1()
                    .overflow_y_scroll()
                    .p_3()
                    .flex()
                    .flex_col()
                    .children(lines),
            )
    }
}

fn main() {
    let path = std::env::args().nth(1).map(PathBuf::from);
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            cx.new(|_| Editor::open(path, focus))
        })
        .expect("failed to open window");
    });
}
