/// A single contiguous UTF-16 edit, compatible with Qt cursor offsets.
#[derive(Debug, PartialEq, Eq)]
pub struct Delta {
    pub offset: usize,
    pub removed: usize,
    pub inserted: Vec<u16>,
}
fn low(c: u16) -> bool {
    (0xdc00..=0xdfff).contains(&c)
}
pub fn diff(old: &[u16], new: &[u16]) -> Delta {
    let mut prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if prefix > 0
        && (old.get(prefix).is_some_and(|&c| low(c)) || new.get(prefix).is_some_and(|&c| low(c)))
    {
        prefix -= 1;
    }
    let mut suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    if suffix > 0 && (low(old[old.len() - suffix]) || low(new[new.len() - suffix])) {
        suffix -= 1;
    }
    Delta {
        offset: prefix,
        removed: old.len() - prefix - suffix,
        inserted: new[prefix..new.len() - suffix].to_vec(),
    }
}
pub fn apply(text: &mut Vec<u16>, delta: Delta) -> bool {
    let Some(end) = delta.offset.checked_add(delta.removed) else {
        return false;
    };
    if end > text.len()
        || text.get(delta.offset).is_some_and(|&c| low(c))
        || text.get(end).is_some_and(|&c| low(c))
    {
        return false;
    }
    text.splice(delta.offset..end, delta.inserted);
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_delta_roundtrip() {
        for a in ["", "abc", "😀", "😃x", "a😀b", "日本語", "a\n"] {
            for b in ["", "abc", "😃", "😀x", "a😃b", "日本語", "a\n"] {
                let mut old: Vec<_> = a.encode_utf16().collect();
                let new: Vec<_> = b.encode_utf16().collect();
                assert!(apply(
                    &mut old,
                    diff(&a.encode_utf16().collect::<Vec<_>>(), &new)
                ));
                assert_eq!(old, new);
            }
        }
    }
    #[test]
    fn rejects_invalid_ranges() {
        let mut text: Vec<_> = "😀".encode_utf16().collect();
        assert!(!apply(
            &mut text,
            Delta {
                offset: 1,
                removed: 1,
                inserted: vec![]
            }
        ));
        assert!(!apply(
            &mut text,
            Delta {
                offset: usize::MAX,
                removed: 2,
                inserted: vec![]
            }
        ));
    }
}
