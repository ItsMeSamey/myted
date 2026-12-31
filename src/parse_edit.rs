//! Coordinates for a contiguous tree-sitter edit. The diff already proves
//! the bytes before `start` are identical in both documents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Coordinate {
    pub(crate) row: usize,
    // Tree-sitter columns count UTF-8 bytes, not Unicode scalars or UTF-16 units.
    pub(crate) column: usize,
}

// Both highlighting engines compare consecutive viewport snapshots. Skip
// equal chunks with slice equality before locating the exact mismatch.
pub(super) fn common_edges(old: &str, new: &str) -> (usize, usize) {
    const STEP: usize = 512;
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let limit = a.len().min(b.len());
    let mut start = 0;
    while limit - start >= STEP && a[start..start+STEP] == b[start..start+STEP] {
        start += STEP;
    }
    start += a[start..].iter().zip(&b[start..]).take_while(|(x,y)| x == y).count();
    while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
        start -= 1;
    }
    let mut suffix = 0;
    while limit - start - suffix >= STEP &&
        a[a.len()-suffix-STEP..a.len()-suffix] == b[b.len()-suffix-STEP..b.len()-suffix] {
        suffix += STEP;
    }
    suffix += a[start..a.len()-suffix].iter().rev().zip(b[start..b.len()-suffix].iter().rev())
        .take_while(|(x,y)| x == y).count();
    while !old.is_char_boundary(a.len()-suffix) || !new.is_char_boundary(b.len()-suffix) {
        suffix -= 1;
    }
    (start, suffix)
}

fn advance(mut point: Coordinate, bytes: &[u8]) -> Coordinate {
    let lines = memchr::memchr_iter(b'\n', bytes).count();
    if lines == 0 {
        // No need to rescan a long line backwards to rediscover its length.
        point.column += bytes.len();
    } else {
        point.row += lines;
        let last_newline = memchr::memrchr(b'\n', bytes).unwrap();
        point.column = bytes.len() - last_newline - 1;
    }
    point
}

/// Preconditions: old[..start] == new[..start], start <= old_end/new_end,
/// and the ends are valid byte offsets (the caller's UTF-8 diff establishes
/// these). The common prefix is counted once, rather than once per endpoint.
pub(crate) fn edit_positions(
    old: &[u8],
    new: &[u8],
    start: usize,
    old_end: usize,
    new_end: usize,
) -> [Coordinate; 3] {
    let at = advance(Coordinate::default(), &old[..start]);
    [
        at,
        advance(at, &old[start..old_end]),
        advance(at, &new[start..new_end]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    // Exact previous production algorithm, including LF-only line semantics.
    fn prior_point(s: &[u8], n: usize) -> Coordinate {
        let prefix = &s[..n];
        Coordinate {
            row: prefix.iter().filter(|&&c| c == b'\n').count(),
            column: prefix.iter().rev().take_while(|&&c| c != b'\n').count(),
        }
    }

    fn assert_matches(old: &str, new: &str, start: usize, old_end: usize, new_end: usize) {
        assert_eq!(&old.as_bytes()[..start], &new.as_bytes()[..start]);
        assert!(old.is_char_boundary(start) && new.is_char_boundary(start));
        assert!(old.is_char_boundary(old_end) && new.is_char_boundary(new_end));
        let expected = [
            prior_point(old.as_bytes(), start),
            prior_point(old.as_bytes(), old_end),
            prior_point(new.as_bytes(), new_end),
        ];
        assert_eq!(
            edit_positions(old.as_bytes(), new.as_bytes(), start, old_end, new_end),
            expected,
            "old={old:?} new={new:?} start={start} ends={old_end}/{new_end}"
        );
    }

    #[test]
    fn exhaustive_contiguous_edits_match_previous_coordinates() {
        let pieces = [
            "", "a", "\n", "\r\n", "a\nb", "😀", "é日Σ", "\n\n", "\r", "x\n😀",
        ];
        // 10^4 contiguous edits, including empty, insertion, deletion,
        // replacement, start/end, CRLF, and multi-byte input.
        for prefix in pieces {
            for removed in pieces {
                for inserted in pieces {
                    for suffix in pieces {
                        let old = [prefix, removed, suffix].concat();
                        let new = [prefix, inserted, suffix].concat();
                        assert_matches(
                            &old, &new, prefix.len(),
                            prefix.len() + removed.len(), prefix.len() + inserted.len(),
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn exact_utf8_diff_boundaries_and_lf_only_rows() {
        let docs = [
            "",
            "a\r\nb\rc\n",
            "😀éΣの日\nline",
            "😀😃😄",
            "a\u{2028}b\u{2029}c\n",
            "\nfirst\nlast",
            "no-newline",
        ];
        // Reproduce the caller's minimal character-aligned diff and verify
        // the coordinates, especially a byte prefix cutting inside a scalar.
        for old in docs {
            for new in docs {
                let a = old.as_bytes();
                let b = new.as_bytes();
                let mut start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
                while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
                    start -= 1;
                }
                let mut suffix = a[start..].iter().rev().zip(b[start..].iter().rev())
                    .take_while(|(x, y)| x == y).count();
                while !old.is_char_boundary(a.len() - suffix) || !new.is_char_boundary(b.len() - suffix) {
                    suffix -= 1;
                }
                assert_eq!(common_edges(old, new), (start, suffix));
                assert_matches(old, new, start, a.len() - suffix, b.len() - suffix);
            }
        }
    }

    #[test]
    fn common_edges_cross_chunk_and_scalar_boundaries() {
        for n in [511, 512, 513, 1023, 1024, 1025, 32768] {
            let pad = "x".repeat(n);
            let old = format!("{pad}😀{pad}");
            let new = format!("{pad}😃{pad}");
            assert_eq!(common_edges(&old, &new), (n,n));
            assert_eq!(common_edges(&old, &old), (old.len(),0));
            assert_eq!(common_edges(&old, &pad), (n,0));
            assert_eq!(common_edges(&old, &format!("{pad}é{pad}")), (n,n));
        }
    }
    #[test]
    fn large_prefix_with_and_without_newlines_matches_previous_coordinates() {
        for prefix in ["x".repeat(1_000_000), "x😀\r\n".repeat(200_000)] {
            let old = format!("{prefix}old\n😀suffix");
            let new = format!("{prefix}new\r\n日suffix");
            assert_matches(&old, &new, prefix.len(), prefix.len() + "old\n😀".len(), prefix.len() + "new\r\n日".len());
        }
    }
}
