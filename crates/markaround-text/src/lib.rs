//! Lossless text buffer (ADR-0002): the file's bytes are the document.
//!
//! `Buffer::open` splits the BOM off and records it; the rope holds the rest
//! verbatim (including any `\r\n`). `save_bytes` reproduces the original bytes
//! exactly when no edits were made.

pub mod journal;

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
    undo: Vec<Vec<Edit>>,
    redo: Vec<Vec<Edit>>,
    open_group: Vec<Edit>,
}

/// One applied text change, stored so it can be inverted.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Edit {
    start: usize,
    removed: String,
    inserted: String,
}

impl Buffer {
    pub fn new() -> Self {
        Self::from_parts(Rope::new(), false, LineEnding::Lf)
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
        Ok(Self::from_parts(
            Rope::from_str(text),
            bom,
            LineEnding::detect(text),
        ))
    }

    fn from_parts(rope: Rope, bom: bool, line_ending: LineEnding) -> Self {
        Self {
            rope,
            bom,
            line_ending,
            undo: vec![],
            redo: vec![],
            open_group: vec![],
        }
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

    /// Replace a byte range, recording it in the open undo group.
    /// Both ends must be char boundaries.
    pub fn replace(&mut self, range: Range<usize>, with: &str) {
        let removed = self.raw_replace(range.clone(), with);
        self.redo.clear();
        self.open_group.push(Edit {
            start: range.start,
            removed,
            inserted: with.to_string(),
        });
    }

    fn raw_replace(&mut self, range: Range<usize>, with: &str) -> String {
        let s = self.rope.byte_to_char(range.start);
        let e = self.rope.byte_to_char(range.end);
        let removed = self.rope.slice(s..e).to_string();
        self.rope.remove(s..e);
        self.rope.insert(s, with);
        removed
    }

    /// Close the current undo group (word boundary, ~300 ms pause, or a
    /// table edit). Each group is one undo step.
    pub fn commit_group(&mut self) {
        if !self.open_group.is_empty() {
            self.undo.push(std::mem::take(&mut self.open_group));
        }
    }

    /// Undo one group. Returns the byte offset to place the caret at.
    pub fn undo(&mut self) -> Option<usize> {
        self.commit_group();
        let group = self.undo.pop()?;
        let mut caret = 0;
        for e in group.iter().rev() {
            self.raw_replace(e.start..e.start + e.inserted.len(), &e.removed);
            caret = e.start + e.removed.len();
        }
        self.redo.push(group);
        Some(caret)
    }

    pub fn redo(&mut self) -> Option<usize> {
        self.commit_group();
        let group = self.redo.pop()?;
        let mut caret = 0;
        for e in &group {
            self.raw_replace(e.start..e.start + e.removed.len(), &e.inserted);
            caret = e.start + e.inserted.len();
        }
        self.undo.push(group);
        Some(caret)
    }

    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    /// Text of `line` without its line terminator.
    pub fn line_text(&self, line: usize) -> String {
        let l = self.rope.line(line).to_string();
        l.trim_end_matches(['\n', '\r']).to_string()
    }

    pub fn line_of(&self, offset: usize) -> usize {
        self.rope.byte_to_line(offset)
    }

    /// Byte offset of the start of `line`.
    pub fn line_start(&self, line: usize) -> usize {
        self.rope.line_to_byte(line)
    }

    /// Byte offset of the end of `line`, before its terminator.
    pub fn line_end(&self, line: usize) -> usize {
        self.line_start(line) + self.line_text(line).len()
    }

    pub fn prev_char(&self, offset: usize) -> usize {
        if offset == 0 {
            return 0;
        }
        let c = self.rope.byte_to_char(offset);
        // Treat CRLF as one step.
        let step = if c >= 2 && self.rope.char(c - 1) == '\n' && self.rope.char(c - 2) == '\r' {
            2
        } else {
            1
        };
        self.rope.char_to_byte(c - step)
    }

    pub fn next_char(&self, offset: usize) -> usize {
        let c = self.rope.byte_to_char(offset);
        if c >= self.rope.len_chars() {
            return offset;
        }
        let step = if self.rope.char(c) == '\r'
            && c + 1 < self.rope.len_chars()
            && self.rope.char(c + 1) == '\n'
        {
            2
        } else {
            1
        };
        self.rope.char_to_byte(c + step)
    }

    /// Offset on `line` at character column `col` (clamped to the line).
    pub fn offset_at(&self, line: usize, col: usize) -> usize {
        let line = line.min(self.len_lines() - 1);
        let text = self.line_text(line);
        let byte = text.char_indices().nth(col).map_or(text.len(), |(i, _)| i);
        self.line_start(line) + byte
    }

    /// Character column of `offset` within its line.
    pub fn column_of(&self, offset: usize) -> usize {
        let line = self.line_of(offset);
        self.rope.byte_to_char(offset) - self.rope.byte_to_char(self.line_start(line))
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
    fn undo_redo_groups() {
        let mut b = Buffer::open(b"hello").unwrap();
        b.replace(5..5, " a");
        b.replace(7..7, "b");
        b.commit_group();
        b.replace(0..1, "J");
        b.commit_group();
        assert_eq!(b.text(), "Jello ab");
        assert_eq!(b.undo(), Some(1));
        assert_eq!(b.text(), "hello ab");
        assert_eq!(b.undo(), Some(5));
        assert_eq!(b.text(), "hello");
        assert_eq!(b.undo(), None);
        b.redo();
        b.redo();
        assert_eq!(b.text(), "Jello ab");
        b.undo();
        b.replace(0..0, "x"); // new edit clears redo
        assert_eq!(b.redo(), None);
    }

    #[test]
    fn line_and_caret_helpers() {
        let b = Buffer::open("héllo\r\nab\n\nlast".as_bytes()).unwrap();
        assert_eq!(b.len_lines(), 4);
        assert_eq!(b.line_text(0), "héllo");
        assert_eq!(b.line_end(0), 6);
        assert_eq!(b.next_char(6), 8); // CRLF is one step
        assert_eq!(b.prev_char(8), 6);
        assert_eq!(b.offset_at(0, 2), 3);
        assert_eq!(b.column_of(3), 2);
        assert_eq!(b.offset_at(2, 5), b.line_start(2));
        assert_eq!(b.next_char(b.len_bytes()), b.len_bytes());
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
