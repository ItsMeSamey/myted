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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EditBounds {
    offset: usize,
    removed: usize,
    inserted: usize,
}
fn diff_bounds(old: &[u16], new: &[u16]) -> EditBounds {
    // Compare large equal chunks through slice equality (memcmp), then locate
    // the exact UTF-16 boundary within the first differing chunk.
    const CHUNK: usize = 2048;
    let limit = old.len().min(new.len());
    let mut prefix = 0;
    while limit - prefix >= CHUNK
        && old[prefix..prefix+CHUNK] == new[prefix..prefix+CHUNK] {
        prefix += CHUNK;
    }
    prefix += old[prefix..].iter().zip(&new[prefix..]).take_while(|(a,b)| a==b).count();
    if prefix > 0
        && (old.get(prefix).is_some_and(|&c| low(c)) || new.get(prefix).is_some_and(|&c| low(c)))
    {
        prefix -= 1;
    }
    let mut suffix = 0;
    while limit-prefix-suffix >= CHUNK
        && old[old.len()-suffix-CHUNK..old.len()-suffix]
           == new[new.len()-suffix-CHUNK..new.len()-suffix] {
        suffix += CHUNK;
    }
    suffix += old[prefix..old.len()-suffix].iter().rev()
        .zip(new[prefix..new.len()-suffix].iter().rev())
        .take_while(|(a,b)| a==b).count();
    if suffix > 0 && (low(old[old.len() - suffix]) || low(new[new.len() - suffix])) {
        suffix -= 1;
    }
    EditBounds {
        offset: prefix,
        removed: old.len() - prefix - suffix,
        inserted: new.len() - prefix - suffix,
    }
}
pub fn diff(old: &[u16], new: &[u16]) -> Delta {
    let b = diff_bounds(old,new);
    Delta {
        offset: b.offset,
        removed: b.removed,
        inserted: new[b.offset..b.offset+b.inserted].to_vec(),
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
    // Packed history canonicalizes invalid UTF-16 through lossy UTF-8. Until
    // the next reconstruction, do not optimize jumps from a lossy live state.
    #[serde(skip)]
    retained_lossless: bool,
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
            retained_lossless: true,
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
        h.retained_lossless = true;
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
        let lossless = self.retained_lossless &&
            char::decode_utf16(delta.inserted.iter().copied()).all(|c|c.is_ok());
        if !apply(&mut self.text, delta) {
            return false;
        }
        self.retained_lossless = lossless;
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
    fn jump(&mut self, target: i32, cursors: Vec<[i32; 2]>, live_before: Option<&[u16]>) -> Option<EditBounds> {
        let active = self.nodes.get(self.current as usize)?;
        let i = match target {
            -2 => active.parent,
            -3 => active.preferred,
            i => i,
        };
        if i == self.current {
            return None;
        }
        let next = self.nodes.get(i as usize)?;
        let parent = next.parent;
        let old_len = self.text.len();
        // Adjacent redo and insertion-only undo are already fully represented
        // by the stored delta. No extra inverse history, snapshots or cache.
        let direct = if live_before.is_none() && self.retained_lossless {
            if next.parent == self.current && next.offset >= 0 {
                unpack(&next.text).map(|inserted| Delta {
                    offset: next.offset as usize, removed: next.removed, inserted,
                })
            } else if active.parent == i && active.offset >= 0 && active.removed == 0 {
                unpack(&active.text).and_then(|inserted| {
                    let offset=active.offset as usize;
                    let end=offset.checked_add(inserted.len())?;
                    (self.text.get(offset..end)==Some(inserted.as_slice())).then_some(Delta{
                        offset,removed:inserted.len(),inserted:Vec::new(),
                    })
                })
            } else { None }
        } else { None };
        let mut edit = None;
        if let Some(delta) = direct {
            let b=EditBounds{offset:delta.offset,removed:delta.removed,inserted:delta.inserted.len()};
            if apply(&mut self.text,delta) { edit=Some(b); }
        }
        let bounds = if let Some(b)=edit { b } else {
            let next_text=self.reconstruct(i as usize)?;
            let b=diff_bounds(live_before.unwrap_or(&self.text),&next_text);
            self.text=next_text;
            self.retained_lossless=true;
            b
        };
        // Pending Qt changes do not belong to the retained revision; their
        // cursor offsets can even exceed its length. Keep its recorded state.
        if live_before.is_none() && cursors.iter().flatten().all(|&p| p >= 0 && p as usize <= old_len) {
            self.changed.insert(self.current as usize);
            self.nodes[self.current as usize].cursors = cursors;
        }
        if parent >= 0 {
            self.changed.insert(parent as usize);
            self.nodes[parent as usize].preferred = i
        }
        self.current = i;
        Some(bounds)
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
    // A null, empty cursor list exports the existing canonical state, used
    // while Qt has uncommitted contentsChange notifications.
    if n != 0 && !c.is_null() {
        let cursors = unsafe { std::slice::from_raw_parts(c, n) };
        if let Some(node) = h.nodes.get_mut(h.current as usize)
            && cursors.iter().flatten().all(|&p| p >= 0 && p as usize <= h.text.len())
        {
            node.cursors = cursors.to_vec();
        }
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
#[repr(C)]
struct HistoryJump {
    data: *const u16,
    offset: usize,
    removed: usize,
    inserted: usize,
    state: *mut c_char,
}
#[unsafe(no_mangle)]
unsafe extern "C" fn history_jump(
    h: &mut History,
    i: i32,
    c: *const [i32; 2],
    n: usize,
    live: *const u16,
    live_len: usize,
    out: &mut HistoryJump,
) -> bool {
    if (c.is_null() && n != 0) || (live.is_null() && live_len != 0) {
        return false;
    }
    let before=if live.is_null(){None}else{Some(unsafe{std::slice::from_raw_parts(live,live_len)})};
    let cursors = if n == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(c,n) }.to_vec() };
    let Some(b)=h.jump(i,cursors,before) else{return false};
    *out=HistoryJump{
        data:h.text[b.offset..b.offset+b.inserted].as_ptr(),
        offset:b.offset,
        removed:b.removed,
        inserted:b.inserted,
        state:super::output(serde_json::json!({"modified":h.current!=h.saved,"cursors":h.nodes[h.current as usize].cursors}).to_string()),
    };
    true
}

pub fn recovered_text(tree: &serde_json::Value) -> Option<String> {
    let h = History::validated(&tree.to_string())?;
    String::from_utf16(&h.text).ok()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn history_sync(h: &mut History, c: *const [i32; 2], n: usize) {
    if n == 0 || c.is_null() {
        return;
    }
    let cursors = unsafe { std::slice::from_raw_parts(c, n) };
    let i = h.current as usize;
    if let Some(node) = h.nodes.get_mut(i)
        && node.cursors != cursors
        && cursors.iter().flatten().all(|&p| p >= 0 && p as usize <= h.text.len())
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
        h.jump(4, vec![], None).unwrap();
        assert!(h.record(&[65], -1, 0, 1, String::new(), vec![]));
        h.jump(-2, vec![], None).unwrap();
        h.jump(-3, vec![], None).unwrap();
        assert_eq!(h.text, [65]);
    }
    #[test]
    fn history_jump_splices_match_reconstruction() {
        fn check(h: &mut History, target: i32, live: Option<&[u16]>) {
            let resolved = match target {-2=>h.nodes[h.current as usize].parent,
                -3=>h.nodes[h.current as usize].preferred,i=>i};
            let mut ui=live.unwrap_or(&h.text).to_vec();
            let oracle=h.reconstruct(resolved as usize).unwrap();
            let old=h.current;
            let bounds=h.jump(target,vec![[0,0]],live).unwrap();
            assert_eq!(h.current,resolved);
            assert_eq!(h.nodes[old as usize].cursors,[[0,0]]);
            assert_eq!(h.text,oracle);
            assert!(apply(&mut ui,Delta{offset:bounds.offset,removed:bounds.removed,
                inserted:h.text[bounds.offset..bounds.offset+bounds.inserted].to_vec()}));
            assert_eq!(ui,oracle);
            assert_eq!(h.nodes[h.nodes[resolved as usize].parent.max(0) as usize].preferred,
                if h.nodes[resolved as usize].parent>=0 {resolved} else {h.nodes[0].preferred});
        }
        let mut h=History::new();
        let root:Vec<u16>="0123456789😀\n".repeat(900).encode_utf16().collect();
        assert!(h.record(&root,-1,0,root.len(),String::new(),vec![[0,0]]));
        for j in 0..130 {
            let offset=if j%3==0 {0} else {h.text.len()};
            let data:Vec<u16>="z🧊\n".encode_utf16().collect();
            assert!(h.record(&data,offset as i32,0,h.text.len()+data.len(),String::new(),vec![[0,0]]));
        }
        for _ in 0..130 {check(&mut h,-2,None);}
        for _ in 0..130 {check(&mut h,-3,None);}
        check(&mut h,4,None);
        // Replacement and deletion require full reconstruction on undo.
        assert!(h.record(&[b'Q' as u16],0,3,h.text.len()-2,String::new(),vec![[0,0]]));
        let branch=h.current;
        check(&mut h,-2,None);check(&mut h,-3,None);
        assert!(h.record(&[],0,1,h.text.len()-1,String::new(),vec![[0,0]]));
        check(&mut h,-2,None);check(&mut h,-3,None);
        check(&mut h,70,None);
        check(&mut h,branch,None);
        let live:Vec<_>="pending different text 😃".encode_utf16().collect();
        check(&mut h,-2,Some(&live));
        let kept=h.nodes[h.current as usize].cursors.clone();
        let previous=h.current;
        h.jump(branch,vec![[i32::MAX,i32::MAX]],Some(&live)).unwrap();
        assert_eq!(h.nodes[previous as usize].cursors,kept);
        let mut h=History::validated(&serde_json::to_string(&h).unwrap()).unwrap();
        check(&mut h,100,None);
        // A prior lossy UTF-16 payload must not leak into the direct path.
        let mut bad=History::new();
        assert!(bad.record(&[0xd800],-1,0,1,String::new(),vec![[0,0]]));
        assert!(bad.record(&[65],1,0,2,String::new(),vec![[0,0]]));
        assert!(!bad.retained_lossless);
        // The fallback splice replaces the invalid standalone surrogate.
        let b=bad.jump(-2,vec![[0,0]],None).unwrap();
        assert_eq!(bad.text,[0xfffd]);assert_eq!(b.offset,0);
        check(&mut bad,-3,None);
    }
    #[test]
    fn history_jump_empty_ffi_cursor_list_and_invalid_lengths() {
        let mut h=History::new();
        assert!(h.record(&[65],-1,0,1,String::new(),vec![[0,0]]));
        assert!(h.record(&[66],1,0,2,String::new(),vec![[1,1]]));
        let mut out=HistoryJump{data:std::ptr::null(),offset:0,removed:0,inserted:0,state:std::ptr::null_mut()};
        unsafe {
            assert!(!history_jump(&mut h,-2,std::ptr::null(),1,std::ptr::null(),0,&mut out));
            assert!(!history_jump(&mut h,-2,std::ptr::null(),0,std::ptr::null(),1,&mut out));
            assert_eq!(h.current,1);
            assert!(history_jump(&mut h,-2,std::ptr::null(),0,std::ptr::null(),0,&mut out));
            crate::release_string(out.state);
        }
        assert_eq!((out.offset,out.removed,out.inserted),(1,1,0));
        assert_eq!(h.text,[65]);
        let old=h.nodes[0].cursors.clone();
        h.jump(-3,vec![[i32::MAX,i32::MAX]],None).unwrap();
        assert_eq!(h.nodes[0].cursors,old);
        assert!(History::validated(&serde_json::to_string(&h).unwrap()).is_some());
    }
}
