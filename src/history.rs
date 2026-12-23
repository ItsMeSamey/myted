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

use base64::prelude::*;
use flate2::{Compression, read::ZlibEncoder};
use serde::{Deserialize, Serialize};
use std::{ffi::c_char, io::Read};

fn pack(text: &[u16]) -> String {
    let bytes = String::from_utf16_lossy(text).into_bytes();
    let mut data = (bytes.len() as u32).to_be_bytes().to_vec();
    if !bytes.is_empty() {
        ZlibEncoder::new(&bytes[..], Compression::fast())
            .read_to_end(&mut data)
            .unwrap();
    }
    BASE64_STANDARD.encode(data)
}
fn unpack(encoded: &str) -> Option<Vec<u16>> {
    let data = BASE64_STANDARD.decode(encoded).ok()?;
    let len = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
    if len == 0 && data.len() == 4 {
        return Some(vec![]);
    }
    if len > 512 * 1024 * 1024 {
        return None;
    }
    let mut decoder = flate2::Decompress::new(true);
    let mut bytes = Vec::new();
    let mut chunk = [0; 16384];
    loop {
        let start = decoder.total_in() as usize;
        let prev = decoder.total_out() as usize;
        let status = decoder
            .decompress(
                &data[4 + start..],
                &mut chunk,
                flate2::FlushDecompress::None,
            )
            .ok()?;
        let count = decoder.total_out() as usize - prev;
        if prev + count > len {
            return None;
        }
        bytes.extend_from_slice(&chunk[..count]);
        if status == flate2::Status::StreamEnd {
            break;
        }
        if count == 0 && decoder.total_in() as usize == start {
            return None;
        }
    }
    if bytes.len() != len || decoder.total_in() as usize + 4 != data.len() {
        return None;
    }
    Some(std::str::from_utf8(&bytes).ok()?.encode_utf16().collect())
}
fn absent() -> i32 {
    -1
}
#[derive(Clone, Serialize, Deserialize)]
struct Revision {
    parent: i32,
    preferred: i32,
    text: String,
    time: String,
    cursors: Vec<[i32; 2]>,
    #[serde(default = "absent")]
    offset: i32,
    #[serde(default)]
    removed: usize,
    #[serde(skip)]
    depth: usize,
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct History {
    #[serde(skip)]
    checkpoint: usize,
    #[serde(skip)]
    changed: std::collections::BTreeSet<usize>,
    nodes: Vec<Revision>,
    current: i32,
    saved: i32,
    #[serde(skip)]
    pub(crate) text: Vec<u16>,
}
impl History {
    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    pub(crate) fn new() -> Self {
        Self {
            nodes: vec![],
            checkpoint: 0,
            changed: Default::default(),
            current: -1,
            saved: -1,
            text: vec![],
        }
    }
    fn reconstruct(&self, mut i: usize) -> Option<Vec<u16>> {
        let mut chain = vec![];
        while self.nodes[i].offset >= 0 {
            chain.push(i);
            i = self.nodes[i].parent as usize;
        }
        let mut text = unpack(&self.nodes[i].text)?;
        for j in chain.into_iter().rev() {
            let n = &self.nodes[j];
            if !apply(
                &mut text,
                Delta {
                    offset: n.offset as usize,
                    removed: n.removed,
                    inserted: unpack(&n.text)?,
                },
            ) {
                return None;
            }
        }
        Some(text)
    }
    fn load(json: &str, expected: &[u16]) -> Option<Self> {
        Self::validated(json).filter(|h| h.text == expected)
    }
    fn validated(json: &str) -> Option<Self> {
        let mut h: Self = serde_json::from_str(json).ok()?;
        let count = h.nodes.len() as i32;
        if !(0..count).contains(&h.current) || !(-1..count).contains(&h.saved) {
            return None;
        }
        let mut sizes = Vec::<usize>::new();
        for i in 0..h.nodes.len() {
            let n = &h.nodes[i];
            if (i == 0 && (n.parent != -1 || n.offset != -1))
                || (i > 0 && !(0..i as i32).contains(&n.parent))
                || n.offset < -1
                || n.preferred < -1
                || (n.preferred >= 0 && h.nodes.get(n.preferred as usize)?.parent != i as i32)
            {
                return None;
            }
            let mut size = unpack(&n.text)?.len();
            let mut depth = 0;
            if n.offset >= 0 {
                let parent = n.parent as usize;
                if (n.offset as usize).checked_add(n.removed)? > sizes[parent] {
                    return None;
                }
                size = size.checked_add(sizes[parent] - n.removed)?;
                depth = h.nodes[parent].depth + 1;
            }
            if size > i32::MAX as usize
                || n.cursors
                    .iter()
                    .flatten()
                    .any(|&p| p < 0 || p as usize > size)
            {
                return None;
            }
            sizes.push(size);
            h.nodes[i].depth = depth;
        }
        h.text = h.reconstruct(h.current as usize)?;
        Some(h)
    }
    fn record(
        &mut self,
        data: &[u16],
        pos: i32,
        removed: usize,
        total: usize,
        time: String,
        cursors: Vec<[i32; 2]>,
    ) -> bool {
        let parent = self.current;
        let delta = if pos >= 0 {
            let start = pos as usize;
            let Some(end) = start.checked_add(removed) else {
                return false;
            };
            if parent < 0
                || end > self.text.len()
                || self.text.len() - removed + data.len() != total
            {
                return false;
            }
            if self.text[start..end] == *data {
                return true;
            }
            Delta {
                offset: start,
                removed,
                inserted: data.to_vec(),
            }
        } else {
            if parent >= 0 && self.text == data {
                return true;
            }
            diff(&self.text, data)
        };
        let mut depth = if parent < 0 {
            0
        } else {
            self.nodes[parent as usize].depth + 1
        };
        if depth >= 64 {
            depth = 0
        }
        let (offset, removed) = (delta.offset as i32, delta.removed);
        let payload = (depth != 0).then(|| pack(&delta.inserted));
        if !apply(&mut self.text, delta) {
            return false;
        }
        self.current = self.nodes.len() as i32;
        if parent >= 0 {
            self.changed.insert(parent as usize);
            self.nodes[parent as usize].preferred = self.current
        } else {
            self.saved = 0
        }
        self.nodes.push(Revision {
            parent,
            preferred: -1,
            text: payload.unwrap_or_else(|| pack(&self.text)),
            time,
            cursors,
            offset: if depth == 0 { -1 } else { offset },
            removed: if depth == 0 { 0 } else { removed },
            depth,
        });
        true
    }
    fn jump(&mut self, target: i32, cursors: Vec<[i32; 2]>) -> Option<()> {
        let active = self.nodes.get(self.current as usize)?;
        let i = match target {
            -2 => active.parent,
            -3 => active.preferred,
            i => i,
        };
        if i == self.current {
            return None;
        }
        let parent = self.nodes.get(i as usize)?.parent;
        self.text = self.reconstruct(i as usize)?;
        self.changed.insert(self.current as usize);
        self.nodes[self.current as usize].cursors = cursors;
        if parent >= 0 {
            self.changed.insert(parent as usize);
            self.nodes[parent as usize].preferred = i
        }
        self.current = i;
        Some(())
    }
}

// Word counts are requested by the document information menu, not on every
// keystroke. Scan the existing UTF-16 history without allocating a third copy.
fn count_words(text: &[u16]) -> usize {
    let mut words = 0;
    let mut space = true;
    for c in char::decode_utf16(text.iter().copied()) {
        let next = c.unwrap_or(char::REPLACEMENT_CHARACTER).is_whitespace();
        words += usize::from(space && !next);
        space = next;
    }
    words
}
#[unsafe(no_mangle)]
unsafe extern "C" fn utf16_words(text: *const u16, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    count_words(unsafe { std::slice::from_raw_parts(text, len) })
}
#[cfg(test)]
#[test]
fn word_count_uses_retained_utf16() {
    for text in [
        "",
        "  hello world\n",
        "😀hello\u{2003}日本語\tfoo",
        "κόσμε\nworld",
    ] {
        assert_eq!(
            count_words(&text.encode_utf16().collect::<Vec<_>>()),
            text.split_whitespace().count()
        );
    }
}

// Qt owns one handle per editor. Input slices live only for the call.
#[unsafe(no_mangle)]
extern "C" fn history_text(h: &History, len: &mut usize) -> *const u16 {
    // Borrowed until the next edit. Qt copies this into an owned QString
    // before dispatching a search, so workers never borrow live history.
    *len = h.text.len();
    h.text.as_ptr()
}
#[unsafe(no_mangle)]
extern "C" fn history_new() -> *mut History {
    Box::into_raw(Box::new(History::new()))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn history_free(h: *mut History) {
    drop(unsafe { Box::from_raw(h) })
}
#[unsafe(no_mangle)]
extern "C" fn history_saved(h: &mut History) {
    h.saved = h.current
}
#[unsafe(no_mangle)]
unsafe extern "C" fn history_record(
    h: &mut History,
    data: *const u16,
    len: usize,
    pos: i32,
    removed: usize,
    total: usize,
    time: *const c_char,
    c: *const [i32; 2],
    n: usize,
) -> bool {
    unsafe {
        h.record(
            std::slice::from_raw_parts(data, len),
            pos,
            removed,
            total,
            super::input(time).into(),
            std::slice::from_raw_parts(c, n).to_vec(),
        )
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn history_load(h: &mut History, json: *const c_char) -> bool {
    if let Some(new) = History::load(unsafe { super::input(json) }, &h.text) {
        *h = new;
        true
    } else {
        false
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn history_export(h: &mut History, c: *const [i32; 2], n: usize) -> *mut c_char {
    if let Some(node) = h.nodes.get_mut(h.current as usize) {
        node.cursors = unsafe { std::slice::from_raw_parts(c, n) }.to_vec()
    }
    super::output(serde_json::to_string(h).unwrap())
}
#[repr(C)]
pub struct HistoryGraphState {
    count: usize,
    current: i32,
    saved: i32,
}
#[repr(C)]
pub struct HistoryGraphRow {
    parent: i32,
    time: [u8; 8],
}
#[unsafe(no_mangle)]
extern "C" fn history_graph_state(h: &History) -> HistoryGraphState {
    HistoryGraphState {
        count: h.nodes.len(),
        current: h.current,
        saved: h.saved,
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn history_graph_rows(
    h: &History,
    start: usize,
    out: *mut HistoryGraphRow,
    capacity: usize,
) -> usize {
    if start >= h.nodes.len() || capacity == 0 {
        return 0;
    }
    let count = capacity.min(h.nodes.len() - start);
    for (i, node) in h.nodes[start..start + count].iter().enumerate() {
        let mut time = [b' '; 8];
        let value = node.time.as_bytes();
        if let Some(bytes) = value.get(11..19) {
            time.copy_from_slice(bytes);
        }
        unsafe {
            out.add(i).write(HistoryGraphRow {
                parent: node.parent,
                time,
            });
        }
    }
    count
}
#[unsafe(no_mangle)]
unsafe extern "C" fn history_jump(
    h: &mut History,
    i: i32,
    c: *const [i32; 2],
    n: usize,
    len: &mut usize,
    state: &mut *mut c_char,
) -> *const u16 {
    if h.jump(i, unsafe { std::slice::from_raw_parts(c, n) }.to_vec())
        .is_none()
    {
        return std::ptr::null();
    }
    *len = h.text.len();
    *state=super::output(serde_json::json!({"modified":h.current!=h.saved,"cursors":h.nodes[h.current as usize].cursors}).to_string());
    h.text.as_ptr()
}

pub fn recovered_text(tree: &serde_json::Value) -> Option<String> {
    let h = History::validated(&tree.to_string())?;
    String::from_utf16(&h.text).ok()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn history_sync(h: &mut History, c: *const [i32; 2], n: usize) {
    let cursors = unsafe { std::slice::from_raw_parts(c, n) };
    let i = h.current as usize;
    if let Some(node) = h.nodes.get_mut(i)
        && node.cursors != cursors
    {
        node.cursors = cursors.to_vec();
        h.changed.insert(i);
    }
}
impl History {
    pub fn checkpoint(&mut self) {
        self.checkpoint = self.nodes.len();
        self.changed.clear();
    }
    pub fn position(&self) -> i32 {
        self.nodes
            .get(self.current as usize)
            .and_then(|node| node.cursors.first())
            .map_or(0, |c| c[1])
    }
    // A cumulative patch can be replaced atomically without a journal replay chain.
    pub fn patch(&self) -> Option<serde_json::Value> {
        if self.checkpoint == 0
            || self.nodes.len() - self.checkpoint >= 128
            || self.changed.len() > 256
        {
            return None;
        }
        let updates: Vec<_> = self
            .changed
            .range(..self.checkpoint)
            .map(|&i| {
                let node = &self.nodes[i];
                (i, node.preferred, &node.cursors)
            })
            .collect();
        Some(
            serde_json::json!({"updates":updates,"current":self.current,"saved":self.saved,"append":&self.nodes[self.checkpoint..]}),
        )
    }
}

#[cfg(test)]
mod branch_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn qt_import_and_invalid_nodes() {
        let mut tree = json!({"current":0,"saved":0,"nodes":[{"parent":-1,"preferred":-1,"text":"AAAAB3gBCyxR+DB/RgMADOMDjQ==","time":"2025-01-01T12:00:00.000","cursors":[[0,5]]}]});
        let expected = "Qt 😀".encode_utf16().collect::<Vec<_>>();
        assert!(History::load(&tree.to_string(), &expected).is_some());
        for (key, value) in [
            ("parent", json!(0)),
            ("preferred", json!(0)),
            ("cursors", json!([[0, 6]])),
            ("offset", json!(0)),
            ("text", json!("AAAAB3gBCyxR+DB/RgMADOMDjA==")),
        ] {
            let old = tree["nodes"][0][key].take();
            tree["nodes"][0][key] = value;
            assert!(History::validated(&tree.to_string()).is_none());
            tree["nodes"][0][key] = old;
        }
    }
    #[test]
    fn unicode_branches_and_checkpoints() {
        let mut h = History::new();
        let mut s = String::new();
        let mut seed = 419u32;
        let mut versions = vec![];
        for i in 0..240 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let at = s
                .char_indices()
                .map(|(i, _)| i)
                .chain([s.len()])
                .nth(seed as usize % (s.chars().count() + 1))
                .unwrap();
            s.insert_str(at, ["👩🏽‍💻", "日", "e\u{301}", "\n", "🧊"][i % 5]);
            let text: Vec<_> = s.encode_utf16().collect();
            assert!(h.record(&text, -1, 0, text.len(), String::new(), vec![[0, 0]]));
            versions.push(text);
        }
        let mut h = History::validated(&serde_json::to_string(&h).unwrap()).unwrap();
        for (i, v) in versions.iter().enumerate() {
            assert_eq!(&h.reconstruct(i).unwrap(), v)
        }
        h.jump(4, vec![]).unwrap();
        assert!(h.record(&[65], -1, 0, 1, String::new(), vec![]));
        h.jump(-2, vec![]).unwrap();
        h.jump(-3, vec![]).unwrap();
        assert_eq!(h.text, [65]);
    }
}
