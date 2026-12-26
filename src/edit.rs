//! Edit plans use Qt UTF-16 code units. The first input is the primary cursor.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Edit {
    start: i32,
    end: i32,
    offset: i32,
    len: i32,
    caret: i32,
    primary: i32,
}

fn plan(edits: &mut [Edit], limit: i32, value: &[u16], paste: bool, linewise: bool) -> Option<usize> {
    let original = edits.len();
    edits.first_mut()?.primary = 1;
    edits.sort_unstable_by_key(|e| (e.start, e.end));
    let mut n = 0;
    for i in 0..original {
        let e = edits[i];
        if e.start < 0 || e.end < e.start || e.end > limit {
            return None;
        }
        if n > 0 {
            let prev = &mut edits[n - 1];
            if e.start < prev.end || e.start == prev.start {
                prev.end = prev.end.max(e.end);
                prev.primary |= e.primary;
                continue;
            }
        }
        edits[n] = e;
        n += 1;
    }
    let lines = value.strip_suffix(&[10]).unwrap_or(value);
    // A linewise clipboard has a real final LF. Unlike generic distributed
    // text, each copied logical line must keep its delimiter.
    let distribute = paste && (linewise || n == original) && lines.split(|&c| c == 10).count() == n
        && (!linewise || value.ends_with(&[10]));
    let mut parts = lines.split(|&c| c == 10);
    let mut delta = 0i64;
    let mut offset = 0;
    for e in &mut edits[..n] {
        let chunk = if distribute { parts.next()? } else { value };
        e.offset = offset;
        let length: i32 = chunk.len().try_into().ok()?;
        e.len = length.checked_add(if distribute && linewise { 1 } else { 0 })?;
        if distribute {
            offset = offset.checked_add(length)?.checked_add(1)?;
        }
        delta += i64::from(e.len) - i64::from(e.end - e.start);
        e.caret = (i64::from(e.end) + delta).try_into().ok()?;
    }
    (i64::from(limit) + delta < i64::from(i32::MAX)).then_some(n)
}

fn assemble(source: &[u16], edits: &[Edit], value: &[u16]) -> Option<Vec<u16>> {
    let first = edits.first()?.start;
    let mut out = Vec::with_capacity((edits.last()?.caret - first).try_into().ok()?);
    let mut at = 0;
    for e in edits {
        out.extend_from_slice(source.get(at..(e.start - first) as usize)?);
        out.extend_from_slice(value.get(e.offset as usize..(e.offset + e.len) as usize)?);
        at = (e.end - first) as usize;
    }
    (at == source.len()).then_some(out)
}

/// Owned edit plan. The view can safely apply it even if Qt emits synchronous
/// document signals that update the history while the plan is being consumed.
struct Batch {
    edits: Vec<Edit>,
    data: Vec<u16>,
    replace_document: bool,
    combined: bool,
}
fn prepare(source: &[u16], cursors: &[[i32; 2]], value: &[u16], paste: bool, linewise: bool) -> Option<Batch> {
    let mut edits: Vec<_> = cursors
        .iter()
        .map(|&[a, b]| Edit {
            start: a.min(b),
            end: a.max(b),
            ..Default::default()
        })
        .collect();
    let mut data = Vec::with_capacity(value.len());
    for (i, &unit) in value.iter().enumerate() {
        match unit {
            10 if i > 0 && value[i - 1] == 13 => continue,
            13 | 0x2028 | 0x2029 => data.push(10),
            _ => data.push(unit),
        }
    }
    let n = plan(
        &mut edits,
        source.len().try_into().ok()?,
        &data,
        paste && cursors.len() > 1,
        linewise,
    )?;
    edits.truncate(n);
    let first = edits.first()?.start as usize;
    let last = edits.last()?.end as usize;
    let combined = n >= 32;
    let replace_document = n > 128 && last - first > 262144;
    if combined {
        data = assemble(&source[first..last], &edits, &data)?;
        if replace_document {
            data = [&source[..first], &data[..], &source[last..]].concat();
        }
    }
    Some(Batch {
        edits,
        data,
        replace_document,
        combined,
    })
}

#[repr(C)]
struct PlanView {
    edits: *const Edit,
    count: usize,
    text: *const u16,
    len: usize,
    replace_document: bool,
    combined: bool,
}

#[unsafe(no_mangle)]
unsafe extern "C" fn edit_prepare(
    h: &crate::history::History,
    positions: *const [i32; 2],
    count: usize,
    value: *const u16,
    len: usize,
    paste: bool,
    linewise: bool,
    out: &mut PlanView,
) -> *mut Batch {
    let positions = unsafe { std::slice::from_raw_parts(positions, count) };
    let value = unsafe { std::slice::from_raw_parts(value, len) };
    let Some(batch) = prepare(&h.text, positions, value, paste, linewise) else {
        return std::ptr::null_mut();
    };
    *out = PlanView {
        edits: batch.edits.as_ptr(),
        count: batch.edits.len(),
        text: batch.data.as_ptr(),
        len: batch.data.len(),
        replace_document: batch.replace_document,
        combined: batch.combined,
    };
    Box::into_raw(Box::new(batch))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn edit_free(p: *mut Batch) {
    drop(unsafe { Box::from_raw(p) })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn span(start: i32, end: i32) -> Edit {
        Edit {
            start,
            end,
            ..Edit::default()
        }
    }
    #[test]
    fn merge_preserves_primary_and_adjacent_ranges() {
        let mut edits = [span(3, 6), span(1, 4), span(6, 7), span(1, 1)];
        assert_eq!(plan(&mut edits, 7, &[0], false, false), Some(2));
        assert_eq!(edits[0].primary, 1);
        assert_eq!(edits[1].caret, 3);
        assert_eq!(assemble(&[42; 6], &edits[..2], &[0]), Some(vec![0, 0]));
    }
    #[test]
    fn distributed_paste() {
        let mut edits = [span(2, 3), span(0, 1)];
        let value: Vec<_> = "😀\n日\n".encode_utf16().collect();
        assert_eq!(plan(&mut edits, 3, &value, true, false), Some(2));
        assert_eq!(edits[1].primary, 1);
        assert_eq!(edits[1].caret, 4);
        let result = assemble(&[97, 10, 98], &edits, &value).unwrap();
        assert_eq!(String::from_utf16(&result).unwrap(), "😀\n日");
    }
    #[test]
    fn paste_preserves_single_trailing_newline_and_splits_multiple() {
        let value: Vec<_> = "a\r\nb\u{2028}".encode_utf16().collect();
        let single = prepare(&[], &[[0, 0]], &value, true, false).unwrap();
        assert_eq!(String::from_utf16(&single.data).unwrap(), "a\nb\n");
        let multi = prepare(&[10], &[[0, 0], [1, 1]], &value, true, false).unwrap();
        assert_eq!(multi.edits[1].offset, 2);
        assert_eq!(multi.edits[1].len, 1);
    }
    #[test]
    fn linewise_distribution_preserves_each_delimiter() {
        let source: Vec<_> = "abc\ndef".encode_utf16().collect();
        let value: Vec<_> = "😀\n日\n".encode_utf16().collect();
        // Targets already point at logical block starts; retain first input
        // primary even when sorted order differs.
        let batch = prepare(&source, &[[4, 4], [0, 0]], &value, true, true).unwrap();
        assert_eq!(batch.edits[0].len, 3);
        assert_eq!(batch.edits[1].offset, 3);
        assert_eq!(batch.edits[1].len, 2);
        assert_eq!(batch.edits[1].primary, 1);
        let result=assemble(&source[..4], &batch.edits, &batch.data).unwrap();
        assert_eq!(String::from_utf16(&result).unwrap(), "😀\nabc\n日\n");
        // Two cursors on one logical block merge; paste all copied lines once.
        let same = prepare(&source, &[[0, 0], [0, 0]], &value, true, true).unwrap();
        assert_eq!(same.edits.len(), 1);
        assert_eq!(same.edits[0].len as usize, value.len());
        assert_eq!(same.edits[0].primary, 1);
        // A,A,B means two distinct logical destinations, so distribute
        // two copied lines once each rather than duplicate the whole block.
        let mixed = prepare(&source, &[[0, 0], [0, 0], [4, 4]], &value, true, true).unwrap();
        assert_eq!(mixed.edits.len(), 2);
        assert_eq!(mixed.edits[0].primary, 1);
        assert_eq!(mixed.edits[0].len, 3);
        assert_eq!(mixed.edits[1].offset, 3);
        assert_eq!(mixed.edits[1].len, 2);
        // One copied line repeated at distinct targets keeps LF at each.
        let one: Vec<_> = "x\n".encode_utf16().collect();
        let repeat=prepare(&source, &[[0, 0], [4, 4]], &one, true, true).unwrap();
        assert_eq!(repeat.edits[0].len, 2);
        assert_eq!(repeat.edits[1].len, 2);
    }
    #[test]
    fn invalid_edits_are_rejected() {
        for mut e in [span(-1, 2), span(1, 0), span(0, 3)] {
            assert_eq!(plan(std::slice::from_mut(&mut e), 2, &[], false, false), None);
        }
    }
}
