//! Smart Return works on the already-loaded UTF-16 logical buffer only.
//! No whole-document copy or unbounded scan of a giant line.
const MAX_LINE_LOOKBACK: usize = 4096;
pub(super) const MAX_BATCH_WORK: usize = 4 * 1024 * 1024;
pub(super) const MAX_BATCH_OUTPUT: usize = 8 * 1024 * 1024;
const NL: u16 = 10;
const SPACE: u16 = 32;
const TAB: u16 = 9;

fn pair(left: u16, right: u16) -> bool {
    matches!((left, right), (40, 41) | (91, 93) | (123, 125))
}

/// Appends a single insertion and returns its UTF-16 middle-caret offset
/// and bounded scan work. Selection replacement never expands a pair.
pub(super) fn append(source: &[u16], start: usize, end: usize, out: &mut Vec<u16>)
    -> Option<(usize, usize)>
{
    if start > end || end > source.len() {
        return None;
    }
    let from = start.saturating_sub(MAX_LINE_LOOKBACK);
    let before = source.get(from..start)?;
    let leading = match before.iter().rposition(|&c| c == NL) {
        Some(i) => &before[i + 1..],
        None if from == 0 => before,
        None => {
            // Long line: the start is outside the bounded window. Do not
            // fabricate indentation or inspect any unloaded previous page.
            out.push(NL);
            return Some((1, before.len()));
        }
    };
    // rposition stops at the first preceding LF. Charging the whole
    // window silently disabled indentation for batches of short lines.
    let scanned = leading.len() + usize::from(leading.len() < before.len());
    let indent = &leading[..leading.iter().take_while(|&&c| c == SPACE || c == TAB).count()];
    let work = scanned + indent.len() + usize::from(indent.len() < leading.len());
    let paired = start == end && start > 0 && source.get(start)
        .is_some_and(|&right| pair(source[start - 1], right));
    // Existing manual indent uses a tab; four spaces is the existing
    // unindent width. If the current line is space-indented, stay space-
    // indented. Preserve the exact existing prefix, including mixed tabs.
    let extra: &[u16] = if indent.last() == Some(&SPACE) { &[SPACE; 4] } else { &[TAB] };
    let offset = out.len();
    out.push(NL);
    out.extend_from_slice(indent);
    if paired {
        out.extend_from_slice(extra);
        let caret = out.len() - offset;
        out.push(NL);
        out.extend_from_slice(indent);
        Some((caret, work))
    } else {
        Some((out.len() - offset, work))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn insertion(s: &str, start: usize, end: usize) -> (String, usize) {
        let source: Vec<_> = s.encode_utf16().collect();
        let mut out = vec![];
        let (caret, work) = append(&source, start, end, &mut out).unwrap();
        assert!(work <= MAX_LINE_LOOKBACK * 2);
        (String::from_utf16(&out).unwrap(), caret)
    }
    #[test]
    fn lookback_charges_only_visited_units() {
        let mut source = vec![120; MAX_LINE_LOOKBACK];
        source.extend_from_slice(&[NL, TAB, 91, 93]);
        let p = source.len() - 1;
        // Reverse scan sees '[', TAB, LF. Indent scan sees TAB, '['.
        assert_eq!(append(&source, p, p, &mut vec![]), Some((3, 5)));
        assert_eq!(append(&source, 0, 0, &mut vec![]), Some((1, 0)));
    }
    #[test]
    fn exact_indent_and_bracket_middle_caret() {
        assert_eq!(insertion("    {}", 5, 5), ("\n        \n    ".into(), 9));
        assert_eq!(insertion("\t[]", 2, 2), ("\n\t\t\n\t".into(), 3));
        assert_eq!(insertion("()", 1, 1), ("\n\t\n".into(), 2));
        assert_eq!(insertion("\t  (x)", 5, 5), ("\n\t  ".into(), 4));
        assert_eq!(insertion("\t  {}", 4, 4), ("\n\t      \n\t  ".into(), 8));
    }
    #[test]
    fn ordinary_selection_quotes_unicode_and_page_edge() {
        assert_eq!(insertion("    x", 5, 5), ("\n    ".into(), 5));
        assert_eq!(insertion("    \"\"", 5, 5), ("\n    ".into(), 5));
        assert_eq!(insertion("    {}", 5, 6), ("\n    ".into(), 5));
        assert_eq!(insertion("\t😀{}", 4, 4), ("\n\t\t\n\t".into(), 3));
        assert_eq!(insertion("    text", 2, 2), ("\n  ".into(), 3));
        assert_eq!(insertion("}", 0, 0), ("\n".into(), 1));
        let huge = format!("    {}{{}}", "x".repeat(MAX_LINE_LOOKBACK));
        let caret = huge.len() - 1;
        assert_eq!(insertion(&huge, caret, caret), ("\n".into(), 1));
    }
}
