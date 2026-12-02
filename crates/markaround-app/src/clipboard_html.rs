//! The clipboard's HTML, for HTML-to-Markdown paste (`paste.rs`).
//!
//! GPUI's `ClipboardItem` holds text, images and file paths only: no
//! platform's reader takes HTML. So it is read here, from the clipboard
//! GPUI also reads, right after GPUI read its text:
//!
//! * macOS: the general pasteboard's `public.html` (NSPasteboardTypeHTML).
//!   Apps that put only RTF there (TextEdit, Pages) paste as text.
//! * Windows: "HTML Format" (CF_HTML), whose header of byte offsets
//!   `markaround_html::cf_html` reads.
//! * Linux and FreeBSD, under X11: the CLIPBOARD selection as `text/html`,
//!   asked for on a connection of our own (GPUI's serves its selections
//!   from its own thread, so asking never waits on ours). Under Wayland,
//!   where GPUI runs whenever `WAYLAND_DISPLAY` is set, a client sees the
//!   clipboard only through its own seat's data device, which GPUI keeps:
//!   HTML paste is not available there, and pastes are text.
//!
//! Anything that fails or takes longer than a moment is no HTML: the paste
//! falls back to the clipboard's text.

/// The most bytes read: HTML longer than `MAX_HTML` is pasted as text
/// anyway (a CF_HTML header is under 200 bytes).
#[cfg_attr(test, allow(dead_code))]
const LIMIT: usize = markaround_html::MAX_HTML + 4096;

/// The clipboard's HTML, if it holds some this platform lets us read.
#[cfg(not(test))]
pub(crate) fn read() -> Option<String> {
    platform_read()
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
fn platform_read() -> Option<String> {
    mac::read(LIMIT).map(|b| markaround_html::decode(&b))
}

#[cfg(target_os = "windows")]
#[cfg_attr(test, allow(dead_code))]
fn platform_read() -> Option<String> {
    win::read(LIMIT).and_then(|b| markaround_html::cf_html(&b))
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[cfg_attr(test, allow(dead_code))]
fn platform_read() -> Option<String> {
    x11::read(LIMIT).map(|b| markaround_html::decode(&b))
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "linux",
    target_os = "freebsd"
)))]
#[cfg_attr(test, allow(dead_code))]
fn platform_read() -> Option<String> {
    None
}

#[cfg(test)]
thread_local! {
    /// What tests put on the clipboard as HTML: they never read the real one.
    static FAKE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn read() -> Option<String> {
    FAKE.with(|f| f.borrow().clone())
}

#[cfg(test)]
pub(crate) fn set_for_test(html: Option<&str>) {
    FAKE.with(|f| *f.borrow_mut() = html.map(str::to_string));
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
mod mac {
    use objc2::rc::Retained;
    use objc2::{class, msg_send};
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;

    pub(super) fn read(limit: usize) -> Option<Vec<u8>> {
        // As GPUI's own pasteboard reader gets it.
        let pasteboard: Option<Retained<NSPasteboard>> =
            unsafe { msg_send![class!(NSPasteboard), generalPasteboard] };
        let data = pasteboard?.dataForType(&NSString::from_str("public.html"))?;
        if data.length() > limit {
            return None;
        }
        Some(data.to_vec())
    }
}

#[cfg(target_os = "windows")]
#[cfg_attr(test, allow(dead_code))]
mod win {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
        RegisterClipboardFormatW,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    /// Closes the clipboard when the read is done, however it ends.
    struct Open;

    impl Drop for Open {
        fn drop(&mut self) {
            // Nothing of the user's is lost if closing fails.
            let _ = unsafe { CloseClipboard() };
        }
    }

    pub(super) fn read(limit: usize) -> Option<Vec<u8>> {
        let format = unsafe { RegisterClipboardFormatW(windows::core::w!("HTML Format")) };
        if format == 0 || unsafe { IsClipboardFormatAvailable(format) }.is_err() {
            return None;
        }
        unsafe { OpenClipboard(None) }.ok()?;
        let _open = Open;
        let global = HGLOBAL(unsafe { GetClipboardData(format) }.ok()?.0);
        let size = unsafe { GlobalSize(global) };
        if size == 0 || size > limit {
            return None;
        }
        let ptr = unsafe { GlobalLock(global) } as *const u8;
        if ptr.is_null() {
            return None;
        }
        // SAFETY: GlobalLock returned the start of the block of `size` bytes,
        // locked (so unmoved) until GlobalUnlock below.
        let mut bytes = unsafe { std::slice::from_raw_parts(ptr, size) }.to_vec();
        let _ = unsafe { GlobalUnlock(global) };
        // The block may run past the text, which ends at a NUL.
        if let Some(end) = bytes.iter().position(|&b| b == 0) {
            bytes.truncate(end);
        }
        Some(bytes)
    }
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[cfg_attr(test, allow(dead_code))]
mod x11 {
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, Property, Window,
        WindowClass,
    };
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;

    /// How long the selection's owner has to answer, and to send each part
    /// of a large answer.
    const TIMEOUT: Duration = Duration::from_millis(500);

    pub(super) fn read(limit: usize) -> Option<Vec<u8>> {
        // GPUI runs on Wayland when it can (`select_backend`); the X11
        // clipboard is then XWayland's, not the one GPUI reads.
        if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
            return None;
        }
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        let win = conn.generate_id().ok()?;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            win,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .ok()?;
        let atom = |name: &[u8]| -> Option<Atom> {
            Some(conn.intern_atom(false, name).ok()?.reply().ok()?.atom)
        };
        let clipboard = atom(b"CLIPBOARD")?;
        let html = atom(b"text/html")?;
        let prop = atom(b"MARKAROUND_PASTE")?;
        let incr = atom(b"INCR")?;
        conn.convert_selection(win, clipboard, html, prop, x11rb::CURRENT_TIME)
            .ok()?;
        conn.flush().ok()?;
        // The owner's answer: the HTML in our property, or no property.
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Event::SelectionNotify(e) = next_event(&conn, deadline)? {
                if e.requestor == win {
                    if e.property == x11rb::NONE {
                        return None;
                    }
                    break;
                }
            }
        }
        let first = take(&conn, win, prop)?;
        if first.0 != incr {
            return (first.1.len() <= limit).then_some(first.1);
        }
        // INCR (ICCCM 2.7.2): taking the property asked for the first part;
        // each part comes as a new value, and an empty one ends it.
        let mut data = vec![];
        loop {
            let deadline = Instant::now() + TIMEOUT;
            loop {
                if let Event::PropertyNotify(e) = next_event(&conn, deadline)? {
                    if e.window == win && e.atom == prop && e.state == Property::NEW_VALUE {
                        break;
                    }
                }
            }
            let (_, part) = take(&conn, win, prop)?;
            if part.is_empty() {
                return Some(data);
            }
            data.extend_from_slice(&part);
            if data.len() > limit {
                return None;
            }
        }
    }

    /// Read and delete the property: its type and bytes.
    fn take(conn: &RustConnection, win: Window, prop: Atom) -> Option<(Atom, Vec<u8>)> {
        let r = conn
            .get_property(true, win, prop, AtomEnum::ANY, 0, u32::MAX / 4)
            .ok()?
            .reply()
            .ok()?;
        Some((r.type_, r.value))
    }

    fn next_event(conn: &RustConnection, deadline: Instant) -> Option<Event> {
        loop {
            if let Some(e) = conn.poll_for_event().ok()? {
                return Some(e);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
