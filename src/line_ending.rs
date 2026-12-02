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

// Classify a document's line-break style.
//
// `Cr` requires at least one bare `\r` and no LF. A document with no line
// breaks is `Lf`.
pub(crate) fn detect_dominant(text: &str) -> LineEnding {
    let bytes = text.as_bytes();
    if memchr::memchr(b'\r', bytes).is_none() {
        return LineEnding::Lf;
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
        (0, 0, 0) => LineEnding::Lf,
        (c, 0, 0) if c > 0 => LineEnding::Crlf,
        (0, r, 0) if r > 0 => LineEnding::Cr,
        (0, 0, _) => LineEnding::Lf,
        _ => LineEnding::Mixed,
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

// Normalize an owned load buffer without retaining a second whole-document
// copy when it already uses LF endings.
//
// A CR-bearing source needs one replacement allocation; `raw` is released
// before the editor copies the result.
pub(crate) fn load_normalized_owned(raw: String) -> (LineEnding, String) {
    let detected = detect_dominant(&raw);
    let text = match detected {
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
        LineEnding::Mixed => normalize(&raw),
    };
    (detected, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owned_normalization_preserves_break_pairing_and_style() {
        for (input, style, normalized) in [
            ("café\n猫", LineEnding::Lf, "café\n猫"),
            ("café\r\n猫\r\n", LineEnding::Crlf, "café\n猫\n"),
            ("café\r猫\r", LineEnding::Cr, "café\n猫\n"),
            ("\r\n\r\rcafé\n\r猫", LineEnding::Mixed, "\n\n\ncafé\n猫"),
        ] {
            assert_eq!(
                load_normalized_owned(input.to_owned()),
                (style, normalized.to_owned())
            );
        }
    }
}
