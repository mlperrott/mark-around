//! The system's fonts: labels are measured with the same font selection
//! and shaping that will draw them, so boxes fit their text.

use merman::svg::TextStyle;
use resvg::usvg::{fontdb, ImageHrefResolver, Node, Options, Tree};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

/// Proportional and monospace families, in order of preference: the first
/// installed one stands for every family that is not.
const SANS: &[&str] = &[
    "Noto Sans",
    "Segoe UI",
    "Helvetica Neue",
    "Helvetica",
    "Cantarell",
    "Arial",
    "Liberation Sans",
    "DejaVu Sans",
    "Ubuntu",
];
const MONO: &[&str] = &[
    "Menlo",
    "Cascadia Mono",
    "Consolas",
    "DejaVu Sans Mono",
    "Noto Sans Mono",
    "Liberation Mono",
];
/// Measured labels kept, at most.
const WIDTHS: usize = 8192;

type Key = (String, String, u64);

pub struct Fonts {
    db: Arc<fontdb::Database>,
    pub(crate) sans: String,
    pub(crate) mono: String,
    /// Label widths, by the SVG text attributes and size they are drawn at.
    widths: Mutex<HashMap<Key, f64>>,
}

impl Fonts {
    /// The system's fonts. Reads every font's header: slow the first time,
    /// so keep the result, and not on the UI thread.
    pub fn system() -> Self {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        Self::new(db)
    }

    /// The fonts themselves, for an app that draws other SVGs to share.
    pub fn database(&self) -> &Arc<fontdb::Database> {
        &self.db
    }

    fn new(mut db: fontdb::Database) -> Self {
        let installed = |name: &str| {
            db.faces()
                .any(|f| f.families.iter().any(|(n, _)| n == name))
        };
        let any = db
            .faces()
            .find_map(|f| f.families.first().map(|(n, _)| n.clone()))
            .unwrap_or_default();
        let choose = |names: &[&str], or: &str| {
            names
                .iter()
                .find(|n| installed(n))
                .map_or_else(|| or.to_string(), |n| (*n).to_string())
        };
        let sans = choose(SANS, &any);
        let mono = choose(MONO, &sans);
        // Generic families, which Diagrams' own themes fall back to: fontdb
        // names Windows' fonts for them, installed or not.
        let serif = choose(&["Times New Roman", "Times", "Noto Serif"], &sans);
        db.set_sans_serif_family(sans.clone());
        db.set_serif_family(serif);
        db.set_cursive_family(sans.clone());
        db.set_fantasy_family(sans.clone());
        db.set_monospace_family(mono.clone());
        Self {
            db: Arc::new(db),
            sans,
            mono,
            widths: Mutex::default(),
        }
    }

    /// `svg`, parsed. Its own images are not loaded: a path in one would
    /// read any file it names.
    pub(crate) fn tree(&self, svg: &str) -> Result<Tree, String> {
        let options = Options {
            fontdb: self.db.clone(),
            font_family: self.sans.clone(),
            image_href_resolver: ImageHrefResolver {
                resolve_data: Box::new(|_, _, _| None),
                resolve_string: Box::new(|_, _| None),
            },
            ..Options::default()
        };
        Tree::from_str(svg, &options).map_err(|e| format!("The diagram could not be drawn: {e}"))
    }

    /// The width of one line of `text`, in CSS pixels; None to let merman
    /// estimate it.
    pub(crate) fn width(&self, text: &str, style: &TextStyle) -> Option<f64> {
        if text.is_empty() {
            return Some(0.0);
        }
        let size = style.font_size;
        if !(size.is_finite() && size > 0.0) {
            return None;
        }
        let family = style.font_family.as_deref().unwrap_or(&self.sans);
        let mut attrs = format!("font-family=\"{}\"", escape(family));
        if let Some(w) = &style.font_weight {
            write!(attrs, " font-weight=\"{}\"", escape(w)).ok()?;
        }
        if let Some(s) = &style.font_style {
            write!(attrs, " font-style=\"{}\"", escape(s)).ok()?;
        }
        let key = (text.to_string(), attrs, size.to_bits());
        let widths = || self.widths.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(w) = widths().get(&key) {
            return Some(*w);
        }
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"><text xml:space=\"preserve\" y=\"0\" font-size=\"{size}\" {}>{}</text></svg>",
            key.1,
            escape(text),
        );
        let tree = self.tree(&svg).ok()?;
        let w = tree.root().children().iter().find_map(|n| match n {
            // From the glyphs' advances, not their ink.
            Node::Text(t) => Some(f64::from(t.bounding_box().width())),
            _ => None,
        })?;
        let mut kept = widths();
        if kept.len() >= WIDTHS {
            kept.clear();
        }
        kept.insert(key, w);
        Some(w)
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // XML has no other control characters.
            c if c.is_control() => out.push(' '),
            '\u{fffe}' | '\u{ffff}' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}
