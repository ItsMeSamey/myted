use jumprope::JumpRope;

pub struct Buffer {
    rope: JumpRope,
    words: usize,
}

impl Buffer {
    fn new(text: &str) -> Self {
        Self {
            rope: JumpRope::from(text),
            words: text.split_whitespace().count(),
        }
    }

    // Count word starts in the changed range and the character immediately
    // after it. Nothing further to the right can gain or lose a word boundary.
    fn starts(&self, start: usize, end: usize) -> usize {
        let mut chars = self
            .rope
            .slice_chars(start.saturating_sub(1)..(end + 1).min(self.rope.len_chars()));
        let mut space = start == 0 || chars.next().is_none_or(char::is_whitespace);
        let mut count = 0;
        for c in chars {
            let next = c.is_whitespace();
            count += usize::from(space && !next);
            space = next;
        }
        count
    }

    fn edit(&mut self, start: usize, removed: usize, text: &str) -> bool {
        let len = self.rope.len_wchars();
        if start > len || removed > len - start {
            return false;
        }
        let a = self.rope.wchars_to_chars(start);
        let b = self.rope.wchars_to_chars(start + removed);
        if self.rope.chars_to_wchars(a) != start || self.rope.chars_to_wchars(b) != start + removed
        {
            return false;
        }
        let before = self.starts(a, b);
        self.rope.replace(a..b, text);
        self.words = self.words - before + self.starts(a, a + text.chars().count());
        true
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rope_words(p: *const Buffer) -> usize {
    unsafe { (*p).words }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_counts_match_full_scan() {
        let mut buf = Buffer::new("😀hello world\n".repeat(120).as_str());
        for i in 0..500 {
            let n = buf.rope.len_chars();
            let a = i * 31 % (n + 1);
            let b = (a + i % 5).min(n);
            let start = buf.rope.chars_to_wchars(a);
            let end = buf.rope.chars_to_wchars(b);
            assert!(buf.edit(
                start,
                end - start,
                ["", "😀", "日\t語", "\u{2003}", "a b "][i % 5]
            ));
            assert_eq!(buf.words, buf.rope.to_string().split_whitespace().count());
        }
        let n = buf.rope.len_wchars();
        assert!(buf.edit(0, n, ""));
        assert_eq!(buf.words, 0);
        assert!(buf.edit(0, 0, "one two"));
        assert_eq!(buf.words, 2);
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn rope_new() -> *mut Buffer {
    Box::into_raw(Box::new(Buffer::new("")))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rope_free(p: *mut Buffer) {
    drop(unsafe { Box::from_raw(p) });
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rope_reset(p: *mut Buffer, text: *const u16, len: usize) {
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    unsafe { *p = Buffer::new(&text) };
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rope_edit(
    p: *mut Buffer,
    start: usize,
    removed: usize,
    text: *const u16,
    len: usize,
) -> bool {
    let rope = unsafe { &mut *p };
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    rope.edit(start, removed, &text)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rope_text(p: *const Buffer, len: *mut usize) -> *mut u16 {
    let rope = unsafe { &(*p).rope };
    let mut text = Vec::with_capacity(rope.len_wchars());
    for chunk in rope.substrings() {
        text.extend(chunk.encode_utf16());
    }
    let text = text.into_boxed_slice();
    unsafe { *len = text.len() };
    Box::into_raw(text) as *mut u16
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rope_text_free(p: *mut u16, len: usize) {
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, len)) });
}
