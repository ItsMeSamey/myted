// Borrow the UTF-16 history on the UI thread. Only matching result words
// and the (small) query need UTF-8 storage.
use std::cmp::Ordering;

fn scalar_at(s: &[u16], i: usize) -> (char, usize) {
    let h = s[i];
    if (0xd800..=0xdbff).contains(&h) {
        if let Some(&l) = s.get(i + 1).filter(|l| (0xdc00..=0xdfff).contains(*l)) {
            let n = 0x10000 + ((u32::from(h) - 0xd800) << 10) + (u32::from(l) - 0xdc00);
            return (char::from_u32(n).unwrap(), i + 2);
        }
    }
    (
        char::from_u32(u32::from(h)).unwrap_or(char::REPLACEMENT_CHARACTER),
        i + 1,
    )
}

fn scalar_before(s: &[u16], i: usize) -> (char, usize) {
    let mut j = i - 1;
    if j > 0 && (0xdc00..=0xdfff).contains(&s[j]) && (0xd800..=0xdbff).contains(&s[j - 1]) {
        j -= 1;
    }
    (scalar_at(s, j).0, j)
}

// Word spans contain only complete valid scalars. At their first unequal code
// unit both are trail units or neither is. Rank leads after the BMP to obtain
// the Unicode scalar ordering used by Rust's UTF-8 str comparison.
fn word_cmp(a: &[u16], b: &[u16]) -> Ordering {
    let rank = |u: u16| {
        u32::from(u)
            + if (0xd800..=0xdbff).contains(&u) {
                0x2800
            } else {
                0
            }
    };
    for (&x, &y) in a.iter().zip(b) {
        if x != y {
            return rank(x).cmp(&rank(y));
        }
    }
    a.len().cmp(&b.len())
}

// Rust str::to_lowercase applies contextual Final_Sigma in addition to the
// scalar lowercase mapping. Its Cased and Case_Ignorable tables are private.
// Delegate those rare context classifications to the same std Unicode data
// via a tiny context probe, cached without storing whole words.
struct SigmaClasses {
    entries: [(char, Option<bool>); 16],
    len: usize,
    next: usize,
}
impl SigmaClasses {
    fn new() -> Self {
        Self {
            entries: [('\0', None); 16],
            len: 0,
            next: 0,
        }
    }

    fn class(&mut self, c: char) -> Option<bool> {
        // None means ignorable; Some(true) means cased.
        if c.is_ascii() {
            return Some(c.is_ascii_alphabetic());
        }
        if matches!(c, 'Σ' | 'σ' | 'ς') {
            return Some(true);
        }
        if let Some(e) = self.entries[..self.len].iter().find(|e| e.0 == c) {
            return e.1;
        }
        let mut input = [0u8; 16];
        let mut raw = [0u8; 4];
        let b = c.encode_utf8(&mut raw).as_bytes();
        let n = b.len();
        // A<c>Σ\0<c>Σ: NUL is neither cased nor case-ignorable. Only the
        // first sigma has an earlier cased sentinel. Different lowercase
        // endings therefore mean that c is case-ignorable.
        input[0] = b'A';
        input[1..1 + n].copy_from_slice(b);
        input[1 + n..3 + n].copy_from_slice("Σ".as_bytes());
        input[4 + n..4 + 2 * n].copy_from_slice(b);
        input[4 + 2 * n..6 + 2 * n].copy_from_slice("Σ".as_bytes());
        let lower = std::str::from_utf8(&input[..6 + 2 * n])
            .unwrap()
            .to_lowercase();
        let (a, b) = lower.split_once('\0').unwrap();
        let a = a.ends_with('ς');
        let b = b.ends_with('ς');
        let class = if a != b { None } else { Some(a) };
        self.entries[self.next] = (c, class);
        self.next = (self.next + 1) % self.entries.len();
        self.len = (self.len + 1).min(self.entries.len());
        class
    }

    fn lower_sigma(&mut self, word: &[u16], at: usize, after: usize) -> char {
        let mut left = at;
        let mut preceding = false;
        while left > 0 {
            let (c, j) = scalar_before(word, left);
            left = j;
            if let Some(cased) = self.class(c) {
                preceding = cased;
                break;
            }
        }
        if !preceding {
            return 'σ';
        }
        let mut right = after;
        while right < word.len() {
            let (c, j) = scalar_at(word, right);
            right = j;
            if let Some(cased) = self.class(c) {
                return if cased { 'σ' } else { 'ς' };
            }
        }
        'ς'
    }
}

fn lower_prefix(word: &[u16], lower: &str, sigma: &mut SigmaClasses) -> bool {
    let mut expected = lower.chars();
    let mut next = expected.next();
    let mut i = 0;
    if next.is_none() {
        return true;
    }
    while i < word.len() {
        let start = i;
        let (c, end) = scalar_at(word, i);
        i = end;
        if c == 'Σ' {
            if next != Some(sigma.lower_sigma(word, start, end)) {
                return false;
            }
            next = expected.next();
        } else {
            for lc in c.to_lowercase() {
                if next != Some(lc) {
                    return false;
                }
                next = expected.next();
                if next.is_none() {
                    return true;
                }
            }
        }
        if next.is_none() {
            return true;
        }
    }
    false
}

pub fn suggestions(text: &[u16], prefix: &[u16]) -> Vec<String> {
    let prefix = String::from_utf16_lossy(prefix);
    let prefix_len = prefix.chars().count();
    if prefix_len < 2 {
        return vec![];
    }
    let lower = prefix.to_lowercase();
    let lower_ascii = lower.is_ascii();
    let mut sigma = SigmaClasses::new();
    let mut selected: Vec<&[u16]> = Vec::with_capacity(12);
    let mut i = 0;
    while i < text.len() {
        let start = i;
        let mut count = 0usize;
        let mut ascii = true;
        while i < text.len() {
            let u = text[i];
            if u < 128 {
                let b = u as u8;
                if !b.is_ascii_alphanumeric() && b != b'_' {
                    break;
                }
                count += 1;
                i += 1;
                continue;
            }
            let (c, end) = scalar_at(text, i);
            if !c.is_alphanumeric() && c != '_' {
                break;
            }
            count += 1;
            ascii = false;
            i = end;
        }
        let word = &text[start..i];
        if i < text.len() {
            i = if text[i] < 128 {
                i + 1
            } else {
                scalar_at(text, i).1
            };
        }
        if count <= prefix_len {
            continue;
        }
        if selected.len() == 12 && word_cmp(word, selected[11]) != Ordering::Less {
            continue;
        }
        let matches = if ascii && lower_ascii {
            word.get(..lower.len()).is_some_and(|p| {
                p.iter()
                    .zip(lower.as_bytes())
                    .all(|(&a, &b)| (a as u8).eq_ignore_ascii_case(&b))
            })
        } else {
            lower_prefix(word, &lower, &mut sigma)
        };
        if !matches {
            continue;
        }
        if let Err(j) = selected.binary_search_by(|old| word_cmp(old, word)) {
            if selected.len() == 12 {
                selected.pop();
            }
            selected.insert(j, word);
        }
    }
    selected.into_iter().map(String::from_utf16_lossy).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(text: &str, prefix: &str) {
        let t = text.encode_utf16().collect::<Vec<_>>();
        let p = prefix.encode_utf16().collect::<Vec<_>>();
        assert_eq!(
            suggestions(&t, &p),
            crate::suggestions(text, prefix),
            "prefix={prefix:?}"
        );
    }

    #[test]
    fn completion_utf16_matches_oracle() {
        let words = "AB_zero ab_a ab_A ab_a ab_b ab_c ab_d ab_e ab_f ab_g ab_h ab_i ab_j ab_k ab_l ab_m ab_n ab_o ab_p ab\u{ff21} ab\u{10400} ab\u{10000} ab_2 αΣ2 αΣ_ αΣʰ αΣʰβ αΣβ αΣᵃ αΣᵃβ αΣ\u{0345} αΣ\u{0345}β aʰΣ2 aʰΣβ aʰΣʰ İbis İbıs ibis Ibis Kelvin kelvin KELVIN 𐐀aTest 𐐨atest";
        for p in [
            "ab", "AB", "a", "αΣ", "ασ", "ας", "aʰΣ", "aʰσ", "aʰς", "İb", "ib", "Ke", "ke", "𐐀a",
            "𐐨a",
        ] {
            check(words, p);
        }
        check("ab\u{10400} ab\u{ff21} ab\u{10000} ab\u{ff3a}", "ab");
        check("abFirst\0abAfterNull abLast", "ab");
        let mut doc = String::new();
        let chars = [
            'a', 'A', 'Σ', 'σ', 'ς', 'β', 'α', 'ʰ', 'ᵃ', '\u{0345}', 'İ', 'K', '𐐀', '𐐨',
            '\u{ff21}', '3', '_', ' ', '.',
        ];
        let mut state = 0xf3149a2du32;
        let mut prefixes = Vec::new();
        for _ in 0..1500 {
            let mut word = String::new();
            for _ in 0..8 {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                word.push(chars[(state as usize >> 16) % chars.len()]);
            }
            prefixes.push(word.chars().take(3).collect::<String>());
            doc.push_str(&word);
            doc.push(' ');
        }
        for p in prefixes.iter().take(100) {
            check(&doc, p);
        }
        let bad = [97, 98, 120, 0xd800, 97, 98, 121];
        assert_eq!(suggestions(&bad, &[97, 98]), vec!["abx", "aby"]);
    }

    #[test]
    #[ignore = "timing benchmark; run in a release build with --ignored --nocapture"]
    fn benchmark_utf16_completion() {
        use std::{hint::black_box, time::Instant};
        for (name, chunk, prefix) in [
            ("ASCII-full", "ab21 ab00 ab01 ab02 ab03 ab04 ab05 ab06 ab07 ab08 ab09 ab10 ab11 ab12 ab13 ab14 ab15 ab16 ab17 ab18 ab19 a Zebra alpha_foo ab00 ab01 ab02 ab03
", "ab"),
            (
                "ASCII",
                "fn main() { alpha_foo alpha_bar beta_delta abc_zebra a variable and another lexical_identifier; }\n",
                "al",
            ),
            (
                "Mixed",
                "fn main() { alpha_foo alpha_bar αΣʰβ αΣ2 Ελληνικά naïve Züricher 𐐀aTest Kelvin ﬁnal; }\n",
                "al",
            ),
            (
                "Mixed-sigma",
                "fn main() { alpha_foo αΣʰβ αΣ2 αΣʰ αΣ_ αΣᵃβ Ελληνικά naïve 𐐀aTest Kelvin ﬁnal; }\n",
                "ασ",
            ),
        ] {
            let doc = chunk.repeat((16 * 1024 * 1024 / chunk.len()).max(1));
            let units = doc.encode_utf16().collect::<Vec<_>>();
            let query = prefix.encode_utf16().collect::<Vec<_>>();
            let expected = crate::suggestions(&doc, prefix);
            assert_eq!(suggestions(&units, &query), expected);
            let mut old = Vec::new();
            let mut scan = Vec::new();
            let mut new = Vec::new();
            for _ in 0..7 {
                let now = Instant::now();
                let result =
                    crate::suggestions(&String::from_utf16_lossy(black_box(&units)), prefix);
                old.push(now.elapsed().as_secs_f64() * 1000.);
                assert_eq!(black_box(result), expected);
                let now = Instant::now();
                let result = crate::suggestions(black_box(&doc), prefix);
                scan.push(now.elapsed().as_secs_f64() * 1000.);
                assert_eq!(black_box(result), expected);
                let now = Instant::now();
                let result = suggestions(black_box(&units), &query);
                new.push(now.elapsed().as_secs_f64() * 1000.);
                assert_eq!(black_box(result), expected);
            }
            for list in [&mut old, &mut scan, &mut new] {
                list.sort_by(f64::total_cmp);
            }
            println!(
                "{name}: {} UTF8 bytes / {} UTF16 words, old+conversion {:.3} ms, old scan only {:.3} ms, direct UTF16 {:.3} ms",
                doc.len(),
                units.len(),
                old[3],
                scan[3],
                new[3]
            );
        }
    }
}
