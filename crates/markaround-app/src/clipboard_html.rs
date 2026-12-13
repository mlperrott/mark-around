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
    /// How many times it was read: each read is a trip to the platform.
    static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn read() -> Option<String> {
    READS.with(|r| r.set(r.get() + 1));
    FAKE.with(|f| f.borrow().clone())
}

/// How many times this thread's tests read the clipboard's HTML.
#[cfg(test)]
pub(crate) fn reads_for_test() -> usize {
    READS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn set_for_test(html: Option<&str>) {
    FAKE.with(|f| *f.borrow_mut() = html.map(str::to_string));
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
mod mac {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;

    pub(super) fn read(limit: usize) -> Option<Vec<u8>> {
        let data =
            NSPasteboard::generalPasteboard().dataForType(&NSString::from_str("public.html"))?;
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
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, Property, Window,
        WindowClass,
    };
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;

    /// How long a whole read may take, from asking to the last part of a
    /// large (INCR) answer. The paste waits on it on the UI thread, so it
    /// is short: an owner that is slower pastes its text.
    const TIMEOUT: Duration = Duration::from_millis(750);

    /// Our connection, its window and the atoms we use: made on the first
    /// read and kept, so a paste pays only the owner's answer. Dropped
    /// after a read that did not end cleanly, whose late events must not
    /// reach the next read.
    static SESSION: Mutex<Option<Session>> = Mutex::new(None);

    struct Session {
        conn: RustConnection,
        win: Window,
        clipboard: Atom,
        html: Atom,
        prop: Atom,
        incr: Atom,
    }

    /// A read that ended uncleanly: its connection is not reused.
    struct Broken;

    pub(super) fn read(limit: usize) -> Option<Vec<u8>> {
        // GPUI runs on Wayland when it can (`select_backend`); the X11
        // clipboard is then XWayland's, not the one GPUI reads.
        if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
            return None;
        }
        let deadline = Instant::now() + TIMEOUT;
        let mut session = SESSION.lock().unwrap_or_else(|p| p.into_inner());
        if session.is_none() {
            *session = Session::open();
        }
        match session.as_ref()?.read(limit, deadline) {
            Ok(html) => html,
            Err(Broken) => {
                *session = None;
                None
            }
        }
    }

    impl Session {
        fn open() -> Option<Session> {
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
            // Asked together: one round trip.
            let cookies = [
                &b"CLIPBOARD"[..],
                b"text/html",
                b"MARKAROUND_PASTE",
                b"INCR",
            ]
            .map(|name| conn.intern_atom(false, name).ok());
            let [clipboard, html, prop, incr] = cookies.map(|c| Some(c?.reply().ok()?.atom));
            Some(Session {
                win,
                clipboard: clipboard?,
                html: html?,
                prop: prop?,
                incr: incr?,
                conn,
            })
        }

        /// The CLIPBOARD selection as `text/html`: None when its owner has
        /// none, or more than `limit` bytes.
        fn read(&self, limit: usize, deadline: Instant) -> Result<Option<Vec<u8>>, Broken> {
            let conn = &self.conn;
            // Nothing is left from an earlier read that ended cleanly but
            // stray events (our own property deletions).
            while conn.poll_for_event().map_err(|_| Broken)?.is_some() {}
            conn.convert_selection(
                self.win,
                self.clipboard,
                self.html,
                self.prop,
                x11rb::CURRENT_TIME,
            )
            .map_err(|_| Broken)?;
            conn.flush().map_err(|_| Broken)?;
            // The owner's answer: the HTML in our property, or no property.
            loop {
                if let Event::SelectionNotify(e) = self.next_event(deadline)? {
                    if e.requestor == self.win {
                        if e.property == x11rb::NONE {
                            return Ok(None);
                        }
                        break;
                    }
                }
            }
            let first = self.take(limit)?;
            let hint = match first_answer(first, self.html, self.incr) {
                First::Done(html) => return Ok(html),
                First::Incr(hint) => hint,
            };
            // INCR (ICCCM 2.7.2): the value is a lower bound on the size.
            // Taking the property asked for the first part; each part
            // comes as a new value, and an empty one ends it.
            if hint > limit {
                return Err(Broken);
            }
            let mut data = Vec::with_capacity(hint);
            loop {
                loop {
                    if let Event::PropertyNotify(e) = self.next_event(deadline)? {
                        if e.window == self.win
                            && e.atom == self.prop
                            && e.state == Property::NEW_VALUE
                        {
                            break;
                        }
                    }
                }
                let part = self.take(limit - data.len())?;
                // The rest of the parts are still coming: never reused.
                if !part.whole || !incr_part_is_html(&part, self.html) {
                    return Err(Broken);
                }
                if part.value.is_empty() {
                    return Ok(Some(data));
                }
                data.extend_from_slice(&part.value);
            }
        }

        /// Read and delete the property, at most `limit` bytes of it.
        fn take(&self, limit: usize) -> Result<Part, Broken> {
            // In 32-bit units, rounded up: a value of exactly `limit`
            // bytes is whole.
            let words = u32::try_from(limit.div_ceil(4)).unwrap_or(u32::MAX / 4);
            let r = self
                .conn
                .get_property(true, self.win, self.prop, AtomEnum::ANY, 0, words)
                .map_err(|_| Broken)?
                .reply()
                .map_err(|_| Broken)?;
            let whole = r.bytes_after == 0 && r.value.len() <= limit;
            if r.bytes_after > 0 {
                // Too long: the server deletes only a property read whole.
                self.conn
                    .delete_property(self.win, self.prop)
                    .map_err(|_| Broken)?;
            }
            let word = r.value32().and_then(|mut w| w.next());
            Ok(Part {
                type_: r.type_,
                value: r.value,
                word,
                whole,
            })
        }

        fn next_event(&self, deadline: Instant) -> Result<Event, Broken> {
            loop {
                if let Some(e) = self.conn.poll_for_event().map_err(|_| Broken)? {
                    return Ok(e);
                }
                if Instant::now() >= deadline {
                    return Err(Broken);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    /// What the owner's first answer says.
    #[derive(Debug, PartialEq)]
    enum First {
        /// The whole answer: the HTML, or None.
        Done(Option<Vec<u8>>),
        /// Sent in parts (INCR), at least this many bytes.
        Incr(usize),
    }

    /// The first answer to asking for `text/html`. Only a value typed
    /// `text/html` is HTML: lax owners (xclip, some terminals) send their
    /// plain text whatever was asked, typed as what they hold
    /// (`UTF8_STRING`), and that text pasted as HTML loses its line breaks
    /// and anything that looks like a tag.
    fn first_answer(first: Part, html: Atom, incr: Atom) -> First {
        if first.type_ == incr {
            First::Incr(first.word.unwrap_or(0) as usize)
        } else if first.type_ == html && first.whole {
            First::Done(Some(first.value))
        } else {
            First::Done(None)
        }
    }

    /// An INCR part is HTML too, or the empty part that ends the answer
    /// (whose type some owners leave unset).
    fn incr_part_is_html(part: &Part, html: Atom) -> bool {
        part.value.is_empty() || part.type_ == html
    }

    struct Part {
        type_: Atom,
        value: Vec<u8>,
        /// Its first 32-bit value, when its format is 32.
        word: Option<u32>,
        /// All of the property was read, and it fits the limit.
        whole: bool,
    }

    /// Under an X server with xclip (`xvfb-run cargo test -p markaround-app
    /// --bins x11_ -- --ignored`): a real owner's HTML, small and INCR.
    #[cfg(test)]
    mod tests {
        use super::{first_answer, incr_part_is_html, First, Part};
        use std::io::Write;
        use std::process::{Command, Stdio};

        const HTML: u32 = 300;
        const INCR: u32 = 301;
        const UTF8_STRING: u32 = 302;

        fn part(type_: u32, value: &[u8], whole: bool) -> Part {
            Part {
                type_,
                value: value.to_vec(),
                word: None,
                whole,
            }
        }

        /// E2E bug: xclip holding plain text answered the `text/html`
        /// request with it, typed `UTF8_STRING`; the paste ran it through
        /// the HTML converter (line breaks and `<script>` lost).
        #[test]
        fn only_a_value_typed_text_html_is_html() {
            let text = b"# Keep Me\n<script>x</script>\n";
            let html = first_answer(part(HTML, b"<b>hi</b>", true), HTML, INCR);
            assert_eq!(html, First::Done(Some(b"<b>hi</b>".to_vec())));
            let plain = first_answer(part(UTF8_STRING, text, true), HTML, INCR);
            assert_eq!(plain, First::Done(None));
            let cut = first_answer(part(HTML, b"<b>", false), HTML, INCR);
            assert_eq!(cut, First::Done(None));
            let mut incr = part(INCR, &[], true);
            incr.word = Some(5000);
            assert_eq!(first_answer(incr, HTML, INCR), First::Incr(5000));
            // INCR parts: HTML, or the empty end of any type.
            assert!(incr_part_is_html(&part(HTML, b"<p>", true), HTML));
            assert!(incr_part_is_html(&part(UTF8_STRING, b"", true), HTML));
            assert!(!incr_part_is_html(&part(UTF8_STRING, text, true), HTML));
        }

        fn own(html: &[u8]) -> std::process::Child {
            let mut c = Command::new("xclip")
                .args(["-selection", "clipboard", "-t", "text/html", "-loops", "1"])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            c.stdin.take().unwrap().write_all(html).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            c
        }

        #[test]
        #[ignore = "needs an X server and xclip"]
        fn x11_reads_html_small_and_incr() {
            let small = b"<b>hi</b>".to_vec();
            let mut c = own(&small);
            assert_eq!(super::read(1 << 20), Some(small.clone()));
            let _ = c.wait();
            // Over xclip's 4 MB chunk (a quarter of Xvfb's largest
            // request): sent INCR.
            let big: Vec<u8> = b"<p>x</p>".repeat(600_000);
            let mut c = own(&big);
            assert_eq!(super::read(8 << 20).map(|b| b.len()), Some(big.len()));
            let _ = c.wait();
            // Over the limit, as one value and INCR: none, and the next
            // read still works.
            for (len, limit) in [(100_000, 1000), (600_000, 1 << 20)] {
                let mut c = own(&b"<p>x</p>".repeat(len));
                assert_eq!(super::read(limit), None);
                let _ = c.kill();
                let _ = c.wait();
            }
            let mut c = own(&small);
            assert_eq!(super::read(1 << 20), Some(small));
            let _ = c.wait();
            // Plain text, which xclip sends for any target: not HTML.
            let mut c = Command::new("xclip")
                .args(["-selection", "clipboard", "-loops", "1"])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            c.stdin.take().unwrap().write_all(b"# Plain\n").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            assert_eq!(super::read(1 << 20), None);
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
