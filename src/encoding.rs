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
