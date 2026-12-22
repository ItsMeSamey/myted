//! PCRE2 matches UTF-8. Qt cursor positions count UTF-16 units.
use pcre2::bytes::{CaptureLocations, RegexBuilder};

#[derive(Default, Debug)]
struct ResultSet {
    count: i32,
    ranges: Vec<i32>,
    output: String,
}

#[derive(Clone, Copy)]
enum Mode {
    Count,
    All,
    Next,
    Previous,
    Replace,
    ReplaceAll,
}

fn expand(
    out: &mut String,
    value: &str,
    text: &str,
    groups: &CaptureLocations,
) -> Result<(), String> {
    let mut rest = value;
    while let Some(i) = rest.find(['$', '\\']) {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = 1 + rest[1..].bytes().take_while(u8::is_ascii_digit).count();
        if let Ok(n) = rest[1..end].parse::<usize>() {
            if n < groups.len() {
                if let Some((a, b)) = groups.get(n) {
                    out.push_str(text.get(a..b).ok_or("Invalid capture boundary")?);
                }
                rest = &rest[end..];
                continue;
            }
        }
        out.push_str(&rest[..1]);
        rest = &rest[1..];
    }
    out.push_str(rest);
    Ok(())
}

fn run(
    text: &str,
    pattern: &str,
    flags: u32,
    mode: Mode,
    selection: [i32; 2],
    value: &str,
) -> Result<ResultSet, String> {
    let mut result = ResultSet::default();
    if pattern.is_empty() {
        return Ok(result);
    }
    let regex = flags & 1 != 0;
    let mut pattern = if regex {
        pattern.to_owned()
    } else {
        regex::escape(pattern)
    };
    if flags & 4 != 0 {
        pattern = format!(r"\b(?:{pattern})\b");
    }
    let re = RegexBuilder::new()
        .utf(true)
        .ucp(true)
        .multi_line(true)
        .caseless(flags & 2 == 0)
        .jit_if_available(true)
        .build(&pattern)
        .map_err(|e| e.to_string())?;
    let mut groups = re.capture_locations();
    let (mut at, mut previous, mut offset) = (0, 0, 0);
    let mut fallback = None;
    while let Some(m) = re
        .captures_read_at(&mut groups, text.as_bytes(), at)
        .map_err(|e| e.to_string())?
    {
        let (a, b) = (m.start(), m.end());
        let before = text.get(previous..a).ok_or("Invalid match boundary")?;
        let matched = text.get(a..b).ok_or("Invalid match boundary")?;
        result.count += 1;
        if !matches!(mode, Mode::Count | Mode::ReplaceAll) {
            let start = offset + before.encode_utf16().count() as i32;
            offset = start + matched.encode_utf16().count() as i32;
            let pair = [start, offset];
            match mode {
                Mode::All => result.ranges.extend(pair),
                Mode::Next => {
                    fallback.get_or_insert(pair);
                    if start >= selection[1] && !(start == offset && start == selection[1]) {
                        result.ranges.extend(pair);
                        break;
                    }
                }
                Mode::Previous => {
                    fallback = Some(pair);
                    if offset <= selection[0] && !(start == offset && start == selection[0]) {
                        result.ranges.clear();
                        result.ranges.extend(pair);
                    }
                }
                Mode::Replace => {
                    if start > selection[0] {
                        break;
                    }
                    if pair == selection {
                        result.ranges.extend(pair);
                        if regex && flags & 8 == 0 {
                            expand(&mut result.output, value, text, &groups)?;
                        } else {
                            result.output.push_str(value);
                        }
                        break;
                    }
                }
                _ => {}
            }
        } else if matches!(mode, Mode::ReplaceAll) {
            result.output.push_str(before);
            if regex && flags & 8 == 0 {
                expand(&mut result.output, value, text, &groups)?;
            } else {
                result.output.push_str(value);
            }
        }
        previous = b;
        at = if a != b {
            b
        } else if let Some(c) = text[b..].chars().next() {
            b + c.len_utf8()
        } else {
            break;
        };
    }
    if result.ranges.is_empty()
        && let Some(pair) = fallback
    {
        result.ranges.extend(pair);
    }
    if matches!(mode, Mode::ReplaceAll) && result.count > 0 {
        result.output.push_str(&text[previous..]);
    }
    Ok(result)
}

#[repr(C)]
pub struct Bytes {
    ptr: *const u8,
    len: usize,
}
impl Bytes {
    unsafe fn read(&self) -> Option<&str> {
        if self.len == 0 {
            return Some("");
        }
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(self.ptr, self.len) }).ok()
    }
}

// All buffers are borrowed only for the synchronous call or callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn search_run(
    text: Bytes,
    pattern: Bytes,
    flags: u32,
    mode: u32,
    start: i32,
    end: i32,
    value: Bytes,
    ctx: *mut std::ffi::c_void,
    send: extern "C" fn(*mut std::ffi::c_void, i32, *const i32, usize, *const u8, usize),
) {
    let mode = match mode {
        0 => Mode::Count,
        1 => Mode::All,
        2 => Mode::Next,
        3 => Mode::Previous,
        4 => Mode::Replace,
        5 => Mode::ReplaceAll,
        _ => return,
    };
    let (Some(text), Some(pattern), Some(value)) =
        (unsafe { text.read() }, unsafe { pattern.read() }, unsafe {
            value.read()
        })
    else {
        return;
    };
    let result =
        run(text, pattern, flags, mode, [start, end], value).unwrap_or_else(|error| ResultSet {
            count: -1,
            output: error,
            ..Default::default()
        });
    send(
        ctx,
        result.count,
        result.ranges.as_ptr(),
        result.ranges.len(),
        result.output.as_ptr(),
        result.output.len(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_and_lookaround() {
        let r = run("😀café CAFÉ cafés", r"(?<!x)café", 5, Mode::All, [0, 0], "").unwrap();
        assert_eq!(r.ranges, [2, 6, 7, 11]);
        assert!(run("a", "(", 1, Mode::Count, [0, 0], "").is_err());
    }
    #[test]
    fn zero_width_and_wrap() {
        let text = "😀\nb";
        let r = run(text, "^", 1, Mode::ReplaceAll, [0, 0], ">").unwrap();
        assert_eq!(r.output, ">😀\n>b");
        for mode in [Mode::Next, Mode::Previous] {
            assert_eq!(run(text, "^", 1, mode, [0, 0], "").unwrap().ranges, [3, 3]);
            assert_eq!(run(text, "^", 1, mode, [3, 3], "").unwrap().ranges, [0, 0]);
        }
    }
    #[test]
    fn captures_and_literal() {
        let r = run("a1 b2", r"(\w)(\d)", 1, Mode::ReplaceAll, [0, 0], r"$2-\1").unwrap();
        assert_eq!(r.output, "1-a 2-b");
        let r = run("a\0.b", ".", 0, Mode::Replace, [2, 3], "$1").unwrap();
        assert_eq!(r.output, "$1");
        assert!(run("😀", r"\C", 1, Mode::ReplaceAll, [0, 0], "x").is_err());
    }
}
