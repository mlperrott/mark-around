//! Image drag-and-drop, pasted image files and pasted images (PRD 4.6).
//!
//! Image files dropped from the OS file manager onto the canvas become
//! Markdown images at the drop point; image files on the clipboard (as
//! macOS Finder and Windows Explorer put copied files there) paste the
//! same way at the selection. Each image:
//!
//! - **Is one the canvas draws**: PNG, JPEG, GIF, WebP or SVG, by its
//!   extension. Other files are not inserted, and the status line says so,
//!   except that Markdown files dropped (not pasted) open as tabs.
//! - **Is copied to the attachments folder** (the PRD), unless it is
//!   already inside the Document's folder or the open Folder, where it is
//!   linked in place: a second copy beside the first helps no one. The
//!   folder is the `attachments_folder` setting, default `assets`, relative
//!   to the Document's folder unless absolute; an empty value links every
//!   image in place. A file of the same name there with the same bytes is
//!   reused; one with other bytes is never overwritten: the copy is named
//!   `name-1.png`, `name-2.png`, ...
//! - **Is linked relative to the Document's folder**, with `/` separators,
//!   when the two share a folder below the root; else by its absolute
//!   path. Characters that would end the destination or change what it
//!   names (space, `%`, `?`, `#`, `(`, `)`, `<`, `>`, `\`, `:`, and `&`,
//!   which would start an entity such as `&copy;`) are written as `%XX`,
//!   which GitHub and the canvas decode.
//! - **Has the file's name, without its extension, as alt text.**
//!
//! An Untitled Document has no folder to copy into or be relative to: its
//! images are linked in place by absolute path. Copying them on its first
//! save is out of scope.
//!
//! On an empty line each image is its own paragraph, so it is drawn as a
//! block image; elsewhere, and on an empty line of a code block, Front
//! Matter, an HTML or math block (whose blank lines are its own text), the
//! images go inline at the drop point, a space between each. All of them
//! are one undo step that only inserts text, in the Document's line ending
//! (ADR-0002). A read-only Document and Reading Mode refuse, with a status
//! message.
//!
//! Files are read and copied off the UI thread. If the Document is edited
//! before that ends, the images go at the caret instead of the drop point,
//! which may no longer name the same place, or of the pasted-over selection
//! (also if the selection changed meanwhile); if it is saved elsewhere
//! meanwhile, they are not inserted (their links would be wrong).
//!
//! With split panes (`views.rs`) a drop or paste belongs to one view of
//! the Document: the drop caret shows only in the pane the pointer is
//! over, the images go at that pane's drop point or in place of its
//! selection, and its caret ends after them, though the user focused the
//! other pane while they were copied (the other views' carets follow the
//! inserted text). Markdown files dropped on a Document open in the pane
//! it was dropped on, which gets focus, as images dropped there do. If
//! that view closed meanwhile, the images go at the caret of the view
//! that is resident then.
//!
//! Image data on the clipboard (a screenshot, a browser's Copy Image) is
//! pasted the same way, when `paste.rs` says the image is what the paste
//! means: it is written to the attachments folder (beside the Document
//! when that setting is empty) as `pasted-YYYYMMDD-HHMMSS.png`, in local
//! time, or `-2`, `-3`, ... when that name is taken, never overwriting or
//! reusing a file, and linked with no alt text, as `![](assets/pasted-…)`.
//! PNG, JPEG, GIF and WebP are written as they are (`.png`, `.jpg`, `.gif`,
//! `.webp`); BMP and TIFF, as Windows and macOS screenshots come, are
//! re-encoded as PNG (32-bit float pixels as 16-bit). An image Live Preview
//! would not show (wider or taller than 16384 pixels, or 256 MiB of RGBA
//! pixels) is refused from its header, before any pixel is decoded, and
//! so is a file over 64 MiB, a PNG encode stopping once it passes that.
//! The file is written to a hidden name and then takes its own, off the
//! UI thread, like a copy. An Untitled Document has no folder to write
//! to: the paste is refused, with a status message, and no file is
//! written. A paste that fails, or whose image is not inserted after all
//! (the Document saved elsewhere, closed or locked meanwhile), leaves
//! neither its file nor a folder it made.

use crate::Editor;
use gpui_kit::*;
use std::path::{Path, PathBuf};

mod files;
mod folders;
mod link;
mod place;

use files::*;
use folders::*;
use link::*;
pub(crate) use place::pasted_extension;
use place::*;

/// The extensions of the images the canvas draws.
pub(crate) const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "svg"];

/// The setting naming the attachments folder.
pub(crate) const FOLDER_KEY: &str = "attachments_folder";

/// The attachments folder when the setting is absent.
pub(crate) const DEFAULT_FOLDER: &str = "assets";

/// `p` names an image the canvas draws, by its extension.
pub(crate) fn is_image(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// Where images dropped on a Document go, as known when they are dropped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    /// The Document's folder; `None` for an Untitled Document.
    pub doc_dir: Option<PathBuf>,
    /// The Folder open in the Document's window (canonical).
    pub folder: Option<PathBuf>,
    /// Where images from elsewhere are copied; `None` links them in place.
    pub attachments: Option<PathBuf>,
}

impl Plan {
    /// The plan for the Document at `doc`, in a window with Folder
    /// `folder` open, with `setting` the attachments folder setting.
    pub(crate) fn new(doc: Option<&Path>, folder: Option<&Path>, setting: Option<&str>) -> Self {
        let doc_dir = doc.and_then(Path::parent).map(|d| {
            if d.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                d.to_path_buf()
            }
        });
        let name = setting.unwrap_or(DEFAULT_FOLDER).trim();
        // Joining an absolute path gives that path.
        let attachments = doc_dir
            .as_ref()
            .filter(|_| !name.is_empty())
            .map(|d| d.join(name));
        Self {
            doc_dir,
            folder: folder.map(Path::to_path_buf),
            attachments,
        }
    }
}

/// An image placed for linking: its alt text and destination, as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Placed {
    pub alt: String,
    pub dest: String,
    /// What a paste of image data wrote for it, which is no one else's:
    /// removed again if the image is not inserted. None for a dropped or
    /// pasted file and its copy, which are kept.
    pub written: Option<Written>,
}

impl Placed {
    pub(crate) fn markdown(&self) -> String {
        format!("![{}]({})", self.alt, self.dest)
    }
}

/// Where images go in the Document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spot {
    /// At this offset (a drop), the selection left alone.
    At(usize),
    /// In place of the selection (a paste), which was this when pasted.
    Selection { anchor: usize, caret: usize },
}

impl Editor {
    /// The selection as it is now, for a paste.
    pub(crate) fn selection_spot(&self) -> Spot {
        Spot::Selection {
            anchor: self.view.anchor,
            caret: self.view.caret,
        }
    }

    /// Why images can't be inserted now, if they can't.
    fn image_lock(&self) -> Option<&'static str> {
        if self.read_only.is_some() {
            Some("the Document is read-only")
        } else if self.view.mode == crate::live::ViewMode::Reading {
            Some("Reading Mode is locked for editing")
        } else {
            None
        }
    }

    /// Files dragged over the canvas: show the drop caret where images
    /// would go, if any would. GPUI sends this wherever the pointer is,
    /// even over an overlay, dialog or popover drawn above the canvas,
    /// where a drop would not reach it: only a canvas the pointer is over
    /// (its hitbox hovered) shows one.
    pub(crate) fn drag_files_over(
        &mut self,
        ev: &DragMoveEvent<ExternalPaths>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let over = self
            .view
            .layout
            .as_ref()
            .is_some_and(|l| l.hitbox.is_hovered(window));
        let wanted = over
            && ev.bounds.contains(&ev.event.position)
            && self.image_lock().is_none()
            && ev.drag(cx).paths().iter().any(|p| is_image(p));
        let hint = if wanted {
            self.drop_point(ev.event.position)
        } else {
            None
        };
        if hint != self.view.drop_hint {
            self.view.drop_hint = hint;
            cx.notify();
        }
    }

    /// Where images dropped at window point `p` go: where a caret put
    /// there settles, so the drop caret shows the cell a drop on a grid
    /// table's delimiter row or pipe goes into.
    fn drop_point(&mut self, p: Point<Pixels>) -> Option<usize> {
        let o = self.offset_at_point(p)?;
        Some(self.settled(o).unwrap_or(o))
    }

    /// Files dropped on this view's canvas: Markdown files open as tabs in
    /// its pane, and images go where the pointer is.
    pub(crate) fn drop_files(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.view.drop_hint = None;
        let (docs, rest): (Vec<PathBuf>, Vec<PathBuf>) = paths
            .iter()
            .cloned()
            .partition(|p| markaround_search::index::is_markdown(p) && p.is_file());
        if !docs.is_empty() {
            let (handle, editor, view) = (window.window_handle(), cx.entity_id(), self.view.id);
            // The Workspace can't be updated from inside this Editor's update.
            cx.defer(move |cx| {
                crate::workspace::open_dropped_in_window(handle, (editor, view), docs, cx);
            });
        }
        // The layout on screen is the one the pointer was over; without
        // one (an edit since), the caret.
        let at = self
            .drop_point(window.mouse_position())
            .unwrap_or(self.view.caret);
        if self.insert_image_files(&rest, Spot::At(at), cx) {
            window.focus(&self.view.focus, cx);
        }
        cx.notify();
    }

    /// Insert the image files among `paths` at `spot`, copying them to the
    /// attachments folder first if they must be (see the module docs), in
    /// the resident view: the one dropped on or pasted in.
    /// The other files, Markdown included (a drop opens those before it
    /// gets here), are named in the status line. True if images are on
    /// their way.
    pub(crate) fn insert_image_files(
        &mut self,
        paths: &[PathBuf],
        spot: Spot,
        cx: &mut Context<Self>,
    ) -> bool {
        let images: Vec<PathBuf> = paths.iter().filter(|p| is_image(p)).cloned().collect();
        let others: Vec<String> = paths
            .iter()
            .filter(|p| !is_image(p))
            .map(|p| shown(p))
            .collect();
        if !others.is_empty() {
            self.status.set(crate::notice::Notice::error(format!(
                "Not inserted: {} (only PNG, JPEG, GIF, WebP and SVG images are).",
                others.join(", ")
            )));
        }
        if images.is_empty() {
            return false;
        }
        if let Some(why) = self.image_lock() {
            self.status.set(crate::notice::Notice::error(format!(
                "Images not inserted: {why}."
            )));
            return false;
        }
        let plan = self.attach_plan(cx);
        let work = cx
            .background_executor()
            .spawn(async move { place_all(&images, &plan) });
        self.insert_when_placed(work, spot, cx);
        true
    }

    /// Insert pasted image data `img` (a screenshot) in place of the
    /// selection, writing it to the attachments folder first (see
    /// `place_bytes`), as `insert_image_files` inserts files. Refused, with
    /// a status message and no file written, where images can't go or
    /// when the Document is Untitled.
    pub(crate) fn insert_image_data(&mut self, img: Image, cx: &mut Context<Self>) -> bool {
        if let Some(why) = self.image_lock() {
            self.status.set(crate::notice::Notice::error(format!(
                "Image not inserted: {why}."
            )));
            return false;
        }
        if self.path.is_none() {
            self.status.set(crate::notice::Notice::error(
                "Save the Document first to paste images.",
            ));
            return false;
        }
        let plan = self.attach_plan(cx);
        // Local time, when the paste was made.
        let stamp = jiff::ZonedDateTime::now()
            .strftime("%Y%m%d-%H%M%S")
            .to_string();
        let work = cx
            .background_executor()
            .spawn(async move { vec![place_bytes(&img, &stamp, &plan)] });
        let spot = self.selection_spot();
        self.insert_when_placed(work, spot, cx);
        true
    }

    /// Where this Document's images go, by the attachments folder setting.
    fn attach_plan(&self, cx: &App) -> Plan {
        let setting = crate::settings::get(cx, FOLDER_KEY);
        Plan::new(
            self.path.as_deref(),
            self.images.folder.as_deref(),
            setting.as_deref(),
        )
    }

    /// Insert the images `work` places, once it has, at `spot` in this
    /// view, as `finish_in_view` says.
    fn insert_when_placed(
        &mut self,
        work: Task<Vec<Result<Placed, String>>>,
        spot: Spot,
        cx: &mut Context<Self>,
    ) {
        let (revision, path, view) = (self.buffer.revision(), self.path.clone(), self.view.id);
        // A Markdown file dropped with them must not replace this tab
        // before they land in it.
        self.images_pending += 1;
        cx.spawn(async move |this, cx| {
            let placed = work.await;
            let written: Vec<Written> = placed
                .iter()
                .filter_map(|p| p.as_ref().ok()?.written.clone())
                .collect();
            // The Document closed meanwhile: what a paste wrote for it is
            // no one's, and so are the folders it made for it.
            let unwritten = this
                .update(cx, |e, cx| {
                    e.images_pending -= 1;
                    let unwritten = e.finish_in_view(view, placed, spot, revision, path);
                    cx.notify();
                    unwritten
                })
                .unwrap_or_else(|_| written.clone());
            // Every paste settles, inserted or not, so a folder it shares
            // with others is freed. Off the UI thread: the folder may be a
            // slow network one.
            if !written.is_empty() {
                cx.background_executor()
                    .spawn(async move { settle_written(&written, &unwritten) })
                    .await;
            }
        })
        .detach();
    }

    /// `finish_image_files` in view `view`, the one dropped on or pasted
    /// in, though another is resident now. If it closed meanwhile, at the
    /// resident view's caret: its selection is not the one pasted over.
    /// Returns what `finish_image_files` does.
    fn finish_in_view(
        &mut self,
        view: crate::views::ViewId,
        placed: Vec<Result<Placed, String>>,
        spot: Spot,
        revision: u64,
        path: Option<PathBuf>,
    ) -> Vec<Written> {
        let mut job = Some((placed, path));
        let done = self.with_view(view, |e| {
            job.take()
                .map(|(placed, path)| e.finish_image_files(placed, spot, revision, path))
        });
        if let Some((placed, path)) = job {
            let spot = match spot {
                Spot::At(_) => spot,
                Spot::Selection { .. } => Spot::At(self.view.caret),
            };
            return self.finish_image_files(placed, spot, revision, path);
        }
        done.flatten().unwrap_or_default()
    }

    /// Insert the images placed for a drop or paste made at `revision` of
    /// the Document, at `path`. Returns what a paste wrote for images not
    /// inserted, which is no one's, nor are the folders it made for them:
    /// for the caller to take away (`remove_written`) off the UI thread.
    pub(crate) fn finish_image_files(
        &mut self,
        placed: Vec<Result<Placed, String>>,
        spot: Spot,
        revision: u64,
        path: Option<PathBuf>,
    ) -> Vec<Written> {
        let mut images = vec![];
        let mut written = vec![];
        let mut failed = vec![];
        for p in placed {
            match p {
                Ok(p) => {
                    images.push(p.markdown());
                    written.extend(p.written);
                }
                Err(e) => failed.push(e),
            }
        }
        let refused = if self.path != path {
            Some("the Document was saved elsewhere meanwhile")
        } else {
            self.image_lock()
        };
        if let Some(why) = refused.filter(|_| !images.is_empty()) {
            self.status.set(crate::notice::Notice::error(format!(
                "Images not inserted: {why}."
            )));
            return written;
        }
        // An edit since may have moved what the drop point named, and a
        // selection made since is not the one pasted over: the caret then.
        let unchanged = self.buffer.revision() == revision;
        let spot = match spot {
            Spot::At(o) if unchanged && self.buffer.is_caret_boundary(o) => spot,
            Spot::Selection { anchor, caret }
                if unchanged && (anchor, caret) == (self.view.anchor, self.view.caret) =>
            {
                spot
            }
            _ => Spot::At(self.view.caret),
        };
        let inserted = images.is_empty() || self.insert_images(&images, spot);
        if !inserted {
            failed.push("images can't go there".into());
        }
        if !failed.is_empty() {
            self.status.set(crate::notice::Notice::error(format!(
                "Not inserted: {}.",
                failed.join("; ")
            )));
        }
        if inserted {
            vec![]
        } else {
            written
        }
    }

    /// Insert Markdown images `images` at `spot`, as the module docs say:
    /// on an empty line each on its own block, else inline with spaces
    /// between. One undo step; the caret ends after them.
    pub(crate) fn insert_images(&mut self, images: &[String], spot: Spot) -> bool {
        if self.locked() || images.is_empty() {
            return false;
        }
        self.end_composition();
        if let Spot::At(o) = spot {
            if !self.buffer.is_caret_boundary(o) {
                return false;
            }
            self.move_to(o, false, false);
        }
        let line = self.buffer.line_of(self.view.caret);
        // Not in code, Front Matter, HTML or math, whose blank lines are
        // its own text: blank lines added there would change it.
        let empty_line = self.sel().is_empty()
            && self.cell_cursor().is_none()
            && self.buffer.line_text(line).is_empty()
            && !self.literal_at(self.view.caret);
        if empty_line {
            let eol = self.buffer.line_ending().as_str();
            let block = images.join(&eol.repeat(2));
            let mut start = None;
            let done = self.edit_together(|e| {
                start = e.insert_block(&block, true);
                start.is_some()
            });
            if let Some(s) = start.filter(|_| done) {
                let end = s + block.len();
                if self.buffer.is_caret_boundary(end) {
                    self.move_to(end, false, false);
                }
            }
            done
        } else {
            let text = images.join(" ");
            self.edit_together(|e| e.splice(e.sel(), &text, true).is_some())
        }
    }
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod round_trip;

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests;
