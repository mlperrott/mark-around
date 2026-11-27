//! Lossless text buffer (ADR-0002): the file's bytes are the document.
//!
//! `Buffer::open` splits the BOM off and records it; the rope holds the rest
//! verbatim (including any `\r\n`). `save_bytes` reproduces the original bytes
//! exactly when no edits were made.

use ropey::Rope;
use std::ops::Range;

const BOM: &[u8] = b"\xEF\xBB\xBF";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            LineEnding::Lf => "\n",
            LineEnding::CrLf => "\r\n",
        }
    }

    /// Predominant line ending in `text`; LF on a tie or when there are none.
    pub fn detect(text: &str) -> Self {
        let (mut lf, mut crlf) = (0usize, 0usize);
        let b = text.as_bytes();
        for (i, &c) in b.iter().enumerate() {
            if c == b'\n' {
                if i > 0 && b[i - 1] == b'\r' {
                    crlf += 1;
                } else {
                    lf += 1;
                }
            }
        }
        if crlf > lf {
            LineEnding::CrLf
        } else {
            LineEnding::Lf
        }
    }
}

#[derive(Debug)]
pub enum OpenError {
    /// UTF-16 or invalid UTF-8: caller opens read-only in Source Mode.
    NotUtf8,
}

#[derive(Debug, Clone)]
pub struct Buffer {
    rope: Rope,
    bom: bool,
    line_ending: LineEnding,
}

impl Buffer {
    pub fn new() -> Self {
        Self { rope: Rope::new(), bom: false, line_ending: LineEnding::Lf }
    }

    pub fn open(bytes: &[u8]) -> Result<Self, OpenError> {
        if bytes.starts_with(b"\xFF\xFE") || bytes.starts_with(b"\xFE\xFF") {
            return Err(OpenError::NotUtf8);
        }
        let (bom, body) = match bytes.strip_prefix(BOM) {
            Some(rest) => (true, rest),
            None => (false, bytes),
        };
        let text = std::str::from_utf8(body).map_err(|_| OpenError::NotUtf8)?;
        Ok(Self { rope: Rope::from_str(text), bom, line_ending: LineEnding::detect(text) })
    }

    pub fn save_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.rope.len_bytes() + 3);
        if self.bom {
            out.extend_from_slice(BOM);
        }
        for chunk in self.rope.chunks() {
            out.extend_from_slice(chunk.as_bytes());
        }
        out
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    pub fn has_bom(&self) -> bool {
        self.bom
    }

    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    /// Replace a byte range. Both ends must be char boundaries.
    pub fn replace(&mut self, range: Range<usize>, with: &str) {
        let s = self.rope.byte_to_char(range.start);
        let e = self.rope.byte_to_char(range.end);
        self.rope.remove(s..e);
        self.rope.insert(s, with);
    }

    /// Insert a newline using the file's predominant line ending.
    pub fn insert_newline(&mut self, at: usize) {
        let nl = self.line_ending.as_str();
        self.replace(at..at, nl);
    }
}

impl Default for Buffer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn open_save_is_identity(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
            if let Ok(b) = Buffer::open(&bytes) {
                prop_assert_eq!(b.save_bytes(), bytes);
            }
        }

        #[test]
        fn open_save_identity_text(s in "(\\PC|\r\n|\n|\r| )*", bom in any::<bool>()) {
            let mut bytes = if bom { BOM.to_vec() } else { vec![] };
            bytes.extend_from_slice(s.as_bytes());
            let b = Buffer::open(&bytes).unwrap();
            prop_assert_eq!(b.save_bytes(), bytes);
        }
    }

    #[test]
    fn rejects_utf16_and_invalid() {
        assert!(Buffer::open(b"\xFF\xFEa\0").is_err());
        assert!(Buffer::open(b"\xC3\x28").is_err());
    }

    #[test]
    fn detects_line_endings() {
        assert_eq!(LineEnding::detect("a\r\nb\r\nc\n"), LineEnding::CrLf);
        assert_eq!(LineEnding::detect("a\nb\r\n"), LineEnding::Lf);
        assert_eq!(LineEnding::detect("abc"), LineEnding::Lf);
    }

    #[test]
    fn edit_preserves_untouched_text() {
        let src = b"\xEF\xBB\xBFone  \r\ntwo\r\nthree";
        let mut b = Buffer::open(src).unwrap();
        b.replace(7..7, "X");
        assert_eq!(b.save_bytes(), b"\xEF\xBB\xBFone  \r\nXtwo\r\nthree");
        b.insert_newline(0);
        assert!(b.text().starts_with("\r\n"));
    }
}
