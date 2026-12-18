//! Line-ending detection, conversion, and localized display labels.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineEnding {
    Lf,
    Crlf,
    Cr,
    Mixed,
}

impl LineEnding {
    pub(crate) fn display_label(self) -> String {
        match self {
            LineEnding::Lf => enzui_core::localization::text("text-lf-unix-1d9ec2"),
            LineEnding::Crlf => enzui_core::localization::text("text-crlf-windows-adb850"),
            LineEnding::Cr => enzui_core::localization::text("text-cr-classic-mac-431c3a"),
            LineEnding::Mixed => enzui_core::localization::text("text-mixed-f340b6"),
        }
    }

    pub(crate) const fn written_as(self) -> LineEnding {
        match self {
            LineEnding::Crlf => LineEnding::Crlf,
            LineEnding::Cr => LineEnding::Cr,
            LineEnding::Lf | LineEnding::Mixed => LineEnding::Lf,
        }
    }
}

// A loaded document's line-break style and the uniform style it saves with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DetectedEnding {
    pub(crate) found: LineEnding,
    // The most frequent style when `found` is `Mixed`, otherwise `found`.
    // Ties prefer LF, then CRLF.
    pub(crate) dominant: LineEnding,
}

impl DetectedEnding {
    const fn uniform(style: LineEnding) -> Self {
        Self {
            found: style,
            dominant: style,
        }
    }
}

// Classify a document's line-break style.
//
// `Cr` requires at least one bare `\r` and no LF. A document with no line
// breaks is `Lf`.
pub(crate) fn detect(text: &str) -> DetectedEnding {
    let bytes = text.as_bytes();
    if memchr::memchr(b'\r', bytes).is_none() {
        return DetectedEnding::uniform(LineEnding::Lf);
    }

    let mut crlf = 0usize;
    let mut bare_cr = 0usize;
    let mut bare_lf = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    crlf += 1;
                    i += 2;
                    continue;
                }
                bare_cr += 1;
            }
            b'\n' => bare_lf += 1,
            _ => {}
        }
        i += 1;
    }
    match (crlf, bare_cr, bare_lf) {
        (0, 0, _) => DetectedEnding::uniform(LineEnding::Lf),
        (_, 0, 0) => DetectedEnding::uniform(LineEnding::Crlf),
        (0, _, 0) => DetectedEnding::uniform(LineEnding::Cr),
        _ => {
            let dominant = if bare_lf >= crlf && bare_lf >= bare_cr {
                LineEnding::Lf
            } else if crlf >= bare_cr {
                LineEnding::Crlf
            } else {
                LineEnding::Cr
            };
            DetectedEnding {
                found: LineEnding::Mixed,
                dominant,
            }
        }
    }
}

pub(crate) fn normalize(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                out.push('\n');
            }
            '\n' => {
                if chars.peek() == Some(&'\r') {
                    let _ = chars.next();
                }
                out.push('\n');
            }
            other => out.push(other),
        }
    }
    out
}

// Reuse the input allocation for LF, CRLF and mixed line endings.
pub(crate) fn load_normalized_owned(raw: String) -> (DetectedEnding, String) {
    let detected = detect(&raw);
    let text = match detected.found {
        LineEnding::Lf => raw,
        LineEnding::Crlf => {
            // Every CR in a uniform CRLF document starts a pair, and removing
            // ASCII bytes in place keeps the buffer valid UTF-8.
            let mut bytes = raw.into_bytes();
            bytes.retain(|&byte| byte != b'\r');
            String::from_utf8(bytes)
                .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
        }
        LineEnding::Cr => raw.replace('\r', "\n"),
        LineEnding::Mixed => normalize_mixed_owned(raw),
    };
    (detected, text)
}

// Keep mixed-ending folding out of the uniform-ending load path.
#[inline(never)]
fn normalize_mixed_owned(raw: String) -> String {
    let mut bytes = raw.into_bytes();
    let mut read = 0;
    let mut written = 0;
    while let Some(content_len) = memchr::memchr2(b'\r', b'\n', &bytes[read..]) {
        let end = read + content_len;
        let mate = if bytes[end] == b'\r' { b'\n' } else { b'\r' };
        let next = end + 1 + usize::from(bytes.get(end + 1) == Some(&mate));
        if read != written {
            bytes.copy_within(read..end, written);
        }
        written += content_len;
        bytes[written] = b'\n';
        written += 1;
        read = next;
    }
    if read != written {
        bytes.copy_within(read.., written);
    }
    bytes.truncate(written + bytes.len() - read);
    String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_documents_save_with_their_most_frequent_ending() {
        for (input, dominant) in [
            ("a\r\nb\r\nc\nd", LineEnding::Crlf),
            ("a\nb\nc\r\nd", LineEnding::Lf),
            ("a\r\nb\nc", LineEnding::Lf),
            ("a\rb\rc\r\nd", LineEnding::Cr),
        ] {
            assert_eq!(
                detect(input),
                DetectedEnding {
                    found: LineEnding::Mixed,
                    dominant,
                },
                "{input:?}"
            );
        }
    }

    #[test]
    fn mixed_owned_normalization_reuses_the_load_buffer() {
        let raw = String::from("\u{feff}α\r\nβ\n\r🦀\r\nδ\r");
        let allocation = raw.as_ptr();

        let (ending, normalized) = load_normalized_owned(raw);

        assert_eq!(normalized, "\u{feff}α\nβ\n🦀\nδ\n");
        assert_eq!(
            ending,
            DetectedEnding {
                found: LineEnding::Mixed,
                dominant: LineEnding::Crlf,
            }
        );
        assert_eq!(normalized.as_ptr(), allocation);
    }
}
