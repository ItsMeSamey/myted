//! Edit plans use Qt UTF-16 code units. The first input is the primary cursor.
#[path = "smart_newline.rs"]
mod smart_newline;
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

fn assemble(source: &[u16], edits: &[Edit], value: &[u16], origin: i32) -> Option<Vec<u16>> {
    // The supplied source is either the combined edit region or the whole
    // document. Its untouched prefix and suffix belong to the same output
    // allocation. Smart Return carets can be inside their insertion, so
    // size by actual removed/inserted lengths rather than the last caret.
    let capacity = edits.iter().try_fold(source.len(), |len, e| {
        len.checked_sub(usize::try_from(e.end.checked_sub(e.start)?).ok()?)?
            .checked_add(usize::try_from(e.len).ok()?)
    })?;
    let mut out = Vec::with_capacity(capacity);
    let mut at = 0;
    for e in edits {
        let start = usize::try_from(e.start.checked_sub(origin)?).ok()?;
        let end = usize::try_from(e.end.checked_sub(origin)?).ok()?;
        let offset = usize::try_from(e.offset).ok()?;
        let limit = usize::try_from(e.offset.checked_add(e.len)?).ok()?;
        out.extend_from_slice(source.get(at..start)?);
        out.extend_from_slice(value.get(offset..limit)?);
        at = end;
    }
    out.extend_from_slice(source.get(at..)?);
    (out.len() == capacity).then_some(out)
}

/// Owned edit plan. The view can safely apply it even if Qt emits synchronous
/// document signals that update the history while the plan is being consumed.
pub(crate) struct Batch {
    edits: Vec<Edit>,
    data: Vec<u16>,
    replace_document: bool,
    combined: bool,
}
/// Restored or explicit Qt cursor offsets can bisect a UTF-16 scalar.
/// Expand a non-empty replacement to include the entire scalar; a caret
/// inside a scalar snaps after it without erasing any text. The common
/// planner then coalesces any overlaps introduced by normalization.
fn normalized_edits(source: &[u16], cursors: &[[i32; 2]]) -> Option<Vec<Edit>> {
    cursors.iter().map(|&[a, b]| {
        let lo = usize::try_from(a.min(b)).ok()?;
        let hi = usize::try_from(a.max(b)).ok()?;
        if hi > source.len() {
            return None;
        }
        let [start, end] = crate::commands::scalar_edit_range(source, [lo, hi]);
        Some(Edit {
            start: start.try_into().ok()?,
            end: end.try_into().ok()?,
            ..Default::default()
        })
    }).collect()
}

// Keep scalar validation/normalization identical for normal edits and paste suffixes.
macro_rules! append_normalized_units {
    ($value:ident, $data:ident) => {
        for (i, &unit) in $value.iter().enumerate() {
            match unit {
                // Reject lone surrogates instead of introducing invalid text.
                0xd800..=0xdbff if !$value.get(i + 1).is_some_and(|next| (0xdc00..=0xdfff).contains(next)) => return None,
                0xdc00..=0xdfff if i == 0 || !(0xd800..=0xdbff).contains(&$value[i - 1]) => return None,
                10 if i > 0 && $value[i - 1] == 13 => continue,
                13 | 0x2028 | 0x2029 => $data.push(10),
                _ => $data.push(unit),
            }
        }
    };
}
fn normalize_value(value: &[u16]) -> Option<Vec<u16>> {
    let mut data = Vec::with_capacity(value.len());
    append_normalized_units!(value, data);
    Some(data)
}
// A whole block can be copied verbatim if it contains neither a surrogate
// nor a newline that requires conversion. The full-block fold allows vectorization.
#[inline(never)]
fn ordinary_prefix(value: &[u16]) -> usize {
    const BLOCK: usize = 64;
    let mut prefix = 0;
    while value.len() - prefix >= BLOCK && !value[prefix..prefix + BLOCK].iter().fold(false, |bad, &unit| {
        bad | matches!(unit, 13 | 0x2028 | 0x2029 | 0xd800..=0xdfff)
    }) {
        prefix += BLOCK;
    }
    prefix
}
// Only clipboard paths pay for the bulk probe; individual keystrokes do not.
fn normalize_paste(value: &[u16]) -> Option<Vec<u16>> {
    if value.len() < 128 { return normalize_value(value); }
    if matches!(value[0], 0xdc00..=0xdfff)
        || (matches!(value[0], 0xd800..=0xdbff) && !matches!(value[1], 0xdc00..=0xdfff)) {
        return None;
    }
    let prefix = ordinary_prefix(value);
    if prefix == 0 { return normalize_value(value); }
    if prefix == value.len() { return Some(value.to_vec()); }
    let mut data = Vec::with_capacity(value.len());
    data.extend_from_slice(&value[..prefix]);
    // The copied prefix cannot end in CR or a high surrogate, so resetting
    // scalar indexing at the suffix preserves both CRLF and surrogate checks.
    let suffix = &value[prefix..];
    append_normalized_units!(suffix, data);
    Some(data)
}


/// Preflight the exact existing linewise paste distribution without
/// assembling a potentially huge combined insertion. Includes every
/// destination and the backing newline representation.
pub(crate) fn linewise_paste_fits(
    source: &[u16], targets: &[[usize; 2]], value: &[u16], newline: &str, limit: usize,
) -> Option<()> {
    let cursors = targets.iter().map(|&[a,b]| {
        Some([i32::try_from(a).ok()?, i32::try_from(b).ok()?])
    }).collect::<Option<Vec<_>>>()?;
    let mut edits = normalized_edits(source, &cursors)?;
    let data = normalize_paste(value)?;
    let n = plan(&mut edits, source.len().try_into().ok()?, &data, cursors.len() > 1, true)?;
    let mut bytes = crate::encoding::utf8_len_utf16(source, newline);
    if bytes > limit { return None; }
    // Only the already admitted replicated whole payload can be measured
    // once. A distributed plan with n > 1 has a strictly smaller first
    // chunk (each complete line retains its LF), so retain its original
    // accounting loop without a second traversal. The all-range check
    // independently preserves the original insertion and bounds predicates.
    if n > 1 && data.len() >= 128 && edits[0].offset == 0
        && usize::try_from(edits[0].len).ok() == Some(data.len())
        && edits[..n].iter().all(|e| e.start == e.end && e.offset == 0
            && usize::try_from(e.len).ok() == Some(data.len())) {
        let width = crate::encoding::utf8_len_utf16(&data, newline);
        bytes = bytes.checked_add(width.checked_mul(n)?)?;
        return (bytes <= limit).then_some(());
    }
    for e in &edits[..n] {
        if e.start != e.end { return None; }
        let part = data.get(e.offset as usize..(e.offset + e.len) as usize)?;
        bytes = bytes.checked_add(crate::encoding::utf8_len_utf16(part, newline))?;
        if bytes > limit { return None; }
    }
    Some(())
}

pub(crate) fn prepare(source: &[u16], cursors: &[[i32; 2]], value: &[u16], paste: bool, linewise: bool) -> Option<Batch> {
    let mut edits = normalized_edits(source, cursors)?;
    let mut data = if paste { normalize_paste(value)? } else { normalize_value(value)? };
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
        data = if replace_document {
            assemble(source, &edits, &data, 0)?
        } else {
            assemble(&source[first..last], &edits, &data, first.try_into().ok()?)?
        };
    }
    Some(Batch {
        edits,
        data,
        replace_document,
        combined,
    })
}

/// Use the same normalized, sorted, overlap-merged cursor spans as normal
/// insertion. Each surviving span gets its own bounded insertion and caret.
fn prepare_newline(source: &[u16], cursors: &[[i32; 2]]) -> Option<Batch> {
    let mut edits = normalized_edits(source, cursors)?;
    let n = plan(&mut edits, source.len().try_into().ok()?, &[10], false, false)?;
    edits.truncate(n);
    let first = edits.first()?.start as usize;
    let last = edits.last()?.end as usize;
    let combined = n >= 32;
    let replace_document = n > 128 && last - first > 262144;
    let mut data = Vec::new();
    let (mut work, mut delta) = (0usize, 0i64);
    for edit in &mut edits {
        let offset = data.len();
        let (caret, scanned) = smart_newline::append(source, edit.start as usize, edit.end as usize, &mut data)?;
        work = work.checked_add(scanned)?;
        if work > smart_newline::MAX_BATCH_WORK || data.len() > smart_newline::MAX_BATCH_OUTPUT {
            return prepare(source, cursors, &[10], false, false);
        }
        edit.offset = offset.try_into().ok()?;
        edit.len = (data.len() - offset).try_into().ok()?;
        edit.caret = (i64::from(edit.start) + delta + i64::try_from(caret).ok()?).try_into().ok()?;
        delta += i64::from(edit.len) - i64::from(edit.end - edit.start);
    }
    if i64::try_from(source.len()).ok()? + delta >= i64::from(i32::MAX) {
        return prepare(source, cursors, &[10], false, false);
    }
    if combined {
        data = if replace_document {
            assemble(source, &edits, &data, 0)?
        } else {
            assemble(&source[first..last], &edits, &data, first.try_into().ok()?)?
        };
    }
    Some(Batch { edits, data, replace_document, combined })
}

#[repr(C)]
pub(crate) struct PlanView {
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
    expose(batch, out)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn edit_prepare_newline(
    h: &crate::history::History,
    positions: *const [i32; 2],
    count: usize,
    out: &mut PlanView,
) -> *mut Batch {
    let positions = unsafe { std::slice::from_raw_parts(positions, count) };
    let Some(batch) = prepare_newline(&h.text, positions) else {
        return std::ptr::null_mut();
    };
    expose(batch, out)
}
impl Batch {
    pub(crate) fn view(&self) -> PlanView {
    PlanView {
        edits: self.edits.as_ptr(),
        count: self.edits.len(),
        text: self.data.as_ptr(),
        len: self.data.len(),
        replace_document: self.replace_document,
        combined: self.combined,
    }
    }
}
fn expose(batch: Batch, out: &mut PlanView) -> *mut Batch {
    *out=batch.view();
    Box::into_raw(Box::new(batch))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn edit_free(p: *mut Batch) {
    drop(unsafe { Box::from_raw(p) })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bulk_paste_normalization_respects_block_and_threshold_boundaries() {
        for len in [0, 1, 63, 64, 65, 127, 128, 129, 255, 256, 257, 4096] {
            let plain = vec![0x4e00; len];
            assert_eq!(normalize_paste(&plain), Some(plain.clone()));
            for pos in [0, 62, 63, 64, 65, 126, 127, 128, 255, len.saturating_sub(1)] {
                if pos >= len { continue; }
                for unit in [10, 13, 0x2028, 0x2029, 0xd800, 0xdbff, 0xdc00, 0xdfff] {
                    let mut value = plain.clone();
                    value[pos] = unit;
                    assert_eq!(normalize_paste(&value), normalize_value(&value));
                }
                if pos + 1 < len {
                    for pair in [[13, 10], [0xd83d, 0xde00], [0xd83d, 13], [0xdc00, 0xd800]] {
                        let mut value = plain.clone();
                        value[pos..pos + 2].copy_from_slice(&pair);
                        assert_eq!(normalize_paste(&value), normalize_value(&value));
                    }
                }
            }
        }
    }

    #[test]
    fn bulk_paste_planner_and_linewise_preflight_preserve_payload() {
        let mut value = vec![97; 127];
        value.extend_from_slice(&[13, 10, 0xd83d, 0xde00, 0x2029]);
        let mut expected = vec![97; 127];
        expected.extend_from_slice(&[10, 0xd83d, 0xde00, 10]);
        for paste in [true, false] {
            let batch = prepare(&[], &[[0, 0]], &value, paste, false).unwrap();
            assert_eq!(batch.data, expected);
        }
        // 127 ASCII bytes + two CRLFs + one four-byte Unicode scalar.
        assert!(linewise_paste_fits(&[], &[[0, 0]], &value, "CRLF", 135).is_some());
        assert!(linewise_paste_fits(&[], &[[0, 0]], &value, "CRLF", 134).is_none());
        value.push(0xdc00);
        assert!(prepare(&[], &[[0, 0]], &value, true, false).is_none());
        assert!(linewise_paste_fits(&[], &[[0, 0]], &value, "LF", 1024).is_none());
    }


    fn legacy_linewise_paste_fits(
        source: &[u16], targets: &[[usize; 2]], value: &[u16], newline: &str, limit: usize,
    ) -> Option<()> {
        let cursors = targets.iter().map(|&[a,b]| {
            Some([i32::try_from(a).ok()?, i32::try_from(b).ok()?])
        }).collect::<Option<Vec<_>>>()?;
        let mut edits = normalized_edits(source, &cursors)?;
        let data = normalize_paste(value)?;
        let n = plan(&mut edits, source.len().try_into().ok()?, &data, cursors.len() > 1, true)?;
        let mut bytes = crate::encoding::utf8_len_utf16(source, newline);
        if bytes > limit { return None; }
        for e in &edits[..n] {
            if e.start != e.end { return None; }
            let part = data.get(e.offset as usize..(e.offset + e.len) as usize)?;
            bytes = bytes.checked_add(crate::encoding::utf8_len_utf16(part, newline))?;
            if bytes > limit { return None; }
        }
        Some(())
    }

    fn legacy_linewise_batch(source:&[u16], targets:&[[usize;2]], value:&[u16], newline:&str, limit:usize)->Option<Batch> {
        legacy_linewise_paste_fits(source,targets,value,newline,limit)?;
        let cursors=targets.iter().map(|&[a,b]|Some([i32::try_from(a).ok()?,i32::try_from(b).ok()?]))
            .collect::<Option<Vec<_>>>()?;
        prepare(source,&cursors,value,cursors.len()>1,true)
    }
    fn candidate_linewise_batch(source:&[u16], targets:&[[usize;2]], value:&[u16], newline:&str, limit:usize)->Option<Batch> {
        linewise_paste_fits(source,targets,value,newline,limit)?;
        let cursors=targets.iter().map(|&[a,b]|Some([i32::try_from(a).ok()?,i32::try_from(b).ok()?]))
            .collect::<Option<Vec<_>>>()?;
        prepare(source,&cursors,value,cursors.len()>1,true)
    }
    fn equal_linewise(a: Option<Batch>,b: Option<Batch>) {
        match (a,b) {
            (None,None)=>{},
            (Some(a),Some(b))=>{
                assert_eq!((a.combined,a.replace_document),(b.combined,b.replace_document));
                assert_eq!(a.data,b.data);assert_eq!(a.edits.len(),b.edits.len());
                for (a,b) in a.edits.iter().zip(&b.edits){
                    assert_eq!((a.start,a.end,a.offset,a.len,a.caret,a.primary),(b.start,b.end,b.offset,b.len,b.caret,b.primary));
                }
            },
            _=>panic!("mapped paste admission differs"),
        }
    }
    #[test]
    fn mapped_replicated_width_matches_legacy_complete_plan_and_bounds() {
        let source:Vec<_>="a😀b\nc\nd".encode_utf16().collect();
        let choices=[[0,0],[1,1],[2,2],[3,3],[5,5],[0,1],[source.len(),source.len()],[source.len()+1,source.len()+1]];
        let values=[vec![],vec![10],vec![13,10],vec![0xd83d,0xde00,10],vec![0xd800,10],
                    "a\nb\n".encode_utf16().collect(), "😀\r\n日\u{2029}".repeat(80).encode_utf16().collect()];
        for n in 0..=3 {
            for mut key in 0..choices.len().pow(n) {
                let mut targets=Vec::new();
                for _ in 0..n {targets.push(choices[key%choices.len()]);key/=choices.len();}
                for value in &values {
                    for newline in ["LF","CRLF"] {
                        for limit in [0,15,32,128,511,1024,usize::MAX] {
                            equal_linewise(legacy_linewise_batch(&source,&targets,value,newline,limit),
                                candidate_linewise_batch(&source,&targets,value,newline,limit));
                        }
                    }
                }
            }
        }
        // Whole-document/combined thresholds and exact replicated narrowed
        // width; include dedup, Unicode and CRLF and rejection just below.
        let source=vec![b'a' as u16;300_100];
        for n in [2,31,32,128,129,257] {
            let targets:Vec<_>=(0..n).rev().map(|i|{let p=1+i*280_000/(n-1);[p,p]}).collect();
            let value:Vec<_>="😀日\n".repeat(129).encode_utf16().collect();
            for newline in ["LF","CRLF"] {
                let width=crate::encoding::utf8_len_utf16(&value,newline);
                let exact=source.len()+width*n;
                for limit in [exact-1,exact,exact+1] {
                    equal_linewise(legacy_linewise_batch(&source,&targets,&value,newline,limit),
                        candidate_linewise_batch(&source,&targets,&value,newline,limit));
                }
            }
        }
    }
    #[test]
    #[ignore = "matched release benchmark, run separately"]
    fn mapped_replicated_width_only_matched_benchmark() {
        use std::hint::black_box;
        use std::time::Instant;
        let source:Vec<_>="a😀日\n".repeat(50_000).encode_utf16().collect();
        let cases=[
            ("single-tiny",1,1,0,16_000_000,300),
            ("replicated-32",32,8192,0,16_000_000,10),
            ("replicated-129",129,4096,0,16_000_000,10),
            ("distributed-129",129,129,1,16_000_000,30),
            ("replicated-reject",129,8192,0,1_000_000,10),
            ("dedup-129",129,4096,2,16_000_000,20),
        ];
        for (name,count,size,kind,limit,reps) in cases {
            let targets:Vec<_>=(0..count).rev().map(|i| {
                // Every position is a scalar boundary; intentional dedup.
                let p=5*(if kind==2 {i%4} else {i})*100;
                [p,p]
            }).collect();
            let value:Vec<_>=if kind==1 {"日😀\n".repeat(size).encode_utf16().collect()}
                else {"日😀".repeat(size).chars().chain(std::iter::once('\n')).collect::<String>().encode_utf16().collect()};
            equal_linewise(legacy_linewise_batch(&source,&targets,&value,"CRLF",limit),
                candidate_linewise_batch(&source,&targets,&value,"CRLF",limit));
            let arm=|candidate|{let at=Instant::now();for _ in 0..reps {
                let result=if candidate {candidate_linewise_batch(black_box(&source),black_box(&targets),black_box(&value),"CRLF",limit)}
                    else {legacy_linewise_batch(black_box(&source),black_box(&targets),black_box(&value),"CRLF",limit)};
                black_box(result);
            }at.elapsed().as_nanos()};
            let mut ratios=Vec::new();
            for trial in 0..9 {
                let (a,b)=if trial%2==0 {(arm(false),arm(true))}else{let b=arm(true);(arm(false),b)};
                assert!(a>0&&b>0);
                println!("MAPPED_PASTE {name} trial={trial} legacy_ns={a} candidate_ns={b} reps={reps}");
                ratios.push(a as f64/b as f64);
            }
            ratios.sort_by(|a,b|a.total_cmp(b));
            println!("MAPPED_PASTE_MEDIAN {name} speedup={:.6}",ratios[4]);
        }
    }

    #[test]
    fn mapped_linewise_paste_budget_matches_dedup_distribution_and_newline() {
        let source: Vec<_> = "a\nb".encode_utf16().collect();
        let two: Vec<_> = "X\nY\n".encode_utf16().collect();
        let one: Vec<_> = "X\n".encode_utf16().collect();
        // Existing CRLF frame is four bytes; two distributed lines add six.
        assert!(linewise_paste_fits(&source,&[[0,0],[2,2]],&two,"CRLF",10).is_some());
        assert!(linewise_paste_fits(&source,&[[0,0],[2,2]],&two,"CRLF",9).is_none());
        // Duplicate destination shares one insertion; a single line is
        // repeated for two distinct destinations.
        assert!(linewise_paste_fits(&source,&[[0,0],[0,0]],&two,"CRLF",10).is_some());
        assert!(linewise_paste_fits(&source,&[[0,0],[2,2]],&one,"CRLF",10).is_some());
        assert!(linewise_paste_fits(&source,&[[0,0],[2,2]],&one,"CRLF",9).is_none());
        assert!(linewise_paste_fits(&source,&[[0,0]],&[0xd800,10],"LF",128).is_none());
    }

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
        assert_eq!(assemble(&[42; 6], &edits[..2], &[0], edits[0].start), Some(vec![0, 0]));
    }
    #[test]
    fn distributed_paste() {
        let mut edits = [span(2, 3), span(0, 1)];
        let value: Vec<_> = "😀\n日\n".encode_utf16().collect();
        assert_eq!(plan(&mut edits, 3, &value, true, false), Some(2));
        assert_eq!(edits[1].primary, 1);
        assert_eq!(edits[1].caret, 4);
        let result = assemble(&[97, 10, 98], &edits, &value, edits[0].start).unwrap();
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
        let result=assemble(&source[..4], &batch.edits, &batch.data, batch.edits[0].start).unwrap();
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
    fn smart_newline_distinct_carets_overlap_and_combined() {
        let source: Vec<_> = "    {}\n\t[]".encode_utf16().collect();
        let batch = prepare_newline(&source, &[[9, 9], [5, 5], [5, 5]]).unwrap();
        assert_eq!(batch.edits.len(), 2);
        assert_eq!(batch.edits[0].primary, 0);
        assert_eq!(batch.edits[0].caret, 14);
        assert_eq!(batch.edits[1].primary, 1);
        assert_eq!(batch.edits[1].caret, 26);
        assert_eq!(String::from_utf16(&batch.data).unwrap(), "\n        \n    \n\t\t\n\t");
        let many = "()\n".repeat(32).encode_utf16().collect::<Vec<_>>();
        let cursors = (0..32).map(|i| [3 * i + 1; 2]).collect::<Vec<_>>();
        let combined = prepare_newline(&many, &cursors).unwrap();
        assert!(combined.combined);
        assert_eq!(combined.edits.last().unwrap().caret, 189);
        assert_eq!(String::from_utf16(&combined.data).unwrap(), "\n\t\n)\n(".repeat(31) + "\n\t\n");
    }
    #[test]
    fn smart_newline_budget_falls_back_consistently() {
        // 1,200 carets near a giant line's tail: bounded lookback budget
        // eventually refuses the *entire* optional smart plan, retaining
        // normal combined literal-newline semantics for every caret.
        let mut source = vec![u16::from(b'x'); 6000];
        source[0..3].copy_from_slice(&[40,41,10]);
        let cursors: Vec<_> = std::iter::once([1,1]).chain((4800..6000).map(|p| [p,p])).collect();
        let smart = prepare_newline(&source, &cursors).unwrap();
        let plain = prepare(&source, &cursors, &[10], false, false).unwrap();
        assert_eq!(smart.data, plain.data);
        assert_eq!(smart.edits.iter().map(|e| e.caret).collect::<Vec<_>>(),
                   plain.edits.iter().map(|e| e.caret).collect::<Vec<_>>());
    }
    // Mimic the non-combined Qt application of the actual returned ranges.
    fn apply_small(source: &[u16], batch: &Batch) -> String {
        assert!(!batch.combined && !batch.replace_document);
        let mut document = source.to_vec();
        for e in batch.edits.iter().rev() {
            document.splice(e.start as usize..e.end as usize,
                            batch.data[e.offset as usize..(e.offset + e.len) as usize].iter().copied());
        }
        String::from_utf16(&document).unwrap()
    }

    #[test]
    fn insertion_and_paste_never_split_restored_scalar_ranges() {
        let source: Vec<_> = "a😀b".encode_utf16().collect();
        let value = [b'X' as u16];
        for (cursor, expected, caret) in [
            ([1, 2], "aXb", 2),
            ([3, 2], "aXb", 2),
            ([2, 2], "a😀Xb", 4),
        ] {
            for paste in [false, true] {
                let batch = prepare(&source, &[cursor], &value, paste, false).unwrap();
                assert_eq!(apply_small(&source, &batch), expected);
                assert_eq!(batch.edits[0].caret, caret);
            }
        }
        let batch = prepare(&source, &[[3, 2], [1, 2], [4, 4]], &value, false, false).unwrap();
        assert_eq!(apply_small(&source, &batch), "aXbX");
        assert_eq!(batch.edits.len(), 2);
        assert_eq!((batch.edits[0].start, batch.edits[0].end, batch.edits[0].primary), (1, 3, 1));
        assert_eq!((batch.edits[0].caret, batch.edits[1].caret), (2, 4));
    }

    #[test]
    fn smart_newline_never_splits_a_restored_scalar() {
        let source: Vec<_> = "a😀b".encode_utf16().collect();
        let batch = prepare_newline(&source, &[[2, 2]]).unwrap();
        assert_eq!(apply_small(&source, &batch), "a😀\nb");
        assert_eq!(batch.edits[0].caret, 4);
        let batch = prepare_newline(&source, &[[3, 2]]).unwrap();
        assert_eq!(apply_small(&source, &batch), "a\nb");
        assert_eq!(batch.edits[0].caret, 2);
    }

    #[test]
    fn deletion_plan_retains_raw_utf16_outside_requested_spans() {
        // Simulate the actual empty-insertion batch used by Delete and
        // Backspace. A history-restored malformed unit outside the plan
        // must remain byte-for-byte intact, not become U+FFFD.
        let source = [0xd800,65,0xd83d,0xde00,101,0x301,0xdc00];
        for (ranges, expected) in [
            (vec![[7,6]], vec![0xd800,65,0xd83d,0xde00,101,0x301]),
            (vec![[0,1],[7,6]], vec![65,0xd83d,0xde00,101,0x301]),
        ] {
            let batch = prepare(&source, &ranges, &[], false, false).unwrap();
            assert!(!batch.combined && !batch.replace_document);
            assert!(batch.data.is_empty());
            let mut raw = source.to_vec();
            for edit in batch.edits.iter().rev() {
                assert_eq!(edit.len,0);
                raw.drain(edit.start as usize..edit.end as usize);
            }
            assert_eq!(raw,expected);
        }
    }

    #[test]
    fn combined_replacement_owns_exact_one_region_or_full_document() {
        // Real editor thresholds (32 combined, >128 and >262144 whole).
        // Preserve malformed units outside spans and supplementary scalar
        // pairs. Keep prefix and suffix distinct from the replacement.
        let mut source = vec![65u16; 300_010];
        source[0] = 0xd800;
        source[1] = 0x301;
        source[300_009] = 0xdc00;
        source[20] = 0xd83d;
        source[21] = 0xde00;
        let value = [0xd83d, 0xde03, 10];
        for (count, distance, combined, full) in [
            (1, 0, false, false), (31, 262145, false, false),
            (32, 262145, true, false), (128, 262145, true, false),
            (129, 262144, true, false), (129, 262145, true, true),
        ] {
            let cursors: Vec<_> = (0..count).rev().map(|i| {
                let p = 20 + i * distance / (count - 1).max(1);
                [p, p]
            }).collect();
            let batch = prepare(&source, &cursors, &value, false, false).unwrap();
            assert_eq!((batch.combined, batch.replace_document), (combined, full));
            let mut expected = source.clone();
            for e in batch.edits.iter().rev() {
                expected.splice(e.start as usize..e.end as usize, value);
            }
            if combined {
                let first = batch.edits[0].start as usize;
                let last = batch.edits.last().unwrap().end as usize;
                assert_eq!(batch.data, if full { expected.clone() }
                    else { expected[first..expected.len() - (source.len() - last)].to_vec() });
                assert_eq!(batch.data.capacity(), batch.data.len());
            } else {
                assert_eq!(batch.data, value);
            }
            for (i, e) in batch.edits.iter().enumerate() {
                assert_eq!(e.caret, e.end + (i as i32 + 1) * value.len() as i32);
            }
            assert_eq!(batch.edits.last().unwrap().primary, 1);
        }
        // Smart Return's final caret lies inside its paired insertion;
        // output length therefore must not use the last caret as its size.
        let mut lines: Vec<_> = "()
".repeat(100_000).encode_utf16().collect();
        lines[0] = 0xd800;
        lines[299_999] = 0xdc00;
        let cursors: Vec<_> = (0..129).rev().map(|i| {
            let p = 4 + i * 699 * 3;
            [p, p]
        }).collect();
        let batch = prepare_newline(&lines, &cursors).unwrap();
        assert!(batch.combined && batch.replace_document);
        let mut expected = lines.clone();
        for e in batch.edits.iter().rev() {
            expected.splice(e.start as usize..e.end as usize, [10, 9, 10]);
        }
        assert_eq!(batch.data, expected);
        assert_eq!(batch.data.capacity(), batch.data.len());
        for (i, e) in batch.edits.iter().enumerate() {
            assert_eq!(e.caret, e.start + i as i32 * 3 + 2);
        }
        assert_eq!(batch.edits.last().unwrap().primary, 1);
    }

    #[test]
    fn malformed_inserted_utf16_is_rejected_atomically() {
        let source: Vec<_> = "a😀b".encode_utf16().collect();
        for value in [vec![0xd83d], vec![0xde00], vec![0xd83d, b'X' as u16],
                      vec![b'X' as u16, 0xde00]] {
            assert!(prepare(&source, &[[1, 3]], &value, true, false).is_none());
        }
        let value: Vec<_> = "😀\r\n日".encode_utf16().collect();
        let batch = prepare(&source, &[[1, 3]], &value, true, false).unwrap();
        assert_eq!(apply_small(&source, &batch), "a😀\n日b");
    }

    #[test]
    fn invalid_edits_are_rejected() {
        for mut e in [span(-1, 2), span(1, 0), span(0, 3)] {
            assert_eq!(plan(std::slice::from_mut(&mut e), 2, &[], false, false), None);
        }
    }
}
