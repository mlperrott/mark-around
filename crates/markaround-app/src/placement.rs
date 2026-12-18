//! Where a window opens (PRD 4.1): the first window of a launch where the
//! last window used was, and later ones cascaded from the active window.
//!
//! The active window's size, place, state (windowed, maximized or full
//! screen) and display are noted as it moves, resizes, changes display or
//! becomes active, and written a moment later, and at the latest on quit,
//! to `window.conf` in the state directory: plain `key = value` lines. The
//! first window of a launch is opened from it, on the display it names if
//! that is still connected (else the primary), shrunk and moved to lie
//! wholly within that display's usable area (the menu bar and Dock or
//! taskbar left out), so a window last seen on a monitor since unplugged
//! is never opened out of reach. A file that is missing or does not parse
//! leaves the system's default place.
//!
//! Places are in GPUI's coordinates, which on macOS are the display's own
//! (each display's top left is 0, 0), elsewhere the desktop's. On macOS a
//! window's bounds include its title bar, but a window is opened by the
//! size of what is under it: the title bar's height is kept too, and taken
//! off when it is opened, or each launch would make it taller.
//!
//! Not every system says a window is maximized (macOS never does), nor
//! where it goes back to (X11 gives the maximized bounds): each window's
//! bounds once it last rested windowed are kept, and a window filling
//! its display's usable area is maximized, restored to those.
//!
//! Later windows cascade 25 px from the active one, as GPUI would given
//! no bounds, but by the bounds kept here, title bar and all, or on macOS
//! each would be a title bar taller. Wayland compositors place windows
//! themselves: there only the size and state are restored.

use crate::paths::{write_whole, Durability};
use gpui_kit::{
    point, px, size, App, Bounds, DisplayId, Global, Pixels, Task, Window, WindowBounds, WindowId,
    WindowVisibility,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// The file's name in the state directory.
const FILE: &str = "window.conf";
/// How long a window rests before where it is is written.
const SETTLE: Duration = Duration::from_millis(500);
/// A restored window is never smaller than this, nor than its display.
const MIN_W: f32 = 320.0;
const MIN_H: f32 = 240.0;
/// How far a later window opens from the active one, as GPUI does.
const CASCADE: f32 = 25.0;
/// Each placement noted takes the next number.
static NOTED: AtomicU64 = AtomicU64::new(0);
/// One write at a time; it holds the number of the placement written
/// last, so a write that started late never puts back an older one.
static WRITING: Mutex<u64> = Mutex::new(0);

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
/// back to from maximized or full screen), its display's stable id, and
/// the height of its title bar where its bounds include it (macOS).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Placement {
    pub state: State,
    /// x, y, width, height in logical pixels, in GPUI's coordinates.
    pub bounds: [f32; 4],
    pub display: Option<String>,
    pub chrome: f32,
}

impl Placement {
    /// Read from the file's text; `None` if it lacks a usable size.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut state = State::Windowed;
        let mut bounds = [f32::NAN; 4];
        let mut display = None;
        let mut chrome = 0.0;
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
                "chrome" => chrome = num().unwrap_or(0.0).max(0.0),
                "display" if !v.is_empty() => display = Some(v.to_string()),
                _ => {}
            }
        }
        let p = Placement {
            state,
            bounds,
            display,
            chrome,
        };
        p.usable().then_some(p)
    }

    /// Its bounds are numbers, and of some size.
    fn usable(&self) -> bool {
        let [_, _, w, h] = self.bounds;
        self.bounds.iter().all(|n| n.is_finite()) && w > 0.0 && h > 0.0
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
            "# Where the last MarkAround window was.\nstate = {state}\nx = {x}\ny = {y}\nwidth = {w}\nheight = {h}\nchrome = {}\n",
            self.chrome
        );
        if let Some(d) = &self.display {
            text.push_str(&format!("display = {d}\n"));
        }
        text
    }

    /// Where `window` is now; `chrome` is its title bar's height as last
    /// measured, for a window not windowed now, and `rest` its bounds
    /// when it last rested windowed, if known.
    fn of(window: &Window, cx: &App, chrome: f32, rest: Option<[f32; 4]>) -> Self {
        let (mut state, b) = match window.window_bounds() {
            WindowBounds::Windowed(b) => (State::Windowed, b),
            WindowBounds::Maximized(b) => (State::Maximized, b),
            WindowBounds::Fullscreen(b) => (State::Fullscreen, b),
        };
        // Not every system says so in its bounds (X11, macOS).
        if window.is_fullscreen() {
            state = State::Fullscreen;
        } else if state == State::Windowed && window.is_maximized() {
            state = State::Maximized;
        }
        let chrome = if cfg!(target_os = "macos") && state == State::Windowed {
            f32::from(b.size.height - window.viewport_size().height).max(0.0)
        } else {
            chrome
        };
        let display = window
            .display(cx)
            .and_then(|d| d.uuid().ok())
            .map(|u| u.to_string());
        let now = [
            f32::from(b.origin.x),
            f32::from(b.origin.y),
            f32::from(b.size.width),
            f32::from(b.size.height),
        ];
        // Maximized goes back to where it last rested, which macOS and
        // X11 do not say.
        let bounds = match (state, rest) {
            (State::Maximized, Some(rest)) => rest,
            _ => now,
        };
        Placement {
            state,
            bounds,
            display,
            chrome,
        }
    }

    /// Where a window opened from one at `self` goes: 25 px on, back to
    /// the near edge of `area` on a side it would run past, as GPUI does.
    fn cascaded(&self, area: Bounds<Pixels>) -> Self {
        let [x, y, w, h] = self.bounds;
        let (left, top) = (f32::from(area.origin.x), f32::from(area.origin.y));
        let right = left + f32::from(area.size.width);
        let bottom = top + f32::from(area.size.height);
        let (nx, ny) = (x + CASCADE, y + CASCADE);
        let (fits_x, fits_y) = (nx + w <= right, ny + h <= bottom);
        let (x, y) = match (fits_x, fits_y) {
            (true, true) => (nx, ny),
            (false, true) => (left, y),
            (true, false) => (x, top),
            (false, false) => (left, top),
        };
        Placement {
            bounds: [x, y, w, h],
            ..self.clone()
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
/// the primary first: on its display if still connected, else the
/// primary; for a place with no display named, the display holding its
/// centre. Shrunk to fit that display's usable area and moved wholly into
/// it, its title bar then taken off its height. `None` with no display.
pub(crate) fn restore<I: Copy>(p: &Placement, screens: &[Screen<I>]) -> Option<(WindowBounds, I)> {
    let screen = pick(p, screens)?;
    let [x, y, w, h] = p.bounds;
    let a = screen.area;
    let (aw, ah) = (f32::from(a.size.width), f32::from(a.size.height));
    let w = w.max(MIN_W.min(aw)).min(aw);
    let h = h.max(MIN_H.min(ah)).min(ah);
    let (left, top) = (f32::from(a.origin.x), f32::from(a.origin.y));
    // Never past its far edge, nor before its near one; no `clamp`, which
    // a rounding error in `left + aw - w` could make panic.
    let x = x.min(left + (aw - w)).max(left);
    let y = y.min(top + (ah - h)).max(top);
    let open_h = (h - p.chrome).max(1.0);
    let b = Bounds::new(point(px(x), px(y)), size(px(w), px(open_h)));
    let bounds = match p.state {
        State::Windowed => WindowBounds::Windowed(b),
        State::Maximized => WindowBounds::Maximized(b),
        State::Fullscreen => WindowBounds::Fullscreen(b),
    };
    Some((bounds, screen.id))
}

/// The display `p` opens on: the one it names if connected, else the
/// first (the primary); if it names none, the one holding its centre.
/// Displays of no size are passed over.
fn pick<'a, I>(p: &Placement, screens: &'a [Screen<I>]) -> Option<&'a Screen<I>> {
    let sized = |s: &&Screen<I>| {
        let (o, z) = (s.area.origin, s.area.size);
        let all = [o.x, o.y, z.width, z.height].map(f32::from);
        all.iter().all(|n| n.is_finite()) && all[2] > 0.0 && all[3] > 0.0
    };
    let [x, y, w, h] = p.bounds;
    let centre = point(px(x + w / 2.0), px(y + h / 2.0));
    let mut usable = screens.iter().filter(sized);
    match &p.display {
        Some(d) => usable
            .clone()
            .find(|s| s.uuid.as_ref() == Some(d))
            .or_else(|| usable.next()),
        None => usable
            .clone()
            .find(|s| s.area.contains(&centre))
            .or_else(|| usable.next()),
    }
}

/// Where a window about to open goes, and on which display: the first of
/// a launch where the last used was, a later one cascaded from the
/// active one; `None` for the system's default.
pub(crate) fn opening(cx: &mut App) -> (Option<WindowBounds>, Option<DisplayId>) {
    cx.default_global::<Pending>().opening = None;
    let at = if cx.windows().is_empty() {
        first_window(cx)
    } else {
        next_window(cx)
    };
    at.unzip()
}

/// Where the first window of a launch opens: where a window of this run
/// last was, else from the file.
fn first_window(cx: &mut App) -> Option<(WindowBounds, DisplayId)> {
    let pending = cx.default_global::<Pending>();
    let p = match pending.last.clone() {
        Some(p) => p,
        None => {
            let p = Placement::parse(&std::fs::read_to_string(path()?).ok()?)?;
            // Written already: the first activation need not write it.
            pending.last = Some(p.clone());
            pending.written = Some(p.clone());
            pending.chrome = p.chrome;
            p
        }
    };
    open_at(&p, cx)
}

/// Where a later window opens: cascaded from the active one, by its
/// bounds as kept here rather than GPUI's, which on macOS would make each
/// a title bar taller.
fn next_window(cx: &mut App) -> Option<(WindowBounds, DisplayId)> {
    let active = cx.active_window()?;
    let p = active
        .update(cx, |_, window, cx| measure(window, cx))
        .ok()?;
    if !p.usable() {
        return None;
    }
    let area = pick(&p, &screens(cx))?.area;
    open_at(&p.cascaded(area), cx)
}

/// The displays, the primary first, the fallback.
fn screens(cx: &App) -> Vec<Screen<DisplayId>> {
    let mut displays = cx.displays();
    if let Some(primary) = cx.primary_display() {
        let id = primary.id();
        displays.sort_by_key(|d| d.id() != id);
    }
    displays
        .iter()
        .map(|d| Screen {
            id: d.id(),
            uuid: d.uuid().ok().map(|u| u.to_string()),
            area: d.visible_bounds(),
        })
        .collect()
}

/// Open a window at `p`, made to fit; its bounds, title bar and all, are
/// kept for [`opened`] as where it goes back to from maximized.
fn open_at(p: &Placement, cx: &mut App) -> Option<(WindowBounds, DisplayId)> {
    let (at, id) = restore(p, &screens(cx))?;
    let b = at.get_bounds();
    cx.default_global::<Pending>().opening = Some([
        f32::from(b.origin.x),
        f32::from(b.origin.y),
        f32::from(b.size.width),
        f32::from(b.size.height) + p.chrome,
    ]);
    Some((at, id))
}

/// `window` has just opened, at what [`opening`] said: keep that as
/// where it goes back to from maximized, and note where it is once it is
/// drawn, as it may be active already, before it could be observed.
pub(crate) fn opened(window: &mut Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let pending = cx.default_global::<Pending>();
    if let Some(b) = pending.opening.take() {
        pending.rest.insert(id, b);
    }
    window.on_next_frame(|window, cx| note(window, cx));
}

/// Where `window` is now, by what is kept of it.
fn measure(window: &Window, cx: &mut App) -> Placement {
    let id = window.window_handle().window_id();
    let pending = cx.default_global::<Pending>();
    let (chrome, rest) = (pending.chrome, pending.rest.get(&id).copied());
    Placement::of(window, cx, chrome, rest)
}

/// Where the active window last was, what of it is written, the wait
/// before the next write, the title bar's height last measured, where
/// each window last rested windowed, and where the window opening now
/// goes.
#[derive(Default)]
struct Pending {
    last: Option<Placement>,
    written: Option<Placement>,
    write: Option<Task<()>>,
    chrome: f32,
    rest: HashMap<WindowId, [f32; 4]>,
    opening: Option<[f32; 4]>,
}

impl Global for Pending {}

/// Write `p`, placement number `n`, to `path`, unless a newer one is
/// written already.
fn write(path: &Path, p: &Placement, n: u64) -> std::io::Result<()> {
    let mut last = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    if n <= *last {
        return Ok(());
    }
    write_whole(path, p.to_text().as_bytes(), Durability::Synced)?;
    *last = n;
    Ok(())
}

/// `window` moved, resized, changed display or became active: write where
/// it is once it has rested. Only the active window, shown: the next
/// launch restores where the window last used was, and a minimized one
/// says nothing useful.
pub(crate) fn note(window: &Window, cx: &mut App) {
    let Some(path) = path() else {
        return;
    };
    if !window.is_window_active() || window.visibility() != WindowVisibility::Visible {
        return;
    }
    let p = measure(window, cx);
    if !p.usable() {
        return;
    }
    let pending = cx.default_global::<Pending>();
    pending.chrome = p.chrome;
    if pending.last.as_ref() == Some(&p) {
        return;
    }
    pending.last = Some(p.clone());
    let n = NOTED.fetch_add(1, Ordering::SeqCst) + 1;
    let id = window.window_handle().window_id();
    let bg = cx.background_executor().clone();
    let task = cx.spawn(async move |cx| {
        bg.timer(SETTLE).await;
        // Rested windowed: where it goes back to from maximized. Not
        // before, nor the sizes a zoom passes through.
        if p.state == State::Windowed {
            let b = p.bounds;
            cx.update(|cx| cx.default_global::<Pending>().rest.insert(id, b));
        }
        let kept = p.clone();
        let written = bg.spawn(async move { write(&path, &kept, n) }).await;
        match written {
            Ok(()) => {
                cx.update(|cx| cx.default_global::<Pending>().written = Some(p));
            }
            Err(e) => eprintln!("markaround: could not keep where the window is: {e}"),
        }
    });
    cx.default_global::<Pending>().write = Some(task);
}

/// The app is quitting: write where the window last used was now, if it
/// is not written yet.
pub(crate) fn flush(cx: &mut App) {
    let Some(path) = path() else {
        return;
    };
    let pending = cx.default_global::<Pending>();
    pending.write = None;
    let Some(p) = pending
        .last
        .clone()
        .filter(|p| pending.written.as_ref() != Some(p))
    else {
        return;
    };
    match write(&path, &p, NOTED.load(Ordering::SeqCst)) {
        Ok(()) => pending.written = Some(p),
        Err(e) => eprintln!("markaround: could not keep where the window is: {e}"),
    }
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
            chrome: 0.0,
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
    fn a_later_window_opens_25_on_and_back_to_the_edge_it_would_pass() {
        let screen = area(0.0, 30.0, 1400.0, 800.0);
        let at = |b: [f32; 4]| {
            placed(State::Windowed, b, Some("d"))
                .cascaded(screen)
                .bounds
        };
        assert_eq!(
            at([200.0, 150.0, 900.0, 632.0]),
            [225.0, 175.0, 900.0, 632.0]
        );
        // Would pass the right edge: back to the left, same height.
        assert_eq!(at([490.0, 100.0, 900.0, 600.0]), [0.0, 100.0, 900.0, 600.0]);
        // Would pass the bottom: back to the top.
        assert_eq!(
            at([100.0, 220.0, 900.0, 600.0]),
            [100.0, 30.0, 900.0, 600.0]
        );
        assert_eq!(at([490.0, 220.0, 900.0, 600.0]), [0.0, 30.0, 900.0, 600.0]);
    }

    #[test]
    fn a_later_window_keeps_the_size_and_title_bar_of_the_one_before() {
        // macOS: a 632 frame of which 32 is title bar opens by its 600
        // under the bar, so a window cascaded from it is no taller.
        let screens = [Screen {
            id: 1,
            uuid: Some("d".to_string()),
            area: area(0.0, 33.0, 1470.0, 833.0),
        }];
        let mut first = placed(State::Windowed, [200.0, 150.0, 900.0, 632.0], Some("d"));
        first.chrome = 32.0;
        let next = first.cascaded(screens[0].area);
        let (b, _) = restore(&next, &screens).unwrap();
        assert_eq!(b, WindowBounds::Windowed(area(225.0, 175.0, 900.0, 600.0)));
    }

    #[test]
    fn a_write_that_starts_late_never_puts_back_an_older_placement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let newer = placed(State::Windowed, [10.0, 20.0, 800.0, 600.0], None);
        let older = placed(State::Maximized, [0.0, 0.0, 400.0, 300.0], None);
        let n = NOTED.fetch_add(2, Ordering::SeqCst) + 2;
        write(&path, &newer, n).unwrap();
        write(&path, &older, n - 1).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(Placement::parse(&text), Some(newer));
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

    /// Neon: a display whose usable area starts at a fraction, as one at
    /// 150% does, never makes it panic, however wide the window was.
    #[test]
    fn a_fractional_display_never_panics() {
        let s = vec![Screen {
            id: 1,
            uuid: Some("d".into()),
            area: area(960., 0., 1706.6666, 1013.3333),
        }];
        for w in [1706.6666, 5000., 1.] {
            let p = placed(State::Windowed, [-9999., 9999., w, 2000.], Some("d"));
            let (b, _) = restore(&p, &s).unwrap();
            let b = b.get_bounds();
            assert!(b.left() >= px(960.) && b.right() <= px(960. + 1706.6666 + 0.01));
            assert!(b.top() >= px(0.) && b.bottom() <= px(1013.3333 + 0.01));
        }
    }

    /// Neon: a display named but gone means the primary, even with the
    /// window's centre over another; displays of no size are passed over.
    #[test]
    fn a_named_display_gone_means_the_primary() {
        let p = placed(State::Windowed, [2000., 100., 600., 400.], Some("gone"));
        assert_eq!(restore(&p, &screens()).map(|r| r.1), Some(1));
        let mut s = screens();
        s.insert(
            0,
            Screen {
                id: 9,
                uuid: None,
                area: area(0., 0., 0., f32::NAN),
            },
        );
        assert_eq!(restore(&p, &s).map(|r| r.1), Some(1));
    }

    /// Neon: on macOS a window opens by the size under its title bar, so
    /// the title bar kept is taken off; a byte order mark is no matter.
    #[test]
    fn the_title_bar_is_taken_off_and_a_bom_is_no_matter() {
        let mut p = placed(State::Windowed, [100., 100., 800., 628.], Some("main"));
        p.chrome = 28.0;
        let text = format!("\u{feff}{}", p.to_text());
        assert_eq!(Placement::parse(&text), Some(p.clone()));
        let (b, _) = restore(&p, &screens()).unwrap();
        assert_eq!(b.get_bounds().size, size(px(800.), px(600.)));
    }
}
