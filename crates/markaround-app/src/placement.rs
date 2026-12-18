//! Where a window opens (PRD 4.1): the first window of a launch where the
//! last window used was, and later ones cascaded from the active window.
//!
//! The window's size, place, state (windowed, maximized or full screen)
//! and display are noted as it moves, resizes or becomes active, and
//! written a moment later to `window.conf` in the state directory: plain
//! `key = value` lines. The first window of a launch is opened from it,
//! on the display it names if that is still connected, and moved and
//! shrunk to lie wholly within that display's usable area (the menu bar
//! and Dock or taskbar left out), so a window last seen on a monitor
//! since unplugged is never opened out of reach. A file that is missing
//! or does not parse leaves the system's default place.
//!
//! Later windows cascade from the active one, which GPUI does when given
//! no bounds. Wayland compositors place windows themselves: there only
//! the size and state are restored.

use crate::paths::{write_whole, Durability};
use gpui_kit::{
    point, px, size, App, Bounds, DisplayId, Global, Pixels, Task, Window, WindowBounds,
};
use std::path::PathBuf;
use std::time::Duration;

/// The file's name in the state directory.
const FILE: &str = "window.conf";
/// How long a window rests before where it is is written.
const SETTLE: Duration = Duration::from_millis(500);
/// A restored window is never smaller than this, nor than its display.
const MIN_W: f32 = 320.0;
const MIN_H: f32 = 240.0;

/// Where the file is. `None` in tests, which never touch the user's.
fn path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    Some(crate::paths::state_dir().join(FILE))
}

/// A window's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Windowed,
    Maximized,
    Fullscreen,
}

/// Where a window was: its state, its bounds when windowed (those it goes
/// back to from maximized or full screen), and its display's stable id.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Placement {
    pub state: State,
    /// x, y, width, height in logical pixels, in the system's global
    /// coordinates.
    pub bounds: [f32; 4],
    pub display: Option<String>,
}

impl Placement {
    /// Read from the file's text; `None` if it lacks a usable size.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut state = State::Windowed;
        let mut bounds = [f32::NAN; 4];
        let mut display = None;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let v = v.trim();
            let num = || v.parse::<f32>().ok().filter(|n| n.is_finite());
            match k.trim() {
                "state" => {
                    state = match v {
                        "maximized" => State::Maximized,
                        "fullscreen" => State::Fullscreen,
                        _ => State::Windowed,
                    }
                }
                "x" => bounds[0] = num()?,
                "y" => bounds[1] = num()?,
                "width" => bounds[2] = num()?,
                "height" => bounds[3] = num()?,
                "display" if !v.is_empty() => display = Some(v.to_string()),
                _ => {}
            }
        }
        let ok = bounds.iter().all(|n| n.is_finite()) && bounds[2] > 0.0 && bounds[3] > 0.0;
        ok.then_some(Placement {
            state,
            bounds,
            display,
        })
    }

    /// As the file's text.
    pub(crate) fn to_text(&self) -> String {
        let state = match self.state {
            State::Windowed => "windowed",
            State::Maximized => "maximized",
            State::Fullscreen => "fullscreen",
        };
        let [x, y, w, h] = self.bounds;
        let mut text = format!(
            "# Where the last MarkAround window was.\nstate = {state}\nx = {x}\ny = {y}\nwidth = {w}\nheight = {h}\n"
        );
        if let Some(d) = &self.display {
            text.push_str(&format!("display = {d}\n"));
        }
        text
    }

    /// Where `window` is now.
    fn of(window: &Window, cx: &App) -> Self {
        let (state, b) = match window.window_bounds() {
            WindowBounds::Windowed(b) => (State::Windowed, b),
            WindowBounds::Maximized(b) => (State::Maximized, b),
            WindowBounds::Fullscreen(b) => (State::Fullscreen, b),
        };
        let display = window
            .display(cx)
            .and_then(|d| d.uuid().ok())
            .map(|u| u.to_string());
        Placement {
            state,
            bounds: [
                f32::from(b.origin.x),
                f32::from(b.origin.y),
                f32::from(b.size.width),
                f32::from(b.size.height),
            ],
            display,
        }
    }
}

/// A display a window could open on: its id, stable id and usable area.
#[derive(Debug, Clone)]
pub(crate) struct Screen<I> {
    pub id: I,
    pub uuid: Option<String>,
    pub area: Bounds<Pixels>,
}

/// Where to open a window last at `p`, given the displays connected now,
/// the primary first: on its display if still connected, else on the one
/// holding its centre, else the primary; shrunk to fit that display's
/// usable area and moved wholly into it. `None` with no display.
pub(crate) fn restore<I: Copy>(p: &Placement, screens: &[Screen<I>]) -> Option<(WindowBounds, I)> {
    let [x, y, w, h] = p.bounds;
    let centre = point(px(x + w / 2.0), px(y + h / 2.0));
    let screen = screens
        .iter()
        .find(|s| s.uuid.is_some() && s.uuid == p.display)
        .or_else(|| screens.iter().find(|s| s.area.contains(&centre)))
        .or_else(|| screens.first())?;
    let a = screen.area;
    let (aw, ah) = (f32::from(a.size.width), f32::from(a.size.height));
    let w = w.max(MIN_W.min(aw)).min(aw);
    let h = h.max(MIN_H.min(ah)).min(ah);
    let left = f32::from(a.origin.x);
    let top = f32::from(a.origin.y);
    let x = x.clamp(left, left + aw - w);
    let y = y.clamp(top, top + ah - h);
    let b = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
    let bounds = match p.state {
        State::Windowed => WindowBounds::Windowed(b),
        State::Maximized => WindowBounds::Maximized(b),
        State::Fullscreen => WindowBounds::Fullscreen(b),
    };
    Some((bounds, screen.id))
}

/// Where the first window of a launch opens, from the file: `None` for
/// the system's default.
pub(crate) fn first_window(cx: &App) -> Option<(WindowBounds, DisplayId)> {
    let text = std::fs::read_to_string(path()?).ok()?;
    let p = Placement::parse(&text)?;
    let mut displays = cx.displays();
    // The primary first, the fallback.
    if let Some(primary) = cx.primary_display() {
        let id = primary.id();
        displays.sort_by_key(|d| d.id() != id);
    }
    let screens: Vec<Screen<DisplayId>> = displays
        .iter()
        .map(|d| Screen {
            id: d.id(),
            uuid: d.uuid().ok().map(|u| u.to_string()),
            area: d.visible_bounds(),
        })
        .collect();
    restore(&p, &screens)
}

/// What is to be written, and the wait before it is.
#[derive(Default)]
struct Pending {
    last: Option<Placement>,
    write: Option<Task<()>>,
}

impl Global for Pending {}

/// `window` moved, resized or became active: write where it is once it
/// has rested. An inactive window's move is not noted: the active one's
/// place is what the next launch restores.
pub(crate) fn note(window: &Window, cx: &mut App) {
    let Some(path) = path() else {
        return;
    };
    if !window.is_window_active() {
        return;
    }
    let p = Placement::of(window, cx);
    let pending = cx.default_global::<Pending>();
    if pending.last.as_ref() == Some(&p) {
        return;
    }
    pending.last = Some(p.clone());
    let bg = cx.background_executor().clone();
    let write = cx.spawn(async move |_| {
        bg.timer(SETTLE).await;
        let text = p.to_text();
        let written = bg
            .spawn(async move { write_whole(&path, text.as_bytes(), Durability::Synced) })
            .await;
        if let Err(e) = written {
            eprintln!("markaround: could not keep where the window is: {e}");
        }
    });
    cx.default_global::<Pending>().write = Some(write);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn placed(state: State, b: [f32; 4], display: Option<&str>) -> Placement {
        Placement {
            state,
            bounds: b,
            display: display.map(str::to_string),
        }
    }

    fn screens() -> Vec<Screen<u32>> {
        vec![
            Screen {
                id: 1,
                uuid: Some("main".into()),
                area: area(0., 25., 1440., 875.),
            },
            Screen {
                id: 2,
                uuid: Some("side".into()),
                area: area(1440., 0., 1920., 1080.),
            },
        ]
    }

    #[test]
    fn it_reads_back_what_it_writes() {
        for state in [State::Windowed, State::Maximized, State::Fullscreen] {
            let p = placed(state, [10.5, -20., 800., 600.], Some("abc-1"));
            assert_eq!(Placement::parse(&p.to_text()), Some(p));
        }
        let p = placed(State::Windowed, [1., 2., 3., 4.], None);
        assert_eq!(Placement::parse(&p.to_text()), Some(p));
        // Missing, nonsense or no size: none.
        assert_eq!(Placement::parse(""), None);
        assert_eq!(
            Placement::parse("x = 1\ny = 2\nwidth = 0\nheight = 5"),
            None
        );
        assert_eq!(
            Placement::parse("x = nan\ny = 2\nwidth = 5\nheight = 5"),
            None
        );
        assert_eq!(Placement::parse("x = 1\ny = 2\nwidth = 5"), None);
    }

    /// On its display, still connected, it is where it was, in the state
    /// it was in.
    #[test]
    fn it_opens_where_it_was() {
        let p = placed(State::Maximized, [1500., 100., 900., 700.], Some("side"));
        assert_eq!(
            restore(&p, &screens()),
            Some((WindowBounds::Maximized(area(1500., 100., 900., 700.)), 2))
        );
    }

    /// A window last on a display since unplugged opens on the primary,
    /// moved and shrunk into its usable area, under the menu bar.
    #[test]
    fn a_window_on_a_display_gone_opens_on_the_primary() {
        let p = placed(State::Windowed, [3500., -50., 2000., 1200.], Some("gone"));
        assert_eq!(
            restore(&p, &screens()),
            Some((WindowBounds::Windowed(area(0., 25., 1440., 875.)), 1))
        );
    }

    /// Without a stable id (Wayland), the display holding its centre; a
    /// window partly off it is moved wholly onto it.
    #[test]
    fn without_an_id_the_display_holding_its_centre() {
        let p = placed(State::Windowed, [3000., 700., 600., 400.], None);
        assert_eq!(
            restore(&p, &screens()),
            Some((WindowBounds::Windowed(area(2760., 680., 600., 400.)), 2))
        );
        // A tiny window grows to a usable size.
        let p = placed(State::Windowed, [100., 100., 10., 10.], Some("main"));
        let (b, _) = restore(&p, &screens()).unwrap();
        assert_eq!(b.get_bounds().size, size(px(MIN_W), px(MIN_H)));
        assert_eq!(restore::<u32>(&p, &[]), None);
    }
}
