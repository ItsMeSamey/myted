//! Batch logical-line boundary queries without rebuilding a giant line per caret.
//! The lossy Unicode view has the same UTF-16 width as the retained text.
use unicode_segmentation::UnicodeSegmentation;

// Test-only logical boundary-span accounting includes the matching LF
// or reaches the slice end. Physical block probes are counted separately.
// Per-thread accounting keeps unrelated parallel tests independent.
#[cfg(test)]
std::thread_local! {
    pub(super) static LINE_BOUNDARY_SCANS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}
#[cfg(test)]
fn record_boundary_scan(units: usize) {
    LINE_BOUNDARY_SCANS.with(|c| {
        let (calls, inspected) = c.get();
        c.set((calls + 1, inspected + units));
    });
}

// The logical counter proves batching avoids unrelated spans. The physical
// counter separately records covered units and comparison count: a matching
// block is inspected once for any LF and once to locate it.
#[cfg(test)]
std::thread_local! {
    static LINE_BOUNDARY_PROBES: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}
#[cfg(test)]
fn record_boundary_probe(covered: usize, comparisons: usize) {
    LINE_BOUNDARY_PROBES.with(|c| {
        let (a, b) = c.get();
        c.set((a + covered, b + comparisons));
    });
}

const LF_FIRST: usize = 256;
// Bound a repeat scan of a matching block to at most 63 extra comparisons.
const LF_BLOCK: usize = 63;

// Keep the long scan out of the normal caret path, including in release LTO.
#[inline(never)]
fn find_next_lf_long(t: &[u16]) -> Option<usize> {
    let mut base = 0;
    while t.len() - base >= LF_BLOCK {
        let chunk = &t[base..base + LF_BLOCK];
        if chunk.iter().fold(false, |hit, &v| hit | (v == 10)) {
            let found = chunk.iter().position(|&v| v == 10);
            #[cfg(test)]
            record_boundary_probe(base + LF_BLOCK, base + LF_BLOCK + found.unwrap() + 1);
            return found.map(|i| base + i);
        }
        base += LF_BLOCK;
    }
    let found = t[base..].iter().position(|&v| v == 10).map(|i| base + i);
    #[cfg(test)]
    {
        let n = found.map_or(t.len(), |i| i + 1);
        record_boundary_probe(n, n);
    }
    found
}

#[inline(never)]
fn find_previous_lf_long(t: &[u16]) -> Option<usize> {
    let mut end = t.len();
    while end >= LF_BLOCK {
        let start = end - LF_BLOCK;
        let chunk = &t[start..end];
        if chunk.iter().fold(false, |hit, &v| hit | (v == 10)) {
            let found = chunk.iter().rposition(|&v| v == 10);
            #[cfg(test)]
            record_boundary_probe(t.len() - start, t.len() - start + LF_BLOCK - found.unwrap());
            return found.map(|i| start + i);
        }
        end = start;
    }
    let found = t[..end].iter().rposition(|&v| v == 10);
    #[cfg(test)]
    {
        let n = found.map_or(t.len(), |i| t.len() - i);
        record_boundary_probe(n, n);
    }
    found
}

pub(super) fn start(t: &[u16], p: usize) -> usize {
    let t = &t[..p];
    let selected = if t.len() <= LF_FIRST {
        let found = t.iter().rposition(|&v| v == 10);
        #[cfg(test)]
        {
            let n = found.map_or(t.len(), |i| t.len() - i);
            record_boundary_probe(n, n);
        }
        found
    } else {
        let base = t.len() - LF_FIRST;
        let found = t[base..].iter().rposition(|&v| v == 10);
        #[cfg(test)]
        {
            let n = found.map_or(LF_FIRST, |i| LF_FIRST - i);
            record_boundary_probe(n, n);
        }
        found.map(|i| base + i).or_else(|| find_previous_lf_long(&t[..base]))
    };
    let from = selected.map_or(0, |i| i + 1);
    #[cfg(test)]
    record_boundary_scan(p - from + usize::from(from > 0));
    from
}
pub(super) fn end(t: &[u16], p: usize) -> usize {
    let input = &t[p..];
    let selected = if input.len() <= LF_FIRST {
        let found = input.iter().position(|&v| v == 10);
        #[cfg(test)]
        {
            let n = found.map_or(input.len(), |i| i + 1);
            record_boundary_probe(n, n);
        }
        found
    } else {
        let found = input[..LF_FIRST].iter().position(|&v| v == 10);
        #[cfg(test)]
        {
            let n = found.map_or(LF_FIRST, |i| i + 1);
            record_boundary_probe(n, n);
        }
        found.or_else(|| find_next_lf_long(&input[LF_FIRST..]).map(|i| LF_FIRST + i))
    };
    let to = selected.map_or(t.len(), |i| p + i);
    #[cfg(test)]
    record_boundary_scan(to - p + usize::from(to < t.len()));
    to
}


// Keep admission order in the output slot, but sort query positions once.
// A logical newline belongs to the preceding line, just as start/end do.
// Never scan unrelated gaps between visited lines.
fn line_queries(
    t: &[u16],
    queries: &mut [(usize, usize)],
    mut visit: impl FnMut(usize, usize, &[(usize, usize)]),
) {
    queries.sort_unstable();
    let mut i = 0;
    while i < queries.len() {
        let p = queries[i].0;
        let from = start(t, p);
        let to = end(t, p);
        let n = queries[i..].partition_point(|&(pos, _)| pos <= to);
        visit(from, to, &queries[i..i + n]);
        i += n;
    }
}

pub(super) fn line_starts(
    t: &[u16], starts: &mut [(usize, usize)], mut visit: impl FnMut(usize, usize),
) {
    // The last start query in a logical line discovers its boundary once.
    // All earlier queries up to that boundary are covered by the same scan.
    starts.sort_unstable();
    let mut n = starts.len();
    while n > 0 {
        let from = start(t, starts[n - 1].0);
        let first = starts[..n].partition_point(|&(pos, _)| pos < from);
        for &(_, slot) in &starts[first..n] {
            visit(slot, from);
        }
        n = first;
    }
}

// Logical line edits (indent/unindent, move and delete) need only
// the start of each selected span's first line and the end of its last
// line. Batch the two directions independently: a start-only query must
// not scan a giant unrequested suffix, or an end-only query its prefix.
// The result is in admission order and the caller keeps selection direction.
pub(super) fn line_edit_blocks(t: &[u16], cursors: &[[usize; 2]]) -> Option<Vec<(usize, usize)>> {
    line_blocks(t, cursors, false)
}

pub(super) fn line_blocks(
    t: &[u16], cursors: &[[usize; 2]], grow_complete: bool,
) -> Option<Vec<(usize, usize)>> {
    if cursors.iter().any(|&[a, b]| a.max(b) > t.len()) {
        return None;
    }
    let exact_end = |a: usize, b: usize| {
        let hi = a.max(b);
        // A nonempty selection ending just after LF owns the preceding
        // line. The boundary is already known; do not scan it at all.
        let lo = a.min(b);
        // Select Line extends a complete selection into the following line.
        // Queue that end query with the others, even for overlapping spans.
        let grow = grow_complete && hi < t.len() && (lo == 0 || t[lo - 1] == 10);
        (lo != hi && t[hi - 1] == 10 && !grow).then(|| hi - 1)
    };
    // Keep the ordinary single-cursor command allocation/profile.
    if let &[[a, b]] = cursors {
        return Some(vec![(start(t, a.min(b)), exact_end(a, b).unwrap_or_else(|| end(t, a.max(b))))]);
    }
    let mut starts = Vec::with_capacity(cursors.len());
    let mut ends = Vec::with_capacity(cursors.len());
    let mut blocks = vec![(0, 0); cursors.len()];
    for (slot, &[a, b]) in cursors.iter().enumerate() {
        starts.push((a.min(b), slot));
        if let Some(hi) = exact_end(a, b) {
            blocks[slot].1 = hi;
        } else {
            ends.push((a.max(b), slot));
        }
    }
    line_starts(t, &mut starts, |slot, from| blocks[slot].0 = from);
    // Dually, the first end query covers subsequent positions up to LF/EOF.
    ends.sort_unstable();
    let mut i = 0;
    while i < ends.len() {
        let to = end(t, ends[i].0);
        let n = ends[i..].partition_point(|&(pos, _)| pos <= to);
        for &(_, slot) in &ends[i..i + n] {
            blocks[slot].1 = to;
        }
        i += n;
    }
    Some(blocks)
}

pub(super) fn word_targets(
    t: &[u16],
    cursors: &[[usize; 2]],
    left: bool,
    erase: bool,
) -> Option<Vec<usize>> {
    if cursors.iter().any(|&[a, b]| a.max(b) > t.len()) {
        return None;
    }
    let mut targets: Vec<_> = cursors.iter().map(|r| r[1]).collect();
    let mut queries = Vec::new();
    for (slot, &[a, p]) in cursors.iter().enumerate() {
        if !erase || a == p {
            queries.push((p, slot));
        }
    }
    line_queries(t, &mut queries, |from, to, group| {
        let mut i = 0;
        if left {
            while i < group.len() && group[i].0 == from {
                targets[group[i].1] = from.saturating_sub(1);
                i += 1;
            }
        }
        // Rightward at the logical end moves to the following line.
        let n = if left {
            group.len()
        } else {
            group.partition_point(|&(p, _)| p < to)
        };
        if i < n {
            let line = String::from_utf16_lossy(&t[from..to]);
            let mut at = from;
            let mut previous = from;
            for part in line.split_word_bounds() {
                if !part.trim().is_empty() {
                    while i < n
                        && if left {
                            group[i].0 <= at
                        } else {
                            group[i].0 < at
                        }
                    {
                        targets[group[i].1] = if left { previous } else { at };
                        i += 1;
                    }
                    if i == n {
                        break;
                    }
                    previous = at;
                }
                at += part.encode_utf16().count();
            }
            while i < n {
                targets[group[i].1] = if left { previous } else { to };
                i += 1;
            }
        }
        while i < group.len() {
            targets[group[i].1] = (to + 1).min(t.len());
            i += 1;
        }
    });
    Some(targets)
}

// An interior boundary between two ASCII units resets grapheme context.
// LF is already a logical delimiter here (including the CRLF case). Keep
// at least one unit on either side of p when available so either direction
// can resolve a caret inside a cluster. Never cap a cluster by distance.
fn erase_window(t: &[u16], p: usize) -> (usize, usize) {
    let mut from = p;
    while from > 0 && t[from - 1] != 10 {
        from -= 1;
        if from > 0 && t[from - 1] < 128 && t[from] < 128 {
            break;
        }
    }
    let mut to = p;
    while to < t.len() && t[to] != 10 {
        to += 1;
        if to < t.len() && t[to - 1] < 128 && t[to] < 128 {
            break;
        }
    }
    (from, to)
}

pub(super) fn erase_targets(
    t: &[u16],
    cursors: &[[usize; 2]],
    back: bool,
) -> Option<Vec<[usize; 2]>> {
    if cursors.iter().any(|&[a, b]| a.max(b) > t.len()) {
        return None;
    }
    let mut out = Vec::with_capacity(cursors.len());
    let mut queries = Vec::new();
    for (slot, &[anchor, p]) in cursors.iter().enumerate() {
        if anchor != p {
            out.push([anchor.min(p), anchor.max(p)]); // caller scalar-normalizes selections
            continue;
        }
        // Preserve the O(1) ordinary ASCII fast path and exact range direction.
        let index = if back { p.saturating_sub(1) } else { p };
        if (!back || p != 0)
            && t.get(index).is_some_and(|&v| v < 128)
            && (index == 0 || t[index - 1] < 128)
            && t.get(index + 1).is_none_or(|&v| v < 128)
        {
            out.push([index, index + 1]);
        } else {
            out.push([p, p]);
            queries.push((p, slot));
        }
    }
    let mut resolve = |from: usize, to: usize, group: &[(usize, usize)]| {
        let mut i = 0;
        if back {
            while i < group.len() && group[i].0 == from {
                out[group[i].1] = [from, from.saturating_sub(1)];
                i += 1;
            }
        }
        let n = if back {
            group.len()
        } else {
            group.partition_point(|&(p, _)| p < to)
        };
        if i < n {
            let text = String::from_utf16_lossy(&t[from..to]);
            let mut at = from;
            for g in text.graphemes(true) {
                let next = at + g.encode_utf16().count();
                while i < n
                    && if back {
                        group[i].0 <= next
                    } else {
                        group[i].0 < next
                    }
                {
                    let (p, slot) = group[i];
                    out[slot] = if at < p && p < next {
                        if back { [next, at] } else { [at, next] }
                    } else {
                        [p, if back { at } else { next }]
                    };
                    i += 1;
                }
                if i == n {
                    break;
                }
                at = next;
            }
        }
        // Forward at logical end moves across the delimiter, or no-op at EOF.
        for &(_, slot) in &group[n..] {
            out[slot] = [to, (to + 1).min(t.len())];
        }
    };
    if let &[(p, _)] = queries.as_slice() {
        let (from, to) = erase_window(t, p);
        resolve(from, to, &queries);
    } else {
        // Preserve one decode per line for dense multi-caret edits.
        line_queries(t, &mut queries, resolve);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn line_boundary_block_scan_matches_scalar_and_bounds_actual_work() {
        let probes = || LINE_BOUNDARY_PROBES.with(|c| c.replace((0, 0)));
        let logical = || LINE_BOUNDARY_SCANS.with(|c| c.replace((0, 0)));
        for len in 0..=512 {
            let mut text = vec![0x0a00; len];
            // Include no LF plus one LF at every offset, including block seams.
            for match_at in 0..=len {
                if match_at < len { text[match_at] = 10; }
                for (reverse, expected) in [(false, text.iter().position(|&v| v == 10)),
                    (true, text.iter().rposition(|&v| v == 10))] {
                    probes(); logical();
                    let result = if reverse { start(&text, len) } else { end(&text, 0) };
                    let expected_result = if reverse { expected.map_or(0, |i| i + 1) }
                        else { expected.unwrap_or(len) };
                    assert_eq!(result, expected_result);
                    let span = expected.map_or(len, |i| if reverse { len - i } else { i + 1 });
                    let (covered, comparisons) = probes();
                    assert_eq!(logical(), (1, span));
                    assert!((span..=span.saturating_add(LF_BLOCK - 1)).contains(&covered));
                    assert!((covered..=span.saturating_add(LF_BLOCK)).contains(&comparisons));
                    if span <= LF_FIRST || len < 256 || expected.is_none() {
                        assert_eq!((covered, comparisons), (span, span));
                    }
                }
                if match_at < len { text[match_at] = 0x0a00; }
            }
        }
    }


    #[test]
    fn line_edit_blocks_match_old_boundaries_for_all_ranges() {
        // Empty lines, trailing LF, Unicode pairs and malformed retained
        // code units must not change the raw UTF-16 line-boundary policy.
        for t in [vec![], vec![10], vec![10, 10], vec![32, 0xd800, 10, 0xdc00, 10, 10, 0xd83d, 0xde00, 10, 9]] {
            let mut ranges = vec![];
            for a in 0..=t.len() {
                for b in 0..=t.len() {
                    ranges.push([a, b]);
                }
            }
            ranges.reverse();
            ranges.extend_from_within(..);
            let oracle = |&[a, b]: &[usize; 2]| {
                let last = a.max(b);
                let hi = if a != b && t[last - 1] == 10 { last - 1 } else { end(&t, last) };
                (start(&t, a.min(b)), hi)
            };
            let expected: Vec<_> = ranges.iter().map(oracle).collect();
            assert_eq!(line_edit_blocks(&t, &ranges), Some(expected));
            for r in &ranges {
                assert_eq!(line_edit_blocks(&t, &[*r]), Some(vec![oracle(r)]));
            }
            assert_eq!(line_edit_blocks(&t, &[]), Some(vec![]));
            assert_eq!(line_edit_blocks(&t, &[[0, 0], [0, t.len() + 1]]), None);
        }
    }

    #[test]
    fn line_edit_blocks_share_large_line_and_do_not_scan_unrelated_gap() {
        let n = 262_144;
        let t = vec![97; n];
        let cursors: Vec<_> = (0..256).rev().map(|i| [i * 997, i * 997]).collect();
        let count = || LINE_BOUNDARY_SCANS.with(|c| c.replace((0, 0)));
        count();
        let old: Vec<_> = cursors.iter().map(|&[a, b]| (start(&t, a.min(b)), end(&t, a.max(b)))).collect();
        let before = count();
        let blocks = line_edit_blocks(&t, &cursors).unwrap();
        let after = count();
        assert_eq!(old, vec![(0, n); 256]);
        assert_eq!(blocks, old);
        assert_eq!(before, (512, 256 * n));
        assert_eq!(after, (2, n + 255 * 997));
        eprintln!("LINE_EDIT_BOUNDARY_WORK calls {} -> {}, logical UTF-16 span units {} -> {}",
                  before.0, after.0, before.1, after.1);

        let mut t = vec![97, 10];
        t.resize(n, 98);
        t.extend_from_slice(&[10, 99]);
        let blocks = line_edit_blocks(&t, &[[n + 1, n + 1], [0, 0]]).unwrap();
        assert_eq!(blocks, vec![(n + 1, n + 2), (0, 1)]);
        // Only the first/last logical line and their LF sentinels are
        // inspected. The giant unvisited interval is not scanned.
        assert_eq!(count(), (4, 4));

        // A spanning selection's first line may have an enormous suffix
        // and its last line a huge prefix, neither of which is requested.
        // Two identical ranges make this enter the multi-cursor path.
        let mut t = vec![97; n];
        t.push(10);
        t.resize(2 * n + 1, 98);
        let full = [[0, t.len()], [t.len(), 0]];
        let blocks = line_edit_blocks(&t, &full).unwrap();
        assert_eq!(blocks, vec![(0, t.len()); 2]);
        assert_eq!(count(), (2, 0));
        let trailing_lf = [[0, n + 1], [n + 1, 0]];
        let blocks = line_edit_blocks(&t, &trailing_lf).unwrap();
        assert_eq!(blocks, vec![(0, n); 2]);
        assert_eq!(count(), (1, 0)); // known LF boundary, no end scan
    }

    // Exact former per-caret implementations, kept as differential oracles.
    fn old_word(t: &[u16], pos: usize, left: bool) -> usize {
        let from = start(t, pos);
        let to = end(t, pos);
        if left && from == pos {
            return pos.saturating_sub(1);
        }
        if !left && to == pos {
            return (pos + 1).min(t.len());
        }
        let line = String::from_utf16_lossy(&t[from..to]);
        let (mut at, mut previous) = (from, from);
        for part in line.split_word_bounds() {
            if !part.trim().is_empty() {
                if left && at >= pos {
                    break;
                }
                if !left && at > pos {
                    return at;
                }
                previous = at;
            }
            at += part.encode_utf16().count();
        }
        if left { previous } else { to }
    }
    fn old_erase(t: &[u16], a: usize, back: bool) -> [usize; 2] {
        let index = if back { a.saturating_sub(1) } else { a };
        if (!back || a != 0)
            && t.get(index).is_some_and(|&v| v < 128)
            && (index == 0 || t[index - 1] < 128)
            && t.get(index + 1).is_none_or(|&v| v < 128)
        {
            return [index, index + 1];
        }
        let from = start(t, a);
        let to = end(t, a);
        if back && a == from {
            return [a, a.saturating_sub(1)];
        }
        if !back && a == to {
            return [a, (a + 1).min(t.len())];
        }
        let text = String::from_utf16_lossy(&t[from..to]);
        let mut at = from;
        for g in text.graphemes(true) {
            let next = at + g.encode_utf16().count();
            if (back && next >= a) || (!back && next > a) {
                return if at < a && a < next {
                    if back { [next, at] } else { [at, next] }
                } else {
                    [a, if back { at } else { next }]
                };
            }
            at = next;
        }
        [a, a]
    }
    fn check(t: &[u16]) {
        // Reverse, duplicate, selected, newline, EOF, interior surrogate and
        // interior grapheme cursors all included; preserve admission order.
        let mut cursors: Vec<_> = (0..=t.len()).rev().map(|i| [i, i]).collect();
        cursors.extend((0..t.len()).map(|i| [i + 1, i]));
        cursors.extend((0..=t.len()).map(|i| [i, i]));
        for left in [false, true] {
            let expect: Vec<_> = cursors.iter().map(|&[_, p]| old_word(t, p, left)).collect();
            assert_eq!(word_targets(t, &cursors, left, false).unwrap(), expect);
            let expect: Vec<_> = cursors
                .iter()
                .map(|&[a, p]| if a == p { old_word(t, p, left) } else { p })
                .collect();
            assert_eq!(word_targets(t, &cursors, left, true).unwrap(), expect);
            let expect: Vec<_> = cursors
                .iter()
                .map(|&[a, p]| {
                    if a == p {
                        old_erase(t, p, left)
                    } else {
                        [a.min(p), a.max(p)]
                    }
                })
                .collect();
            assert_eq!(erase_targets(t, &cursors, left).unwrap(), expect);
        }
    }
    #[test]
    fn differential_unicode_and_malformed_utf16() {
        for s in [
            "",
            "\n",
            "x",
            "a b",
            "a\n\nb\n",
            "\t a  b! \n漢字 x",
            "e\u{301}z\n👩🏽‍💻 🇦🇺",
            "a\u{200d}b\u{301}\r\n👨‍👩‍👧",
        ] {
            check(&s.encode_utf16().collect::<Vec<_>>());
        }
        check(&[0xd800, 97, 10, 0xdc00, 0xd83d, 0xde00, 10]);
        let alphabet = [97, 32, 10, 0x301, 0xd800, 0xdc00, 0x200d];
        for mut x in 0usize..7usize.pow(4) {
            let mut t = [0; 4];
            for v in &mut t {
                *v = alphabet[x % 7];
                x /= 7;
            }
            check(&t);
        }
        assert!(word_targets(&[], &[[1, 0]], true, false).is_none());
        assert!(erase_targets(&[], &[[0, 1]], true).is_none());
    }
    #[test]
    fn local_erase_matches_full_line_at_every_caret() {
        for sample in [
            "ab👨‍👩‍👧cd é🇦🇺🇳🇿xy", "ab\u{600}cde\r\nfg", "abक्‍षcd", "a\n\nb",
        ] {
            let mut t: Vec<_> = sample.encode_utf16().collect();
            t.extend([97, 98, 0xd800, 99, 100, 0xdc00, 10]);
            for p in 0..=t.len() {
                for back in [false, true] {
                    assert_eq!(erase_targets(&t, &[[p, p]], back).unwrap(), [old_erase(&t, p, back)]);
                }
            }
        }
        let mut t = vec![97; 2_000_000];
        t[1_000_000] = 0x301;
        assert_eq!(erase_window(&t, 1_000_000), (999_999, 1_000_002));
        for back in [false, true] {
            assert_eq!(erase_targets(&t, &[[1_000_000; 2]], back).unwrap(),
                [if back { [1_000_001, 999_999] } else { [999_999, 1_000_001] }]);
        }
    }
    #[test]
    fn giant_line_single_decoding_group() {
        let t: Vec<u16> = "word😀 e\u{301} ".repeat(12_000).encode_utf16().collect();
        let cursors: Vec<_> = (0..1000)
            .rev()
            .map(|i| [i * 100 + 4, i * 100 + 4])
            .collect();
        let mut queries: Vec<_> = cursors
            .iter()
            .enumerate()
            .map(|(slot, r)| (r[1], slot))
            .collect();
        let mut groups = 0;
        let mut members = 0;
        line_queries(&t, &mut queries, |from, to, g| {
            assert_eq!((from, to), (0, t.len()));
            groups += 1;
            members += g.len();
        });
        assert_eq!((groups, members), (1, 1000));
        for left in [false, true] {
            let new = word_targets(&t, &cursors, left, false).unwrap();
            let erase = erase_targets(&t, &cursors, left).unwrap();
            for i in [0, 1, 123, 499, 999] {
                assert_eq!(new[i], old_word(&t, cursors[i][1], left));
                assert_eq!(erase[i], old_erase(&t, cursors[i][1], left));
            }
        }
    }
    #[test]
    #[ignore = "manual performance receipt; not a timing-dependent regression"]
    fn measure_old_and_batched_unicode_carets() {
        use std::{hint::black_box, time::Instant};
        let t: Vec<u16> = "word😀 e\u{301} ".repeat(6554).encode_utf16().collect();
        let cursors: Vec<_> = (0..256).rev().map(|i| [i * 250 + 4, i * 250 + 4]).collect();
        for left in [false, true] {
            let now = Instant::now();
            let old: Vec<_> = cursors
                .iter()
                .map(|r| old_word(black_box(&t), r[1], left))
                .collect();
            let old_word_time = now.elapsed();
            let now = Instant::now();
            let new = word_targets(black_box(&t), black_box(&cursors), left, false).unwrap();
            let new_word_time = now.elapsed();
            assert_eq!(old, new);
            let now = Instant::now();
            let old: Vec<_> = cursors
                .iter()
                .map(|r| old_erase(black_box(&t), r[1], left))
                .collect();
            let old_erase_time = now.elapsed();
            let now = Instant::now();
            let new = erase_targets(black_box(&t), black_box(&cursors), left).unwrap();
            let new_erase_time = now.elapsed();
            assert_eq!(old, new);
            eprintln!(
                "caret-count={} UTF16-units={} left={} word-old-us={} word-batch-us={} erase-old-us={} erase-batch-us={}",
                cursors.len(),
                t.len(),
                left,
                old_word_time.as_micros(),
                new_word_time.as_micros(),
                old_erase_time.as_micros(),
                new_erase_time.as_micros()
            );
        }
    }
}
