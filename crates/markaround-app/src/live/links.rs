//! The link at an offset, and following it.

use super::*;
use gpui_kit::{Context, Window};
use markaround_search::index::is_markdown;
use std::path::{Component, Path};

/// The most of a link's destination its tooltip shows, in characters.
const LINK_TIP: usize = 200;

/// The first `max` characters of `text`, saying if there are more.
pub(super) fn cut(text: &str, max: usize) -> String {
    let mut cut: String = text.chars().take(max).collect();
    if cut.len() < text.len() {
        cut.push('\u{2026}');
    }
    cut
}

/// What can be followed in the text: a link, by its destination, or a
/// footnote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Link(String),
    Note(markaround_syntax::decorate::Note),
}

/// Where following a link leads.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum LinkTarget {
    /// An http(s) URL, for the OS opener.
    Web(String),
    /// A Markdown file, to open as a tab.
    File(PathBuf),
    /// Not followed; why, for the status line.
    Unsupported(String),
}

/// Resolve a link destination found in the Document at `doc`.
pub(super) fn link_target(dest: &str, doc: Option<&Path>) -> LinkTarget {
    let dest = dest.trim();
    if let Some((scheme, rest)) = dest.split_once(':') {
        let is_scheme = scheme.len() > 1
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if is_scheme {
            let web = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
            return if web && rest.starts_with("//") {
                LinkTarget::Web(dest.to_string())
            } else {
                LinkTarget::Unsupported(format!(
                    "Only web and Markdown links can be followed: {dest}"
                ))
            };
        }
    }
    let path = dest.split(['#', '?']).next().unwrap_or("");
    let path = percent_decode(path);
    if !is_markdown(Path::new(&path)) {
        return LinkTarget::Unsupported(format!(
            "Only web and Markdown links can be followed: {dest}"
        ));
    }
    // Not absolute, nor drive-relative (`C:x.md` on Windows), so the link
    // resolves against the Document's folder.
    let rooted = Path::new(&path)
        .components()
        .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir));
    if path.starts_with(['/', '\\']) || rooted || path.contains(':') {
        return LinkTarget::Unsupported(format!(
            "Only relative Markdown links can be followed: {dest}"
        ));
    }
    let Some(dir) = doc.and_then(Path::parent) else {
        return LinkTarget::Unsupported("Save the Document to follow relative links.".into());
    };
    LinkTarget::File(dir.join(path))
}

/// Decode `%XX` escapes (a link to `my%20notes.md`). Text that does not
/// decode to UTF-8 is kept as written.
pub(crate) fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |j: usize| b.get(j).and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, _, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

impl Editor {
    /// Where the Document's reference links lead.
    pub(super) fn link_defs(&mut self) -> Rc<LinkDefs> {
        self.refresh_live();
        if let Some(defs) = &self.live.links {
            return defs.clone();
        }
        let buffer = &self.buffer;
        let defs = Rc::new(LinkDefs::find(
            self.live.blocks.blocks(),
            buffer.len_bytes(),
            buffer.positions_of(*b"]:"),
            |r| buffer.slice(r),
            &mut self.live.link_parts,
        ));
        if defs != self.live.links_drawn {
            // A reference is drawn narrower than its source.
            self.live.links_drawn = defs.clone();
            self.live.col_widths.clear();
            self.live.row_widths.clear();
        }
        self.live.links = Some(defs.clone());
        defs
    }

    /// Where the link at `offset` points, in Live Preview or Reading Mode.
    pub(crate) fn link_at(&mut self, offset: usize) -> Option<String> {
        self.link_span_at(offset).map(|(_, dest)| dest)
    }

    /// `link_at`, with the link's range.
    pub(crate) fn link_span_at(
        &mut self,
        offset: usize,
    ) -> Option<(std::ops::Range<usize>, String)> {
        if !self.view.mode.rendered() {
            return None;
        }
        self.refresh_live();
        let block = self.live.blocks.block_at(offset)?.range.clone();
        self.decorate_blocks(std::slice::from_ref(&block));
        self.live
            .decos
            .get(&block.start)?
            .links
            .iter()
            .find(|l| l.range.start <= offset && offset < l.range.end)
            .map(|l| (l.range.clone(), l.dest.clone()))
    }

    /// What the link or footnote at `offset` leads to.
    pub(crate) fn target_at(&mut self, offset: usize) -> Option<Target> {
        match self.link_at(offset) {
            Some(dest) => Some(Target::Link(dest)),
            None => self.note_at(offset).map(Target::Note),
        }
    }

    /// Go where `target` leads.
    pub(crate) fn follow(&mut self, target: &Target, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            Target::Link(dest) => self.follow_link(dest, window, cx),
            Target::Note(note) => {
                self.follow_note(note);
            }
        }
    }

    /// Where the link or footnote at `offset` starts, and what its tooltip
    /// says: how to follow it, and where it goes.
    pub(crate) fn tip_at(&mut self, offset: usize) -> Option<(usize, String)> {
        let how = if self.view.mode == ViewMode::Reading {
            "Click"
        } else if cfg!(target_os = "macos") {
            "\u{2318}-click"
        } else {
            "Ctrl+Click"
        };
        if let Some((r, dest)) = self.link_span_at(offset) {
            // A `data:` link may be megabytes long.
            return Some((
                r.start,
                format!("{how} to follow: {}", cut(&dest, LINK_TIP)),
            ));
        }
        let note = self.note_at(offset)?;
        Some((note.range.start, self.note_tip(&note, how)))
    }

    /// Follow a link the user Cmd/Ctrl+Clicked: web links open in the
    /// browser, relative `.md` links as a tab in this window.
    pub(crate) fn follow_link(&mut self, dest: &str, window: &mut Window, cx: &mut Context<Self>) {
        match link_target(dest, self.path.as_deref()) {
            LinkTarget::Web(url) => cx.open_url(&url),
            LinkTarget::File(path) if path.is_file() => {
                let handle = window.window_handle();
                // The Workspace can't be updated from inside this Editor's update.
                cx.defer(move |cx| crate::workspace::open_in_window(handle, path, cx));
            }
            LinkTarget::File(path) => {
                self.status.set(crate::notice::Notice::info(format!(
                    "Link target not found: {}",
                    path.display()
                )));
            }
            LinkTarget::Unsupported(why) => self.status.set(crate::notice::Notice::info(why)),
        }
    }
}
