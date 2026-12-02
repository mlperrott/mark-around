//! The clipboard's HTML as each platform stores it, as text. Reading the
//! clipboard is the app's (it is platform code); making sense of the
//! bytes is here, where it can be tested anywhere.

/// HTML bytes from the clipboard (Linux `text/html`): UTF-8, or UTF-16
/// with a byte order mark (older Firefox).
pub fn decode(bytes: &[u8]) -> String {
    let utf16 = |be: bool, b: &[u8]| {
        let units: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&p| {
                if be {
                    u16::from_be_bytes(p)
                } else {
                    u16::from_le_bytes(p)
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(false, rest),
        [0xFE, 0xFF, rest @ ..] => utf16(true, rest),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// The HTML in Windows' "HTML Format" (CF_HTML): a header of byte offsets
/// (`StartHTML:0000000105`) before UTF-8 HTML. The whole document
/// (`StartHTML`..`EndHTML`) when its offsets are sound, so elements around
/// the fragment (a `<pre>`, a `<table>`) are kept; else the fragment; else
/// everything after the header. None if there is no header.
pub fn cf_html(bytes: &[u8]) -> Option<String> {
    let mut fields = std::collections::HashMap::new();
    let mut header_end = 0;
    for line in bytes.split_inclusive(|&b| b == b'\n') {
        let text = String::from_utf8_lossy(line);
        let text = text.trim_end();
        if text.starts_with('<') {
            break;
        }
        match text.split_once(':') {
            Some((k, v)) if !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphabetic()) => {
                fields.insert(k.to_string(), v.trim().to_string());
            }
            _ => break,
        }
        header_end += line.len();
    }
    if !fields.contains_key("Version") {
        return None;
    }
    let offset = |k: &str| fields.get(k).and_then(|v| v.parse::<usize>().ok());
    let range = |s: &str, e: &str| {
        let (s, e) = (offset(s)?, offset(e)?);
        (header_end <= s && s <= e && e <= bytes.len()).then_some(s..e)
    };
    let r = range("StartHTML", "EndHTML")
        .or_else(|| range("StartFragment", "EndFragment"))
        .unwrap_or(header_end..bytes.len());
    let html = bytes.get(r)?;
    Some(String::from_utf8_lossy(html).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Chrome puts on Windows' clipboard.
    fn chrome(body: &str) -> Vec<u8> {
        let pre = "<html>\r\n<body>\r\n<!--StartFragment-->";
        let post = "<!--EndFragment-->\r\n</body>\r\n</html>";
        let header_len = "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\n\
                          StartFragment:0000000000\r\nEndFragment:0000000000\r\n"
            .len();
        let start_html = header_len;
        let start_frag = start_html + pre.len();
        let end_frag = start_frag + body.len();
        let end_html = end_frag + post.len();
        format!(
            "Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\n\
             StartFragment:{start_frag:010}\r\nEndFragment:{end_frag:010}\r\n{pre}{body}{post}"
        )
        .into_bytes()
    }

    #[test]
    fn cf_html_reads_the_document_by_its_offsets() {
        let bytes = chrome("<b>héllo</b> ✓");
        let html = cf_html(&bytes).unwrap();
        assert!(html.starts_with("<html>"), "{html}");
        assert!(html.contains("<b>héllo</b> ✓"));
        assert!(html.ends_with("</html>"));
    }

    #[test]
    fn cf_html_with_bad_offsets_falls_back() {
        // Offsets past the end: everything after the header.
        let bytes = b"Version:0.9\r\nStartHTML:999\r\nEndHTML:1999\r\n<p>x</p>";
        assert_eq!(cf_html(bytes).as_deref(), Some("<p>x</p>"));
        // Unknown fields (-1 for none) are ignored.
        let bytes = b"Version:1.0\r\nStartHTML:-1\r\nEndHTML:-1\r\nStartFragment:0000000097\r\nEndFragment:0000000105\r\n<p>x</p><p>y</p>";
        assert_eq!(cf_html(bytes).as_deref(), Some("<p>y</p>"));
        // No header: not CF_HTML.
        assert_eq!(cf_html(b"<p>x</p>"), None);
        assert_eq!(cf_html(b""), None);
    }

    #[test]
    fn decode_reads_utf8_and_utf16() {
        assert_eq!(decode("<b>é</b>".as_bytes()), "<b>é</b>");
        assert_eq!(decode(b"\xEF\xBB\xBF<p>"), "<p>");
        let le: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain("<i>é</i>".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(decode(&le), "<i>é</i>");
        let be: Vec<u8> = [0xFE, 0xFF]
            .into_iter()
            .chain("<i>é</i>".encode_utf16().flat_map(u16::to_be_bytes))
            .collect();
        assert_eq!(decode(&be), "<i>é</i>");
        // Invalid UTF-8 does not fail the paste.
        assert_eq!(decode(b"a\xFFb"), "a\u{FFFD}b");
    }
}
