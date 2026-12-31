//! Qt paints the visible selections and supplies layout-aware positions. These
//! operations maintain ordered UTF-16 ranges without a live QTextCursor per hit.
use std::collections::HashSet;

type Range = [i32; 2];
fn toggle(ranges: &mut [Range], point: i32) -> usize {
    let len = ranges.len();
    if let Some(index) = ranges
        .iter()
        .position(|&[a, b]| (a.min(b)..=a.max(b)).contains(&point))
    {
        if len == 1 {
            return 1;
        }
        ranges.copy_within(index + 1.., index);
        return len - 1;
    }
    len + 1
}
fn unique(ranges: &mut [Range]) -> usize {
    // Vertical additions and motion across ordered search hits often keep
    // the ranges monotone. Equal ranges are then adjacent, so preserve
    // the first (primary) without allocating a hash table on each key.
    if ranges.len() < 2 {
        return ranges.len();
    }
    if ranges.is_sorted() || ranges.is_sorted_by(|a, b| a >= b) {
        let mut n = 1;
        for i in 1..ranges.len() {
            if ranges[i] != ranges[n - 1] {
                if i != n {
                    ranges[n] = ranges[i];
                }
                n += 1;
            }
        }
        return n;
    }
    let mut seen = HashSet::with_capacity(ranges.len());
    let mut n = 0;
    for i in 0..ranges.len() {
        if seen.insert(ranges[i]) {
            ranges[n] = ranges[i];
            n += 1
        }
    }
    n
}
#[unsafe(no_mangle)]
unsafe extern "C" fn cursor_toggle(p: *mut Range, n: usize, point: i32) -> usize {
    toggle(unsafe { std::slice::from_raw_parts_mut(p, n) }, point)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn cursor_unique(p: *mut Range, n: usize) -> usize {
    unique(unsafe { std::slice::from_raw_parts_mut(p, n) })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn cursor_edge(p: *const Range, n: usize, down: bool) -> usize {
    let ranges = unsafe { std::slice::from_raw_parts(p, n) };
    ranges
        .iter()
        .enumerate()
        .max_by_key(|(_, r)| if down { r[1] } else { r[1].saturating_neg() })
        .map_or(0, |(i, _)| i)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn cursor_adjust(p: *mut Range, n: usize, start: i32, removed: i32, added: i32) {
    for v in unsafe { std::slice::from_raw_parts_mut(p, n) }
        .iter_mut()
        .flatten()
    {
        if *v >= start {
            *v = (*v)
                .max(start.saturating_add(removed))
                .saturating_sub(removed)
                .saturating_add(added)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn movement_keeps_primary_direction_and_first_occurrence() {
        let choices = [[0, 0], [0, 2], [2, 0], [2, 2], [5, 5]];
        for len in 0..=6 {
            for mut key in 0..choices.len().pow(len) {
                let mut ranges = Vec::new();
                let mut expected = Vec::new();
                for _ in 0..len {
                    let r = choices[key % choices.len()];
                    key /= choices.len();
                    ranges.push(r);
                    if !expected.contains(&r) {
                        expected.push(r);
                    }
                }
                let n = unique(&mut ranges);
                assert_eq!(ranges[..n], expected);
            }
        }
    }

    #[test]
    fn reversed_and_coincident() {
        let mut r = [[5, 2], [1, 1], [1, 1], [7, 8]];
        assert_eq!(unique(&mut r), 3);
        assert_eq!(toggle(&mut r[..3], 3), 2);
        assert_eq!(&r[..2], &[[1, 1], [7, 8]]);
        assert_eq!(toggle(&mut r[..2], 9), 3);
    }
}
