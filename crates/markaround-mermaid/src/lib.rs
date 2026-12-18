//! Draws Mermaid Diagrams (ADR-0005): the source between a ```` ```mermaid ````
//! block's fences becomes an SVG ([`render`]), and the SVG pixels
//! ([`raster`]), or a part of it zoomed ([`raster_part`]). No GPUI here;
//! the app decides when, and shows the result.
//!
//! The source is whatever a Document holds, and merman, which lays the
//! Diagram out, is not panic-free. So both run on a thread of their own with
//! a deep stack and a time limit, and a panic there is an error like any
//! other ([`contained`] tells the app's panic hook to let it be).

mod contain;
mod fonts;
mod theme;

pub use contain::contained;
pub use fonts::Fonts;
pub use theme::{Rgb, Theme};

use merman::svg::SvgPipeline;
use merman::theme::{Color, ThemeMode};
use merman::{
    OperationControl, PrepareSourceRequest, RenderError, RenderOutput, RenderTarget, Renderer,
    SvgEnvironment, SvgRequest,
};
use std::sync::Arc;
use std::time::Duration;

/// Longer sources are not drawn.
pub const MAX_SOURCE: usize = 256 * 1024;
/// Nor kept, if the SVG is longer.
const MAX_SVG: usize = 4 * 1024 * 1024;
/// A render or raster that takes longer than this is given up.
const TIME: Duration = Duration::from_secs(if cfg!(debug_assertions) { 30 } else { 5 });
/// The widest or tallest raster, in pixels, and the most pixels in one.
const MAX_SIDE: f32 = 8192.0;
const MAX_PIXELS: f32 = 6.0 * 1024.0 * 1024.0;
/// Behind a Diagram whose source picks a theme unlike the app's Appearance.
const LIGHT_CANVAS: Rgb = Rgb(0xff, 0xff, 0xff);
const DARK_CANVAS: Rgb = Rgb(0x1e, 0x1e, 0x1e);

/// Stops a render from another thread, when its source has changed.
#[derive(Clone, Default)]
pub struct Cancel(OperationControl);

impl Cancel {
    pub fn cancel(&self) {
        self.0.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }
}

/// A drawn Diagram.
#[derive(Debug, Clone, PartialEq)]
pub struct Diagram {
    /// A standalone SVG, its background included.
    pub svg: String,
    /// Its size, in CSS pixels.
    pub width: f32,
    pub height: f32,
    /// What it is, in words: "flowchart", "sequence diagram".
    pub kind: &'static str,
}

/// Why a source has no picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Cancelled,
    /// The reason, as one line for the user.
    Error(String),
}

/// Straight-alpha RGBA pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Draw `source` in `theme`'s colours, or in those of the theme the source
/// itself picks. Takes milliseconds to seconds: call it off the UI thread.
pub fn render(
    source: &str,
    theme: &Theme,
    fonts: &Arc<Fonts>,
    cancel: &Cancel,
) -> Result<Diagram, Failure> {
    if source.len() > MAX_SOURCE {
        return Err(Failure::Error("The diagram is too long to draw.".into()));
    }
    if source.trim().is_empty() {
        return Err(Failure::Error("The diagram is empty.".into()));
    }
    let (source, theme, fonts) = (source.to_string(), theme.clone(), fonts.clone());
    let control = cancel.0.clone();
    contain::run(TIME, &cancel.0, move || {
        draw(&source, &theme, &fonts, control.with_deadline(TIME))
    })
    .unwrap_or_else(|gone| Err(Failure::Error(gone.message().into())))
}

fn draw(
    source: &str,
    theme: &Theme,
    fonts: &Arc<Fonts>,
    control: OperationControl,
) -> Result<Diagram, Failure> {
    let measure = fonts.clone();
    let environment = SvgEnvironment::deterministic()
        .with_line_width_measurer(move |text, style| measure.width(text, style));
    let renderer = Renderer::new();
    let prepared = renderer
        .prepare_source(PrepareSourceRequest::new(source, control.clone()))
        .map_err(failure)?
        .ok_or_else(|| failure(RenderError::NoDiagram))?;
    let kind = kind(&prepared.metadata().diagram_type);
    let mut request = SvgRequest {
        environment,
        pipeline: Some(SvgPipeline::resvg_safe()),
        ..SvgRequest::default()
    };
    request = request.with_native_theme(theme.selection(fonts).map_err(Failure::Error)?);
    request.options.diagram_id = Some("diagram".into());
    let draw = |request: SvgRequest| {
        let out = renderer
            .render_prepared(&prepared, RenderTarget::Svg(request), control.clone())
            .map_err(failure)?;
        match out {
            RenderOutput::Svg(Some(svg)) => Ok(svg),
            _ => Err(failure(RenderError::NoDiagram)),
        }
    };
    let mut svg = draw(request.clone())?;
    // The source's own theme comes without a background, and its lines need
    // one of their own lightness: a light theme's black arrows would be lost
    // on our dark canvas.
    if svg.theme_outcome().mode == ThemeMode::MermaidParity {
        let config = &prepared.metadata().effective_config;
        let dark = config.get_str("theme").is_some_and(|t| t.contains("dark"))
            || config.get_bool("themeVariables.darkMode") == Some(true);
        let Rgb(r, g, b) = match dark {
            _ if dark == theme.dark => theme.canvas,
            true => DARK_CANVAS,
            false => LIGHT_CANVAS,
        };
        svg = draw(request.with_background(Color::rgb(r, g, b)))?;
    }
    let svg = svg.svg().to_string();
    if svg.len() > MAX_SVG {
        return Err(Failure::Error("The diagram is too large to draw.".into()));
    }
    let size = fonts.tree(&svg).map_err(Failure::Error)?.size();
    Ok(Diagram {
        svg,
        width: size.width(),
        height: size.height(),
        kind,
    })
}

/// Draw `svg`, made by [`render`], `width` pixels wide with its aspect
/// ratio kept; smaller if it would take too many pixels.
pub fn raster(svg: &str, width: f32, fonts: &Arc<Fonts>) -> Result<Pixels, String> {
    let (svg, fonts) = (svg.to_string(), fonts.clone());
    contain::run(TIME, &OperationControl::new(), move || {
        let tree = fonts.tree(&svg)?;
        let (w, h) = (tree.size().width(), tree.size().height());
        let scale = (width / w)
            .min(MAX_SIDE / w)
            .min(MAX_SIDE / h)
            .min((MAX_PIXELS / (w * h)).sqrt());
        let (pw, ph) = (
            ((w * scale).round() as u32).max(1),
            ((h * scale).round() as u32).max(1),
        );
        let mut map = resvg::tiny_skia::Pixmap::new(pw, ph).ok_or("The diagram has no size.")?;
        let ts = resvg::tiny_skia::Transform::from_scale(pw as f32 / w, ph as f32 / h);
        resvg::render(&tree, ts, &mut map.as_mut());
        let mut rgba = Vec::with_capacity(map.pixels().len() * 4);
        for p in map.pixels() {
            let c = p.demultiply();
            rgba.extend([c.red(), c.green(), c.blue(), c.alpha()]);
        }
        Ok(Pixels {
            width: pw,
            height: ph,
            rgba,
        })
    })
    .unwrap_or_else(|gone| Err(gone.message().into()))
}

/// The part of a Drawing to draw: `x, y` from its top left, `w` by `h`, in
/// the Diagram's own pixels; it may reach past the Drawing's edges.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Part {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// A Diagram's SVG read once, to draw parts of it again and again without
/// reading it each time. Cheap to clone; any thread may use it.
#[derive(Clone)]
pub struct Parsed(Arc<resvg::usvg::Tree>);

impl std::fmt::Debug for Parsed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Parsed")
    }
}

/// Read `svg`, made by [`render`], for [`raster_part`]. Takes a moment:
/// call it off the UI thread.
pub fn parse(svg: &str, fonts: &Arc<Fonts>) -> Result<Parsed, String> {
    let (svg, fonts) = (svg.to_string(), fonts.clone());
    contain::run(TIME, &OperationControl::new(), move || {
        fonts.tree(&svg).map(|t| Parsed(Arc::new(t)))
    })
    .unwrap_or_else(|gone| Err(gone.message().into()))
}

/// Draw `part` of the Diagram `svg` into `width` by `height` pixels, for a
/// zoomed view of it; fewer if it would take too many. What lies past the
/// Diagram's edges is clear.
pub fn raster_part(svg: &Parsed, part: Part, width: u32, height: u32) -> Result<Pixels, String> {
    let finite = [part.x, part.y, part.w, part.h]
        .iter()
        .all(|v| v.is_finite());
    if !(finite && part.w > 1e-3 && part.h > 1e-3) {
        return Err("The part of the diagram has no size.".into());
    }
    let tree = svg.0.clone();
    contain::run(TIME, &OperationControl::new(), move || {
        let (w, h) = (width.max(1) as f32, height.max(1) as f32);
        let k = (MAX_SIDE / w)
            .min(MAX_SIDE / h)
            .min((MAX_PIXELS / (w * h)).sqrt())
            .min(1.0);
        let (pw, ph) = (
            ((w * k).round() as u32).max(1),
            ((h * k).round() as u32).max(1),
        );
        let mut map = resvg::tiny_skia::Pixmap::new(pw, ph).ok_or("The diagram has no size.")?;
        let (sx, sy) = (pw as f32 / part.w, ph as f32 / part.h);
        let ts =
            resvg::tiny_skia::Transform::from_row(sx, 0.0, 0.0, sy, -part.x * sx, -part.y * sy);
        if !ts.is_finite() {
            return Err("The part of the diagram has no size.".to_string());
        }
        resvg::render(&tree, ts, &mut map.as_mut());
        let mut rgba = Vec::with_capacity(map.pixels().len() * 4);
        for p in map.pixels() {
            let c = p.demultiply();
            rgba.extend([c.red(), c.green(), c.blue(), c.alpha()]);
        }
        Ok(Pixels {
            width: pw,
            height: ph,
            rgba,
        })
    })
    .unwrap_or_else(|gone| Err(gone.message().into()))
}

fn failure(e: RenderError) -> Failure {
    let why = match &e {
        RenderError::Cancelled(c) if c.reason == merman::CancelReason::DeadlineExceeded => {
            contain::Gone::TooLong.message().to_string()
        }
        RenderError::Cancelled(_) => return Failure::Cancelled,
        RenderError::NoDiagram => "This is not a Mermaid diagram type.".into(),
        RenderError::ResourceLimitExceeded(_) => "The diagram is too large to draw.".into(),
        e => e.to_string(),
    };
    // merman names its own id of the diagram type, which helps nobody.
    let why = why
        .strip_prefix("Diagram parse error (")
        .and_then(|w| w.split_once("): "))
        .map_or(why.as_str(), |(_, w)| w);
    // One line, of a length a strip under the source can hold.
    let mut line: String = why.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(first) = line.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    if line.chars().count() > 300 {
        line = line.chars().take(299).chain(['…']).collect();
    }
    Failure::Error(line)
}

/// The words for merman's name of a diagram type.
fn kind(id: &str) -> &'static str {
    let id = id.to_ascii_lowercase();
    let known = [
        ("flowchart", "flowchart"),
        ("swimlane", "swimlane diagram"),
        ("graph", "flowchart"),
        ("sequence", "sequence diagram"),
        ("class", "class diagram"),
        ("state", "state diagram"),
        ("er", "entity relationship diagram"),
        ("gantt", "Gantt chart"),
        ("pie", "pie chart"),
        ("mindmap", "mind map"),
        ("gitgraph", "Git graph"),
        ("timeline", "timeline"),
        ("journey", "user journey"),
        ("quadrant", "quadrant chart"),
        ("requirement", "requirement diagram"),
        ("c4", "C4 diagram"),
        ("sankey", "Sankey diagram"),
        ("xychart", "XY chart"),
        ("block", "block diagram"),
        ("packet", "packet diagram"),
        ("kanban", "Kanban board"),
        ("architecture", "architecture diagram"),
        ("radar", "radar chart"),
        ("treemap", "treemap"),
        ("venn", "Venn diagram"),
    ];
    known
        .iter()
        .find(|(k, _)| id.starts_with(k))
        .map_or("diagram", |(_, v)| v)
}

#[cfg(test)]
mod tests;
