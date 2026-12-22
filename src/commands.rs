//! Logical text operations use UTF-16 offsets. Qt handles visual rows and bidi layout.
use serde_json::{Value, json};
use std::{collections::BTreeSet, ffi::c_char};
use unicode_segmentation::UnicodeSegmentation;

fn start(t: &[u16], p: usize) -> usize {
    t[..p].iter().rposition(|&v| v == 10).map_or(0, |i| i + 1)
}
fn end(t: &[u16], p: usize) -> usize {
    t[p..]
        .iter()
        .position(|&v| v == 10)
        .map_or(t.len(), |i| p + i)
}
fn line(t: &[u16], a: usize, b: usize) -> [usize; 2] {
    let last = if b > a && t[b - 1] == 10 {
        b
    } else {
        (end(t, b) + 1).min(t.len())
    };
    [start(t, a), last]
}
fn word(t: &[u16], pos: usize, left: bool) -> Option<usize> {
    let from = start(t, pos);
    let to = end(t, pos);
    if left && from == pos {
        return Some(pos.saturating_sub(1));
    }
    if !left && to == pos {
        return Some((pos + 1).min(t.len()));
    }
    let line = String::from_utf16(&t[from..to]).ok()?;
    let mut at = from;
    let mut previous = from;
    for part in line.split_word_bounds() {
        if !part.trim().is_empty() {
            if left && at >= pos {
                break;
            }
            if !left && at > pos {
                return Some(at);
            }
            previous = at;
        }
        at += part.encode_utf16().count();
    }
    Some(if left { previous } else { to })
}
fn add_next(t: &[u16], cursors: &[[usize; 2]]) -> Option<Value> {
    let &[a, b] = cursors.first()?;
    let needle = t.get(a.min(b)..a.max(b))?;
    if needle.is_empty() {
        return None;
    }
    let &[x, y] = cursors.last()?;
    let from = x.max(y).min(t.len());
    let mut ranges = cursors.to_vec();
    let used: BTreeSet<_> = cursors.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
    if let Some(range) = (from..t.len())
        .chain(0..from)
        .filter(|&i| t[i..].starts_with(needle))
        .map(|i| [i, i + needle.len()])
        .find(|r| !used.contains(r))
    {
        ranges.push(range);
    }
    Some(json!({"ranges":ranges}))
}
fn command(t: &[u16], cursors: &[[usize; 2]], op: &str) -> Option<Value> {
    if op == "next" {
        return add_next(t, cursors);
    }
    let mut ranges = vec![];
    let mut parts = vec![];
    let mut seen = BTreeSet::new();
    let lines = op == "clipboard" && cursors.iter().all(|[a, b]| a == b);
    for &[anchor, pos] in cursors {
        let (a, b) = (anchor.min(pos), anchor.max(pos));
        if b > t.len() {
            return None;
        }
        match op {
            "wordLeft" | "wordRight" | "extendLeft" | "extendRight" | "eraseLeft"
            | "eraseRight" => {
                let range = if op.starts_with("erase") && a != b {
                    [a, b]
                } else {
                    let target = word(t, pos, op.ends_with("Left"))?;
                    [
                        if op.starts_with("word") {
                            target
                        } else {
                            anchor
                        },
                        target,
                    ]
                };
                if seen.insert(range) {
                    ranges.push(range)
                }
            }
            "line" => ranges.push(line(t, a, b)),
            "split" => {
                let mut p = a;
                loop {
                    let q = end(t, p).min(b);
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
                if a == b {
                    let q = end(t, b);
                    if seen.insert([q, q]) {
                        parts.push((
                            q,
                            format!("\n{}", String::from_utf16_lossy(&t[start(t, a)..q])),
                        ))
                    }
                } else {
                    parts.push((b, String::from_utf16_lossy(&t[a..b])))
                }
            }
            "clipboard" => {
                if lines {
                    let [mut from, to] = line(t, a, b);
                    if !seen.insert([from, to]) {
                        continue;
                    }
                    let mut part = String::from_utf16_lossy(&t[from..to]);
                    if end(t, b) == t.len() {
                        part.push('\n');
                        from = from.saturating_sub(1)
                    }
                    parts.push((a, part));
                    ranges.push([from, to]);
                } else if a != b {
                    parts.push((a, String::from_utf16_lossy(&t[a..b])));
                    ranges.push([a, b]);
                }
            }
            "unindent" => {
                let p = start(t, a);
                let n = if t.get(p) == Some(&9) {
                    1
                } else {
                    t[p..].iter().take(4).take_while(|&&c| c == 32).count()
                };
                if seen.insert([p, p + n]) {
                    ranges.push([p, p + n]);
                }
            }
            "backspace" | "delete" => {
                if a != b {
                    ranges.push([a, b]);
                    continue;
                }
                let back = op == "backspace";
                // ASCII interior is always a grapheme boundary.
                let index = if back { a.saturating_sub(1) } else { a };
                if (!back || a != 0)
                    && t.get(index).is_some_and(|&v| v < 128)
                    && (index == 0 || t[index - 1] < 128)
                    && t.get(index + 1).is_none_or(|&v| v < 128)
                {
                    ranges.push([index, index + 1]);
                    continue;
                }
                let from = start(t, a);
                let to = end(t, a);
                let other = if back && a == from {
                    a.saturating_sub(1)
                } else if !back && a == to {
                    (a + 1).min(t.len())
                } else {
                    let text = String::from_utf16(&t[from..to]).ok()?;
                    let mut at = from;
                    let mut boundary = a;
                    for g in text.graphemes(true) {
                        let next = at + g.encode_utf16().count();
                        if (back && next >= a) || (!back && next > a) {
                            boundary = if back { at } else { next };
                            break;
                        }
                        at = next;
                    }
                    boundary
                };
                ranges.push([a, other])
            }
            _ => return None,
        }
    }
    parts.sort_by_key(|p| p.0);
    if op == "duplicate" {
        return Some(json!({"insert":parts}));
    }
    let text = parts
        .into_iter()
        .map(|p| p.1)
        .collect::<Vec<_>>()
        .join(if lines { "" } else { "\n" });
    Some(json!({"ranges":ranges,"text":text}))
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
