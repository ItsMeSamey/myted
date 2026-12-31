//! Logical text operations use UTF-16 offsets. Qt handles visual rows and bidi layout.
use serde_json::{Value, json};
use std::{collections::BTreeSet, ffi::c_char};
use unicode_segmentation::UnicodeSegmentation;

#[path = "command_boundaries.rs"]
mod command_boundaries;
use command_boundaries::{end, erase_targets, line_edit_blocks, start, word_targets};

#[cfg(test)]
fn line(t: &[u16], a: usize, b: usize) -> [usize; 2] {
    let last = if b > a && t[b - 1] == 10 {
        b
    } else {
        (end(t, b) + 1).min(t.len())
    };
    [start(t, a), last]
}
// Only the explicit Select Line command grows an already complete line
// selection. Clipboard/other line-based operations keep line() semantics.
#[cfg(test)]
fn select_line(t: &[u16], a: usize, b: usize) -> [usize; 2] {
    let mut range = line(t, a, b);
    if a < b && range == [a, b] && b < t.len() && t[b - 1] == 10 {
        range[1] = (end(t, b) + 1).min(t.len());
    }
    range
}
// Restored/explicit cursor ranges can fall inside a UTF-16 surrogate
// pair. Destructive operations must never leave half of a scalar behind.
fn split_scalar(t: &[u16], p: usize) -> bool {
    p > 0 && p < t.len()
        && (0xd800..=0xdbff).contains(&t[p - 1])
        && (0xdc00..=0xdfff).contains(&t[p])
}
fn scalar_safe_erase(t: &[u16], [anchor, pos]: [usize; 2]) -> [usize; 2] {
    let (a, b) = (anchor.min(pos), anchor.max(pos));
    let lo = a - usize::from(split_scalar(t, a));
    let hi = b + usize::from(split_scalar(t, b));
    if anchor <= pos { [lo, hi] } else { [hi, lo] }
}
/// Shared replacement/wrap/duplicate scalar policy. Preserve a selection's
/// direction; an interior caret snaps after the scalar without deletion.
pub(crate) fn scalar_edit_range(t: &[u16], [anchor, pos]: [usize; 2]) -> [usize; 2] {
    if anchor == pos {
        let p = pos + usize::from(split_scalar(t, pos));
        [p, p]
    } else {
        scalar_safe_erase(t, [anchor, pos])
    }
}

/// Validate every bound first, then normalize in admission order in place.
/// The caller never observes partially normalized ranges on invalid input.
fn normalize_scalar_ranges(t: &[u16], ranges: &mut [[i32; 2]]) -> bool {
    if t.len() > i32::MAX as usize ||
        ranges.iter().flatten().any(|&p| p < 0 || p as usize > t.len()) {
        return false;
    }
    for range in ranges {
        let [a, b] = scalar_edit_range(t, [range[0] as usize, range[1] as usize]);
        *range = [a as i32, b as i32];
    }
    true
}

/// # Safety
/// `h` must refer to a live History for this entire call. For nonzero
/// ranges with a valid pointer shape and count, the caller owns a writable
/// initialized array of `n` pairs; it must not alias `h` or its storage or
/// be accessed concurrently.
#[unsafe(no_mangle)]
unsafe extern "C" fn editor_scalar_ranges(
    h: &crate::history::History,
    ranges: *mut [i32; 2],
    n: usize,
) -> bool {
    if n == 0 {
        return true;
    }
    if ranges.is_null() || !ranges.is_aligned()
        || n > isize::MAX as usize / std::mem::size_of::<[i32; 2]>() {
        return false;
    }
    normalize_scalar_ranges(&h.text, unsafe { std::slice::from_raw_parts_mut(ranges, n) })
}

fn add_next(t: &[u16], cursors: &[[usize; 2]]) -> Option<Value> {
    // A restored raw selection can bisect a UTF-16 scalar. Match the
    // entire scalar, not a surrogate that also occurs in unrelated emoji.
    // Validate every range before admission; preserve order and direction.
    let mut ranges = Vec::with_capacity(cursors.len());
    for &[a, b] in cursors {
        if a.max(b) > t.len() { return None; }
        ranges.push(scalar_edit_range(t, [a, b]));
    }
    let &[a, b] = ranges.first()?;
    let needle = t.get(a.min(b)..a.max(b))?;
    if needle.is_empty() {
        return None;
    }
    // The primary selection already owns needle.len() units. No other
    // nonoverlapping match can fit when it occupies over half the document.
    // Avoid building a potentially huge prefix table for this no-op.
    if needle.len() > t.len() / 2 {
        return Some(json!({"ranges":ranges}));
    }
    let &[x, y] = ranges.last()?;
    let from = x.max(y);
    // Normalize only the overlap index further. Adjacent ranges are
    // allowed; empty carets do not own a text interval. Coalescing makes
    // each candidate check logarithmic.
    let mut used = Vec::with_capacity(ranges.len());
    for &[a, b] in &ranges {
        if a != b { used.push([a.min(b), a.max(b)]); }
    }
    used.sort_unstable();
    let mut n = 0;
    for i in 0..used.len() {
        let span = used[i];
        if n > 0 && span[0] <= used[n - 1][1] {
            used[n - 1][1] = used[n - 1][1].max(span[1]);
        } else {
            used[n] = span; n += 1;
        }
    }
    used.truncate(n);
    let matcher = crate::search::LiteralUtf16::new(needle);
    let mut found = None;
    let mut visit = |start: usize| {
        let end = start + needle.len();
        if split_scalar(t, start) || split_scalar(t, end) { return true; }
        let i = used.partition_point(|span| span[1] <= start);
        if used.get(i).is_none_or(|span| span[0] >= end) {
            found = Some([start, end]);
            false
        } else { true }
    };
    // Rejected candidates (already selected or bisecting scalars) must
    // not consume their whole match. The next valid start can overlap.
    // Wrap considers starts before 'from', even when they end after it.
    if matcher.visit(t, from..t.len(), true, &mut visit) {
        matcher.visit(t, 0..from, true, &mut visit);
    }
    if let Some(range) = found { ranges.push(range); }
    Some(json!({"ranges":ranges}))
}
// Coalesce adjacent selected lines before swapping blocks. A selection ending
// at column zero belongs to the preceding line, just like Ctrl+L.
fn line_edits(t: &[u16], cursors: &[[usize; 2]], op: &str) -> Option<Value> {
    let blocks = line_edit_blocks(t, cursors)?;
    let mut order: Vec<_> = (0..blocks.len()).collect();
    order.sort_unstable_by_key(|&i| blocks[i]);
    let mut groups = Vec::<(usize, usize, Vec<usize>)>::new();
    for i in order {
        let (lo, hi) = blocks[i];
        if let Some((_, last, members)) = groups.last_mut()
            && lo <= *last + 1
        {
            *last = hi.max(*last);
            members.push(i);
        } else {
            groups.push((lo, hi, vec![i]))
        }
    }
    let mut ranges = cursors.to_vec();
    let mut edits = vec![];
    let mut changes = vec![];
    let mut shift = 0isize;
    for (lo, hi, members) in groups {
        if op == "moveUp" || op == "moveDown" {
            let mut replacement = Vec::new();
            let (from, to, delta) = if op == "moveUp" {
                if lo == 0 {
                    continue;
                }
                let prev = start(t, lo - 1);
                replacement.extend_from_slice(&t[lo..hi]);
                replacement.push(10);
                replacement.extend_from_slice(&t[prev..lo - 1]);
                (prev, hi, -((lo - prev) as isize))
            } else {
                if hi == t.len() {
                    continue;
                }
                let next = end(t, hi + 1);
                replacement.extend_from_slice(&t[hi + 1..next]);
                replacement.push(10);
                replacement.extend_from_slice(&t[lo..hi]);
                (lo, next, (next - hi) as isize)
            };
            edits.push((from, to, String::from_utf16(&replacement).ok()?));
            for i in members {
                for p in &mut ranges[i] {
                    *p = p.saturating_add_signed(delta).min(t.len())
                }
            }
            continue;
        }
        if op == "deleteLine" {
            let (from, to) = if hi < t.len() {
                (lo, hi + 1)
            } else {
                (lo.saturating_sub(1), hi)
            };
            edits.push((from, to, String::new()));
            let caret = from.saturating_add_signed(shift);
            for i in members {
                ranges[i] = [caret, caret]
            }
            shift -= (to - from) as isize;
            continue;
        }
        let mut at = lo;
        while at <= hi {
            let remove = if op == "indent" {
                0
            } else if t.get(at) == Some(&9) {
                1
            } else {
                t[at..].iter().take(4).take_while(|&&c| c == 32).count()
            };
            let value = if op == "indent" { "\t" } else { "" };
            if remove > 0 || !value.is_empty() {
                edits.push((at, at + remove, value.to_owned()));
                shift += value.len() as isize - remove as isize;
                changes.push((at, at + remove, shift));
            }
            at = end(t, at) + 1;
        }
    }
    if !changes.is_empty() {
        for p in ranges.iter_mut().flatten() {
            let idx = changes.partition_point(|&(at, _, _)| at <= *p);
            if idx > 0 {
                let (_, after, delta) = changes[idx - 1];
                *p = after.max(*p).saturating_add_signed(delta)
            }
        }
    }
    let mut seen = BTreeSet::new();
    ranges.retain(|r| seen.insert(*r));
    Some(json!({"edits":edits,"ranges":ranges}))
}
struct LineGroup {
    from: usize,
    to: usize,
    delimiter: usize,
    slot: usize,
}
struct LineGroups {
    groups: Vec<LineGroup>,
    #[cfg(test)]
    scanned: usize,
}

// Sort caret positions once and scan disjoint intervals monotonically.
// Thousands of carets in one giant logical line share one boundary scan;
// admission order determines the primary cut range.
fn line_groups(t:&[u16], cursors:&[[usize;2]]) -> Option<LineGroups> {
    let mut sorted=Vec::with_capacity(cursors.len());
    for (slot,&[a,b]) in cursors.iter().enumerate() {
        if a!=b || b>t.len() {return None;}
        sorted.push((b,slot));
    }
    sorted.sort_unstable();
    let mut out=LineGroups {
        groups:Vec::new(),
        #[cfg(test)]
        scanned:0,
    };
    for (pos,slot) in sorted {
        if let Some(last)=out.groups.last_mut()
            && pos<=last.delimiter
        {
            last.slot=last.slot.min(slot);
            continue;
        }
        let scanned_to=out.groups.last().map_or(0,|g|g.to);
        let from=t[scanned_to..pos].iter().rposition(|&c|c==10)
            .map_or(scanned_to,|i|scanned_to+i+1);
        let delimiter=end(t,pos);
        let to=(delimiter+1).min(t.len());
        #[cfg(test)]
        {out.scanned+=pos-scanned_to+to-pos;}
        out.groups.push(LineGroup{from,to,delimiter,slot});
    }
    Some(out)
}

fn linewise(t:&[u16],cursors:&[[usize;2]],limit:Option<usize>)->Option<Value> {
    let mut groups=line_groups(t,cursors)?.groups;
    let mut text=String::new();
    for g in &groups {
        for c in char::decode_utf16(t[g.from..g.to].iter().copied()) {
            let ch=match c {
                Ok(c)=>c,
                Err(_) if limit.is_none()=>char::REPLACEMENT_CHARACTER,
                Err(_)=>return None,
            };
            if limit.is_some_and(|n|text.len().saturating_add(ch.len_utf8())>n) {return None;}
            text.push(ch);
        }
        if g.delimiter==t.len() {
            if limit.is_some_and(|n|text.len()>=n) {return None;}
            text.push('\n');
        }
    }
    // A contiguous suffix includes the preceding separator, exactly as
    // the ordinary whole-line cut always has. Retain first admitted owner.
    if groups.last().is_some_and(|g|g.delimiter==t.len()) {
        let mut first=groups.len()-1;
        while first>0 && groups[first-1].to==groups[first].from {first-=1;}
        let slot=groups[first..].iter().map(|g|g.slot).min()?;
        let from=groups[first].from.saturating_sub(1);
        groups.truncate(first);
        groups.push(LineGroup{from,to:t.len(),delimiter:t.len(),slot});
    }
    groups.sort_unstable_by_key(|g|g.slot);
    let ranges:Vec<_>=groups.into_iter().map(|g|[g.from,g.to]).collect();
    Some(json!({"ranges":ranges,"text":text,"linewise":true}))
}

pub(crate) fn linewise_clipboard(t:&[u16],cursors:&[[usize;2]],limit:usize)->Option<Value> {
    if cursors.is_empty() {return None;}
    linewise(t,cursors,Some(limit))
}

pub(crate) fn linewise_targets(t:&[u16],cursors:&[[usize;2]])->Option<Vec<[usize;2]>> {
    // Paste only needs starts. Avoid scanning or allocating groups for line ends.
    if cursors.iter().any(|&[a,b]| a != b || b > t.len()) { return None; }
    if let &[[p,_]] = cursors { return Some(vec![[start(t,p); 2]]); }
    let mut starts: Vec<_> = cursors.iter().enumerate().map(|(i,c)| (c[0],i)).collect();
    let mut targets = vec![[0; 2]; cursors.len()];
    command_boundaries::line_starts(t, &mut starts, |slot, from| targets[slot] = [from; 2]);
    Some(targets)
}

fn command(t: &[u16], cursors: &[[usize; 2]], op: &str) -> Option<Value> {
    if op=="clipboard" && cursors.iter().all(|[a,b]|a==b) {
        return linewise(t,cursors,None);
    }
    if matches!(
        op,
        "moveUp" | "moveDown" | "deleteLine" | "indent" | "unindent"
    ) {
        return line_edits(t, cursors, op);
    }
    if op == "next" {
        return add_next(t, cursors);
    }
    if matches!(op, "wordLeft" | "wordRight" | "extendLeft" | "extendRight" | "eraseLeft" | "eraseRight") {
        let erase = op.starts_with("erase");
        let targets = word_targets(t, cursors, op.ends_with("Left"), erase)?;
        let mut ranges = Vec::with_capacity(cursors.len());
        let mut seen = BTreeSet::new();
        for (&[anchor, pos], target) in cursors.iter().zip(targets) {
            let (a, b) = (anchor.min(pos), anchor.max(pos));
            let range = if erase && a != b { [a, b] } else {
                [if op.starts_with("word") { target } else { anchor }, target]
            };
            let range = if erase { scalar_safe_erase(t, range) } else { range };
            if seen.insert(range) { ranges.push(range); }
        }
        return Some(json!({"ranges":ranges,"text":""}));
    }
    if matches!(op, "backspace" | "delete") {
        let mut ranges = erase_targets(t, cursors, op == "backspace")?;
        for (&[a, b], range) in cursors.iter().zip(&mut ranges) {
            if a != b { *range = scalar_safe_erase(t, [a.min(b), a.max(b)]); }
        }
        return Some(json!({"ranges":ranges,"text":""}));
    }
    let mut ranges = vec![];
    let mut parts = vec![];
    let mut seen = BTreeSet::new();
    if op == "line" {
        for (from, to) in command_boundaries::line_blocks(t, cursors, true)? {
            let range = [from, (to + 1).min(t.len())];
            if seen.insert(range) { ranges.push(range); }
        }
        return Some(json!({"ranges": ranges, "text": ""}));
    }
    // Adjacent carets on one line share its insertion. Keep admission order
    // for mixed selections, including tied insertion positions.
    let mut duplicated_line = None;
    for &[anchor, pos] in cursors {
        let (a, b) = (anchor.min(pos), anchor.max(pos));
        if b > t.len() {
            return None;
        }
        match op {
            "split" => {
                let mut p = a;
                loop {
                    let q = end(&t[..b], p);
                    if seen.insert([p, q]) {
                        ranges.push([p, q])
                    }
                    if q + 1 >= b {
                        break;
                    }
                    p = q + 1;
                }
            }
            "duplicate" => {
                // Preserve each admitted cursor's direction and scalar-safe
                // endpoints independently of the deduplicated insertion payload.
                let range=scalar_edit_range(t,[anchor,pos]);
                ranges.push(range);
                if a == b {
                    if duplicated_line.is_some_and(|(from, to)| from <= a && a <= to) {
                        continue;
                    }
                    let q = end(t, b);
                    if seen.insert([q, q]) {
                        let from = start(t, a);
                        duplicated_line = Some((from, q));
                        parts.push((q, format!("\n{}", String::from_utf16_lossy(&t[from..q]))));
                    }
                } else {
                    let [lo, hi] = [range[0].min(range[1]),range[0].max(range[1])];
                    // Split spans can normalize to the same selection.
                    if seen.insert([lo, hi]) {
                        parts.push((hi, String::from_utf16_lossy(&t[lo..hi])));
                    }
                }
            }
            "clipboard" => {
                if a != b { ranges.push(scalar_safe_erase(t, [a, b])); }
            }
            _ => return None,
        }
    }
    if op == "clipboard" {
        // Copy each expanded span once. Keep touching selections distinct
        // and retain the first admitted cursor of each group for cut.
        let mut ordered: Vec<_> = ranges.iter().copied().zip(0..).collect();
        ordered.sort_unstable();
        let mut pending = ordered.into_iter().peekable();
        ranges.fill([0, 0]);
        while let Some(([lo, mut hi], mut slot)) = pending.next() {
            while let Some(([_, end], i)) = pending.next_if(|([start, _], _)| *start < hi) {
                hi = hi.max(end);
                slot = slot.min(i);
            }
            ranges[slot] = [lo, hi];
            parts.push((lo, String::from_utf16_lossy(&t[lo..hi])));
        }
        ranges.retain(|[lo, hi]| lo < hi);
    }
    parts.sort_by_key(|p| p.0);
    if op == "duplicate" {
        // QTextDocument may emit one contiguous replacement for a group of
        // disjoint insertions. Compute cursor adjustment from each actual
        // insertion instead: endpoints at the insertion move forward, just
        // as cursor_adjust does for an individual insertion. Preserve order.
        let mut shifts=Vec::with_capacity(parts.len());
        let mut shift=0usize;
        for (pos,text) in &parts {
            shift=shift.checked_add(text.encode_utf16().count())?;
            shifts.push((*pos,shift));
        }
        if t.len().checked_add(shift)? >= i32::MAX as usize { return None; }
        for p in ranges.iter_mut().flatten() {
            let n=shifts.partition_point(|&(at,_)|at<=*p);
            if n>0 { *p=p.checked_add(shifts[n-1].1)?; }
        }
        seen.clear();
        ranges.retain(|range|seen.insert(*range));
        let edits: Vec<_> = parts.into_iter().map(|(pos, s)| (pos, pos, s)).collect();
        return Some(json!({"edits":edits,"ranges":ranges}));
    }
    let text = parts
        .into_iter()
        .map(|p| p.1)
        .collect::<Vec<_>>()
        .join("\n");
    let mut result = json!({"ranges":ranges,"text":text});
    if op == "clipboard" {
        result["linewise"] = json!(false);
    }
    Some(result)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn editor_command(
    h: &crate::history::History,
    c: *const [i32; 2],
    n: usize,
    op: *const c_char,
) -> *mut c_char {
    let cursors: Vec<_> = unsafe { std::slice::from_raw_parts(c, n) }
        .iter()
        .map(|&[a, b]| [a as usize, b as usize])
        .collect();
    crate::output(
        command(&h.text, &cursors, unsafe { crate::input(op) })
            .unwrap_or(Value::Null)
            .to_string(),
    )
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batched_line_selection_matches_individual_expansion() {
        let t: Vec<_> = "😀a\r\n\nb́!\n尾".encode_utf16().collect();
        let cursors: Vec<_> = (0..=t.len()).rev()
            .flat_map(|a| (0..=t.len()).map(move |b| [a,b])).collect();
        let mut seen = BTreeSet::new();
        let expected: Vec<_> = cursors.iter()
            .map(|&[a,b]| select_line(&t, a.min(b), a.max(b)))
            .filter(|r| seen.insert(*r)).collect();
        assert_eq!(command(&t, &cursors, "line").unwrap()["ranges"], json!(expected));
        assert!(command(&t, &[[0,0],[0,t.len()+1]], "line").is_none());
    }

    #[test]
    fn split_stops_at_reverse_selection_end_and_keeps_empty_rows() {
        let t: Vec<_> = "😀a\r\n\nb́!\n尾".encode_utf16().collect();
        let result = command(&t, &[[8, 0], [0, 6], [10, 10]], "split").unwrap();
        assert_eq!(result["ranges"], json!([[0, 4], [5, 5], [6, 8], [10, 10]]));
    }

    #[test]
    fn paste_targets_skip_unselected_suffix() {
        let mut t = vec![120; 1 << 20];
        t[4] = 10;
        let scans = || command_boundaries::LINE_BOUNDARY_SCANS.with(|c| c.replace((0, 0)));
        scans();
        assert_eq!(linewise_targets(&t, &[[8,8],[2,2],[5,5],[4,4]]).unwrap(),
                   [[5,5],[0,0],[5,5],[0,0]]);
        assert_eq!(scans(), (2,8));
        assert_eq!(linewise_targets(&t, &[[5,5]]).unwrap(), [[5,5]]);
        assert_eq!(scans(), (1,1));
        assert!(linewise_targets(&t, &[[1,2]]).is_none());
        assert!(linewise_targets(&t, &[[t.len()+1;2]]).is_none());
    }

    #[test]
    fn selection_scans_stay_bounded() {
        let t = vec![120; 65536];
        let cursors: Vec<_> = (0..1024).map(|i| [2*i+1, 2*i]).collect();
        let scans = || command_boundaries::LINE_BOUNDARY_SCANS.with(|c| c.replace((0, 0)).1);
        scans();
        assert_eq!(command(&t, &cursors, "line").unwrap()["ranges"], json!([[0, t.len()]]));
        let line_units = scans();
        let expected: Vec<_> = cursors.iter().map(|&[b,a]| [a,b]).collect();
        assert_eq!(command(&t, &cursors, "split").unwrap()["ranges"], json!(expected));
        let split_units = scans();
        // One backward scan from the last start and one forward from the first end.
        assert_eq!(line_units, cursors.last().unwrap()[1] + t.len() - cursors[0][0]);
        assert_eq!(split_units, cursors.len());
    }

    #[test]
    fn cut_merges_only_overlapping_scalar_spans() {
        let t: Vec<_> = "a😀bXY".encode_utf16().collect();
        for (cursors, text, ranges) in [
            (vec![[1,2],[3,2]], "😀", json!([[1,3]])),
            (vec![[0,2],[4,2]], "a😀b", json!([[0,4]])),
            (vec![[5,6],[3,2],[1,2],[4,4],[0,1]], "a\n😀\nY", json!([[5,6],[1,3],[0,1]])),
            (vec![[4,2],[1,3],[0,2],[3,5]], "a😀bX", json!([[0,5]])),
        ] {
            assert_eq!(command(&t, &cursors, "clipboard").unwrap(),
                       json!({"ranges":ranges,"text":text,"linewise":false}));
        }
    }
    #[test]
    fn next_occurrence_adjacent_nonoverlapping_wrap_and_utf16() {
        let t: Vec<_> = "aaaa".encode_utf16().collect();
        assert_eq!(command(&t, &[[0,2]], "next").unwrap()["ranges"], json!([[0,2],[2,4]]));
        assert_eq!(command(&t, &[[0,2],[2,4]], "next").unwrap()["ranges"], json!([[0,2],[2,4]]));
        // A wrapped overlapping candidate is skipped, but the adjacent
        // candidate on the other side remains available.
        let t: Vec<_> = "aaaaaa".encode_utf16().collect();
        assert_eq!(command(&t, &[[4,2],[5,5]], "next").unwrap()["ranges"], json!([[4,2],[5,5],[0,2]]));
        let t: Vec<_> = "😀😀😀".encode_utf16().collect();
        assert_eq!(command(&t, &[[4,2]], "next").unwrap()["ranges"], json!([[4,2],[4,6]]));
        assert_eq!(command(&t, &[[4,2],[4,6]], "next").unwrap()["ranges"], json!([[4,2],[4,6],[0,2]]));
        assert_eq!(command(&t, &[[4,2],[4,6],[0,2]], "next").unwrap()["ranges"], json!([[4,2],[4,6],[0,2]]));
    }
    #[test]
    fn next_occurrence_large_selection_noop_and_exact_half() {
        for size in [2usize, 17, 63] {
            let text = vec![97; size * 2 - 1];
            assert_eq!(command(&text, &[[size,0],[1,1]], "next").unwrap()["ranges"],
                       json!([[size,0],[1,1]]));
            let text = vec![97; size * 2];
            assert_eq!(command(&text, &[[size,0]], "next").unwrap()["ranges"],
                       json!([[size,0],[size,size*2]]));
        }
        let text: Vec<_> = "😀a".encode_utf16().collect();
        assert_eq!(command(&text, &[[1,0],[3,3]], "next").unwrap()["ranges"],
                   json!([[2,0],[3,3]]));
    }

    #[test]
    fn next_occurrence_overlap_rejection_and_wrap_boundary() {
        for size in [2usize, 17, 63] {
            let text = vec![97; size * 3];
            let ranges = [[0, size], [1, 1]];
            // A rejected overlapping start at 1 must not skip the
            // first available match, which starts exactly at size.
            assert_eq!(command(&text, &ranges, "next").unwrap()["ranges"],
                       json!([[0,size],[1,1],[size,size*2]]));
            let mut wrap = vec![97; size];
            wrap.push(98);
            wrap.extend(std::iter::repeat_n(97, size));
            let ranges = [[size+1,size*2+1], [1,1]];
            // Wrap to a match beginning before, but ending after, the
            // last cursor. Neither existing selection nor caret is lost.
            assert_eq!(command(&wrap, &ranges, "next").unwrap()["ranges"],
                       json!([[size+1,size*2+1],[1,1],[0,size]]));
        }
    }

    #[test]
    fn next_occurrence_never_matches_half_a_different_scalar() {
        let text: Vec<_> = "😀😃😀".encode_utf16().collect();
        assert_eq!(command(&text, &[[0, 1]], "next").unwrap()["ranges"],
                   json!([[0, 2], [4, 6]]));
        assert_eq!(command(&text, &[[1, 0]], "next").unwrap()["ranges"],
                   json!([[2, 0], [4, 6]]));
        assert_eq!(command(&text, &[[0, 1], [5, 4]], "next").unwrap()["ranges"],
                   json!([[0, 2], [6, 4]]));
        assert_eq!(command(&text, &[[0, 1], [3, 3]], "next").unwrap()["ranges"],
                   json!([[0, 2], [4, 4], [4, 6]]));
        assert!(command(&text, &[[0, 1], [7, 7]], "next").is_none());
        let different: Vec<_> = "😀😃".encode_utf16().collect();
        assert_eq!(command(&different, &[[0, 1]], "next").unwrap()["ranges"],
                   json!([[0, 2]]));
        // History can retain malformed UTF-16 temporarily. A lone unit
        // may be matched elsewhere, but not inside a valid scalar.
        for lone in [0xd83d, 0xde00] {
            let malformed = [lone, 120, 0xd83d, 0xde00, lone, 122];
            assert_eq!(command(&malformed, &[[0, 1]], "next").unwrap()["ranges"],
                       json!([[0, 1], [4, 5]]));
        }
    }

    #[test]
    fn repeat_line_selection_grows_only_explicit_command() {
        let t: Vec<_> = "one\ntwo\nthree".encode_utf16().collect();
        for (before,after) in [([1,1],[0,4]),([0,4],[0,8]),([0,8],[0,13]),([0,13],[0,13]),([4,0],[0,8])] {
            assert_eq!(command(&t,&[before],"line").unwrap()["ranges"],json!([after]));
        }
        let copied=command(&t,&[[0,4]],"clipboard").unwrap();
        assert_eq!(copied["text"],json!("one\n"));
        assert_eq!(copied["ranges"],json!([[0,4]]));
        assert_eq!(command(&t,&[[5,5],[6,6]],"line").unwrap()["ranges"],json!([[4,8]]));
    }
    #[test]
    fn grouped_line_commands() {
        let text: Vec<_> = "a\nb\nc\nd".encode_utf16().collect();
        let result = command(&text, &[[2, 2], [4, 4]], "moveUp").unwrap();
        assert_eq!(result["edits"], json!([[0, 5, "b\nc\na"]]));
        assert_eq!(result["ranges"], json!([[0, 0], [2, 2]]));
        let result = command(&text, &[[4, 0], [3, 3]], "indent").unwrap();
        assert_eq!(result["edits"], json!([[0, 0, "\t"], [2, 2, "\t"]]));
        assert_eq!(result["ranges"], json!([[6, 1], [5, 5]]));
        let result = command(&text, &[[6, 6], [2, 2]], "deleteLine").unwrap();
        assert_eq!(result["edits"], json!([[2, 4, ""], [5, 7, ""]]));
        assert_eq!(result["ranges"], json!([[3, 3], [2, 2]]));
    }
    #[test]
    fn many_line_edits_on_one_giant_line_keep_single_edit_and_cursor_order() {
        let mut t = vec![97; 262_144];
        t[..4].fill(32);
        let cursors: Vec<_> = (0..256).rev().map(|i| [8 + i * 997, 8 + i * 997]).collect();
        let result = command(&t, &cursors, "indent").unwrap();
        assert_eq!(result["edits"], json!([[0, 0, "\t"]]));
        let expected: Vec<_> = cursors.iter().map(|&[a, b]| [a + 1, b + 1]).collect();
        assert_eq!(result["ranges"], json!(expected));
        let result = command(&t, &cursors, "unindent").unwrap();
        assert_eq!(result["edits"], json!([[0, 4, ""]]));
        let expected: Vec<_> = cursors.iter().map(|&[a, b]| [a - 4, b - 4]).collect();
        assert_eq!(result["ranges"], json!(expected));
    }

    #[test]
    fn shared_scalar_admission_preserves_direction_and_is_atomic() {
        let text: Vec<_> = "a😀b".encode_utf16().collect();
        let mut ranges = [[1, 2], [3, 2], [2, 2], [0, 1]];
        assert!(normalize_scalar_ranges(&text, &mut ranges));
        assert_eq!(ranges, [[1, 3], [3, 1], [3, 3], [0, 1]]);
        let mut invalid = [[1, 2], [0, 5]];
        assert!(!normalize_scalar_ranges(&text, &mut invalid));
        assert_eq!(invalid, [[1, 2], [0, 5]]);
        assert_eq!(scalar_safe_erase(&text, [2, 2]), [1, 3]);
    }

    #[test]
    fn scalar_range_abi_rejects_invalid_shape_without_writing() {
        let mut h = crate::history::History::new();
        h.text = "a😀b".encode_utf16().collect();
        let mut ranges = [[1, 2], [3, 2], [2, 2]];
        let ptr = ranges.as_mut_ptr();
        unsafe {
            assert!(editor_scalar_ranges(&h, std::ptr::null_mut(), 0));
            assert!(!editor_scalar_ranges(&h, std::ptr::null_mut(), 1));
            assert!(!editor_scalar_ranges(&h, ptr, isize::MAX as usize));
            let unaligned = ptr.cast::<u8>().wrapping_add(1).cast::<[i32; 2]>();
            assert!(!editor_scalar_ranges(&h, unaligned, 1));
            assert_eq!(ranges, [[1, 2], [3, 2], [2, 2]]);
            assert!(editor_scalar_ranges(&h, ptr, ranges.len()));
        }
        assert_eq!(ranges, [[1, 3], [3, 1], [3, 3]]);
        let mut invalid = [[1, 2], [0, 5]];
        assert!(!unsafe { editor_scalar_ranges(&h, invalid.as_mut_ptr(), invalid.len()) });
        assert_eq!(invalid, [[1, 2], [0, 5]]);
    }

    #[test]
    fn duplicate_normalized_scalar_selection_never_inserts_inside_pair() {
        let text: Vec<_> = "a😀b".encode_utf16().collect();
        for (cursors,ranges) in [
            (vec![[1,2]],json!([[1,5]])),
            (vec![[3,2]],json!([[5,1]])),
            (vec![[1,2],[3,2]],json!([[1,5],[5,1]])),
        ] {
            assert_eq!(command(&text, &cursors, "duplicate").unwrap(),
                       json!({"edits":[[3,3,"😀"]],"ranges":ranges}));
        }
        assert_eq!(command(&text, &[[0,1],[3,2]], "duplicate").unwrap(),
                   json!({"edits":[[1,1,"a"],[3,3,"😀"]],"ranges":[[0,2],[6,2]]}));
        assert_eq!(command(&text, &[[2,2]], "duplicate").unwrap(),
                   json!({"edits":[[4,4,"\na😀b"]],"ranges":[[3,3]]}));
    }

    #[test]
    fn duplicate_shares_long_line_with_reversed_carets() {
        let t = vec![120; 65536];
        let cursors: Vec<_> = (0..1024).rev().map(|i| [i,i]).collect();
        let scans = || command_boundaries::LINE_BOUNDARY_SCANS.with(|c| c.replace((0, 0)));
        scans();
        let result = command(&t, &cursors, "duplicate").unwrap();
        assert_eq!(scans(), (2,t.len()));
        assert_eq!(result["ranges"], json!(cursors));
        assert_eq!(result["edits"], json!([[t.len(),t.len(),format!("\n{}", "x".repeat(t.len()))]]));
    }

    #[test]
    fn duplicate_ranges_match_independent_reverse_insertions() {
        for (source,cursors,expected_edits,expected_ranges) in [
            ("ab cd",vec![[0,2],[5,3]],json!([[2,2,"ab"],[5,5,"cd"]]),json!([[0,4],[9,5]])),
            ("ab cd",vec![[5,3],[0,2]],json!([[2,2,"ab"],[5,5,"cd"]]),json!([[9,5],[0,4]])),
            ("a\nb",vec![[2,2],[0,0]],json!([[1,1,"\na"],[3,3,"\nb"]]),json!([[4,4],[0,0]])),
            ("a😀b",vec![[1,3],[1,2]],json!([[3,3,"😀"]]),json!([[1,5]])),
            ("abc",vec![[0,2],[1,3]],json!([[2,2,"ab"],[3,3,"bc"]]),json!([[0,4],[1,7]])),
            ("abc",vec![[0,3],[1,3]],json!([[3,3,"abc"],[3,3,"bc"]]),json!([[0,8],[1,8]])),
            ("a😀b",vec![[2,2],[3,3]],json!([[4,4,"\na😀b"]]),json!([[3,3]])),
        ] {
            let text:Vec<_>=source.encode_utf16().collect();
            let result=command(&text,&cursors,"duplicate").unwrap();
            assert_eq!(result["edits"],expected_edits);
            assert_eq!(result["ranges"],expected_ranges);
            // Independent reference: apply the existing per-insertion cursor
            // affinity in reverse edit order, not a cumulative shift table.
            let mut oracle:Vec<_>=cursors.iter().map(|&r|scalar_edit_range(&text,r)).collect();
            for edit in result["edits"].as_array().unwrap().iter().rev() {
                let at=edit[0].as_u64().unwrap() as usize;
                let len=edit[2].as_str().unwrap().encode_utf16().count();
                for p in oracle.iter_mut().flatten() {
                    if *p>=at {*p+=len;}
                }
            }
            let mut unique=BTreeSet::new();oracle.retain(|r|unique.insert(*r));
            assert_eq!(result["ranges"],json!(oracle));
        }
    }
    #[test]
    fn linewise_monotonic_scan_preserves_legacy_ranges_and_targets() {
        // Independent straightforward oracle for small selections, including
        // reversed admission order, duplicates and selected EOF suffixes.
        fn oracle(t:&[u16], cursors:&[[usize;2]])->Value {
            let mut seen=BTreeSet::new();let mut ranges=Vec::new();let mut parts=Vec::new();let mut suffix=None;
            for &[p,_] in cursors {
                let r=line(t,p,p);
                if !seen.insert(r) {continue;}
                let mut part=String::from_utf16_lossy(&t[r[0]..r[1]]);
                if end(t,p)==t.len() {part.push('\n');suffix=Some(r[0]);}
                parts.push((p,part));ranges.push(r);
            }
            if let Some(mut lo)=suffix {
                for &[from,to] in seen.range(..[lo,lo]).rev() {
                    if to!=lo {break;}lo=from;
                }
                let mut target=Some([lo.saturating_sub(1),t.len()]);
                ranges.retain_mut(|r| {
                    if r[0]<lo {true}
                    else if let Some(span)=target.take(){*r=span;true}
                    else {false}
                });
            }
            parts.sort_by_key(|p|p.0);
            let text=parts.into_iter().map(|p|p.1).collect::<Vec<_>>().join("");
            json!({"ranges":ranges,"text":text,"linewise":true})
        }
        for t in [vec![],vec![10],vec![97,10,98],vec![97,10,10,98,10],vec![0xd800,10,0xdc00]] {
            for a in 0..=t.len() {for b in 0..=t.len() {for c in 0..=t.len() {
                let cursors=[[a,a],[b,b],[c,c]];
                assert_eq!(linewise(&t,&cursors,None).unwrap(),oracle(&t,&cursors));
                assert_eq!(linewise_targets(&t,&cursors).unwrap(),cursors.iter().map(|&[p,_]|{
                    let q=start(&t,p);[q,q]
                }).collect::<Vec<_>>());
            }}}
        }
        let t=vec![97;1024*1024];
        let cursors:Vec<_>=(0..10000).rev().map(|p|[p*10,p*10]).collect();
        let groups=line_groups(&t,&cursors).unwrap();
        assert_eq!(groups.groups.len(),1);assert_eq!(groups.scanned,t.len());
        assert_eq!(linewise_targets(&t,&cursors).unwrap(),vec![[0,0];cursors.len()]);
        assert!(linewise_clipboard(&t,&cursors,t.len()).is_none());
        assert_eq!(linewise_clipboard(&t,&cursors,t.len()+1).unwrap()["ranges"],json!([[0,t.len()]]));
    }

    #[test]
    fn clipboard_linewise_identity_and_final_line() {
        let text: Vec<_> = "one\ntwo\nthree".encode_utf16().collect();
        let line = command(&text, &[[5,5]], "clipboard").unwrap();
        assert_eq!(line["linewise"], json!(true));
        assert_eq!(line["text"], json!("two\n"));
        assert_eq!(line["ranges"], json!([[4,8]]));
        let end = command(&text, &[[13,13]], "clipboard").unwrap();
        assert_eq!(end["linewise"], json!(true));
        assert_eq!(end["text"], json!("three\n"));
        assert_eq!(end["ranges"], json!([[7,13]]));
        let same = command(&text, &[[4,4],[6,6],[8,8]], "clipboard").unwrap();
        assert_eq!(same["text"], json!("two\nthree\n"));
        let selected = command(&text, &[[4,6],[8,8]], "clipboard").unwrap();
        assert_eq!(selected["linewise"], json!(false));
        assert_eq!(selected["text"], json!("tw"));
        assert_eq!(selected["ranges"], json!([[4,6]]));
    }
    #[test]
    fn batched_boundaries_keep_command_order_and_ranges() {
        let text:Vec<_>="a😀 b\nc".encode_utf16().collect();
        let cursors=[[4,4],[2,2],[4,4],[1,2],[7,7]];
        assert_eq!(command(&text,&cursors,"delete").unwrap(),
            json!({"ranges":[[4,5],[1,3],[4,5],[1,3],[7,7]],"text":""}));
        assert_eq!(command(&text,&cursors,"wordLeft").unwrap(),
            json!({"ranges":[[1,1],[6,6]],"text":""}));
        // Selection direction and first-admitted order survive the sorted
        // segmentation queries; overlapping erase ranges remain available
        // to the ordinary edit planner for its existing merge policy.
        assert_eq!(command(&text,&cursors,"extendLeft").unwrap(),
            json!({"ranges":[[4,1],[2,1],[1,1],[7,6]],"text":""}));
        assert_eq!(command(&text,&cursors,"eraseLeft").unwrap(),
            json!({"ranges":[[4,1],[3,1],[1,3],[7,6]],"text":""}));
        assert!(command(&text,&[[8,8]],"delete").is_none());
        assert!(command(&text,&[[8,0]],"wordRight").is_none());
    }
    #[test]
    fn destructive_ranges_preserve_utf16_and_interior_graphemes() {
        for g in ["😀", "e\u{301}", "👩🏽‍💻", "🇦🇺"] {
            let t: Vec<_> = g.encode_utf16().collect();
            for p in 1..t.len() {
                assert_eq!(command(&t,&[[p,p]],"delete").unwrap()["ranges"],json!([[0,t.len()]]));
                assert_eq!(command(&t,&[[p,p]],"backspace").unwrap()["ranges"],json!([[t.len(),0]]));
            }
        }
        let t:Vec<_>="a😀b".encode_utf16().collect();
        for op in ["delete","backspace","eraseLeft","eraseRight"] {
            for r in [[1,2],[2,1],[2,3],[3,2]] {
                assert_eq!(command(&t,&[r],op).unwrap()["ranges"],json!([[1,3]]));
            }
        }
        let t:Vec<_>="😀 x".encode_utf16().collect();
        assert_eq!(command(&t,&[[1,1]],"eraseLeft").unwrap()["ranges"],json!([[2,0]]));
        assert_eq!(command(&t,&[[1,1]],"eraseRight").unwrap()["ranges"],json!([[0,3]]));
        // A correctly bounded explicit combining-mark selection remains exact.
        let t:Vec<_>="e\u{301}x".encode_utf16().collect();
        assert_eq!(command(&t,&[[1,2]],"delete").unwrap()["ranges"],json!([[1,2]]));
    }
    #[test]
    fn deletion_repairs_retained_isolated_surrogates_without_rewriting_other_units() {
        // One isolated high and low surrogate, one valid surrogate pair,
        // and a valid combining grapheme. The segmentation view must not
        // write any U+FFFD into the source or change neighboring offsets.
        let text = [0xd800, 65, 0xd83d, 0xde00, 101, 0x301, 0xdc00];
        for (op, caret, expected) in [
            ("delete", 0, [0,1]), ("backspace", 1, [1,0]),
            ("delete", 1, [1,2]), ("delete", 2, [2,4]),
            ("backspace", 4, [4,2]), ("delete", 4, [4,6]),
            ("backspace", 6, [6,4]), ("delete", 6, [6,7]),
            ("backspace", 7, [7,6]),
            ("eraseRight", 0, [0,1]), ("eraseLeft", 1, [1,0]),
        ] {
            assert_eq!(command(&text, &[[caret,caret]], op).unwrap()["ranges"],
                       json!([expected]), "{op} at {caret}");
        }

        let plan = command(&text, &[[0,0],[7,7]], "backspace").unwrap();
        // Beginning-of-document Backspace remains a no-op. Applying only
        // the raw planned nonempty spans removes the lone low surrogate,
        // retaining the other malformed unit and all valid text unchanged.
        assert_eq!(plan["ranges"],json!([[0,0],[7,6]]));
        let mut result = text.to_vec();
        result.drain(6..7);
        assert_eq!(result, [0xd800,65,0xd83d,0xde00,101,0x301]);

        // A malformed line must not cancel a valid deletion elsewhere.
        let lines = [0xd800, 120, 10, 97, 98];
        let plan = command(&lines, &[[0,0],[3,3]], "delete").unwrap();
        assert_eq!(plan["ranges"],json!([[0,1],[3,4]]));
        let mut result = lines.to_vec();
        for range in plan["ranges"].as_array().unwrap().iter().rev() {
            let lo = range[0].as_u64().unwrap() as usize;
            let hi = range[1].as_u64().unwrap() as usize;
            result.drain(lo..hi);
        }
        assert_eq!(result, [120,10,98]);
    }

    #[test]
    fn lossy_segmentation_preserves_utf16_offsets_for_every_isolated_surrogate() {
        // All isolated surrogate units map to exactly one UTF-16 unit,
        // including when adjacent to valid paired/grapheme sequences.
        for unit in 0xd800..=0xdfff {
            let raw = [65,unit,66,0xd83d,0xde00,101,0x301];
            let view = String::from_utf16_lossy(&raw);
            assert_eq!(view.encode_utf16().count(),raw.len());
            assert_eq!(view.encode_utf16().collect::<Vec<_>>(),
                       [65,0xfffd,66,0xd83d,0xde00,101,0x301]);
        }
        // Consecutive malformed units remain independent replacements,
        // while an adjacent legitimate pair is never rewritten.
        assert_eq!(String::from_utf16_lossy(&[0xdc00,0xd800,0xd83d,0xde00])
                       .encode_utf16().collect::<Vec<_>>(),
                   [0xfffd,0xfffd,0xd83d,0xde00]);
    }

    #[test]
    fn graphemes() {
        for g in ["e\u{301}", "👩🏽‍💻", "🇦🇺"] {
            let text: Vec<_> = g.encode_utf16().collect();
            let n = text.len();
            assert_eq!(
                command(&text, &[[n, n]], "backspace").unwrap()["ranges"],
                json!([[n, 0]])
            );
            assert_eq!(
                command(&text, &[[0, 0]], "delete").unwrap()["ranges"],
                json!([[0, n]])
            );
        }
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;
    #[test]
    fn occurrence_wrap_and_word_selection() {
        let text: Vec<_> = "one two one".encode_utf16().collect();
        assert_eq!(
            command(&text, &[[8, 11]], "next").unwrap()["ranges"],
            json!([[8, 11], [0, 3]])
        );
        assert_eq!(
            command(&text, &[[0, 0], [4, 4]], "extendRight").unwrap()["ranges"],
            json!([[0, 4], [4, 8]])
        );
        assert_eq!(
            command(&text, &[[4, 4]], "eraseLeft").unwrap()["ranges"],
            json!([[4, 0]])
        );
    }
}

fn graphemes_utf16(text:&[u16])->usize{
    // ASCII graphemes need no UTF-8 allocation. CRLF is the sole ASCII
    // pair which forms one extended grapheme cluster (Unicode GB3).
    let mut count=0;let mut cr=false;
    for &u in text {if u>127{return String::from_utf16_lossy(text).graphemes(true).count();}if !(cr&&u==10){count+=1;}cr=u==13;}
    count
}
#[unsafe(no_mangle)]
extern "C" fn grapheme_count(h: &crate::history::History, start: usize, end: usize) -> usize {
    h.text.get(start..end).map_or(0,graphemes_utf16)
}
#[cfg(test)]mod grapheme_tests{use super::*;#[test]fn ascii_fast_path_matches_unicode_oracle(){for a in 0..128u16{for b in 0..128u16{let units=[a,b];assert_eq!(graphemes_utf16(&units),String::from_utf16_lossy(&units).graphemes(true).count());}}for text in ["ASCII\r\nline", "e\u{301}","👩‍💻","🇦🇺"]{let units=text.encode_utf16().collect::<Vec<_>>();assert_eq!(graphemes_utf16(&units),text.graphemes(true).count());}assert_eq!(graphemes_utf16(&[0xd800,13,10]),2);}}
