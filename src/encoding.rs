#[derive(Debug, PartialEq, Eq)]
pub struct Decoded {
    pub text: String,
    pub encoding: &'static str,
    pub newline: &'static str,
}
pub fn decode(bytes: &[u8]) -> Option<Decoded> {
    let (encoding, body) = if let Some(b) = bytes.strip_prefix(&[0, 0, 0xfe, 0xff]) {
        ("UTF-32BE", b)
    } else if let Some(b) = bytes.strip_prefix(&[0xff, 0xfe, 0, 0]) {
        ("UTF-32LE", b)
    } else if let Some(b) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        ("UTF-8 BOM", b)
    } else if let Some(b) = bytes.strip_prefix(&[0xff, 0xfe]) {
        ("UTF-16LE", b)
    } else if let Some(b) = bytes.strip_prefix(&[0xfe, 0xff]) {
        ("UTF-16BE", b)
    } else {
        ("UTF-8", bytes)
    };
    let text = match encoding {
        "UTF-16LE" | "UTF-16BE" => {
            if body.len() % 2 != 0 {
                return None;
            }
            let units: Vec<_> = body
                .chunks_exact(2)
                .map(|b| {
                    if encoding == "UTF-16LE" {
                        u16::from_le_bytes([b[0], b[1]])
                    } else {
                        u16::from_be_bytes([b[0], b[1]])
                    }
                })
                .collect();
            String::from_utf16(&units).ok()?
        }
        "UTF-32LE" | "UTF-32BE" => {
            if body.len() % 4 != 0 {
                return None;
            }
            body.chunks_exact(4)
                .map(|b| {
                    let a = [b[0], b[1], b[2], b[3]];
                    char::from_u32(if encoding == "UTF-32LE" {
                        u32::from_le_bytes(a)
                    } else {
                        u32::from_be_bytes(a)
                    })
                })
                .collect::<Option<String>>()?
        }
        _ => std::str::from_utf8(body).ok()?.to_owned(),
    };
    let (newline, _) = text_style(&text)?;
    Some(Decoded { text, encoding, newline })
}

// Page owners retain the original bytes. Inspect UTF-8 without allocating
// a second copy, and distinguish an unobserved default LF from a real LF.
pub(crate) fn page_style(bytes: &[u8]) -> Option<(&'static str, bool)> {
    let text = std::str::from_utf8(bytes).ok()?;
    if text.starts_with('\u{feff}') {
        return None;
    }
    text_style(text).filter(|&(style, _)| style != "Mixed")
}

fn text_style(text: &str) -> Option<(&'static str, bool)> {
    let bytes = text.as_bytes();
    if memchr::memchr2(0, 0xe2, bytes).is_some()
        && text.contains(['\0', '\u{2028}', '\u{2029}'])
    {
        return None;
    }
    let cr = memchr::memchr(b'\r', bytes);
    let lf = memchr::memchr(b'\n', bytes);
    match (cr, lf) {
        (None, _) => Some(("LF", lf.is_some())),
        (_, None) => Some(("CR", true)),
        (Some(first), Some(second)) => {
            // With both bytes present, every newline must be a CRLF pair.
            if first + 1 != second {
                return Some(("Mixed", true));
            }
            let mut pending_cr = false;
            for &byte in &bytes[second + 1..] {
                if pending_cr != (byte == b'\n') {
                    return Some(("Mixed", true));
                }
                pending_cr = byte == b'\r';
            }
            Some((if pending_cr { "Mixed" } else { "CRLF" }, true))
        }
    }
}

pub fn encode(text: &str, encoding: &str, newline: &str) -> Vec<u8> {
    let text = match newline {
        "CRLF" => text.replace('\n', "\r\n"),
        "CR" => text.replace('\n', "\r"),
        _ => text.to_owned(),
    };
    let mut out = Vec::new();
    match encoding {
        "UTF-8 BOM" => {
            out.extend([0xef, 0xbb, 0xbf]);
            out.extend(text.bytes());
        }
        "UTF-16LE" | "UTF-16BE" => {
            let le = encoding == "UTF-16LE";
            out.extend(if le { [0xff, 0xfe] } else { [0xfe, 0xff] });
            for c in text.encode_utf16() {
                out.extend(if le { c.to_le_bytes() } else { c.to_be_bytes() });
            }
        }
        "UTF-32LE" | "UTF-32BE" => {
            let le = encoding == "UTF-32LE";
            out.extend(if le {
                [0xff, 0xfe, 0, 0]
            } else {
                [0, 0, 0xfe, 0xff]
            });
            for c in text.chars() {
                out.extend(if le {
                    (c as u32).to_le_bytes()
                } else {
                    (c as u32).to_be_bytes()
                });
            }
        }
        _ => out.extend(text.bytes()),
    }
    out
}
// The live document already owns UTF-16. Encode it directly into the saved
// byte stream instead of allocating a complete UTF-8 String, a second
// newline-normalized String and finally a Vec. Keep invalid-surrogate
// replacement exactly consistent with String::from_utf16_lossy.
#[derive(Clone, Copy)]
enum Target {
    Utf8,
    Utf8Bom,
    Utf16(bool),
    Utf32(bool),
}
impl Target {
    fn from_name(name: &str) -> Self {
        match name {
            "UTF-8 BOM" => Self::Utf8Bom,
            "UTF-16LE" => Self::Utf16(true),
            "UTF-16BE" => Self::Utf16(false),
            "UTF-32LE" => Self::Utf32(true),
            "UTF-32BE" => Self::Utf32(false),
            _ => Self::Utf8,
        }
    }
    fn bom(self) -> &'static [u8] {
        match self {
            Self::Utf8 => &[],
            Self::Utf8Bom => &[0xef, 0xbb, 0xbf],
            Self::Utf16(true) => &[0xff, 0xfe],
            Self::Utf16(false) => &[0xfe, 0xff],
            Self::Utf32(true) => &[0xff, 0xfe, 0, 0],
            Self::Utf32(false) => &[0, 0, 0xfe, 0xff],
        }
    }
    fn width(self, c: char) -> usize {
        match self {
            Self::Utf8 | Self::Utf8Bom => c.len_utf8(),
            Self::Utf16(_) => c.len_utf16() * 2,
            Self::Utf32(_) => 4,
        }
    }
    fn append(self, out: &mut Vec<u8>, c: char) {
        match self {
            Self::Utf8 | Self::Utf8Bom => {
                out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            }
            Self::Utf16(le) => {
                for &mut u in c.encode_utf16(&mut [0; 2]) {
                    out.extend_from_slice(&if le { u.to_le_bytes() } else { u.to_be_bytes() });
                }
            }
            Self::Utf32(le) => {
                let u = c as u32;
                out.extend_from_slice(&if le { u.to_le_bytes() } else { u.to_be_bytes() });
            }
        }
    }
}

pub(crate) fn chars(text: &[u16]) -> impl Iterator<Item = char> + '_ {
    char::decode_utf16(text.iter().copied()).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
}
fn encoded_len(text: &[u16], target: Target, crlf: bool) -> usize {
    // CR and LF occupy the same width in all supported encodings. CRLF
    // appends just one extra encoded CR for each normalized LF.
    target.bom().len()
        + chars(text)
            .map(|c| target.width(c) + usize::from(crlf && c == '\n') * target.width('\r'))
            .sum::<usize>()
}

pub fn encode_utf16(text: &[u16], encoding: &str, newline: &str) -> Vec<u8> {
    let target = Target::from_name(encoding);
    let crlf = newline == "CRLF";
    let cr = newline == "CR";
    // Common LF/UTF-8 saves can hand the stdlib's already-owned output
    // straight to the atomic writer. No normalization or second Vec.
    if matches!(target, Target::Utf8) && !crlf && !cr {
        return String::from_utf16_lossy(text).into_bytes();
    }
    let mut out = Vec::with_capacity(encoded_len(text, target, crlf));
    out.extend_from_slice(target.bom());
    for c in chars(text) {
        if c == '\n' && (crlf || cr) {
            target.append(&mut out, '\r');
            if cr {
                continue;
            }
        }
        target.append(&mut out, c);
    }
    out
}

// Paged searches only need an encoded byte position, not a byte buffer.
pub fn utf8_len_utf16(text: &[u16], newline: &str) -> usize {
    // Count isolated surrogates as U+FFFD (three bytes). A valid pair
    // contributes four bytes instead of six. Adjacent pairs never overlap,
    // so the loop also handles prefixes ending halfway through a scalar.
    let crlf = newline == "CRLF";
    let width = |unit: u16| {
        1 + u32::from(unit >= 0x80) + u32::from(unit >= 0x800)
            + u32::from(crlf && unit == 10)
    };
    let Some(&first) = text.first() else { return 0; };
    let mut bytes = width(first) as usize;
    // Bound each partial sum so vector lanes need only 32 bits.
    for start in (1..text.len()).step_by(16384) {
        let end = (start + 16384).min(text.len());
        let previous = &text[start - 1..end - 1];
        let current = &text[start..end];
        bytes += previous.iter().zip(current).map(|(&prev, &unit)| {
            let pair = (prev & 0xfc00 == 0xd800) & (unit & 0xfc00 == 0xdc00);
            width(unit) - 2 * u32::from(pair)
        }).sum::<u32>() as usize;
    }
    bytes
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_style_preserves_editability_and_newline_evidence() {
        for invalid in ["\u{feff}x", "x\0", "a\u{2028}", "😀\u{2029}"] {
            assert_eq!(page_style(invalid.as_bytes()), None);
        }
        assert_eq!(page_style(&[0xff, 0xfe, 65, 0]), None);
        assert_eq!(page_style(&[0x80]), None);
        for mut code in 0..3usize.pow(7) {
            let mut bytes = [0; 7];
            for byte in &mut bytes {
                *byte = b"x\r\n"[code % 3];
                code /= 3;
            }
            let text = std::str::from_utf8(&bytes).unwrap();
            let rest = text.replace("\r\n", "");
            let kinds = [rest.contains('\r'), rest.contains('\n'), text.contains("\r\n")];
            let expected = match kinds {
                [true, false, false] => Some(("CR", true)),
                [false, seen, false] => Some(("LF", seen)),
                [false, false, true] => Some(("CRLF", true)),
                _ => None,
            };
            assert_eq!(page_style(&bytes), expected, "{text:?}");
            assert_eq!(decode(&bytes).unwrap().newline, expected.map_or("Mixed", |v| v.0));
        }
    }

    #[test]
    fn mapped_byte_offsets_across_counting_chunks() {
        for at in [16_383, 16_384, 16_385, 32_768] {
            let mut text = vec![65; at];
            text.extend([0xd83d, 0xde00, 10, 0xd800, 0xd800, 0xdc00, 0xdc00, 0x80, 0x800]);
            for end in at..=text.len() {
                for style in ["LF", "CR", "CRLF"] {
                    let expected = encode(&String::from_utf16_lossy(&text[..end]), "UTF-8", style);
                    assert_eq!(utf8_len_utf16(&text[..end], style), expected.len());
                }
            }
        }
    }

    #[test]
    fn roundtrip() {
        for enc in [
            "UTF-8",
            "UTF-8 BOM",
            "UTF-16LE",
            "UTF-16BE",
            "UTF-32LE",
            "UTF-32BE",
        ] {
            for nl in ["LF", "CRLF", "CR"] {
                let text = "日本語 😀\nhello\n";
                let bytes = encode(text, enc, nl);
                let d = decode(&bytes).unwrap();
                assert_eq!(d.encoding, enc);
                assert_eq!(d.newline, nl);
                assert_eq!(d.text.replace("\r\n", "\n").replace('\r', "\n"), text);
            }
        }
    }
    #[test]
    fn direct_utf16_matches_legacy_for_all_encodings_and_invalid_surrogates() {
        let samples = [
            vec![],
            "ASCII\n\r tail\n".encode_utf16().collect(),
            "日本語 😀\n café".encode_utf16().collect(),
            vec![0xd800, 10, 0xdc00, 0xdbff, 0xdfff, 0x80, 0x7ff, 0x800],
            vec![0, 0xd800, 0xd800, 0xdc00, 0xdc00],
        ];
        for units in samples {
            let legacy_text = String::from_utf16_lossy(&units);
            for enc in [
                "UTF-8",
                "UTF-8 BOM",
                "UTF-16LE",
                "UTF-16BE",
                "UTF-32LE",
                "UTF-32BE",
                "",
                "unknown",
            ] {
                for nl in ["LF", "CRLF", "CR", "Mixed", ""] {
                    let actual = encode_utf16(&units, enc, nl);
                    let expected = encode(&legacy_text, enc, nl);
                    assert_eq!(actual, expected, "{units:?} {enc} {nl}");
                    // Include partial surrogate pairs and every prefix,
                    // as a cursor position can split a UTF-16 scalar.
                    if enc == "UTF-8" {
                        for end in 0..=units.len() {
                            let prefix = &units[..end];
                            assert_eq!(
                                utf8_len_utf16(prefix, nl),
                                encode(&String::from_utf16_lossy(prefix), enc, nl).len()
                            );
                        }
                    }
                }
            }
        }
    }
    #[test]
    #[ignore = "release-only matched byte codec performance diagnostic"]
    fn direct_utf16_save_benchmark() {
        use std::{hint::black_box, time::Instant};

        for (label, sample) in [
            ("ascii", "a fairly ordinary line\n"),
            ("mixed", "日本語 😀 café\n"),
        ] {
            let sample: Vec<u16> = sample.encode_utf16().collect();
            let units = sample.repeat(4_000_000 / sample.len());
            for (enc, nl) in [
                ("UTF-8", "LF"),
                ("UTF-8", "CRLF"),
                ("UTF-8 BOM", "LF"),
                ("UTF-16LE", "CRLF"),
                ("UTF-32BE", "LF"),
            ] {
                let legacy = || encode(&String::from_utf16_lossy(black_box(&units)), enc, nl);
                let direct = || encode_utf16(black_box(&units), enc, nl);
                let expected = legacy();
                assert_eq!(direct(), expected);
                // Alternate ordering, consume output, and keep length/parity
                // checks outside the measured interval.
                for candidate in [false, true, true, false, true, false, false, true] {
                    let started = Instant::now();
                    let bytes = if candidate { direct() } else { legacy() };
                    let elapsed = started.elapsed();
                    black_box(&bytes);
                    assert_eq!(bytes, expected);
                    eprintln!(
                        "{label} {enc} {nl} candidate={candidate} bytes={} us={}",
                        bytes.len(),
                        elapsed.as_micros()
                    );
                }
            }
        }
    }
    #[test]
    fn invalid() {
        for b in [
            &[0xff][..],
            &[0xff, 0xfe, 0][..],
            &[0xff, 0xfe, 0, 0, 0xff, 0xff, 0xff, 0xff][..],
            b"a\0b",
        ] {
            assert!(decode(b).is_none());
        }
        assert_eq!(decode(b"a\r\nb\nc\r").unwrap().newline, "Mixed");
    }
}
