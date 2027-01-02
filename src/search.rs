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

// Replace All may expand the same replacement for thousands of matches.
// Parse valid numeric captures once, lazily at the first actual match;
// leave all unknown/overflowed marker spellings and Unicode bytes literal.
enum ReplacementPart<'a> {
    Literal(&'a str),
    Capture(usize),
}

enum ReplacementTemplate<'a> {
    Literal(&'a str),
    Parts(Vec<ReplacementPart<'a>>),
}

impl<'a> ReplacementTemplate<'a> {
    fn new(value: &'a str, group_count: usize) -> Self {
        let mut parts = Vec::new();
        let (mut at, mut literal) = (0, 0);
        while let Some(next) = value[at..].find(['$', '\\']) {
            let marker = at + next;
            let end = marker + 1
                + value[marker + 1..].bytes().take_while(u8::is_ascii_digit).count();
            if let Ok(n) = value[marker + 1..end].parse::<usize>()
                && n < group_count
            {
                if marker > literal {
                    parts.push(ReplacementPart::Literal(&value[literal..marker]));
                }
                parts.push(ReplacementPart::Capture(n));
                at = end;
                literal = end;
            } else {
                // Old expand emits the marker literally, then scans the
                // remaining string. Keep that exact behavior, not a new
                // escape language (notably \\$1, $$1, $999 and overflow).
                at = marker + 1;
            }
        }
        if parts.is_empty() {
            Self::Literal(value)
        } else {
            if literal < value.len() {
                parts.push(ReplacementPart::Literal(&value[literal..]));
            }
            Self::Parts(parts)
        }
    }

    fn expand(
        &self,
        out: &mut String,
        text: &str,
        groups: &CaptureLocations,
    ) -> Result<(), String> {
        match self {
            Self::Literal(value) => out.push_str(value),
            Self::Parts(parts) => {
                for part in parts {
                    match part {
                        ReplacementPart::Literal(value) => out.push_str(value),
                        ReplacementPart::Capture(n) => {
                            if let Some((a, b)) = groups.get(*n) {
                                out.push_str(text.get(a..b).ok_or("Invalid capture boundary")?);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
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
    let mut replacement = None;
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
                replacement
                    .get_or_insert_with(|| ReplacementTemplate::new(value, groups.len()))
                    .expand(&mut result.output, text, &groups)?;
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

// Case-sensitive literal searches already have the exact UTF-16 alphabet.
// Reuse one prefix table across searches (including wrapped selection
// searches). Short needles use a bounded first-unit scan; longer needles
// use KMP, including overlapping matches when requested.
pub(crate) struct LiteralUtf16<'a> {
    needle: &'a [u16],
    prefix: Vec<usize>,
    #[cfg(test)]
    comparisons: std::cell::Cell<usize>,
}
impl<'a> LiteralUtf16<'a> {
    pub(crate) fn new(needle: &'a [u16]) -> Self {
        let mut matcher = Self {
            needle,
            prefix: Vec::new(),
            #[cfg(test)]
            comparisons: std::cell::Cell::new(0),
        };
        if needle.len() > 16 {
            matcher.prefix.resize(needle.len(), 0);
            let mut matched = 0;
            for i in 1..needle.len() {
                while matched != 0 && !matcher.equal(needle[i], needle[matched]) {
                    matched = matcher.prefix[matched - 1];
                }
                if matcher.equal(needle[i], needle[matched]) { matched += 1; }
                matcher.prefix[i] = matched;
            }
        }
        matcher
    }

    #[inline]
    fn equal(&self, a: u16, b: u16) -> bool {
        #[cfg(test)]
        self.comparisons.set(self.comparisons.get() + 1);
        a == b
    }

    // `starts` bounds candidate starts, not the matched text. The final
    // candidate may extend past starts.end (important at a wrap boundary).
    // Return false only when the visitor stops early.
    pub(crate) fn visit(
        &self,
        text: &[u16],
        starts: std::ops::Range<usize>,
        overlapping: bool,
        mut visit: impl FnMut(usize) -> bool,
    ) -> bool {
        let needle = self.needle;
        if needle.is_empty() || needle.len() > text.len() { return true; }
        let end = starts.end.min(text.len() - needle.len() + 1);
        let mut at = starts.start;
        if at >= end { return true; }
        if needle.len() <= 16 {
            while at < end {
                let Some(next) = text[at..end].iter().position(|&c| c == needle[0]) else { break };
                at += next;
                if needle.len() == 1 || text[at..].starts_with(needle) {
                    if !visit(at) { return false; }
                    at += if overlapping { 1 } else { needle.len() };
                } else { at += 1; }
            }
        } else {
            let start = at;
            let scan_end = end + needle.len() - 1;
            let mut matched = 0;
            for (i, &c) in text[start..scan_end].iter().enumerate() {
                while matched != 0 && !self.equal(c, needle[matched]) {
                    matched = self.prefix[matched - 1];
                }
                if self.equal(c, needle[matched]) { matched += 1; }
                if matched == needle.len() {
                    if !visit(start + i + 1 - matched) { return false; }
                    matched = if overlapping { self.prefix[matched - 1] } else { 0 };
                }
            }
        }
        true
    }
}

fn literal_utf16(text: &[u16], needle: &[u16], mode: Mode, selection: [i32; 2]) -> ResultSet {
    let mut result = ResultSet::default();
    if needle.is_empty() || needle.len() > text.len() { return result; }
    if let [unit] = needle && matches!(mode, Mode::Count) {
        result.count = text.iter().filter(|&c| c == unit).count() as i32;
        return result;
    }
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
    // A pasted query can span nearly the entire document. For up to
    // eight candidate starts, bounded slice comparisons avoid building
    // a document-sized prefix table. At most one such long match fits.
    if needle.len() > 16 && text.len() - needle.len() < 8 {
        if let Some(start) = text.windows(needle.len()).position(|w| w == needle) {
            visit(start);
        }
    } else {
        LiteralUtf16::new(needle).visit(text, 0..text.len(), false, &mut visit);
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
    fn overlapping_literal_window_and_early_stop() {
        for size in [1, 2, 17, 63] {
            let needle = vec![97; size];
            let text = vec![97; size * 3];
            let matcher = LiteralUtf16::new(&needle);
            let mut seen = Vec::new();
            assert!(matcher.visit(&text, 1..size + 1, true, |at| {
                seen.push(at); true
            }));
            assert_eq!(seen, (1..size + 1).collect::<Vec<_>>());
            seen.clear();
            assert!(!matcher.visit(&text, 1..size + 1, true, |at| {
                seen.push(at); false
            }));
            assert_eq!(seen, [1]);
            seen.clear();
            assert!(matcher.visit(&text, 1..size + 1, false, |at| {
                seen.push(at); true
            }));
            assert_eq!(seen, [1]);
            // A candidate may end beyond the exclusive start bound.
            seen.clear();
            assert!(matcher.visit(&text, 0..1, true, |at| {
                seen.push(at); true
            }));
            assert_eq!(seen, [0]);
        }
    }

    #[test]
    fn overlapping_literal_repetitive_no_match_linear_comparisons() {
        let mut needle = vec![97; 2048];
        needle.push(98);
        let mut text = needle.clone();
        text.push(99);
        text.extend(std::iter::repeat_n(97, 65536));
        let matcher = LiteralUtf16::new(&needle);
        let from = needle.len();
        let mut seen = Vec::new();
        assert!(matcher.visit(&text, from..text.len(), true, |at| {
            seen.push(at); true
        }));
        assert!(seen.is_empty());
        assert!(matcher.visit(&text, 0..from, true, |at| {
            seen.push(at); true
        }));
        assert_eq!(seen, [0]);
        // Count actual character comparisons, not machine-dependent timing.
        // Each mismatch fallback decreases matched; each successful step
        // increases it by at most one, so scans/prefix construction are linear.
        assert!(matcher.comparisons.get() <= 4 * (text.len() + needle.len()));
    }

    #[test]
    fn near_document_literals_match_across_the_prefix_table_threshold() {
        let needle = "😀abcdef".repeat(4);
        let query: Vec<_> = needle.encode_utf16().collect();
        for extra in 0..=9 {
            for left in 0..=extra {
                let text = format!("{}{}{}", "a".repeat(left), needle, "b".repeat(extra - left));
                let units: Vec<_> = text.encode_utf16().collect();
                for mode in [Mode::Count, Mode::All, Mode::Next, Mode::Previous] {
                    for at in [0, left as i32, units.len() as i32] {
                        let expected = run(&text, &needle, 2, mode, [at, at], "").unwrap();
                        let actual = literal_utf16(&units, &query, mode, [at, at]);
                        assert_eq!((actual.count, actual.ranges), (expected.count, expected.ranges));
                    }
                }
                let missing = literal_utf16(&units, &[97; 28], Mode::All, [0, 0]);
                assert_eq!(missing.count, 0);
            }
        }
    }

    #[test]
    fn literal_counts_exact_utf16_units_in_dense_text() {
        let text = [0x0041, 0x0141, 0xd83d, 0xde00, 0x0041].repeat(2049);
        for (unit, count) in [(0x0041, 4098), (0x0141, 2049), (0xd83d, 2049), (0, 0)] {
            let result = literal_utf16(&text, &[unit], Mode::Count, [0, 0]);
            assert_eq!(result.count, count);
            assert!(result.ranges.is_empty());
        }
    }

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
    fn old_replace_all(text: &str, pattern: &str, flags: u32, value: &str) -> Result<(i32, String), String> {
        if pattern.is_empty() {
            return Ok((0, String::new()));
        }
        let regex = flags & 1 != 0;
        let mut pattern = if regex { pattern.to_owned() } else { regex::escape(pattern) };
        if flags & 4 != 0 {
            pattern = format!(r"\b(?:{pattern})\b");
        }
        let re = RegexBuilder::new()
            .utf(true).ucp(true).multi_line(true).caseless(flags & 2 == 0)
            .jit_if_available(true).build(&pattern).map_err(|e| e.to_string())?;
        let mut groups = re.capture_locations();
        let (mut at, mut previous, mut count) = (0, 0, 0);
        let mut output = String::new();
        while let Some(m) = re.captures_read_at(&mut groups, text.as_bytes(), at)
            .map_err(|e| e.to_string())?
        {
            let (a, b) = (m.start(), m.end());
            let before = text.get(previous..a).ok_or("Invalid match boundary")?;
            text.get(a..b).ok_or("Invalid match boundary")?;
            count += 1;
            output.push_str(before);
            if regex && flags & 8 == 0 {
                expand(&mut output, value, text, &groups)?;
            } else {
                output.push_str(value);
            }
            previous = b;
            at = if a != b { b } else if let Some(c) = text[b..].chars().next() {
                b + c.len_utf8()
            } else { break };
        }
        if count > 0 {
            output.push_str(&text[previous..]);
        }
        Ok((count, output))
    }

    #[test]
    fn replacement_template_preserves_original_marker_and_capture_semantics() {
        // Real PCRE2 capture locations, including optional unmatched groups,
        // zero-width matches and UTF-8 capture boundaries.
        let text = "aβ12 β 😀aβ0\n";
        let re = RegexBuilder::new().utf(true).ucp(true)
            .build(r"(😀)?(a)?(β)(\d*)").unwrap();
        let mut groups = re.capture_locations();
        let mut at = 0;
        let atoms = ["$", "\\", "0", "1", "4", "9", "β", "😀", "x"];
        while let Some(m) = re.captures_read_at(&mut groups, text.as_bytes(), at).unwrap() {
            for len in 0..=4 {
                for mut ix in 0..atoms.len().pow(len) {
                    let mut value = String::new();
                    for _ in 0..len {
                        value.push_str(atoms[ix % atoms.len()]);
                        ix /= atoms.len();
                    }
                    let mut old = String::new();
                    let mut new = String::new();
                    let a = expand(&mut old, &value, text, &groups);
                    let b = ReplacementTemplate::new(&value, groups.len()).expand(&mut new, text, &groups);
                    assert_eq!((a, old), (b, new), "replacement {value:?}");
                }
            }
            for value in ["$0000000000000000000000001", "$99999999999999999999999999999999999", "🚀\0$01", r"$0-\1-$2-\3-$4", "", "literal only"] {
                let mut old = String::new();
                let mut new = String::new();
                let a = expand(&mut old, value, text, &groups);
                let b = ReplacementTemplate::new(value, groups.len()).expand(&mut new, text, &groups);
                assert_eq!((a, old), (b, new), "replacement {value:?}");
            }
            at = m.end();
        }
        for (text, pattern, value) in [
            ("a1 bb2\n😀a3", r"(a)?(\w)(\d)", r"$2-\1-$0-$3"),
            ("😀\nb", "^", r"$0-\0"),
            ("x", "z", "$1"),
            ("😀", r"\C", "$0"),
            ("a", "(", "$0"),
            ("a1 A2\0", r"(a)(\d)", r"$2-\1"),
            ("a1", "", "$0"),
        ] {
            for flags in [0, 1, 3, 5, 9] {
                let old = old_replace_all(text, pattern, flags, value);
                let new = run(text, pattern, flags, Mode::ReplaceAll, [0, 0], value)
                    .map(|r| (r.count, r.output));
                assert_eq!(old, new, "{text:?} {pattern:?} {flags} {value:?}");
            }
        }
    }

    // Actual release-mode paired wall only; no adoption based on this source
    // fixture or synthetic speed alone. Same original regex/capture/outputs.
    #[test]
    #[ignore = "explicit matched release benchmark"]
    fn benchmark_preparsed_replace_all() {
        use std::{hint::black_box, time::Instant};
        let dense = "a1 b2 😀a3 β4 ".repeat(8192);
        let sparse = "plain text without matching digits ".repeat(8192) + "a1";
        for (label, text, pattern, value) in [
            ("single", "a1", r"(\w)(\d)", r"$2-\1"),
            ("sparse", sparse.as_str(), r"(\w)(\d)", r"$2-\1"),
            ("dense_capture", dense.as_str(), r"(\w)(\d)", r"$2-\1-$0-$2-$1"),
            ("dense_unicode", dense.as_str(), r"(\w)(\d)", "😀$2β$1-\0-$999999999999999999999"),
            ("dense_literal", dense.as_str(), r"(\w)(\d)", "replacement literal"),
            ("none", dense.as_str(), "(never-match)", "$1"),
        ] {
            let gold = old_replace_all(text, pattern, 1, value).unwrap();
            let first = run(text, pattern, 1, Mode::ReplaceAll, [0, 0], value).unwrap();
            assert_eq!((first.count, first.output), gold);
            let loops = if label == "single" { 300 } else { 1 };
            let mut before = Vec::new();
            let mut after = Vec::new();
            for trial in 0..9 {
                for candidate in if trial % 2 == 0 { [false, true] } else { [true, false] } {
                    let start = Instant::now();
                    for _ in 0..loops {
                        let result = if candidate {
                            run(black_box(text), black_box(pattern), 1, Mode::ReplaceAll, [0, 0], black_box(value))
                                .map(|r| (r.count, r.output)).unwrap()
                        } else {
                            old_replace_all(black_box(text), black_box(pattern), 1, black_box(value)).unwrap()
                        };
                        assert_eq!(black_box(&result), &gold);
                    }
                    let ns = start.elapsed().as_nanos();
                    if candidate { after.push(ns); } else { before.push(ns); }
                }
            }
            before.sort_unstable();
            after.sort_unstable();
            println!("MYTED_REPLACE_ALL_PAIR {label} matches={} output_bytes={} loops={loops} before_ns={} after_ns={} before_pmax_ns={} after_pmax_ns={}", gold.0, gold.1.len(), before[4], after[4], before[8], after[8]);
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
