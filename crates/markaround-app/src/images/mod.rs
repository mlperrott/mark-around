//! Images in Live Preview and Reading Mode (PRD 4.3).
//!
//! - **Block images.** An image that is the whole of a top-level
//!   paragraph of one line (a link around it aside) is drawn under its
//!   line, scaled to the text column with its aspect ratio kept: never
//!   larger than its own size at 1x device pixels (an SVG at its CSS size),
//!   and at most `MAX_H` tall. Its line keeps one row for its text, which
//!   is hidden until the caret is on the line, as other syntax is. Until
//!   its header is read it takes a `CHIP_H` placeholder; then its line
//!   takes its final height (one relayout), and its pixels are decoded off
//!   the UI thread once it is drawn.
//! - **Inline images** (in running text, lists, quotes, tables) are drawn
//!   as a chip: a picture sign and the alt text, the rest of the syntax
//!   hidden until the caret enters it (`preview.rs`). They are never read,
//!   decoded or fetched: a line of text keeps its height, and a remote one
//!   needs no consent.
//! - **Paths** (`source.rs`) resolve against the Document's folder, with
//!   `%XX` escapes decoded and `\` read as `/`. Absolute paths and `file:`
//!   URLs on this machine are local too; `http(s)` is remote; any other
//!   scheme is not loaded. An unsaved Document has no folder, so its
//!   relative images show an error chip.
//! - **Remote images** load only once the user allows them, from the
//!   banner (`remote_banner`): once (until the Document closes), always for
//!   this file, always for this Folder, or always. The "always" answers are
//!   kept in the state directory (`consent.rs`). Before that, nothing is
//!   resolved over the network: no DNS lookup, no connection.
//!   A blocked image's placeholder loads it once when clicked. The
//!   Command Palette's Block Remote Images takes the answers back.
//! - A broken or missing image shows an error chip with its alt text.
//!
//! Nothing here changes the text (ADR-0002): images are drawn from it.

mod cache;
mod consent;
mod fetch;
mod source;
mod store;

pub(crate) use consent::Scope;

actions!(
    markaround,
    [
        /// Block remote images in the active Document again
        /// (`Editor::block_remote`).
        BlockRemoteImages
    ]
);

#[cfg(all(test, unix))]
pub(crate) use source::resolve;
pub(crate) use source::ImageSource;
pub(crate) use store::{
    decode_limits, to_render, ImageStore, Size, Status, MAX_ALLOC, MAX_FILE, MAX_SIDE,
};

use crate::Editor;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::Sizable as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// The tallest a block image is drawn, in logical pixels.
pub(crate) const MAX_H: f32 = 800.0;
/// The height of a placeholder or error chip.
pub(crate) const CHIP_H: f32 = 28.0;
/// The space under a block image's row of text, and under the image.
pub(crate) const GAP: f32 = 6.0;
/// The widest a placeholder of unknown size is drawn.
const CHIP_W: f32 = 320.0;

/// A block image (see the module docs), by its line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BlockImage {
    pub line: usize,
    pub dest: String,
    pub alt: String,
    /// Where `dest` points, from the Document's path when this was found.
    pub src: ImageSource,
}

/// How a block image is drawn.
#[derive(Debug, Clone)]
pub(crate) enum Look {
    Pixels(Arc<RenderImage>, Size),
    /// Its size is known; its pixels are on their way.
    Sized(Size),
    Loading,
    Failed(String),
    /// Remote, and the user has not allowed remote images here.
    Blocked,
}

impl Look {
    /// The box it takes under its line, in logical pixels, for a text
    /// column `col_w` wide on a display of `scale` device pixels per
    /// logical pixel.
    pub(crate) fn fit(&self, col_w: f32, scale: f32) -> (f32, f32) {
        let size = match self {
            Look::Pixels(_, s) | Look::Sized(s) => *s,
            _ => return (CHIP_W.min(col_w).max(1.0), CHIP_H),
        };
        let scale = if size.vector { 1.0 } else { scale.max(1.0) };
        let (w, h) = (size.w as f32 / scale, size.h as f32 / scale);
        let k = (col_w.max(1.0) / w).min(MAX_H / h).min(1.0);
        ((w * k).max(1.0), (h * k).max(1.0))
    }
}

/// An Editor's image state that is not derived from the text.
pub(crate) struct EditorImages {
    store: Option<Rc<ImageStore>>,
    /// Remote images allowed for this Document until it closes.
    pub once: bool,
    /// Remote images blocked in this Document until it closes, whatever
    /// the kept answers say: Block Remote Images could not save their
    /// taking back. Checked before them; an answer from the banner clears it.
    pub blocked: bool,
    /// The Folder open in this Document's window (canonical).
    pub folder: Option<PathBuf>,
    /// The text column's width and the display's scale, from the last
    /// paint: block image heights depend on them.
    pub metrics: (f32, f32),
    /// The Document's path, and its canonical form; dropped when the
    /// Document takes a new path (`adopt_path`).
    pub(crate) canon: Option<(PathBuf, PathBuf)>,
    /// The status bar's path, for the Document's path and the Folder it
    /// was made for (`Editor::status_path`); dropped with `canon`.
    pub(crate) status_path: Option<(Option<PathBuf>, Option<PathBuf>, SharedString)>,
    /// The remote images bar was closed with its × button: not shown
    /// again until the Document is opened again (or Block Remote Images
    /// blocks them anew). The images stay blocked.
    pub(crate) banner_dismissed: bool,
}

impl Default for EditorImages {
    fn default() -> Self {
        Self {
            store: None,
            once: false,
            blocked: false,
            folder: None,
            metrics: (600.0, 1.0),
            canon: None,
            status_path: None,
            banner_dismissed: false,
        }
    }
}

impl EditorImages {
    /// Drop the Document's canonical path, and what was made from it: the
    /// file it names may have changed.
    pub(crate) fn forget_canon(&mut self) {
        self.canon = None;
        self.status_path = None;
    }
}

impl Editor {
    /// Use the app's image store; done on each paint, which has the app.
    pub(crate) fn attach_images(&mut self, cx: &mut App) {
        if self.images.store.is_none() {
            self.images.store = Some(ImageStore::global(cx));
        }
    }

    pub(crate) fn image_source(&self, dest: &str) -> ImageSource {
        source::resolve(dest, self.path.as_deref())
    }

    /// The Document's canonical path; for a file not created yet, its
    /// canonical folder and its name.
    pub(crate) fn canonical_path(&mut self) -> Option<PathBuf> {
        let path = self.path.clone()?;
        match &self.images.canon {
            Some((p, c)) if *p == path => Some(c.clone()),
            _ => {
                let c = crate::lifecycle::canonical_path(&path);
                self.images.canon = Some((path, c.clone()));
                Some(c)
            }
        }
    }

    /// The user allowed remote images in this Document.
    pub(crate) fn remote_allowed(&mut self) -> bool {
        if self.images.blocked {
            return false;
        }
        if self.images.once {
            return true;
        }
        let Some(store) = self.images.store.clone() else {
            return false;
        };
        let doc = self.canonical_path();
        let ok = store
            .consent
            .borrow()
            .allows(doc.as_deref(), self.images.folder.as_deref());
        ok
    }

    /// Something allows remote images in this Document (an answer "once",
    /// or a kept one): Block Remote Images has something to take back.
    pub(crate) fn remote_consented(&mut self, cx: &mut App) -> bool {
        self.attach_images(cx);
        self.remote_allowed()
    }

    /// How the image at `src` is drawn, starting its work if needed:
    /// `pixels` asks for it to be decoded (it is on screen).
    pub(crate) fn image_look(&mut self, src: &ImageSource, pixels: bool) -> Look {
        if matches!(src, ImageSource::Remote(_)) && !self.remote_allowed() {
            return Look::Blocked;
        }
        let Some(store) = self.images.store.clone() else {
            return Look::Loading;
        };
        match store.status(src, pixels) {
            Status::Ready { image, size } => Look::Pixels(image, size),
            Status::Loading(Some(size)) => Look::Sized(size),
            Status::Loading(None) => Look::Loading,
            Status::Failed(why) => Look::Failed(why),
        }
    }

    /// The height of each line holding a block image: a row for its text,
    /// then the image.
    pub(crate) fn image_line_heights(&mut self) -> Vec<(usize, f32)> {
        let (col_w, scale) = self.images.metrics;
        let images = self.block_images().to_vec();
        images
            .iter()
            .map(|b| {
                let (_, h) = self.image_look(&b.src, false).fit(col_w, scale);
                (b.line, crate::LINE_H + h + 2.0 * GAP)
            })
            .collect()
    }

    /// Some block image is remote and blocked.
    pub(crate) fn blocks_remote(&mut self) -> bool {
        if !self
            .block_images()
            .iter()
            .any(|b| matches!(b.src, ImageSource::Remote(_)))
        {
            return false;
        }
        !self.remote_allowed()
    }

    /// Allow remote images: once, for this Document until it closes
    /// (`None`), or always for `scope`. An answer that cannot be saved
    /// still holds until the Document closes, and says so. A kept answer
    /// is not also a "once" one: Block Remote Images, from any Document it
    /// covers, takes it back here too.
    pub(crate) fn allow_remote(&mut self, scope: Option<Scope>, cx: &mut App) {
        self.images.blocked = false;
        let kept = scope.is_some_and(|scope| {
            self.attach_images(cx);
            let Some(store) = self.images.store.clone() else {
                return false;
            };
            let saved = store.consent.borrow_mut().allow(scope);
            match saved {
                Ok(()) => true,
                Err(e) => {
                    self.status.set(crate::notice::Notice::error(format!(
                        "Remote images are allowed until this Document closes; the setting could not be saved: {e}"
                    )));
                    false
                }
            }
        });
        self.images.once = !kept;
        self.drop_layouts();
    }

    /// Block remote images in this Document again: forget its "once"
    /// answer and take back every kept answer that covers it
    /// (`ConsentStore::revoke`), saying what was taken back. If that cannot
    /// be saved, they are blocked in this Document until it closes. Returns
    /// whether anything had allowed them.
    pub(crate) fn block_remote(&mut self, cx: &mut App) -> bool {
        self.attach_images(cx);
        self.images.banner_dismissed = false;
        let once = std::mem::take(&mut self.images.once);
        self.drop_layouts();
        let Some(store) = self.images.store.clone() else {
            return once;
        };
        let doc = self.canonical_path();
        let folder = self.images.folder.clone();
        let revoked = store
            .consent
            .borrow_mut()
            .revoke(doc.as_deref(), folder.as_deref());
        let gone = match revoked {
            Ok(gone) => gone,
            Err(e) => {
                // The kept answers still stand: block them here, as the
                // message promises.
                self.images.blocked = true;
                self.status.set(crate::notice::Notice::error(format!(
                    "Remote images are blocked until this Document closes; the setting could not be saved: {e}"
                )));
                return true;
            }
        };
        let what: Vec<String> = gone
            .iter()
            .map(|s| match s {
                Scope::File(_) => "this file".to_string(),
                Scope::Folder(f) => format!("the Folder {}", f.display()),
                Scope::Global => "every Document".to_string(),
            })
            .collect();
        self.status
            .set(crate::notice::Notice::info(match (once, what.is_empty()) {
                (false, true) => "Remote images were not allowed here.".to_string(),
                (true, true) => "Remote images are blocked again.".to_string(),
                (_, false) => format!(
                    "Remote images are blocked again; no longer always allowed for {}.",
                    what.join(", ")
                ),
            }));
        once || !gone.is_empty()
    }

    /// The bar offering to load the Document's remote images, while some
    /// block image is blocked. The Workspace draws it above the Editor, so
    /// its buttons are in the focus order: Shift+Tab from the Document
    /// reaches them.
    pub(crate) fn remote_banner(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        self.attach_images(cx);
        if !self.blocks_remote() || self.images.banner_dismissed {
            return None;
        }
        let text = "Remote images blocked";
        let doc = self.canonical_path();
        // A Folder's answer covers only the files inside it (`allows`).
        let folder = self
            .images
            .folder
            .clone()
            .filter(|f| doc.as_ref().is_none_or(|d| d.starts_with(f)));
        // Short labels keep the bar to one row; assistive technology
        // hears what each one does.
        let button =
            |id: &'static str, label: &'static str, name: &'static str, scope: Option<Scope>| {
                Button::new(id)
                    .label(label)
                    .accessibility_label(name)
                    .small()
                    .outline()
                    .flex_shrink_0()
                    .on_click(cx.listener(move |e, _, _, cx| {
                        e.allow_remote(scope.clone(), cx);
                        cx.notify();
                        // The bar is drawn by the Workspace, and a kept answer
                        // covers Documents in other windows: draw them all.
                        cx.refresh_windows();
                    }))
            };
        // One row, with the close button always at its end.
        Some(
            div()
                .id("remote-images")
                .role(Role::Group)
                .aria_label("Remote images")
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py(px(2.))
                .bg(crate::appearance::current().info_bg)
                .text_size(px(12.0))
                .child(div().flex_shrink_0().child(text))
                // The answers: in a narrow pane the last are cut off,
                // never the close button.
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(button("remote-once", "Load", "Load remote images", None))
                        .children(doc.map(|d| {
                            button(
                                "remote-file",
                                "Always for this file",
                                "Always load remote images for this file",
                                Some(Scope::File(d)),
                            )
                        }))
                        .children(folder.map(|f| {
                            button(
                                "remote-folder",
                                "Always for this Folder",
                                "Always load remote images for this Folder",
                                Some(Scope::Folder(f)),
                            )
                        }))
                        .child(button(
                            "remote-all",
                            "Always",
                            "Always load remote images",
                            Some(Scope::Global),
                        )),
                )
                .child(
                    Button::new("remote-dismiss")
                        .ghost()
                        .small()
                        .label("×")
                        .accessibility_label("Close the remote images bar")
                        .tooltip("Close (images stay blocked)")
                        .on_click(cx.listener(|e, _, _, cx| {
                            e.images.banner_dismissed = true;
                            cx.notify();
                            // The bar is drawn by the Workspace.
                            cx.refresh_windows();
                        })),
                ),
        )
    }
}

/// The name an image is shown by: its alt text, else its file name.
pub(crate) fn label(b: &BlockImage) -> String {
    if !b.alt.trim().is_empty() {
        return b.alt.trim().to_string();
    }
    let path = b.dest.split(['?', '#']).next().unwrap_or("");
    Path::new(path)
        .file_name()
        .map_or_else(|| b.dest.clone(), |n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests;

/// A PNG of `w` x `h` pixels, for tests elsewhere.
#[cfg(test)]
pub(crate) fn tests_png(w: u32, h: u32) -> Vec<u8> {
    store::tests::png(w, h)
}
