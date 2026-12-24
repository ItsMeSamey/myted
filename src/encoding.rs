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
    if text.contains(['\0', '\u{2028}', '\u{2029}']) {
        return None;
    }
    let mut cr = false;
    let mut lf = false;
    let mut crlf = false;
    let mut iter = text.bytes().peekable();
    while let Some(b) = iter.next() {
        match b {
            b'\r' => {
                if iter.peek() == Some(&b'\n') {
                    iter.next();
                    crlf = true;
                } else {
                    cr = true;
                }
            }
            b'\n' => lf = true,
            _ => {}
        }
    }
    let newline = if cr as u8 + lf as u8 + crlf as u8 > 1 {
        "Mixed"
    } else if crlf {
        "CRLF"
    } else if cr {
        "CR"
    } else {
        "LF"
    };
    Some(Decoded {
        text,
        encoding,
        newline,
    })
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

fn chars(text: &[u16]) -> impl Iterator<Item = char> + '_ {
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
    encoded_len(text, Target::Utf8, newline == "CRLF")
}
#[cfg(test)]
mod tests {
    use super::*;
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
