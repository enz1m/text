//! Character encodings Text can open and save besides UTF-8.
//!
//! Single-byte encodings decode every byte, so opening and saving an unedited
//! file reproduces it exactly. UTF-16 files are recognized by their byte order
//! mark, which is written back on save.

use std::io;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) enum TextEncoding {
    #[default]
    Utf8,
    Windows1252,
    Iso8859_1,
    Iso8859_15,
    Utf16Le,
    Utf16Be,
}

// Windows-1252 0x80..=0x9F; the five unassigned bytes keep their C1 control,
// as the WHATWG decoder does, so every byte round-trips.
const WINDOWS_1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

// The eight ISO-8859-15 positions that differ from ISO-8859-1.
const ISO_8859_15_CHANGES: [(u8, char); 8] = [
    (0xA4, '\u{20AC}'),
    (0xA6, '\u{0160}'),
    (0xA8, '\u{0161}'),
    (0xB4, '\u{017D}'),
    (0xB8, '\u{017E}'),
    (0xBC, '\u{0152}'),
    (0xBD, '\u{0153}'),
    (0xBE, '\u{0178}'),
];

const UTF16_LE_BOM: [u8; 2] = [0xFF, 0xFE];
const UTF16_BE_BOM: [u8; 2] = [0xFE, 0xFF];

// Characters a save could not represent in the chosen encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unrepresentable {
    pub count: usize,
    pub example: char,
}

impl TextEncoding {
    pub(crate) const ALL: [Self; 6] = [
        Self::Utf8,
        Self::Windows1252,
        Self::Iso8859_1,
        Self::Iso8859_15,
        Self::Utf16Le,
        Self::Utf16Be,
    ];

    // The encoding's standard name, which is not translated.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Windows1252 => "Windows-1252",
            Self::Iso8859_1 => "ISO-8859-1",
            Self::Iso8859_15 => "ISO-8859-15",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
        }
    }

    // Stable menu entry keys for "Reopen with" and "Save as".
    pub(crate) fn menu_keys(self) -> (&'static str, &'static str) {
        match self {
            Self::Utf8 => ("reopen-utf-8", "save-utf-8"),
            Self::Windows1252 => ("reopen-windows-1252", "save-windows-1252"),
            Self::Iso8859_1 => ("reopen-iso-8859-1", "save-iso-8859-1"),
            Self::Iso8859_15 => ("reopen-iso-8859-15", "save-iso-8859-15"),
            Self::Utf16Le => ("reopen-utf-16le", "save-utf-16le"),
            Self::Utf16Be => ("reopen-utf-16be", "save-utf-16be"),
        }
    }

    fn decode_byte(self, byte: u8) -> char {
        match self {
            Self::Windows1252 if (0x80..0xA0).contains(&byte) => {
                WINDOWS_1252_HIGH[usize::from(byte - 0x80)]
            }
            Self::Iso8859_15 => ISO_8859_15_CHANGES
                .iter()
                .find(|(at, _)| *at == byte)
                .map_or_else(|| char::from(byte), |(_, c)| *c),
            _ => char::from(byte),
        }
    }

    fn encode_char(self, c: char) -> Option<u8> {
        let code = u32::from(c);
        match self {
            Self::Windows1252 => {
                if code < 0x80 || (0xA0..0x100).contains(&code) {
                    u8::try_from(code).ok()
                } else {
                    WINDOWS_1252_HIGH
                        .iter()
                        .position(|&high| high == c)
                        .and_then(|at| u8::try_from(at + 0x80).ok())
                }
            }
            Self::Iso8859_15 => {
                if let Some((byte, _)) = ISO_8859_15_CHANGES.iter().find(|(_, mapped)| *mapped == c)
                {
                    return Some(*byte);
                }
                let byte = u8::try_from(code).ok()?;
                (!ISO_8859_15_CHANGES.iter().any(|(at, _)| *at == byte)).then_some(byte)
            }
            _ => u8::try_from(code).ok(),
        }
    }

    // Decode a whole file. Fails only for malformed UTF-8 or UTF-16.
    pub(crate) fn decode(self, bytes: &[u8]) -> Option<String> {
        match self {
            Self::Utf8 => std::str::from_utf8(bytes).ok().map(str::to_owned),
            Self::Utf16Le | Self::Utf16Be => {
                let bom = if self == Self::Utf16Le {
                    UTF16_LE_BOM
                } else {
                    UTF16_BE_BOM
                };
                let body = bytes.strip_prefix(&bom).unwrap_or(bytes);
                if body.len() % 2 != 0 {
                    return None;
                }
                let units = body.as_chunks::<2>().0.iter().map(|&pair| {
                    let pair = [pair[0], pair[1]];
                    if self == Self::Utf16Le {
                        u16::from_le_bytes(pair)
                    } else {
                        u16::from_be_bytes(pair)
                    }
                });
                char::decode_utf16(units)
                    .collect::<Result<String, _>>()
                    .ok()
            }
            Self::Windows1252 | Self::Iso8859_1 | Self::Iso8859_15 => {
                Some(bytes.iter().map(|&b| self.decode_byte(b)).collect())
            }
        }
    }

    // [`Self::unrepresentable`] over a document snapshot.
    pub(crate) fn unrepresentable_in(
        self,
        document: &enzui_core::chunked_text::TextSnapshot,
    ) -> Option<Unrepresentable> {
        let mut found = None;
        document.for_each_chunk(|chunk| self.note_unrepresentable(chunk, &mut found));
        found
    }

    fn note_unrepresentable(self, text: &str, found: &mut Option<Unrepresentable>) {
        if matches!(self, Self::Utf8 | Self::Utf16Le | Self::Utf16Be) {
            return;
        }
        for c in text.chars().filter(|&c| self.encode_char(c).is_none()) {
            match found {
                Some(found) => found.count += 1,
                None => {
                    *found = Some(Unrepresentable {
                        count: 1,
                        example: c,
                    });
                }
            }
        }
    }
}

// Guess the encoding of a file that is not valid UTF-8, or `None` when its
// bytes look like binary data rather than text.
#[must_use]
pub(crate) fn detect_legacy(bytes: &[u8]) -> Option<TextEncoding> {
    for (bom, encoding) in [
        (UTF16_LE_BOM, TextEncoding::Utf16Le),
        (UTF16_BE_BOM, TextEncoding::Utf16Be),
    ] {
        if bytes.starts_with(&bom) {
            return encoding.decode(bytes).map(|_| encoding);
        }
    }
    plausible_single_byte_text(bytes).then_some(TextEncoding::Windows1252)
}

// Whether a file's first bytes could start text [`detect_legacy`] accepts, so
// a binary file is rejected without reading all of it.
#[must_use]
pub(crate) fn plausible_legacy_prefix(prefix: &[u8]) -> bool {
    prefix.starts_with(&UTF16_LE_BOM)
        || prefix.starts_with(&UTF16_BE_BOM)
        || plausible_single_byte_text(prefix)
}

fn plausible_single_byte_text(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.contains(&0) {
        return false;
    }
    // Text has almost no C0 controls besides whitespace and no unassigned
    // Windows-1252 bytes; one in a hundred tolerates a stray form feed or escape.
    let suspicious = bytes
        .iter()
        .filter(|&&b| {
            (b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0C))
                || b == 0x7F
                || matches!(b, 0x81 | 0x8D | 0x8F | 0x90 | 0x9D)
        })
        .count();
    suspicious * 100 <= bytes.len()
}

// Re-encodes the UTF-8 written into it, buffering a scalar split across writes.
pub(crate) struct EncodingWriter<W: io::Write> {
    inner: W,
    encoding: TextEncoding,
    pending: Vec<u8>,
    out: Vec<u8>,
}

impl<W: io::Write> EncodingWriter<W> {
    // Writes the byte order mark first for UTF-16.
    //
    // # Errors
    // The inner writer's error.
    pub(crate) fn new(mut inner: W, encoding: TextEncoding) -> io::Result<Self> {
        match encoding {
            TextEncoding::Utf16Le => inner.write_all(&UTF16_LE_BOM)?,
            TextEncoding::Utf16Be => inner.write_all(&UTF16_BE_BOM)?,
            _ => {}
        }
        Ok(Self {
            inner,
            encoding,
            pending: Vec::new(),
            out: Vec::new(),
        })
    }

    fn encode(&mut self, text: &str) -> io::Result<()> {
        self.out.clear();
        for c in text.chars() {
            match self.encoding {
                TextEncoding::Utf8 => {
                    let mut buffer = [0; 4];
                    self.out
                        .extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
                }
                TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
                    let mut buffer = [0; 2];
                    for unit in c.encode_utf16(&mut buffer) {
                        self.out
                            .extend_from_slice(&if self.encoding == TextEncoding::Utf16Le {
                                unit.to_le_bytes()
                            } else {
                                unit.to_be_bytes()
                            });
                    }
                }
                single => match single.encode_char(c) {
                    Some(byte) => self.out.push(byte),
                    None => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "character not representable in the save encoding",
                        ));
                    }
                },
            }
        }
        self.inner.write_all(&self.out)
    }

    // # Errors
    // A dangling partial scalar, or the inner writer's error.
    pub(crate) fn finish(mut self) -> io::Result<W> {
        if !self.pending.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "incomplete UTF-8 at the end of the document",
            ));
        }
        self.inner.flush()?;
        Ok(self.inner)
    }
}

impl<W: io::Write> io::Write for EncodingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut joined;
        let bytes = if self.pending.is_empty() {
            buf
        } else {
            joined = std::mem::take(&mut self.pending);
            joined.extend_from_slice(buf);
            joined.as_slice()
        };
        let (text, rest) = match std::str::from_utf8(bytes) {
            Ok(text) => (text, &[][..]),
            Err(error) if error.error_len().is_none() => {
                let (head, tail) = bytes.split_at(error.valid_up_to());
                (
                    std::str::from_utf8(head).map_err(|_| io::ErrorKind::InvalidData)?,
                    tail,
                )
            }
            Err(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "document text is not valid UTF-8",
                ));
            }
        };
        let rest = rest.to_vec();
        let text = text.to_owned();
        self.encode(&text)?;
        self.pending = rest;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const CAFE_LATIN1: &[u8] = b"caf\xe9 na\xefve \xfcber\n";

    fn encode(text: &str, encoding: TextEncoding, split: usize) -> io::Result<Vec<u8>> {
        let mut writer = EncodingWriter::new(Vec::new(), encoding)?;
        let (head, tail) = text.as_bytes().split_at(split);
        writer.write_all(head)?;
        writer.write_all(tail)?;
        writer.finish()
    }

    #[test]
    fn latin1_text_is_detected_and_binary_is_not() {
        assert_eq!(
            detect_legacy(CAFE_LATIN1),
            Some(TextEncoding::Windows1252),
            "accented Latin-1 prose"
        );
        assert_eq!(
            detect_legacy(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"),
            None,
            "NUL bytes mean binary"
        );
        assert_eq!(
            detect_legacy(&[0x01, 0x02, 0x03, 0x81, b'a', 0x05, 0x06]),
            None,
            "dense control bytes mean binary"
        );
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend("café\n".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(
            detect_legacy(&utf16),
            Some(TextEncoding::Utf16Le),
            "a UTF-16 byte order mark wins even with NUL bytes"
        );
        assert_eq!(
            detect_legacy(&[0xFE, 0xFF, 0xD8, 0x00]),
            None,
            "a lone surrogate is not UTF-16 text"
        );
    }

    #[test]
    fn decoding_and_saving_round_trips_every_encoding() {
        assert_eq!(
            TextEncoding::Iso8859_1.decode(CAFE_LATIN1).as_deref(),
            Some("café naïve über\n"),
            "ISO-8859-1"
        );
        let every_byte: Vec<u8> = (0..=255).collect();
        for encoding in [
            TextEncoding::Windows1252,
            TextEncoding::Iso8859_1,
            TextEncoding::Iso8859_15,
        ] {
            let text = encoding.decode(&every_byte).expect("single-byte decodes");
            for split in [0, 1, 129, text.len()] {
                let split = (0..=split)
                    .rev()
                    .find(|&at| text.is_char_boundary(at))
                    .unwrap_or(0);
                assert_eq!(
                    encode(&text, encoding, split).expect("encodes"),
                    every_byte,
                    "{encoding:?} split at {split}"
                );
            }
        }
        for encoding in [TextEncoding::Utf16Le, TextEncoding::Utf16Be] {
            let text = "naïve 😀\r\n";
            let bytes = encode(text, encoding, 7).expect("encodes");
            assert_eq!(
                encoding.decode(&bytes).as_deref(),
                Some(text),
                "{encoding:?} with its byte order mark"
            );
        }
        assert_eq!(
            TextEncoding::Windows1252
                .decode(b"\x80\x93ok\x94")
                .as_deref(),
            Some("€“ok”"),
            "Windows-1252 punctuation"
        );
        assert_eq!(
            TextEncoding::Iso8859_15.decode(b"\xa4").as_deref(),
            Some("€"),
            "ISO-8859-15 euro"
        );
    }

    #[test]
    fn unrepresentable_characters_are_counted_and_refused() {
        let text = enzui_core::chunked_text::TextStore::from_string(
            "price: 5 €, arrows → ← and ✓".to_owned(),
        )
        .snapshot();
        assert_eq!(
            TextEncoding::Windows1252.unrepresentable_in(&text),
            Some(Unrepresentable {
                count: 3,
                example: '→'
            }),
            "the euro sign fits Windows-1252, arrows and check marks do not"
        );
        let euro = enzui_core::chunked_text::TextStore::from_string("5 €".to_owned()).snapshot();
        assert_eq!(
            TextEncoding::Iso8859_1
                .unrepresentable_in(&euro)
                .map(|found| found.count),
            Some(1),
            "no euro sign in ISO-8859-1"
        );
        let currency = enzui_core::chunked_text::TextStore::from_string("¤".to_owned()).snapshot();
        assert_eq!(
            TextEncoding::Iso8859_15
                .unrepresentable_in(&currency)
                .map(|found| found.count),
            Some(1),
            "ISO-8859-15 replaced the currency sign"
        );
        let arrow = enzui_core::chunked_text::TextStore::from_string("→".to_owned()).snapshot();
        assert_eq!(
            TextEncoding::Utf16Le.unrepresentable_in(&arrow),
            None,
            "UTF-16 writes everything"
        );
        assert!(
            encode("a → b", TextEncoding::Windows1252, 0).is_err(),
            "the writer refuses rather than substituting"
        );
    }
}
