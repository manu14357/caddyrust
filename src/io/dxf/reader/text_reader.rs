//! DXF ASCII text reader

use super::stream_reader::{DxfCodePair, DxfStreamContext, DxfStreamReader};
use crate::error::{DxfError, Result};
use crate::io::dxf::code_page::{self, LegacyEncoding};
use std::io::{BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::ops::Range;

/// Bytes of the stream kept in memory, more if a line is longer.
const WINDOW: usize = 64 * 1024;

/// DXF ASCII text file reader
pub struct DxfTextReader<R: Read + Seek> {
    reader: BufReader<R>,
    /// A window of the stream. Lines are read in place, without being copied.
    window: Vec<u8>,
    /// Start of the next line in `window`.
    next: usize,
    /// End of the bytes read into `window`.
    filled: usize,
    line_number: usize,
    stream_offset: u64,
    peeked_pair: Option<DxfCodePair>,
    /// Declared legacy encoding. `None` uses UTF-8 with Latin-1 fallback.
    encoding: Option<LegacyEncoding>,
    /// The line read last, in `window`.
    line: Range<usize>,
    context: DxfStreamContext,
}

impl<R: Read + Seek> DxfTextReader<R> {
    /// Create a new DXF text reader
    pub fn new(reader: BufReader<R>) -> Result<Self> {
        Ok(Self {
            reader,
            window: vec![0; WINDOW],
            next: 0,
            filled: 0,
            line_number: 0,
            stream_offset: 0,
            peeked_pair: None,
            encoding: None,
            line: 0..0,
            context: DxfStreamContext::default(),
        })
    }

    /// The value on the line read last, decoded: with the configured
    /// encoding, or as UTF-8 with Latin-1 for bytes that are not.
    ///
    /// Every value of a drawing passes here, so it is one exactly sized
    /// allocation unless it holds an escape.
    fn decode_value(&self) -> String {
        let value = match self.encoding {
            Some(encoding) if !(encoding.keeps_ascii() && self.line().is_ascii()) => {
                encoding.decode(self.line()).0.into_owned()
            }
            _ => self.text_or_latin1(),
        };
        // Characters outside the code page arrive as MIF escapes.
        let value = if code_page::has_legacy_escape(&value) {
            match self.encoding {
                Some(encoding) => code_page::decode_legacy_escapes_in(&value, encoding),
                None => code_page::decode_legacy_escapes(&value),
            }
        } else {
            value
        };
        if value.contains('^') {
            return decode_carets(&value);
        }
        value
    }

    fn text_or_latin1(&self) -> String {
        match std::str::from_utf8(self.line()) {
            Ok(text) => text.to_owned(),
            Err(_) => self.line().iter().map(|&byte| byte as char).collect(),
        }
    }

    /// The line read last, without its line end.
    fn line(&self) -> &[u8] {
        &self.window[self.line.clone()]
    }

    /// Read the next line. Returns `Ok(false)` at the end of the stream.
    fn read_line_raw(&mut self) -> Result<bool> {
        let mut searched = 0;
        let end = loop {
            let rest = &self.window[self.next + searched..self.filled];
            // Most lines are a few characters long: a plain loop finds their
            // end before a search for long texts has started.
            if let Some(at) = rest.iter().position(|&byte| byte == b'\n') {
                break self.next + searched + at + 1;
            }
            searched = self.filled - self.next;
            if !self.fill()? {
                break self.filled; // a last line without a line end
            }
        };
        if end == self.next {
            return Ok(false);
        }
        let mut line = &self.window[self.next..end];
        line = line.strip_suffix(b"\n").unwrap_or(line);
        line = line.strip_suffix(b"\r").unwrap_or(line);
        self.line = self.next..self.next + line.len();
        self.line_number += 1;
        self.stream_offset = self.stream_offset.saturating_add((end - self.next) as u64);
        self.next = end;
        Ok(true)
    }

    /// Read more of the stream behind the unread part of the window, which
    /// moves to the front. Returns `Ok(false)` at the end of the stream.
    fn fill(&mut self) -> Result<bool> {
        self.window.copy_within(self.next..self.filled, 0);
        self.filled -= self.next;
        self.next = 0;
        if self.filled == self.window.len() {
            self.window.resize(self.filled * 2, 0); // one line fills it
        }
        loop {
            match self.reader.read(&mut self.window[self.filled..]) {
                Ok(read) => {
                    self.filled += read;
                    return Ok(read > 0);
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Read a code/value pair from the stream
    fn read_pair_internal(&mut self) -> Result<Option<DxfCodePair>> {
        self.read_pair_where(|_| true)
    }

    /// The next pair whose group code is `wanted`. The values of the others are
    /// passed over without being decoded.
    fn read_pair_where(&mut self, wanted: impl Fn(i32) -> bool) -> Result<Option<DxfCodePair>> {
        loop {
            let pair_offset = Some(self.stream_offset);
            let Some(code) = self.read_code_line()? else {
                return Ok(None);
            };
            if !self.read_line_raw()? {
                return Err(DxfError::Parse(format!(
                    "Unexpected EOF after code {} at line {}",
                    code, self.line_number
                )));
            }
            if wanted(code) {
                let pair = DxfCodePair::new(code, self.decode_value());
                self.observe_pair(&pair, pair_offset);
                return Ok(Some(pair));
            }
        }
    }

    fn read_code_line(&mut self) -> Result<Option<i32>> {
        self.context.source_offset = Some(self.stream_offset);
        self.context.source_line = Some(self.line_number.saturating_add(1));

        if !self.read_line_raw()? {
            return Ok(None);
        }

        if let Some(code) = group_code(self.line()) {
            return Ok(Some(code));
        }
        let text = std::str::from_utf8(self.line()).map_err(|_| {
            DxfError::Parse(format!(
                "Invalid UTF-8 in code at line {}",
                self.line_number
            ))
        })?;
        text.trim().parse::<i32>().map(Some).map_err(|_| {
            DxfError::Parse(format!(
                "Invalid DXF code at line {}: '{}'",
                self.line_number, text
            ))
        })
    }

    fn observe_pair(&mut self, pair: &DxfCodePair, pair_offset: Option<u64>) {
        self.context.source_offset = pair_offset;
        self.context.source_line = Some(self.line_number.saturating_sub(1));
        if pair.code == 0 {
            let record = self.context.record_type.get_or_insert_default();
            record.clear();
            record.push_str(&pair.value_string);
            self.context.record_handle = None;
        } else if pair.code == 105
            || (pair.code == 5 && self.context.record_type.as_deref() != Some("DIMSTYLE"))
        {
            self.context.record_handle = pair.as_handle();
        }
    }
}

/// A plain group code: up to four digits with spaces before them. Anything else
/// is left to the general number parser.
fn group_code(line: &[u8]) -> Option<i32> {
    let digits = line.trim_ascii();
    if digits.is_empty() || digits.len() > 4 {
        return None;
    }
    digits.iter().try_fold(0, |code, &digit| {
        digit.is_ascii_digit().then(|| code * 10 + i32::from(digit - b'0'))
    })
}

/// Control characters are written as a caret and a letter.
fn decode_carets(value: &str) -> String {
    value
        .replace("^J", "\n")
        .replace("^M", "\r")
        .replace("^I", "\t")
        .replace("^ ", "^")
}

impl<R: Read + Seek> DxfStreamReader for DxfTextReader<R> {
    fn read_pair(&mut self) -> Result<Option<DxfCodePair>> {
        // If we have a peeked pair, return it
        if let Some(pair) = self.peeked_pair.take() {
            return Ok(Some(pair));
        }

        self.read_pair_internal()
    }

    fn peek_code(&mut self) -> Result<Option<i32>> {
        // If we already have a peeked pair, return its code
        if let Some(ref pair) = self.peeked_pair {
            return Ok(Some(pair.code));
        }

        // Read the next pair and store it
        if let Some(pair) = self.read_pair_internal()? {
            let code = pair.code;
            self.peeked_pair = Some(pair);
            Ok(Some(code))
        } else {
            Ok(None)
        }
    }

    fn skip_record(&mut self) -> Result<()> {
        if self.peeked_pair.as_ref().is_none_or(|pair| pair.code != 0) {
            self.peeked_pair = self.read_pair_where(|code| code == 0)?;
        }
        Ok(())
    }

    fn push_back(&mut self, pair: DxfCodePair) {
        self.peeked_pair = Some(pair);
    }

    fn reset(&mut self) -> Result<()> {
        self.reader.seek(SeekFrom::Start(0))?;
        (self.next, self.filled) = (0, 0);
        self.line_number = 0;
        self.stream_offset = 0;
        self.peeked_pair = None;
        self.context = DxfStreamContext::default();
        Ok(())
    }

    fn set_encoding(&mut self, encoding: LegacyEncoding) {
        self.encoding = Some(encoding);
    }

    fn diagnostic_context(&self) -> DxfStreamContext {
        self.context.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn test_read_simple_pair() {
        let data = "0\nSECTION\n";
        let cursor = Cursor::new(data.as_bytes());
        let buf_reader = BufReader::new(cursor);
        let mut reader = DxfTextReader::new(buf_reader).unwrap();

        let pair = reader.read_pair().unwrap().unwrap();
        assert_eq!(pair.code, 0);
        assert_eq!(pair.value_string, "SECTION");
    }

    #[test]
    fn test_read_integer_pair() {
        let data = "70\n42\n";
        let cursor = Cursor::new(data.as_bytes());
        let buf_reader = BufReader::new(cursor);
        let mut reader = DxfTextReader::new(buf_reader).unwrap();

        let pair = reader.read_pair().unwrap().unwrap();
        assert_eq!(pair.code, 70);
        assert_eq!(pair.as_int(), Some(42));
    }

    #[test]
    fn test_read_double_pair() {
        let data = "10\n123.456\n";
        let cursor = Cursor::new(data.as_bytes());
        let buf_reader = BufReader::new(cursor);
        let mut reader = DxfTextReader::new(buf_reader).unwrap();

        let pair = reader.read_pair().unwrap().unwrap();
        assert_eq!(pair.code, 10);
        assert_eq!(pair.as_double(), Some(123.456));
    }

    #[test]
    fn test_peek_code() {
        let data = "0\nSECTION\n2\nHEADER\n";
        let cursor = Cursor::new(data.as_bytes());
        let buf_reader = BufReader::new(cursor);
        let mut reader = DxfTextReader::new(buf_reader).unwrap();

        // Peek should return 0
        assert_eq!(reader.peek_code().unwrap(), Some(0));

        // Read should return the same pair
        let pair = reader.read_pair().unwrap().unwrap();
        assert_eq!(pair.code, 0);

        // Next peek should return 2
        assert_eq!(reader.peek_code().unwrap(), Some(2));
    }

    #[test]
    fn group_codes_read_like_numbers() {
        for text in ["0", "  0", "10", " 62 ", "1071", "\t5", "00", "0010"] {
            assert_eq!(group_code(text.as_bytes()), text.trim().parse().ok(), "{text:?}");
        }
        for text in ["", "  ", "-1", "+5", "1x", "12345", "1 0"] {
            assert_eq!(group_code(text.as_bytes()), None, "{text:?}");
        }
        let mut reader = DxfTextReader::new(BufReader::new(Cursor::new("-3\nx\n"))).unwrap();
        assert_eq!(reader.read_pair().unwrap().unwrap().code, -3);
    }

    #[test]
    fn lines_are_whole_wherever_the_window_ends() {
        // Values of every length around the end of the window, one longer than
        // it, both kinds of line end, and a last line without one.
        let mut data = String::new();
        let mut values = Vec::new();
        for i in 0..9000 {
            values.push("x".repeat(i % 23));
        }
        values.push("y".repeat(WINDOW * 3 + 5));
        values.push("last".to_string());
        for (i, value) in values.iter().enumerate() {
            data += if i % 2 == 0 { "  1\r\n" } else { "1\n" };
            data += value;
            data += if i % 2 == 0 { "\r\n" } else { "\n" };
        }
        let data = data.trim_end().to_string();
        let size = data.len() as u64;
        let mut reader = DxfTextReader::new(BufReader::new(Cursor::new(data))).unwrap();
        for value in &values {
            assert_eq!(&reader.read_pair().unwrap().unwrap().value_string, value);
        }
        assert!(reader.read_pair().unwrap().is_none());
        assert_eq!(reader.stream_offset, size);
        assert_eq!(reader.line_number, values.len() * 2);
    }

    #[test]
    fn skipping_a_record_stops_at_the_next_one() {
        let data = "0\nXRECORD\n5\n2F\n310\n00FF\n0\nLAYOUT\n5\n30\n";
        let mut reader = DxfTextReader::new(BufReader::new(Cursor::new(data))).unwrap();
        assert_eq!(reader.read_pair().unwrap().unwrap().value_string, "XRECORD");
        assert_eq!(reader.peek_code().unwrap(), Some(5));
        reader.skip_record().unwrap();
        reader.skip_record().unwrap(); // already there
        assert_eq!(reader.read_pair().unwrap().unwrap().value_string, "LAYOUT");
        reader.skip_record().unwrap();
        assert!(reader.read_pair().unwrap().is_none());
    }

    #[test]
    fn values_keep_bytes_that_are_not_text() {
        let data = b"1\nM\xFCnze\n1\n50%%d \\U+00B0\n".to_vec();
        let mut reader = DxfTextReader::new(BufReader::new(Cursor::new(data))).unwrap();
        assert_eq!(reader.read_pair().unwrap().unwrap().value_string, "M\u{FC}nze");
        assert_eq!(reader.read_pair().unwrap().unwrap().value_string, "50%%d \u{B0}");
    }

    #[test]
    fn test_special_characters() {
        let data = "1\nLine1^JLine2^MLine3\n";
        let cursor = Cursor::new(data.as_bytes());
        let buf_reader = BufReader::new(cursor);
        let mut reader = DxfTextReader::new(buf_reader).unwrap();

        let pair = reader.read_pair().unwrap().unwrap();
        assert_eq!(pair.value_string, "Line1\nLine2\rLine3");
    }
}
