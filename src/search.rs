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

// For case-sensitive literal queries the UTF-16 document is already the
// exact search alphabet. Short needles use a bounded first-unit scan;
// longer needles use KMP so repetitive documents cannot cause quadratic work.
fn literal_utf16(text: &[u16], needle: &[u16], mode: Mode, selection: [i32; 2]) -> ResultSet {
    let mut result = ResultSet::default();
    if needle.is_empty() || needle.len() > text.len() { return result; }
    let mut fallback = None;
    let mut visit = |start: usize| {
        let pair = [start as i32, (start + needle.len()) as i32];
        result.count += 1;
        match mode {
            Mode::All => result.ranges.extend(pair),
            Mode::Next => {
                fallback.get_or_insert(pair);
                if pair[0] >= selection[1] {
                    result.ranges.extend(pair);
                    return false;
                }
            }
            Mode::Previous => {
                fallback = Some(pair);
                if pair[1] <= selection[0] {
                    result.ranges.clear();
                    result.ranges.extend(pair);
                }
            }
            _ => {}
        }
        true
    };
    if needle.len() <= 16 {
        let mut at = 0;
        while at <= text.len() - needle.len() {
            let Some(next) = text[at..=text.len()-needle.len()].iter().position(|&c| c == needle[0]) else { break };
            at += next;
            if text[at..].starts_with(needle) {
                if !visit(at) { break; }
                at += needle.len();
            } else { at += 1; }
        }
    } else {
        let mut prefix = vec![0; needle.len()];
        let mut matched = 0;
        for i in 1..needle.len() {
            while matched != 0 && needle[i] != needle[matched] { matched = prefix[matched-1]; }
            if needle[i] == needle[matched] { matched += 1; }
            prefix[i] = matched;
        }
        matched = 0;
        for (i, &c) in text.iter().enumerate() {
            while matched != 0 && c != needle[matched] { matched = prefix[matched-1]; }
            if c == needle[matched] { matched += 1; }
            if matched == needle.len() {
                if !visit(i + 1 - matched) { break; }
                matched = 0; // non-overlapping, just like PCRE2
            }
        }
    }
    if result.ranges.is_empty() && let Some(pair) = fallback { result.ranges.extend(pair); }
    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn search_literal_utf16(
    text: *const u16, len: usize, needle: *const u16, needle_len: usize,
    mode: u32, start: i32, end: i32, ctx: *mut std::ffi::c_void,
    send: extern "C" fn(*mut std::ffi::c_void, i32, *const i32, usize, *const u8, usize),
) {
    let mode = match mode { 0 => Mode::Count, 1 => Mode::All, 2 => Mode::Next, 3 => Mode::Previous, _ => return };
    let text = if len == 0 { &[] } else { unsafe { std::slice::from_raw_parts(text, len) } };
    let needle = if needle_len == 0 { &[] } else { unsafe { std::slice::from_raw_parts(needle, needle_len) } };
    let result = literal_utf16(text, needle, mode, [start,end]);
    send(ctx, result.count, result.ranges.as_ptr(), result.ranges.len(), std::ptr::null(), 0);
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
    fn literal_utf16_matches_pcre_oracle() {
        for text in ["", "aaaaa", "😀café CAFÉ cafés", "ab\0ba.\r\n", "aab".repeat(50).as_str(), "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab"] {
            let units:Vec<_>=text.encode_utf16().collect();
            for needle in ["", "a", "aa", "😀", "café", ".", "\0", "\r\n", "aaaaaaaaaaaaaaaaab", "aabaabaabaabaabaabaab"] {
                let n:Vec<_>=needle.encode_utf16().collect();
                for mode in [Mode::Count,Mode::All,Mode::Next,Mode::Previous] {
                    for at in 0..=units.len() as i32 {
                        let expected=run(text,needle,2,mode,[at,at],"").unwrap();
                        let actual=literal_utf16(&units,&n,mode,[at,at]);
                        assert_eq!((actual.count,actual.ranges),(expected.count,expected.ranges),"{text:?} {needle:?} {at}");
                    }
                }
            }
        }
    }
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
