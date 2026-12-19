//! DWG bit-level binary reader
//!
//! The DWG format operates at bit granularity, not byte granularity.
//! This reader tracks the current bit position and handles all the
//! DWG-specific variable-length decodings.
//!
//! Based on the reference `DwgStreamReaderBase` and version-specific subclasses
//! (AC12, AC15, AC18, AC21, AC24).

use crate::io::dwg::dwg_reference_type::DwgReferenceType;
use crate::io::dwg::dwg_version::DwgVersion;
use crate::types::{Color, DxfVersion, Transparency, Vector2, Vector3};
use std::sync::Arc;

/// R2004+ ENC colour word of a DBCOLOR reference (0x4000): a colour name
/// follows the word as text, like the name the CMC colour byte flags with
/// `& 1` (ODA §2.11 documents that flag for CMC only). See [`en_color_names`].
pub(crate) const EN_COLOR_NAME: u16 = 0x0100;
/// R2004+ ENC colour word of a DBCOLOR reference: a book name follows the word
/// (after the colour name, if any), like the CMC colour byte's `& 2`.
pub(crate) const EN_BOOK_NAME: u16 = 0x0200;

/// The names an R2004+ ENC colour word says follow it: [`EN_COLOR_NAME`] and
/// [`EN_BOOK_NAME`] of a DBCOLOR reference (0x4000). The two bits also lie in
/// the colour index field, so a word whose low 13 bits are a colour index
/// (0 to 257; ByLayer is 0x0100 and None 0x0101) says none follow.
pub(crate) fn en_color_names(word: u16) -> u16 {
    if word & 0x4000 == 0 || word & 0x1FFF <= 257 {
        0
    } else {
        word & (EN_COLOR_NAME | EN_BOOK_NAME)
    }
}

/// Bit-level reader for the DWG binary format.
///
/// Reads bits from a byte buffer using MSB-first packing within each byte.
/// Mirrors `DwgBitWriter` on the write side.
///
/// The cursor is one bit position. Every value of up to 57 bits comes from a
/// single 64-bit load, so the position inside a byte costs nothing.
#[derive(Clone)]
pub struct DwgBitReader {
    /// Buffer this reader has a window into: object records share their section.
    data: Arc<Vec<u8>>,
    /// First byte of the window.
    start: usize,
    /// Bytes in the window.
    len: usize,
    /// Cursor, in bits from the start of the window.
    pos: i64,
    /// DWG stream version (determines decoding behavior).
    version: DwgVersion,
    /// Exact DXF version (for R2013+/R2018+ sub-version checks).
    dxf_version: DxfVersion,
    /// Text encoding for non-Unicode strings.
    encoding: crate::io::dxf::code_page::LegacyEncoding,
    /// Whether the text stream is empty (R2007+ flag).
    pub is_empty: bool,
    /// Text stream bit position for R2007+ three-stream merge.
    /// -1 = no separate text stream (read inline).
    text_stream_pos: i64,
    /// One-past-the-end bit position of the R2007+ text stream.
    text_stream_end_pos: i64,
    /// Exclusive boundary of this stream, which may end inside a byte.
    end_bit: i64,
    /// First decoding error; checked before accepting a decoded record.
    error: std::sync::OnceLock<String>,
}

impl DwgBitReader {
    /// Create a new bit reader over the given data buffer.
    pub fn new(data: Vec<u8>, version: DwgVersion, dxf_version: DxfVersion) -> Self {
        let len = data.len();
        Self::from_shared(Arc::new(data), 0..len, version, dxf_version)
    }

    /// Create a reader over a part of a buffer that other readers use too.
    /// An object record has main, text and handle cursors over the same bytes
    /// of the object section, and none of them copies anything.
    ///
    /// A range that does not lie inside `data` reads as an empty stream.
    pub fn from_shared(
        data: Arc<Vec<u8>>,
        range: std::ops::Range<usize>,
        version: DwgVersion,
        dxf_version: DxfVersion,
    ) -> Self {
        let (start, len) = if range.start <= range.end && range.end <= data.len() {
            (range.start, range.end - range.start)
        } else {
            (0, 0)
        };
        Self {
            data,
            start,
            len,
            pos: 0,
            end_bit: (len as i64).saturating_mul(8),
            error: std::sync::OnceLock::new(),
            version,
            dxf_version,
            encoding: encoding_rs::WINDOWS_1252.into(),
            is_empty: false,
            text_stream_pos: -1,
            text_stream_end_pos: -1,
        }
    }

    /// A reader over the same bytes as this one, at their start.
    pub(crate) fn sibling(&self) -> Self {
        let mut reader = Self::from_shared(
            Arc::clone(&self.data),
            self.start..self.start + self.len,
            self.version,
            self.dxf_version,
        );
        reader.encoding = self.encoding;
        reader
    }

    pub(crate) fn set_encoding(
        &mut self,
        encoding: impl Into<crate::io::dxf::code_page::LegacyEncoding>,
    ) {
        self.encoding = encoding.into();
    }

    /// Create a new bit reader with a specific encoding.
    pub fn with_encoding(
        data: Vec<u8>,
        version: DwgVersion,
        dxf_version: DxfVersion,
        encoding: impl Into<crate::io::dxf::code_page::LegacyEncoding>,
    ) -> Self {
        let mut r = Self::new(data, version, dxf_version);
        r.encoding = encoding.into();
        r
    }

    /// Decode bytes using the document's legacy text code page.
    pub fn decode_legacy_text(&self, bytes: &[u8]) -> String {
        let (decoded, _, _) = self.encoding.decode(bytes);
        crate::io::dxf::code_page::decode_legacy_escapes_in(&decoded, self.encoding)
    }

    /// Get the DWG version.
    pub fn version(&self) -> DwgVersion {
        self.version
    }

    /// Get the DXF version.
    pub fn dxf_version(&self) -> DxfVersion {
        self.dxf_version
    }

    /// Current position in bits.
    #[inline(always)]
    pub fn position_in_bits(&self) -> i64 {
        self.pos
    }

    /// Current byte position in the stream, past a byte that is partly read.
    pub fn stream_position(&self) -> usize {
        ((self.pos + 7) >> 3) as usize
    }

    /// Current byte position (alias for stream_position).
    pub fn position(&self) -> usize {
        self.stream_position()
    }

    /// Total length of the underlying data buffer.
    pub fn data_len(&self) -> usize {
        self.len
    }

    /// Check the accumulated stream error without changing cursor state.
    pub fn check_error(&self) -> crate::error::Result<()> {
        match self.error.get() {
            Some(message) => Err(crate::error::DxfError::Parse(message.clone())),
            None => Ok(()),
        }
    }

    #[inline(always)]
    pub(crate) fn has_error(&self) -> bool {
        self.error.get().is_some()
    }

    pub(crate) fn invalidate(&self, message: impl Into<String>) {
        self.error.get_or_init(|| message.into());
    }

    pub(crate) fn set_end_bit(&mut self, end: i64) {
        if end < 0 || end > (self.len as i64).saturating_mul(8) {
            self.invalidate("DWG stream boundary exceeds record data");
        } else {
            self.end_bit = end;
        }
    }

    pub fn remaining_bits(&self) -> i64 {
        if self.has_error() {
            return 0;
        }
        self.end_bit.saturating_sub(self.position_in_bits()).max(0)
    }

    #[inline(always)]
    fn require_bits(&self, bits: usize) -> bool {
        // Neither side is ever negative, so the difference cannot overflow.
        let left = self.end_bit - self.pos;
        if left >= 0 && bits as u64 <= left as u64 && !self.has_error() {
            return true;
        }
        self.require_bits_slow(bits)
    }

    /// The bits at the cursor, from the top down. At least 57 of them are
    /// valid; those past the end of the buffer are zero.
    #[inline(always)]
    fn window(&self) -> u64 {
        let at = self.start + (self.pos >> 3) as usize;
        let word = match self.data.get(at..at + 8) {
            Some(bytes) => u64::from_be_bytes(bytes.try_into().unwrap_or([0; 8])),
            None => self.window_at_end(at),
        };
        word << (self.pos & 7)
    }

    #[cold]
    #[inline(never)]
    fn window_at_end(&self, at: usize) -> u64 {
        let mut bytes = [0u8; 8];
        for (to, from) in bytes.iter_mut().zip(self.data.get(at..).unwrap_or(&[])) {
            *to = *from;
        }
        u64::from_be_bytes(bytes)
    }

    /// Read `count` bits (1 to 56) as an unsigned number, or 0 in error.
    #[inline(always)]
    fn take(&mut self, count: u32) -> u64 {
        if !self.require_bits(count as usize) {
            return 0;
        }
        let value = self.window() >> (64 - count);
        self.pos += i64::from(count);
        value
    }

    /// The two-bit prefix of a variable-length value, with the bits after it
    /// moved to the top: at least 55 of those are valid.
    #[inline(always)]
    fn take_prefix(&mut self) -> Option<(u64, u64)> {
        if !self.require_bits(2) {
            return None;
        }
        let window = self.window();
        self.pos += 2;
        Some((window >> 62, window << 2))
    }

    #[cold]
    #[inline(never)]
    fn require_bits_slow(&self, bits: usize) -> bool {
        if self.has_error() {
            return false;
        }
        if self.position_in_bits() < 0 || bits as u128 > self.remaining_bits() as u128 {
            self.invalidate(format!(
                "Truncated DWG stream at bit {}: requested {} bits, {} remain",
                self.position_in_bits(),
                bits,
                self.remaining_bits()
            ));
            return false;
        }
        true
    }

    fn require_bytes(&self, length: usize) -> bool {
        match length.checked_mul(8) {
            Some(bits) => self.require_bits(bits),
            None => {
                self.invalidate("DWG byte length overflows stream bounds");
                false
            }
        }
    }

    /// The bytes of this reader's window.
    fn window_bytes(&self) -> &[u8] {
        &self.data[self.start..self.start + self.len]
    }

    /// Copy the bytes this reader reads from.
    ///
    /// Used to extract the raw merged-stream record bytes for
    /// round-trip preservation of unknown entities.
    pub fn data_bytes(&self) -> Vec<u8> {
        self.window_bytes().to_vec()
    }

    /// Set the stream position to the start of a byte.
    pub fn set_position(&mut self, pos: usize) {
        if pos > self.len {
            self.invalidate("DWG seek exceeds input data");
            return;
        }
        self.pos = pos as i64 * 8;
    }

    /// Set position by bit offset.
    pub fn set_position_in_bits(&mut self, pos: i64) {
        if pos < 0 || pos > (self.len as i64).saturating_mul(8) {
            self.invalidate("DWG bit seek exceeds input data");
            return;
        }
        self.pos = pos;
    }

    /// Length of the underlying data buffer.
    pub fn length(&self) -> usize {
        self.len
    }

    /// Read a single byte.
    #[inline(always)]
    pub fn read_byte(&mut self) -> u8 {
        self.take(8) as u8
    }

    /// Read `length` bytes.
    pub fn read_bytes(&mut self, length: usize) -> Vec<u8> {
        if !self.require_bytes(length) {
            return Vec::new();
        }
        let at = self.start + (self.pos >> 3) as usize;
        let shift = (self.pos & 7) as u32;
        self.pos += length as i64 * 8;
        let source = &self.data[at..];
        if shift == 0 {
            return source[..length].to_vec();
        }
        // Every byte moves up by `shift` and takes its low bits from the byte
        // after it, eight at a time.
        let mut result = Vec::with_capacity(length);
        let mut words = source[..=length].windows(9).step_by(8);
        for _ in 0..length / 8 {
            let Some(word) = words.next() else { break };
            let high = u64::from_be_bytes(word[..8].try_into().unwrap_or([0; 8]));
            let value = (high << shift) | (u64::from(word[8]) >> (8 - shift));
            result.extend_from_slice(&value.to_be_bytes());
        }
        for pair in source[result.len()..=length].windows(2) {
            result.push((pair[0] << shift) | (pair[1] >> (8 - shift)));
        }
        result
    }

    /// Read 16 sentinel bytes.
    pub fn read_sentinel(&mut self) -> Vec<u8> {
        self.read_bytes(16)
    }

    // ════════════════════════════════════════════════════════════════════════
    //  Bit-level primitives
    // ════════════════════════════════════════════════════════════════════════

    /// Read a single bit (B type).
    #[inline(always)]
    pub fn read_bit(&mut self) -> bool {
        self.take(1) != 0
    }

    /// Read a single bit and return as i16 (0 or 1).
    pub fn read_bit_as_short(&mut self) -> i16 {
        if self.read_bit() {
            1
        } else {
            0
        }
    }

    /// Read a 2-bit value (BB type).
    #[inline(always)]
    pub fn read_2bits(&mut self) -> u8 {
        self.take(2) as u8
    }

    /// Read a 3-bit value (3B type, used for BLL size prefix).
    fn read_3bits(&mut self) -> u8 {
        self.take(3) as u8
    }

    // ════════════════════════════════════════════════════════════════════════
    //  Variable-length integer types
    // ════════════════════════════════════════════════════════════════════════

    /// Read a BitShort (BS type) — variable-length i16.
    #[inline]
    pub fn read_bit_short(&mut self) -> i16 {
        match self.take_prefix() {
            // 00: A short (2 bytes) follows, little-endian
            Some((0, rest)) if self.require_bits(16) => {
                self.pos += 16;
                ((rest >> 48) as u16).swap_bytes() as i16
            }
            // 01: An unsigned char (1 byte) follows
            Some((1, rest)) if self.require_bits(8) => {
                self.pos += 8;
                (rest >> 56) as i16
            }
            // 11: 256
            Some((3, _)) => 256,
            // 10: 0
            _ => 0,
        }
    }

    /// Read a BitShort when the stream may end before the value is complete.
    ///
    /// Unlike `read_bit_short`, this leaves the reader valid and returns
    /// `None` when the prefix or its payload is truncated.  Auxiliary DWG
    /// records sometimes omit optional tails, so callers can keep the fields
    /// decoded before that tail without turning the whole record into an
    /// unknown object.
    pub fn try_read_bit_short(&mut self) -> Option<i16> {
        if self.remaining_bits() < 2 {
            return None;
        }
        match self.read_2bits() {
            0 if self.remaining_bits() >= 16 => Some(self.read_raw_short()),
            1 if self.remaining_bits() >= 8 => Some(self.read_byte() as i16),
            2 => Some(0),
            3 => Some(256),
            _ => None,
        }
    }

    /// Read a BitShort and interpret as bool (non-zero = true).
    pub fn read_bit_short_as_bool(&mut self) -> bool {
        self.read_bit_short() != 0
    }

    /// Read a BitLong (BL type) — variable-length i32.
    #[inline]
    pub fn read_bit_long(&mut self) -> i32 {
        match self.take_prefix() {
            // 00: A long (4 bytes) follows, little-endian
            Some((0, rest)) if self.require_bits(32) => {
                self.pos += 32;
                ((rest >> 32) as u32).swap_bytes() as i32
            }
            // 01: An unsigned char (1 byte) follows
            Some((1, rest)) if self.require_bits(8) => {
                self.pos += 8;
                (rest >> 56) as i32
            }
            // 10: 0; 11 is not used
            _ => 0,
        }
    }

    /// Read a BitLong without recording an error for a truncated payload.
    pub fn try_read_bit_long(&mut self) -> Option<i32> {
        if self.remaining_bits() < 2 {
            return None;
        }
        match self.read_2bits() {
            0 if self.remaining_bits() >= 32 => Some(self.read_raw_long() as i32),
            1 if self.remaining_bits() >= 8 => Some(self.read_byte() as i32),
            2 => Some(0),
            _ => Some(0),
        }
    }

    /// Read a BitLongLong (BLL type) — variable-length i64.
    pub fn read_bit_long_long(&mut self) -> i64 {
        let size = self.read_3bits();
        let mut value: u64 = 0;
        for i in 0..size {
            let b = self.read_byte() as u64;
            value += b << ((i as u64) << 3);
        }
        value as i64
    }

    /// Read a BitDouble (BD type) — variable-length f64.
    #[inline]
    pub fn read_bit_double(&mut self) -> f64 {
        match self.read_2bits() {
            // 00: A full IEEE double follows
            0 => self.read_raw_double(),
            // 01: 1.0
            1 => 1.0,
            // 10: 0.0; 11 is not used
            _ => 0.0,
        }
    }

    /// Read a BitDouble with a default value (DD type).
    ///
    /// Differential encoding that compares with a default, patching bytes.
    #[inline]
    pub fn read_bit_double_with_default(&mut self, def: f64) -> f64 {
        match self.read_2bits() {
            // 00: No data, use default
            0 => def,
            // 01: 4 bytes follow, replacing bytes 0–3 of default
            1 => {
                let low = u64::from((self.take(32) as u32).swap_bytes());
                f64::from_bits((def.to_bits() & !0xFFFF_FFFF) | low)
            }
            // 10: 6 bytes follow — 2 replace bytes 4–5, 4 replace bytes 0–3
            2 => {
                let value = self.take(48);
                let middle = u64::from(((value >> 32) as u16).swap_bytes());
                let low = u64::from((value as u32).swap_bytes());
                f64::from_bits((def.to_bits() & !0xFFFF_FFFF_FFFF) | (middle << 32) | low)
            }
            // 11: A full RD follows
            _ => self.read_raw_double(),
        }
    }

    // ════════════════════════════════════════════════════════════════════════
    //  Raw types (no variable-length encoding)
    // ════════════════════════════════════════════════════════════════════════

    /// Read a raw char (RC type) — same as read_byte but returns as char.
    pub fn read_raw_char(&mut self) -> u8 {
        self.read_byte()
    }

    /// Read a raw short (RS type) — 2 bytes, little-endian.
    #[inline]
    pub fn read_raw_short(&mut self) -> i16 {
        self.read_raw_ushort() as i16
    }

    /// Read a raw unsigned short.
    #[inline]
    pub fn read_raw_ushort(&mut self) -> u16 {
        (self.take(16) as u16).swap_bytes()
    }

    /// Read a raw long (RL type).
    ///
    /// The DWG field is a signed 32-bit integer. The return type is `i64` so
    /// callers can use it next to handles without an extra cast. The sign of
    /// the 32-bit value is preserved.
    #[inline]
    pub fn read_raw_long(&mut self) -> i64 {
        i64::from((self.take(32) as u32).swap_bytes() as i32)
    }

    /// Read a raw unsigned long. The DWG field is 4 bytes.
    #[inline]
    pub fn read_raw_ulong(&mut self) -> u64 {
        u64::from((self.take(32) as u32).swap_bytes())
    }

    /// Read a raw double (RD type) — 8 bytes, little-endian IEEE 754.
    #[inline]
    pub fn read_raw_double(&mut self) -> f64 {
        if !self.require_bits(64) {
            return 0.0;
        }
        let at = self.start + (self.pos >> 3) as usize;
        let shift = (self.pos & 7) as u32;
        self.pos += 64;
        let high = match self.data.get(at..at + 8) {
            Some(bytes) => u64::from_be_bytes(bytes.try_into().unwrap_or([0; 8])),
            None => return 0.0, // checked above
        };
        let next = u64::from(self.data.get(at + 8).copied().unwrap_or(0));
        f64::from_bits(((high << shift) | (next >> (8 - shift))).swap_bytes())
    }

    // ════════════════════════════════════════════════════════════════════════
    //  Composite point types
    // ════════════════════════════════════════════════════════════════════════

    /// Read 2 BitDoubles as an XY point (2BD type).
    pub fn read_2bit_double(&mut self) -> Vector2 {
        let x = self.read_bit_double();
        let y = self.read_bit_double();
        Vector2::new(x, y)
    }

    /// Read 3 BitDoubles as an XYZ point (3BD type).
    pub fn read_3bit_double(&mut self) -> Vector3 {
        let x = self.read_bit_double();
        let y = self.read_bit_double();
        let z = self.read_bit_double();
        Vector3::new(x, y, z)
    }

    /// Read 2 raw doubles as an XY point (2RD type).
    pub fn read_2raw_double(&mut self) -> Vector2 {
        let x = self.read_raw_double();
        let y = self.read_raw_double();
        Vector2::new(x, y)
    }

    /// Read 3 raw doubles as an XYZ point (3RD type).
    pub fn read_3raw_double(&mut self) -> Vector3 {
        let x = self.read_raw_double();
        let y = self.read_raw_double();
        let z = self.read_raw_double();
        Vector3::new(x, y, z)
    }

    /// Read 2 BitDoubles with defaults (2DD type).
    pub fn read_2bit_double_with_default(&mut self, def: Vector2) -> Vector2 {
        let x = self.read_bit_double_with_default(def.x);
        let y = self.read_bit_double_with_default(def.y);
        Vector2::new(x, y)
    }

    /// Read 3 BitDoubles with defaults (3DD type).
    pub fn read_3bit_double_with_default(&mut self, def: Vector3) -> Vector3 {
        let x = self.read_bit_double_with_default(def.x);
        let y = self.read_bit_double_with_default(def.y);
        let z = self.read_bit_double_with_default(def.z);
        Vector3::new(x, y, z)
    }

    // ════════════════════════════════════════════════════════════════════════
    //  Extrusion & Thickness (version-dependent)
    // ════════════════════════════════════════════════════════════════════════

    /// Read a BitExtrusion (BE type).
    ///
    /// - R13/R14: 3BD
    /// - R2000+: single bit; if 1 → (0,0,1), if 0 → 3BD
    pub fn read_bit_extrusion(&mut self) -> Vector3 {
        if self.dxf_version >= DxfVersion::AC1015 {
            // R2000+: optimized
            if self.read_bit() {
                Vector3::new(0.0, 0.0, 1.0)
            } else {
                self.read_3bit_double()
            }
        } else {
            // R13/R14: always 3BD
            self.read_3bit_double()
        }
    }

    /// Read a BitThickness (BT type).
    ///
    /// - R13/R14: BD
    /// - R2000+: single bit; if 1 → 0.0, if 0 → BD
    pub fn read_bit_thickness(&mut self) -> f64 {
        if self.dxf_version >= DxfVersion::AC1015 {
            // R2000+: optimized
            if self.read_bit() {
                0.0
            } else {
                self.read_bit_double()
            }
        } else {
            // R13/R14: always BD
            self.read_bit_double()
        }
    }

    // ════════════════════════════════════════════════════════════════════════
    //  Modular encodings
    // ════════════════════════════════════════════════════════════════════════

    /// Read a ModularChar (MC type) — unsigned variable-length integer.
    pub fn read_modular_char(&mut self) -> u64 {
        let mut shift = 0;
        let last_byte = self.read_byte();
        let mut value = (last_byte & 0x7F) as u64;

        if (last_byte & 0x80) != 0 {
            loop {
                shift += 7;
                let b = self.read_byte();
                if shift >= 64 || (b & 0x7F) as u64 > (u64::MAX >> shift) {
                    self.invalidate("DWG modular char overflow");
                    return 0;
                }
                value |= ((b & 0x7F) as u64) << shift;
                if (b & 0x80) == 0 {
                    break;
                }
            }
        }

        value
    }

    /// Read a SignedModularChar (SMC type) — signed variable-length integer.
    ///
    /// Used in handle section for file offset deltas.
    pub fn read_signed_modular_char(&mut self) -> i64 {
        let first_byte = self.read_byte();

        if (first_byte & 0x80) == 0 {
            // Single byte: bits 0–5 = value, bit 6 = sign
            let value = (first_byte & 0x3F) as i64;
            if (first_byte & 0x40) != 0 {
                -value
            } else {
                value
            }
        } else {
            // Multi-byte
            let mut total_shift = 0;
            let mut sum = (first_byte & 0x7F) as i64;

            loop {
                total_shift += 7;
                let b = self.read_byte();
                if total_shift >= 63 {
                    self.invalidate("DWG signed modular char overflow");
                    return 0;
                }
                if (b & 0x80) != 0 {
                    sum |= ((b & 0x7F) as i64) << total_shift;
                } else {
                    // Last byte: bits 0–5 = value, bit 6 = sign
                    let value = sum | (((b & 0x3F) as i64) << total_shift);
                    return if (b & 0x40) != 0 { -value } else { value };
                }
            }
        }
    }

    /// Read a ModularShort (MS type) — 2-byte chunks with continuation flag.
    pub fn read_modular_short(&mut self) -> i32 {
        let mut shift = 15; // starts at bit 15 for 2nd chunk onwards

        let b1 = self.read_byte();
        let b2 = self.read_byte();

        let mut flag = (b2 & 0x80) == 0;
        let mut value = (b1 as i32) | (((b2 & 0x7F) as i32) << 8);

        while !flag {
            if shift > 16 {
                self.invalidate("DWG modular short overflow");
                return 0;
            }
            let b1 = self.read_byte();
            let b2 = self.read_byte();
            flag = (b2 & 0x80) == 0;
            value |= (b1 as i32) << shift;
            shift += 8;
            value |= ((b2 & 0x7F) as i32) << shift;
            shift += 7;
        }

        value
    }

    // ════════════════════════════════════════════════════════════════════════
    //  Handle references
    // ════════════════════════════════════════════════════════════════════════

    /// Read a handle reference (H type) as an absolute handle.
    pub fn read_handle(&mut self) -> u64 {
        self.read_handle_reference(0, &mut DwgReferenceType::SoftOwnership)
    }

    /// Read a handle reference relative to a reference handle.
    pub fn read_handle_relative(&mut self, reference_handle: u64) -> u64 {
        self.read_handle_reference(reference_handle, &mut DwgReferenceType::SoftOwnership)
    }

    /// Read a handle reference, returning the resolved handle and reference type.
    pub fn read_handle_reference(
        &mut self,
        reference_handle: u64,
        ref_type: &mut DwgReferenceType,
    ) -> u64 {
        // |CODE (4 bits)|COUNTER (4 bits)|HANDLE or OFFSET|
        let form = self.read_byte();
        let code = form >> 4;
        let counter = (form & 0x0F) as usize;

        *ref_type = match code {
            0 => DwgReferenceType::Undefined,
            2 => DwgReferenceType::SoftOwnership,
            3 => DwgReferenceType::HardOwnership,
            4 => DwgReferenceType::SoftPointer,
            5 => DwgReferenceType::HardPointer,
            _ => DwgReferenceType::Undefined,
        };

        if code <= 0x5 {
            // 0x2..0x5: just read offset and use it as result
            self.read_handle_bytes(counter)
        } else if code == 0x6 {
            // result is reference_handle + 1
            reference_handle.wrapping_add(1)
        } else if code == 0x8 {
            // result is reference_handle - 1
            reference_handle.wrapping_sub(1)
        } else if code == 0xA {
            // result is reference_handle + offset
            let offset = self.read_handle_bytes(counter);
            reference_handle.wrapping_add(offset)
        } else if code == 0xC {
            // result is reference_handle - offset
            let offset = self.read_handle_bytes(counter);
            reference_handle.wrapping_sub(offset)
        } else {
            // Invalid code — return 0
            0
        }
    }

    /// Read `length` big-endian handle bytes and convert to u64.
    #[inline]
    fn read_handle_bytes(&mut self, length: usize) -> u64 {
        match length {
            0 => 0,
            1..=7 => self.take(length as u32 * 8),
            8 => {
                if !self.require_bits(64) {
                    return 0;
                }
                (self.take(32) << 32) | self.take(32)
            }
            // Handle values are at most 8 bytes (u64). Reject a corrupt length.
            _ => {
                self.invalidate("DWG handle exceeds 64 bits");
                0
            }
        }
    }

    // ════════════════════════════════════════════════════════════════════════
    //  Text / String types (version-dependent)
    // ════════════════════════════════════════════════════════════════════════

    /// Read a TextUnicode (TU type).
    ///
    /// - Pre-R2007: RS length + RC encoding key + encoded bytes
    /// - R2007+: RS char count + UTF-16LE (char_count * 2 bytes)
    pub fn read_text_unicode(&mut self) -> String {
        if self.dxf_version >= DxfVersion::AC1021 {
            // R2007+: RS char_count, then char_count * 2 bytes of UTF-16LE
            let char_count = self.read_raw_short();
            if char_count <= 0 {
                return String::new();
            }
            let byte_count = (char_count as usize) * 2;
            let bytes = self.read_bytes(byte_count);
            // Decode UTF-16LE
            let utf16: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&utf16).replace('\0', "")
        } else {
            // Pre-R2007: RS length + RC encoding + bytes
            let text_length = self.read_raw_short();
            if text_length <= 0 {
                return String::new();
            }
            let _encoding_key = self.read_byte();
            let bytes = self.read_bytes(text_length as usize);
            // Decode using the reader's encoding; legacy strings may embed
            // CIF \U+XXXX escapes for characters outside the code page.
            let (decoded, _, _) = self.encoding.decode(&bytes);
            crate::io::dxf::code_page::decode_legacy_escapes_in(&decoded, self.encoding)
        }
    }

    /// Read a VariableText (TV type).
    ///
    /// - Pre-R2007: BS length + encoded bytes
    /// - R2007+: BS char_count + UTF-16LE (char_count * 2 bytes)
    pub fn read_variable_text(&mut self) -> String {
        if self.dxf_version >= DxfVersion::AC1021 {
            // R2007+: If we have a separate text stream, read from it.
            // The ENTIRE variable text (BS char_count + UTF-16LE) is in the text stream.
            if self.text_stream_pos >= 0 {
                // Save main stream position
                let saved_pos = self.position_in_bits();
                // Switch to text stream
                self.set_position_in_bits(self.text_stream_pos);
                // Read BS char_count + UTF-16LE data from text stream
                let char_count = self.read_bit_short();
                let result = if char_count <= 0 {
                    String::new()
                } else {
                    let byte_count = (char_count as usize) * 2;
                    let bytes = self.read_bytes(byte_count);
                    decode_utf16_text(&bytes)
                };
                // Save updated text stream position
                self.text_stream_pos = self.position_in_bits();
                // Restore main stream position
                self.set_position_in_bits(saved_pos);
                result
            } else {
                // No separate text stream — read inline
                let char_count = self.read_bit_short();
                if char_count <= 0 {
                    return String::new();
                }
                let byte_count = (char_count as usize) * 2;
                let bytes = self.read_bytes(byte_count);
                decode_utf16_text(&bytes)
            }
        } else {
            self.read_legacy_text()
        }
    }

    /// Read 8-bit text (T): BS length + bytes in the drawing's code page, the
    /// form of variable text before R2007.
    pub(crate) fn read_legacy_text(&mut self) -> String {
        let length = self.read_bit_short();
        if length <= 0 {
            return String::new();
        }
        let bytes = self.read_bytes(length as usize);
        let (decoded, _, _) = self.encoding.decode(&bytes);
        // Legacy strings may embed CIF \U+XXXX escapes for characters
        // outside the code page — decode them into Unicode chars.
        crate::io::dxf::code_page::decode_legacy_escapes_in(
            &decoded.replace('\0', ""),
            self.encoding,
        )
    }

    /// Whether this reader has a separate R2007+ string stream to read text
    /// from.
    pub(crate) fn has_text_stream(&self) -> bool {
        self.text_stream_pos >= 0
    }

    /// Read variable text without poisoning the stream when an optional value
    /// is truncated.  The cursor may advance over a partial prefix, but no
    /// stream error is recorded and the caller can continue with another
    /// stream (for example, the main data stream after a text-stream tail).
    pub fn try_read_variable_text(&mut self) -> Option<String> {
        if self.dxf_version >= DxfVersion::AC1021 {
            if self.text_stream_pos >= 0 {
                let saved_pos = self.position_in_bits();
                self.set_position_in_bits(self.text_stream_pos);
                let result = self.try_read_unicode_text();
                self.text_stream_pos = self.position_in_bits();
                self.set_position_in_bits(saved_pos);
                result
            } else {
                self.try_read_unicode_text()
            }
        } else {
            let Some(length) = self.try_read_bit_short() else {
                return None;
            };
            if length <= 0 {
                return Some(String::new());
            }
            let length = length as usize;
            if self.remaining_bits() < (length as i64).saturating_mul(8) {
                return None;
            }
            let bytes = self.read_bytes(length);
            let (decoded, _, _) = self.encoding.decode(&bytes);
            Some(crate::io::dxf::code_page::decode_legacy_escapes_in(
                &decoded.replace('\0', ""),
                self.encoding,
            ))
        }
    }

    fn try_read_unicode_text(&mut self) -> Option<String> {
        let char_count = self.try_read_bit_short()?;
        if char_count <= 0 {
            return Some(String::new());
        }
        let byte_count = (char_count as usize).checked_mul(2)?;
        if self.remaining_bits() < (byte_count as i64).saturating_mul(8) {
            return None;
        }
        let bytes = self.read_bytes(byte_count);
        let utf16: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        Some(decode_mif(
            String::from_utf16_lossy(&utf16).replace('\0', ""),
        ))
    }

    // ════════════════════════════════════════════════════════════════════════
    //  Color types (version-dependent)
    // ════════════════════════════════════════════════════════════════════════

    /// Read a CmColor (CMC type).
    ///
    /// - Pre-R2004: BS color index
    /// - R2004+: BS color_index + BL rgb + RC flags + optional TV names
    pub fn read_cm_color(&mut self) -> Color {
        if self.dxf_version >= DxfVersion::AC1018 {
            // R2004+ (AC18+)
            let _color_index = self.read_bit_short();
            let rgb = self.read_bit_long() as u32;
            let arr = rgb.to_le_bytes();

            let color = if rgb == 0xC000_0000 {
                Color::ByLayer
            } else if rgb == 0xC800_0000 {
                Color::None
            } else if (rgb & 0x0100_0000) != 0 {
                // Indexed color
                Color::from_index(arr[0] as i16)
            } else {
                // True color
                Color::from_rgb(arr[2], arr[1], arr[0])
            };

            // RC: color byte flags
            let id = self.read_byte();

            // &1 => color name follows (TV)
            if (id & 1) == 1 {
                let _color_name = self.read_variable_text();
            }
            // &2 => book name follows (TV)
            if (id & 2) == 2 {
                let _book_name = self.read_variable_text();
            }

            color
        } else {
            // Pre-R2004: BS color index
            let index = self.read_bit_short();
            Color::from_index(index)
        }
    }

    /// Read the entity color (ENC) record described by ODA §2.11.
    ///
    /// AutoCAD probes (reC/a2004..a2018) resolve two ambiguities in the
    /// specification: the packed color is BL, and a DBCOLOR reference suppresses
    /// that BL. Transparency follows the packed color when both are present.
    /// The caller reads the optional DBCOLOR handle from the handle stream.
    ///
    /// This reader does not read the colour-book names a DBCOLOR reference
    /// can flag ([`en_color_names`]): they are text, which R2007+ records keep
    /// in a separate stream. `DwgMergedReader::read_en_color` reads them.
    pub fn read_en_color(&mut self) -> (Color, Transparency, bool) {
        let (word, color, has_book) = self.read_en_color_value();
        (color, self.read_en_transparency(word), has_book)
    }

    /// The colour part of an ENC record: the R2004+ colour word (0 before
    /// R2004), the colour, and whether it refers to a DBCOLOR. The name flags
    /// a word carries ([`en_color_names`]) are not part of its colour index.
    pub(crate) fn read_en_color_value(&mut self) -> (u16, Color, bool) {
        let word = self.read_bit_short();
        if self.dxf_version < DxfVersion::AC1018 {
            return (0, Color::from_index(word), false);
        }

        let word = word as u16;
        let has_book = word & 0x4000 != 0;
        let has_rgb = word & 0x8000 != 0 && !has_book;
        let color = if has_rgb {
            let packed = self.read_bit_long() as u32;
            match packed >> 24 {
                0xC0 => Color::ByLayer,
                0xC1 => Color::ByBlock,
                0xC3 => Color::from_index((packed & 0xFF) as i16),
                0xC8 => Color::None,
                _ => Color::from_true_color_value(packed as i32),
            }
        } else if has_book {
            Color::from_index((word & 0x1FFF & !en_color_names(word)) as i16)
        } else {
            Color::from_index((word & 0x1FFF) as i16)
        };
        (word, color, has_book)
    }

    /// The transparency of an ENC record, present when its colour word has
    /// 0x2000; it follows the colour.
    pub(crate) fn read_en_transparency(&mut self, word: u16) -> Transparency {
        if word & 0x2000 != 0 {
            Transparency::from_alpha_value(self.read_bit_long() as u32)
        } else {
            Transparency::BY_LAYER
        }
    }

    /// Read a color by index (BS → Color).
    pub fn read_color_by_index(&mut self) -> Color {
        Color::from_index(self.read_bit_short())
    }

    // ════════════════════════════════════════════════════════════════════════
    //  Object type (version-dependent)
    // ════════════════════════════════════════════════════════════════════════

    /// Read an ObjectType (OT type).
    ///
    /// - Pre-R2007: BS
    /// - R2010+: BB + 1 or 2 bytes
    pub fn read_object_type(&mut self) -> i16 {
        if self.dxf_version >= DxfVersion::AC1024 {
            // R2010+ (AC24+): BB + conditional bytes
            let pair = self.read_2bits();
            match pair {
                0 => {
                    // Read following byte
                    self.read_byte() as i16
                }
                1 => {
                    // Read following byte + 0x1F0
                    0x1F0 + self.read_byte() as i16
                }
                2 | 3 => {
                    // Read following two bytes (raw short)
                    self.read_raw_short()
                }
                _ => unreachable!(),
            }
        } else {
            // Pre-R2010: BS
            self.read_bit_short()
        }
    }

    // ════════════════════════════════════════════════════════════════════════
    //  Date/Time types
    // ════════════════════════════════════════════════════════════════════════

    /// Read a DateTime as two BitLongs (julian date + milliseconds).
    pub fn read_datetime_julian(&mut self) -> f64 {
        let jdate = self.read_bit_long();
        let millis = self.read_bit_long();
        // Convert julian to unix-like and add millis
        let unix_time = (jdate as f64 - 2440587.5) * 86400.0;
        unix_time + (millis as f64 / 1000.0)
    }

    /// Read a TimeSpan as two BitLongs (hours + milliseconds).
    pub fn read_timespan(&mut self) -> f64 {
        let hours = self.read_bit_long() as f64;
        let millis = self.read_bit_long() as f64;
        hours * 3600.0 + millis / 1000.0
    }

    // ════════════════════════════════════════════════════════════════════════
    //  Stream position control (R2007+ string stream support)
    // ════════════════════════════════════════════════════════════════════════

    /// Set position by flag — reads string stream flag and computes
    /// the start of the string data section.
    ///
    /// Returns the bit position where the string data starts.
    pub fn set_position_by_flag(&mut self, position: i64) -> i64 {
        self.set_position_in_bits(position);

        // String stream present bit
        let flag = self.read_bit();

        if flag {
            // String stream present
            let (length, size) = self.apply_flag_to_position(position);
            let start_pos = length - size;
            if start_pos < 0 || length > position || position >= self.end_bit {
                self.invalidate("Invalid DWG text-stream size");
                self.is_empty = true;
                return 0;
            }
            self.text_stream_pos = start_pos;
            self.text_stream_end_pos = length;
            self.set_position_in_bits(start_pos);
            self.set_end_bit(length);
            start_pos
        } else {
            // No string stream — mark as empty and go to end
            self.is_empty = true;
            self.text_stream_pos = -1;
            self.text_stream_end_pos = position;
            self.pos = self.len as i64 * 8;
            position
        }
    }

    /// Bits remaining in the separate R2007+ text stream.
    pub fn text_stream_remaining_bits(&self) -> i64 {
        if self.has_error() || self.text_stream_pos < 0 || self.text_stream_end_pos < 0 {
            0
        } else {
            (self.text_stream_end_pos - self.text_stream_pos).max(0)
        }
    }

    /// Read one opaque bit from the current text-stream cursor.
    pub fn read_text_stream_bit(&mut self) -> bool {
        if self.text_stream_pos < 0 {
            return false;
        }
        let saved_pos = self.position_in_bits();
        self.set_position_in_bits(self.text_stream_pos);
        let value = self.read_bit();
        self.text_stream_pos = self.position_in_bits();
        self.set_position_in_bits(saved_pos);
        value
    }

    /// Skip to the next whole byte and read a CRC (2 bytes, little-endian).
    /// The CRC follows the stream, so it may lie past the stream's end.
    pub fn reset_shift(&mut self) -> u16 {
        let at = self.stream_position();
        let Some(bytes) = self.window_bytes().get(at..at + 2) else {
            self.invalidate("Read past the end of DWG data");
            return 0;
        };
        let crc = u16::from_le_bytes([bytes[0], bytes[1]]);
        self.pos = (at as i64 + 2) * 8;
        crc
    }

    /// Read a raw short using big-endian order (for handle section chunk sizes).
    pub fn read_short_big_endian(&mut self) -> i16 {
        let b0 = self.read_byte() as i16;
        let b1 = self.read_byte() as i16;
        (b0 << 8) | b1
    }

    // ════════════════════════════════════════════════════════════════════════
    //  Internal helpers
    // ════════════════════════════════════════════════════════════════════════

    /// Compute the string data section boundaries from the flag position.
    ///
    /// Returns (length_in_bits, str_data_size_in_bits).
    fn apply_flag_to_position(&mut self, last_pos: i64) -> (i64, i64) {
        // Decrement by 16 bytes (128 bits)
        let mut length = last_pos - 16;
        self.set_position_in_bits(length);

        // Read the unsigned short at endbit − 128
        let mut str_data_size = self.read_raw_ushort() as i64;

        // If 0x8000 bit set, decrement another 16 bytes and read hiSize
        if (str_data_size & 0x8000) != 0 {
            length -= 16;
            self.set_position_in_bits(length);
            str_data_size &= 0x7FFF;
            let hi_size = self.read_raw_ushort() as i64;
            str_data_size += (hi_size & 0xFFFF) << 15;
        }

        (length, str_data_size)
    }
}

// ════════════════════════════════════════════════════════════════════════════
//  Tests — round-trip with DwgBitWriter
// ════════════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::dwg::dwg_stream_writers::bit_writer::DwgBitWriter;

    fn make_writer(dxf: DxfVersion) -> DwgBitWriter {
        let dwg = DwgVersion::from_dxf_version(dxf).unwrap();
        DwgBitWriter::new(dwg, dxf)
    }

    fn make_reader(writer: DwgBitWriter) -> DwgBitReader {
        let dxf = writer.dxf_version();
        let dwg = writer.version();
        let data = writer.into_bytes();
        DwgBitReader::new(data, dwg, dxf)
    }

    #[test]
    fn test_bit_roundtrip() {
        let mut w = make_writer(DxfVersion::AC1015);
        w.write_bit(true);
        w.write_bit(false);
        w.write_bit(true);
        let mut r = make_reader(w);
        assert!(r.read_bit());
        assert!(!r.read_bit());
        assert!(r.read_bit());
    }

    #[test]
    fn test_2bits_roundtrip() {
        let mut w = make_writer(DxfVersion::AC1015);
        w.write_2bits(0);
        w.write_2bits(1);
        w.write_2bits(2);
        w.write_2bits(3);
        let mut r = make_reader(w);
        assert_eq!(r.read_2bits(), 0);
        assert_eq!(r.read_2bits(), 1);
        assert_eq!(r.read_2bits(), 2);
        assert_eq!(r.read_2bits(), 3);
    }

    #[test]
    fn test_bit_short_roundtrip() {
        let mut w = make_writer(DxfVersion::AC1015);
        w.write_bit_short(0);
        w.write_bit_short(42);
        w.write_bit_short(256);
        w.write_bit_short(-1);
        w.write_bit_short(1000);
        let mut r = make_reader(w);
        assert_eq!(r.read_bit_short(), 0);
        assert_eq!(r.read_bit_short(), 42);
        assert_eq!(r.read_bit_short(), 256);
        assert_eq!(r.read_bit_short(), -1);
        assert_eq!(r.read_bit_short(), 1000);
    }

    #[test]
    fn test_bit_long_roundtrip() {
        let mut w = make_writer(DxfVersion::AC1015);
        w.write_bit_long(0);
        w.write_bit_long(42);
        w.write_bit_long(100_000);
        w.write_bit_long(-1);
        let mut r = make_reader(w);
        assert_eq!(r.read_bit_long(), 0);
        assert_eq!(r.read_bit_long(), 42);
        assert_eq!(r.read_bit_long(), 100_000);
        assert_eq!(r.read_bit_long(), -1);
    }

    #[test]
    fn test_bit_double_roundtrip() {
        let mut w = make_writer(DxfVersion::AC1015);
        w.write_bit_double(0.0);
        w.write_bit_double(1.0);
        w.write_bit_double(3.14159);
        let mut r = make_reader(w);
        assert_eq!(r.read_bit_double(), 0.0);
        assert_eq!(r.read_bit_double(), 1.0);
        assert!((r.read_bit_double() - 3.14159).abs() < 1e-10);
    }

    #[test]
    fn test_raw_short_roundtrip() {
        let mut w = make_writer(DxfVersion::AC1015);
        w.write_raw_short(0);
        w.write_raw_short(12345);
        w.write_raw_short(-32768);
        let mut r = make_reader(w);
        assert_eq!(r.read_raw_short(), 0);
        assert_eq!(r.read_raw_short(), 12345);
        assert_eq!(r.read_raw_short(), -32768);
    }

    #[test]
    fn test_byte_roundtrip() {
        let mut w = make_writer(DxfVersion::AC1015);
        w.write_byte(0);
        w.write_byte(0xFF);
        w.write_byte(0x42);
        let mut r = make_reader(w);
        assert_eq!(r.read_byte(), 0);
        assert_eq!(r.read_byte(), 0xFF);
        assert_eq!(r.read_byte(), 0x42);
    }

    #[test]
    fn test_variable_text_roundtrip_pre2007() {
        let mut w = make_writer(DxfVersion::AC1015);
        w.write_variable_text("Hello");
        w.write_variable_text("");
        w.write_variable_text("Test123");
        let mut r = make_reader(w);
        assert_eq!(r.read_variable_text(), "Hello");
        assert_eq!(r.read_variable_text(), "");
        assert_eq!(r.read_variable_text(), "Test123");
    }

    #[test]
    fn test_variable_text_roundtrip_r2007() {
        let mut w = make_writer(DxfVersion::AC1021);
        w.write_variable_text("Hello");
        w.write_variable_text("");
        w.write_variable_text("Ünîcödé");
        let mut r = make_reader(w);
        assert_eq!(r.read_variable_text(), "Hello");
        assert_eq!(r.read_variable_text(), "");
        assert_eq!(r.read_variable_text(), "Ünîcödé");
    }

    #[test]
    fn test_handle_roundtrip() {
        let mut w = make_writer(DxfVersion::AC1015);
        w.write_handle(DwgReferenceType::SoftOwnership, 0x1A);
        let mut r = make_reader(w);
        let h = r.read_handle();
        assert_eq!(h, 0x1A);
    }

    #[test]
    fn test_bit_extrusion_r2000() {
        let mut w = make_writer(DxfVersion::AC1015);
        // Default extrusion (0,0,1) should write single bit = 1
        w.write_bit_extrusion(Vector3::new(0.0, 0.0, 1.0));
        // Custom extrusion should write bit = 0 + 3BD
        w.write_bit_extrusion(Vector3::new(1.0, 0.0, 0.0));
        let mut r = make_reader(w);
        let ext1 = r.read_bit_extrusion();
        assert_eq!(ext1, Vector3::new(0.0, 0.0, 1.0));
        let ext2 = r.read_bit_extrusion();
        assert_eq!(ext2, Vector3::new(1.0, 0.0, 0.0));
    }

    #[test]
    fn test_bit_thickness_r2000() {
        let mut w = make_writer(DxfVersion::AC1015);
        w.write_bit_thickness(0.0);
        w.write_bit_thickness(2.5);
        let mut r = make_reader(w);
        assert_eq!(r.read_bit_thickness(), 0.0);
        assert!((r.read_bit_thickness() - 2.5).abs() < 1e-10);
    }

    #[test]
    fn test_bit_long_long_roundtrip() {
        let mut w = make_writer(DxfVersion::AC1015);
        w.write_bit_long_long(0);
        w.write_bit_long_long(255);
        w.write_bit_long_long(100_000);
        let mut r = make_reader(w);
        assert_eq!(r.read_bit_long_long(), 0);
        assert_eq!(r.read_bit_long_long(), 255);
        assert_eq!(r.read_bit_long_long(), 100_000);
    }

    #[test]
    fn test_object_type_pre_r2010() {
        let mut w = make_writer(DxfVersion::AC1015);
        w.write_bit_short(17); // Entity type 17 = ARC
        w.write_bit_short(500); // Class type
        let mut r = make_reader(w);
        assert_eq!(r.read_object_type(), 17);
        assert_eq!(r.read_object_type(), 500);
    }

    #[test]
    fn test_3bit_double_roundtrip() {
        let mut w = make_writer(DxfVersion::AC1015);
        let pt = Vector3::new(1.5, 2.5, 3.5);
        w.write_3bit_double(pt);
        let mut r = make_reader(w);
        let result = r.read_3bit_double();
        assert!((result.x - 1.5).abs() < 1e-10);
        assert!((result.y - 2.5).abs() < 1e-10);
        assert!((result.z - 3.5).abs() < 1e-10);
    }

    #[test]
    fn test_bit_double_with_default_roundtrip() {
        let mut w = make_writer(DxfVersion::AC1015);
        let reference = 3.14;
        // Case 00: stored == reference → 2 bits
        // Writer stores 3.14 against the reference default.
        w.write_bit_double_with_default(3.14, reference);
        // Case 11: stored=100.5 is very different from reference=3.14 → full RD
        w.write_bit_double_with_default(100.5, reference);
        let mut r = make_reader(w);
        // Reader: read_bit_double_with_default(reference=3.14)
        let v1 = r.read_bit_double_with_default(reference);
        assert!((v1 - 3.14).abs() < 1e-10, "v1 = {}", v1);
        let v2 = r.read_bit_double_with_default(reference);
        assert!((v2 - 100.5).abs() < 1e-10, "v2 = {}", v2);
    }

    /// A reader over `bytes`, positioned `shift` bits into the data.
    fn reader_at_shift(bytes: &[u8], shift: u32) -> DwgBitReader {
        let mut data = vec![0u8; bytes.len() + 1];
        for (i, byte) in bytes.iter().enumerate() {
            data[i] |= byte >> shift;
            if shift > 0 {
                data[i + 1] = byte << (8 - shift);
            }
        }
        let mut reader = DwgBitReader::new(data, DwgVersion::AC18, DxfVersion::AC1018);
        for _ in 0..shift {
            assert!(!reader.read_bit());
        }
        reader
    }

    #[test]
    fn a_handle_of_any_length_reads_the_same_at_every_bit_offset() {
        let value = [0x12u8, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0];
        for counter in 0..=8usize {
            let mut bytes = vec![0x40 | counter as u8];
            bytes.extend_from_slice(&value[..counter]);
            let expected = value[..counter]
                .iter()
                .fold(0u64, |total, byte| (total << 8) | u64::from(*byte));
            for shift in 0..8 {
                let mut reader = reader_at_shift(&bytes, shift);
                assert_eq!(reader.read_handle(), expected, "{counter} at {shift}");
                assert!(reader.check_error().is_ok());
            }
        }
    }

    /// Every fixed-size value, in a record that lies inside a larger buffer,
    /// against the same bits taken one by one. The last ones end with the
    /// buffer, where there are no 64 bits left to load.
    #[test]
    fn values_agree_with_single_bits_at_every_offset() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let bytes: Vec<u8> = (0..64)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        let shared = Arc::new(bytes);
        for range in [0..64, 5..40, 40..64] {
            let end = range.len() as i64 * 8;
            let reader = || {
                DwgBitReader::from_shared(
                    Arc::clone(&shared),
                    range.clone(),
                    DwgVersion::AC18,
                    DxfVersion::AC1018,
                )
            };
            for at in 0..end {
                let bits = |count: i64| {
                    let mut reader = reader();
                    reader.set_position_in_bits(at);
                    let mut value = 0u64;
                    for _ in 0..count {
                        value = (value << 1) | u64::from(reader.read_bit());
                    }
                    (value, reader.check_error().is_ok())
                };
                let read = |count: i64, read: &dyn Fn(&mut DwgBitReader) -> u64| {
                    let mut reader = reader();
                    reader.set_position_in_bits(at);
                    let value = read(&mut reader);
                    let (expected, fits) = bits(count);
                    assert_eq!(reader.check_error().is_ok(), fits, "{count} bits at {at}");
                    if fits {
                        assert_eq!(value, expected, "{count} bits at {at}");
                        assert_eq!(reader.position_in_bits(), at + count);
                    }
                };
                read(2, &|r| u64::from(r.read_2bits()));
                read(8, &|r| u64::from(r.read_byte()));
                read(16, &|r| u64::from(r.read_raw_ushort().swap_bytes()));
                read(32, &|r| u64::from((r.read_raw_ulong() as u32).swap_bytes()));
                read(64, &|r| r.read_raw_double().to_bits().swap_bytes());
                read(64, &|r| r.read_handle_bytes(8));
                read(56, &|r| r.read_handle_bytes(7));
                for length in [1usize, 7, 8, 9, 16, 23] {
                    let mut reader = reader();
                    reader.set_position_in_bits(at);
                    let copied = reader.read_bytes(length);
                    if at + length as i64 * 8 <= end {
                        let mut single = reader_at(&shared, range.start as i64 * 8 + at);
                        let expected: Vec<u8> = (0..length).map(|_| single.read_byte()).collect();
                        assert_eq!(copied, expected, "{length} bytes at {at}");
                    } else {
                        assert!(copied.is_empty() && reader.check_error().is_err());
                    }
                }
            }
        }
    }

    fn reader_at(bytes: &Arc<Vec<u8>>, bit: i64) -> DwgBitReader {
        let mut reader = DwgBitReader::from_shared(
            Arc::clone(bytes),
            0..bytes.len(),
            DwgVersion::AC18,
            DxfVersion::AC1018,
        );
        reader.set_position_in_bits(bit);
        reader
    }

    #[test]
    fn a_handle_longer_than_eight_bytes_is_an_error() {
        let mut reader = DwgBitReader::new(vec![0x49; 16], DwgVersion::AC18, DxfVersion::AC1018);
        assert_eq!(reader.read_handle(), 0);
        let error = reader.check_error().unwrap_err().to_string();
        assert!(error.contains("exceeds 64 bits"), "{error}");
    }

    #[test]
    fn a_truncated_handle_reads_as_zero_and_is_an_error() {
        let mut reader =
            DwgBitReader::new(vec![0x44, 0x12, 0x34], DwgVersion::AC18, DxfVersion::AC1018);
        assert_eq!(reader.read_handle(), 0);
        let error = reader.check_error().unwrap_err().to_string();
        assert!(error.contains("Truncated"), "{error}");
    }

    #[test]
    fn the_last_bit_can_be_read_and_the_next_one_cannot() {
        let mut reader = DwgBitReader::new(vec![0xFF], DwgVersion::AC18, DxfVersion::AC1018);
        for _ in 0..8 {
            assert!(reader.read_bit());
        }
        assert!(reader.check_error().is_ok());
        assert!(!reader.read_bit());
        let error = reader.check_error().unwrap_err().to_string();
        assert!(error.contains("Truncated"), "{error}");
    }

    #[test]
    fn a_reader_in_error_reads_nothing_even_with_bits_left() {
        let mut reader = DwgBitReader::new(vec![0xFF; 4], DwgVersion::AC18, DxfVersion::AC1018);
        reader.invalidate("stop");
        let position = reader.position_in_bits();
        assert!(!reader.read_bit());
        assert_eq!(reader.position_in_bits(), position);
        assert!(reader.read_bytes(2).is_empty());
    }
}

/// R2007+ text is UTF-16 and holds every character, so a `\U+XXXX` in it is
/// content; only the `\M+` double-byte escapes are transport.
/// Little-endian UTF-16 text of a record, without NULs.
fn decode_utf16_text(bytes: &[u8]) -> String {
    if bytes.chunks_exact(2).all(|unit| unit[1] == 0 && unit[0].is_ascii() && unit[0] != 0) {
        return decode_mif(bytes.chunks_exact(2).map(|unit| unit[0] as char).collect());
    }
    let utf16: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
        .collect();
    decode_mif(String::from_utf16_lossy(&utf16).replace('\0', ""))
}

fn decode_mif(text: String) -> String {
    if crate::io::dxf::code_page::has_escape(&text, b'M') {
        crate::io::dxf::code_page::decode_mif_escapes(&text)
    } else {
        text
    }
}
