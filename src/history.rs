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
#[cfg(test)]
pub fn diff(old: &[u16], new: &[u16]) -> Delta {
    let b = diff_bounds(old,new);
    Delta {
        offset: b.offset,
        removed: b.removed,
        inserted: new[b.offset..b.offset+b.inserted].to_vec(),
    }
}
pub fn apply(text: &mut Vec<u16>, delta: Delta) -> bool {
    apply_edit(text, delta.offset, delta.removed, delta.inserted)
}

fn apply_edit(
    text: &mut Vec<u16>,
    offset: usize,
    removed: usize,
    inserted: impl IntoIterator<Item = u16>,
) -> bool {
    let Some(end) = offset.checked_add(removed) else {
        return false;
    };
    if end > text.len()
        || text.get(offset).is_some_and(|&c| low(c))
        || text.get(end).is_some_and(|&c| low(c))
    {
        return false;
    }
    text.splice(offset..end, inserted);
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restore_root_requires_exact_utf16_before_replacing_history() {
        let mut source = History::new();
        let text: Vec<_> = "😀日\n".encode_utf16().collect();
        assert!(source.record_fixture(&text, -1, 0, text.len()));
        let json = std::ffi::CString::new(serde_json::to_string(&source).unwrap()).unwrap();
        let mut target = History::new();
        let stale: Vec<_> = "😃日\n".encode_utf16().collect();
        assert!(target.record_fixture(&stale, -1, 0, stale.len()));
        let restore = |h: &mut History, raw: &[u16]| unsafe {
            history_restore_root(h, json.as_ptr(), raw.as_ptr(), raw.len())
        };
        assert!(!restore(&mut target, &stale));
        assert_eq!(target.text, stale);
        assert!(restore(&mut target, &text));
        assert_eq!(target.text, text);
    }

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

use crate::history_codec::{pack, unpack};
use serde::{Deserialize, Serialize};
use std::ffi::c_char;
fn absent() -> i32 {
    -1
}
const MIB_UNITS: usize = 1024 * 1024;
const MERGED_INSERT_LIMIT: usize = 64 * 1024;
const MAX_REPLAY_GROUPS: u16 = 64;

// Derived from existing immutable delta nodes, never serialized. Bound both
// replay work and decoded payload, independently of raw revision count.
#[derive(Clone, Copy, Default)]
struct ReplayBudget {
    depth: u16,
    groups: u16,
    inserted: u32,
    run_units: u32,
    payload_units: u32,
}
impl ReplayBudget {
    fn after(parent: &Revision, offset: usize, removed: usize, inserted: usize) -> Self {
        let previous = parent.replay;
        let previous_offset = usize::try_from(parent.offset).ok();
        let adjacent_insert = removed == 0
            && parent.removed == 0
            && previous_offset.and_then(|p| p.checked_add(previous.inserted as usize)) == Some(offset)
            && (previous.run_units as usize)
                .checked_add(inserted)
                .is_some_and(|n| n <= MERGED_INSERT_LIMIT);
        let adjacent_delete = inserted == 0
            && removed != 0
            && previous.inserted == 0
            && parent.removed != 0
            && previous_offset.is_some_and(|p| offset == p || offset.checked_add(removed) == Some(p));
        let joined = adjacent_insert || adjacent_delete;
        let inserted = u32::try_from(inserted).unwrap_or(u32::MAX);
        Self {
            depth: previous.depth.saturating_add(1),
            groups: previous.groups.saturating_add(u16::from(!joined)),
            inserted,
            run_units: if joined {
                previous.run_units.saturating_add(inserted)
            } else {
                inserted
            },
            payload_units: previous.payload_units.saturating_add(inserted),
        }
    }

    fn needs_snapshot(self, text_units: usize) -> bool {
        // Small buffers retain the original 64-revision rule. Large ones can
        // defer costly snapshots during compact typing runs, but never replay
        // more groups than before or decode an unbounded chain/payload.
        let scale = text_units.saturating_add(MIB_UNITS / 2) / MIB_UNITS;
        let depth_limit = MAX_REPLAY_GROUPS * scale.clamp(1, 16) as u16;
        self.depth >= depth_limit
            || self.groups >= MAX_REPLAY_GROUPS
            || (self.depth >= MAX_REPLAY_GROUPS
                && text_units >= MIB_UNITS
                && self.payload_units as usize >= (text_units / 4).max(256 * 1024))
    }
}

// Coalesce only operations whose intermediate UTF-16 boundaries are known
// to be legal. In particular, don't mask a malformed deletion that splits a
// surrogate pair merely because a later deletion removes the other half.
fn merge_replay(text: &[u16], previous: &mut Delta, next: &mut Delta) -> bool {
    if previous.removed == 0
        && next.removed == 0
        && previous.offset.checked_add(previous.inserted.len()) == Some(next.offset)
        && previous
            .inserted
            .len()
            .checked_add(next.inserted.len())
            .is_some_and(|n| n <= MERGED_INSERT_LIMIT)
    {
        previous.inserted.append(&mut next.inserted);
        return true;
    }
    if previous.inserted.is_empty()
        && next.inserted.is_empty()
        && previous.removed != 0
        && next.removed != 0
    {
        let Some(removed) = previous.removed.checked_add(next.removed) else {
            return false;
        };
        let Some(end) = previous.offset.checked_add(previous.removed) else {
            return false;
        };
        if next.offset == previous.offset && !text.get(end).is_some_and(|&c| low(c)) {
            previous.removed = removed;
            return true;
        }
        if next.offset.checked_add(next.removed) == Some(previous.offset)
            && !text.get(previous.offset).is_some_and(|&c| low(c))
        {
            previous.offset = next.offset;
            previous.removed = removed;
            return true;
        }
    }
    false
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
    replay: ReplayBudget,
}
// Bound the one-step inverse independently of document and graph size.
const INVERSE_LIMIT: usize = 128;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct History {
    // Only the newest appended delta can use this. Never serialize removed
    // text or copy it into a linewise worker snapshot.
    #[serde(skip)]
    last_removed: Vec<u16>,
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
pub(crate) struct HistoryReframe {
    shift: i32,
    text: Vec<u16>,
    replacements: Vec<(usize, String)>,
}
impl History {
    /// Snapshot only the data needed by a linewise worker. Bound the
    /// event-thread copy before cloning; expensive unpack/repack is deferred.
    pub(crate) fn linewise_snapshot(&self, full:bool, limit:usize)->Option<Self> {
        let mut bytes=self.text.len().checked_mul(2)?;
        if bytes>limit {return None;}
        if full {
            for node in &self.nodes {
                bytes=bytes.checked_add(std::mem::size_of::<Revision>())?
                    .checked_add(node.text.len())?.checked_add(node.time.len())?
                    .checked_add(node.cursors.len().checked_mul(8)?)?;
                if bytes>limit {return None;}
            }
        }
        Some(Self {
            last_removed: Vec::new(),
            checkpoint:0,changed:Default::default(),
            nodes:if full {self.nodes.clone()} else {vec![]},
            current:self.current,saved:self.saved,text:self.text.clone(),
            retained_lossless:self.retained_lossless,
        })
    }

    /// Add unchanged backing-file context to the whole revision graph.
    /// This is a reframe, not an edit: current/saved/parent/preferred IDs
    /// and branch structure remain identical. Every former snapshot/delta
    /// now reconstructs inside the same larger absolute file span.
    ///
    /// Preflight all checked coordinate shifts and repacked snapshots
    /// before touching live history. Bound both decode/repack work and
    /// temporary packed payload. No partially reframed history on error.
    pub(crate) fn prepare_reframe(
        &self, prefix: &[u16], suffix: &[u16], work_limit: usize, packed_limit: usize,
    ) -> Option<HistoryReframe> {
        if prefix.is_empty() && suffix.is_empty() { return None; }
        if !self.retained_lossless
            || char::decode_utf16(prefix.iter().copied()).any(|c| c.is_err())
            || char::decode_utf16(suffix.iter().copied()).any(|c| c.is_err())
        {
            return None;
        }
        let extra = prefix.len().checked_add(suffix.len())?;
        let shift: i32 = prefix.len().try_into().ok()?;
        let live_len = self.text.len().checked_add(extra)?;
        if live_len >= i32::MAX as usize { return None; }
        let context_work = extra.checked_mul(3)?; // worst-case UTF-8 bytes per UTF-16 unit
        let mut work = live_len.checked_mul(3)?;
        if work > work_limit { return None; }
        let mut packed = 0usize;
        let mut replacements = Vec::new();
        // Historical branches can be longer than the current live text.
        // A UTF-8 byte count bounds the UTF-16 size of a valid delta, so
        // preflight every reconstructed size without inflating all deltas.
        let mut sizes = Vec::<usize>::new();
        for (i, node) in self.nodes.iter().enumerate() {
            work = work.checked_add(32usize.checked_add(node.cursors.len().checked_mul(8)?)?)?;
            if work > work_limit { return None; }
            if node.cursors.iter().flatten().any(|&p| p < 0 || p.checked_add(shift).is_none())
                || (node.offset >= 0 && node.offset.checked_add(shift).is_none())
            {
                return None;
            }
            let declared = crate::history_codec::decoded_utf8_len(&node.text)?;
            let size = if node.offset < 0 {
                // Account for input inflation and its output re-encoding;
                // refuse before unpacking a snapshot over the work budget.
                work = work.checked_add(declared.checked_mul(2)?)?.checked_add(context_work)?;
                if work > work_limit || node.text.len() > packed_limit { return None; }
                let old = unpack(&node.text)?;
                let n = old.len().checked_add(extra)?;
                if n >= i32::MAX as usize { return None; }
                let mut text = Vec::with_capacity(n);
                text.extend_from_slice(prefix);
                text.extend_from_slice(&old);
                text.extend_from_slice(suffix);
                let value = pack(&text);
                packed = packed.checked_add(value.len())?;
                if packed > packed_limit { return None; }
                replacements.push((i, value));
                n
            } else {
                sizes.get(usize::try_from(node.parent).ok()?)?
                    .checked_sub(node.removed)?.checked_add(declared)?
            };
            if size >= i32::MAX as usize { return None; }
            sizes.push(size);
        }
        let mut text = Vec::with_capacity(live_len);
        text.extend_from_slice(prefix);
        text.extend_from_slice(&self.text);
        text.extend_from_slice(suffix);
        Some(HistoryReframe { shift, text, replacements })
    }

    // A caller prepares and applies under one exclusive history ownership
    // interval. No fallible decoding, repacking or coordinate arithmetic here.
    pub(crate) fn apply_reframe(&mut self, plan: HistoryReframe) {
        let HistoryReframe { shift, text, replacements } = plan;
        for node in &mut self.nodes {
            if node.offset >= 0 { node.offset += shift; }
            for p in node.cursors.iter_mut().flatten() { *p += shift; }
            // Replay budgets depend on relative delta offsets/payload sizes,
            // which are unchanged under a uniform shift.
        }
        for (i, value) in replacements { self.nodes[i].text = value; }
        self.text = text;
        self.last_removed.clear();
        // The compact cumulative patch schema cannot update an existing
        // node's text/offset. Force the workspace's full atomic checkpoint.
        self.checkpoint = 0;
        self.changed.clear();
    }

    #[cfg(test)]
    fn reframe(&mut self, prefix: &[u16], suffix: &[u16], work: usize, packed: usize) -> Option<()> {
        let plan = self.prepare_reframe(prefix, suffix, work, packed)?;
        self.apply_reframe(plan);
        Some(())
    }

    pub(crate) fn revision(&self) -> i32 { self.current }
    pub(crate) fn has_saved_revision(&self) -> bool { self.saved >= 0 }

    pub(crate) fn mark_written(&mut self, revision: i32) -> bool {
        self.saved = revision;
        self.current == revision
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    #[cfg(test)]
    pub(crate) fn record_fixture(&mut self,data:&[u16],pos:i32,removed:usize,total:usize)->bool {
        self.record(data,pos,removed,total,String::new(),vec![])
    }
    #[cfg(test)]
    pub(crate) fn jump_fixture(&mut self, target: i32) -> bool {
        self.jump(target, &[], None).is_some()
    }
    pub(crate) fn new() -> Self {
        Self {
            nodes: vec![],
            last_removed: Vec::new(),
            checkpoint: 0,
            changed: Default::default(),
            current: -1,
            saved: -1,
            text: vec![],
            retained_lossless: true,
        }
    }
    fn reconstruct(&self, mut i: usize) -> Option<Vec<u16>> {
        let replay = self.nodes.get(i)?.replay;
        let mut chain = vec![];
        while self.nodes[i].offset >= 0 {
            chain.push(i);
            i = self.nodes[i].parent as usize;
        }
        let mut text = unpack(&self.nodes[i].text)?;
        // Scattered edits have no adjacent replay runs. Preserve the original
        // direct splice loop, without even testing merge eligibility per edit.
        if replay.groups == replay.depth {
            for j in chain.into_iter().rev() {
                let n = &self.nodes[j];
                if !apply(&mut text, Delta {
                    offset: n.offset as usize,
                    removed: n.removed,
                    inserted: unpack(&n.text)?,
                }) {
                    return None;
                }
            }
            return Some(text);
        }
        let mut pending: Option<Delta> = None;
        for j in chain.into_iter().rev() {
            let n = &self.nodes[j];
            let mut delta = Delta {
                offset: n.offset as usize,
                removed: n.removed,
                inserted: unpack(&n.text)?,
            };
            if let Some(previous) = pending.as_mut()
                && merge_replay(&text, previous, &mut delta)
            {
                continue;
            }
            if let Some(previous) = pending.replace(delta)
                && !apply(&mut text, previous)
            {
                return None;
            }
        }
        if let Some(previous) = pending
            && !apply(&mut text, previous)
        {
            return None;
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
        // A current, final full snapshot is already reconstructed when we
        // validate its payload. Retain that exact Vec instead of inflating the
        // same snapshot again. Earlier snapshots still drop immediately:
        // never hold a large active snapshot while validating later branches.
        let reuse_final = h.current == count - 1 && h.nodes.last()?.offset == -1;
        let mut final_text = None;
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
            let decoded = unpack(&n.text)?;
            let inserted = decoded.len();
            if reuse_final && i + 1 == h.nodes.len() {
                final_text = Some(decoded);
            } else {
                drop(decoded);
            }
            let mut size = inserted;
            let mut replay = ReplayBudget::default();
            if n.offset >= 0 {
                let parent = n.parent as usize;
                if (n.offset as usize).checked_add(n.removed)? > sizes[parent] {
                    return None;
                }
                size = size.checked_add(sizes[parent] - n.removed)?;
                replay = ReplayBudget::after(&h.nodes[parent], n.offset as usize, n.removed, inserted);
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
            h.nodes[i].replay = replay;
        }
        h.text = match final_text {
            Some(text) => text,
            None => h.reconstruct(h.current as usize)?,
        };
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
        // The first full record is already the root snapshot. There is no
        // previous text to diff or splice. Copy directly into retained UTF-16
        // rather than allocate a full temporary inserted Delta as well.
        if parent < 0 && pos < 0 && self.nodes.is_empty() && self.text.is_empty() {
            self.text = data.to_vec();
            self.retained_lossless = char::decode_utf16(data.iter().copied()).all(|c| c.is_ok());
            self.current = 0;
            self.saved = 0;
            self.nodes.push(Revision {
                parent,
                preferred: -1,
                text: pack(data),
                time,
                cursors,
                offset: -1,
                removed: 0,
                replay: ReplayBudget::default(),
            });
            return true;
        }
        // Both forms borrow the caller’s UTF-16 until the splice completes.
        let (start, removed, inserted) = if pos >= 0 {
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
            (start, removed, data)
        } else {
            if parent >= 0 && self.text == data {
                return true;
            }
            let b = diff_bounds(&self.text, data);
            (b.offset, b.removed, &data[b.offset..b.offset + b.inserted])
        };
        let mut replay = if parent < 0 {
            ReplayBudget::default()
        } else {
            ReplayBudget::after(
                &self.nodes[parent as usize],
                start,
                removed,
                inserted.len(),
            )
        };
        let next_len = self.text.len() - removed + inserted.len();
        if replay.needs_snapshot(next_len) {
            replay = ReplayBudget::default();
        }
        let offset = start as i32;
        let payload = (replay.depth != 0).then(|| pack(inserted));
        let lossless = self.retained_lossless &&
            char::decode_utf16(inserted.iter().copied()).all(|c|c.is_ok());
        self.last_removed.clear();
        if lossless && replay.depth != 0 && removed != 0 &&
            removed <= INVERSE_LIMIT && inserted.len() <= INVERSE_LIMIT {
            self.last_removed.extend_from_slice(&self.text[start..start+removed]);
        }
        if !apply_edit(&mut self.text, start, removed, inserted.iter().copied()) {
            self.last_removed.clear();
            return false;
        }
        self.retained_lossless = lossless;
        self.current = self.nodes.len() as i32;
        if parent >= 0 {
            self.mark_changed(parent as usize);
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
            offset: if replay.depth == 0 { -1 } else { offset },
            removed: if replay.depth == 0 { 0 } else { removed },
            replay,
        });
        true
    }
    fn jump(&mut self, target: i32, cursors: &[[i32; 2]], live_before: Option<&[u16]>) -> Option<EditBounds> {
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
        // Adjacent redo and insertion-only undo use the stored delta.
        // A short deletion or replacement can also undo directly when
        // its removed units still belong to the newest graph node.
        let direct = if live_before.is_none() && self.retained_lossless {
            if next.parent == self.current && next.offset >= 0 {
                unpack(&next.text).map(|inserted| Delta {
                    offset: next.offset as usize, removed: next.removed, inserted,
                })
            } else if active.parent == i && active.offset >= 0 &&
                (active.removed == 0 || (self.current as usize + 1 == self.nodes.len()
                    && active.removed == self.last_removed.len())) {
                unpack(&active.text).and_then(|inserted| {
                    let offset=active.offset as usize;
                    let end=offset.checked_add(inserted.len())?;
                    (self.text.get(offset..end)==Some(inserted.as_slice())).then_some(Delta{
                        offset,removed:inserted.len(),inserted:self.last_removed[..active.removed].to_vec(),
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
        if live_before.is_none() {
            self.sync_cursors(cursors, old_len);
        }
        if parent >= 0 && self.nodes[parent as usize].preferred != i {
            self.mark_changed(parent as usize);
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
    // Unicode whitespace is entirely in the BMP. Each surrogate unit
    // is non-whitespace, just like its decoded supplementary scalar or
    // replacement character, so the count of word boundaries is unchanged.
    for &unit in text {
        let next = char::from_u32(u32::from(unit)).is_some_and(char::is_whitespace);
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

#[cfg(test)]
#[test]
fn word_count_unit_classification_preserves_unicode_boundaries() {
    // Guard the Unicode property assumption against future std updates.
    for codepoint in 0x10000..=0x10ffff {
        assert!(!char::from_u32(codepoint).unwrap().is_whitespace());
    }
    let reference = |text: &[u16]| {
        let mut words = 0;
        let mut space = true;
        for scalar in char::decode_utf16(text.iter().copied()) {
            let next = scalar.unwrap_or(char::REPLACEMENT_CHARACTER).is_whitespace();
            words += usize::from(space && !next);
            space = next;
        }
        words
    };
    for unit in 0..=u16::MAX {
        for text in [[unit, 32, unit], [32, unit, 32],
            [unit, 0xd800, 0xdc00], [0xd800, unit, 32], [32, unit, 0xdc00]] {
            assert_eq!(count_words(&text), reference(&text));
        }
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
unsafe extern "C" fn history_restore_root(
    h: &mut History,
    json: *const c_char,
    data: *const u16,
    len: usize,
) -> bool {
    let expected = unsafe { std::slice::from_raw_parts(data, len) };
    let Some(restored) = History::load(unsafe { super::input(json) }, expected) else {
        return false;
    };
    *h = restored;
    true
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
        h.sync_cursors(cursors, h.text.len());
    }
    super::output(serde_json::to_string(h).unwrap())
}
impl History {
    pub(crate) fn graph_state(&self) -> (usize, i32, i32) {
        (self.nodes.len(), self.current, self.saved)
    }
    pub(crate) fn graph_rows(&self) -> impl ExactSizeIterator<Item = (i32, [u8; 8])> + '_ {
        self.nodes.iter().map(|node| {
            let mut time = [b' '; 8];
            if let Some(bytes) = node.time.as_bytes().get(11..19) {
                time.copy_from_slice(bytes);
            }
            (node.parent, time)
        })
    }
}
#[unsafe(no_mangle)]
extern "C" fn history_actions(h: &History) -> u32 {
    let Some(node) = usize::try_from(h.current).ok().and_then(|i| h.nodes.get(i)) else { return 0 };
    u32::from(node.parent >= 0) | (u32::from(node.preferred >= 0) << 1)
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
    let cursors = if n == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(c,n) } };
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
    h.sync_cursors(cursors, h.text.len());
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) enum PatchTier {
    Legacy,
    Extended,
}
impl History {
    // Borrow the native cursor list until a changed, valid set needs storing.
    // Undo validates against the outgoing length even after applying the edit.
    fn sync_cursors(&mut self, cursors: &[[i32; 2]], limit: usize) {
        let i = self.current as usize;
        if let Some(node) = self.nodes.get_mut(i)
            && node.cursors != cursors
            && cursors.iter().flatten().all(|&p| p >= 0 && p as usize <= limit)
        {
            node.cursors = cursors.to_vec();
            self.mark_changed(i);
        }
    }

    fn mark_changed(&mut self, i: usize) {
        // Appended revisions are serialized in full by every cumulative patch.
        // Only modifications to nodes in the base need individual updates.
        if i < self.checkpoint {
            self.changed.insert(i);
        }
    }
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
    // Cheap shape preflight; the workspace admits extended patches only after
    // checking their aggregate size and the actual bytes already written.
    pub(crate) fn patch_tier(&self) -> Option<PatchTier> {
        let append=self.nodes.len().checked_sub(self.checkpoint)?;
        if self.checkpoint==0 || append>=1024 || self.changed.len()>256 {
            return None;
        }
        // The old changed set included appended nodes. Counting all appends
        // here conservatively identifies writes that cross its former limit.
        Some(if append>=128 || self.changed.len().saturating_add(append)>256 {
            PatchTier::Extended
        } else {
            PatchTier::Legacy
        })
    }
    // Upper bound for compact JSON, including workspace-added dirty/cursor
    // fields. Base64 is ASCII; times can contain escaped UTF-8/control bytes.
    // Calculated only when any tab requests an extended patch.
    pub(crate) fn patch_estimate(&self) -> u64 {
        let mut bytes=160u64;
        for node in &self.nodes[self.checkpoint..] {
            bytes=bytes.saturating_add(192)
                .saturating_add(node.text.len() as u64)
                .saturating_add((node.time.len() as u64).saturating_mul(6))
                .saturating_add((node.cursors.len() as u64).saturating_mul(32));
        }
        for &i in self.changed.range(..self.checkpoint) {
            bytes=bytes.saturating_add(64)
                .saturating_add((self.nodes[i].cursors.len() as u64).saturating_mul(32));
        }
        bytes
    }
    // A cumulative patch can be replaced atomically without a journal replay
    // chain. Caller has preflighted every tab without mutating its history.
    pub(crate) fn patch(&self) -> serde_json::Value {
        debug_assert!(self.patch_tier().is_some());
        let updates: Vec<_> = self
            .changed
            .range(..self.checkpoint)
            .map(|&i| {
                let node = &self.nodes[i];
                (i, node.preferred, &node.cursors)
            })
            .collect();
        serde_json::json!({"updates":updates,"current":self.current,"saved":self.saved,"append":&self.nodes[self.checkpoint..]})
    }
}

#[cfg(test)]
mod branch_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn reframe_preserves_branches_coordinates_and_atomic_refusal() {
        let mut h = History::new();
        let root: Vec<_> = "a😀b".encode_utf16().collect();
        assert!(h.record(&root,-1,0,root.len(),String::new(),vec![[1,3]]));
        assert!(h.record(&[88],3,0,root.len()+1,String::new(),vec![[4,4]]));
        assert!(h.jump(-2,&[[4,4]],None).is_some());
        assert!(h.record(&[89],0,0,root.len()+1,String::new(),vec![[1,1]]));
        h.checkpoint();
        let old = h.clone();
        let before = serde_json::to_value(&h).unwrap();
        let prefix: Vec<_> = "\n🌟".encode_utf16().collect();
        let suffix: Vec<_> = "z\n".encode_utf16().collect();
        assert!(h.reframe(&prefix,&suffix,1,1024).is_none());
        assert_eq!(serde_json::to_value(&h).unwrap(),before);
        assert_eq!(h.text, old.text);
        assert_eq!(h.checkpoint, old.checkpoint);
        assert!(h.reframe(&prefix,&suffix,65536,1).is_none());
        assert_eq!(serde_json::to_value(&h).unwrap(),before);
        assert!(h.reframe(&prefix,&suffix,65536,65536).is_some());
        assert_eq!(h.graph_state(),old.graph_state());
        assert_eq!(h.checkpoint,0);
        for i in 0..h.nodes.len() {
            let expected = [&prefix[..], &old.reconstruct(i).unwrap(), &suffix[..]].concat();
            assert_eq!(h.reconstruct(i).unwrap(),expected);
            let a=&h.nodes[i];let b=&old.nodes[i];
            assert_eq!((a.parent,a.preferred),(b.parent,b.preferred));
            assert_eq!(a.cursors,b.cursors.iter().map(|r| {
                [r[0]+prefix.len() as i32,r[1]+prefix.len() as i32]
            }).collect::<Vec<_>>());
            assert_eq!(a.offset,if b.offset<0 {b.offset} else {b.offset+prefix.len() as i32});
        }
        assert!(h.jump(-2,&[],None).is_some());
        assert_eq!(h.text,[&prefix[..],&root[..],&suffix[..]].concat());
        assert!(h.jump(-3,&[],None).is_some());
        assert_eq!(h.text,[&prefix[..],&old.text[..],&suffix[..]].concat());
        let loaded=History::validated(&serde_json::to_string(&h).unwrap()).unwrap();
        assert_eq!(loaded.text,h.text);
    }

    fn sequential(h: &History, mut i: usize) -> Option<Vec<u16>> {
        let mut chain = Vec::new();
        while h.nodes.get(i)?.offset >= 0 {
            chain.push(i);
            i = h.nodes[i].parent.try_into().ok()?;
        }
        let mut text = unpack(&h.nodes.get(i)?.text)?;
        for i in chain.into_iter().rev() {
            let node = &h.nodes[i];
            if !apply(&mut text, Delta {
                offset: node.offset as usize,
                removed: node.removed,
                inserted: unpack(&node.text)?,
            }) {
                return None;
            }
        }
        Some(text)
    }
    fn snapshots(h: &History) -> usize {
        h.nodes.iter().filter(|n| n.offset < 0).count()
    }
    #[test]
    fn direct_root_matches_full_delta_and_lossy_reconstruction() {
        for data in [vec![], vec![0], "a\n\r\u{2029}日😀".encode_utf16().collect(),
                     vec![0xd800, 65, 0xdc00], vec![0xdc00, 0xd800]] {
            let time = "2026-01-01T00:00:00.000".to_owned();
            let cursors = vec![[0, 0], [data.len() as i32, data.len() as i32]];
            let mut old = History::new();
            let delta = diff(&old.text, &data);
            old.retained_lossless = char::decode_utf16(delta.inserted.iter().copied()).all(|c| c.is_ok());
            assert!(apply(&mut old.text, delta));
            old.current = 0;
            old.saved = 0;
            old.nodes.push(Revision{
                parent: -1, preferred: -1, text: pack(&old.text), time: time.clone(),
                cursors: cursors.clone(), offset: -1, removed: 0, replay: ReplayBudget::default(),
            });
            let mut h = History::new();
            assert!(!h.record(&data, 0, 0, data.len(), time.clone(), cursors.clone()));
            assert!(h.record(&data, -1, 0, data.len(), time, cursors));
            assert_eq!(h.text, data);
            assert_eq!(h.retained_lossless, old.retained_lossless);
            assert_eq!(serde_json::to_string(&h).unwrap(), serde_json::to_string(&old).unwrap());
            assert_eq!(h.reconstruct(0), old.reconstruct(0));
            assert_eq!(h.graph_state(), (1, 0, 0));
            let at=h.text.len();
            assert!(h.record_fixture(&[66], at as i32, 0, at+1));
            h.jump(-2, &[], None).unwrap();
            assert_eq!(h.text, old.reconstruct(0).unwrap());
            h.jump(-3, &[], None).unwrap();
            assert_eq!(h.reconstruct(1).unwrap(), h.text);
        }
    }
    #[test]
    fn validated_current_final_snapshot_reuses_exact_reconstruction() {
        // Historical trees may contain full checkpoint revisions on branches.
        // Validate all payloads and cursor ranges even when the active one is
        // a complete snapshot.
        let mut h = History::new();
        let root = "root 日😀\n".encode_utf16().collect::<Vec<_>>();
        assert!(h.record_fixture(&root, -1, 0, root.len()));
        let next = "branch 😀\n".encode_utf16().collect::<Vec<_>>();
        h.nodes.push(Revision {
            parent: 0,
            preferred: -1,
            text: pack(&next),
            time: String::new(),
            cursors: vec![[0, next.len() as i32]],
            offset: -1,
            removed: 0,
            replay: ReplayBudget::default(),
        });
        h.nodes[0].preferred = 1;
        h.current = 1;
        h.saved = 1;
        let json = serde_json::to_string(&h).unwrap();
        let loaded = History::validated(&json).unwrap();
        assert_eq!(loaded.text, next);
        assert_eq!(loaded.reconstruct(1).unwrap(), loaded.text);
        assert_eq!(loaded.graph_state(), (2, 1, 1));
        assert!(History::load(&json, &next).is_some());
        assert!(History::load(&json, &root).is_none());
        // Earlier current full snapshot and current delta retain old replay.
        h.current = 0;
        assert_eq!(History::validated(&serde_json::to_string(&h).unwrap()).unwrap().text, root);
        h.current = 1;
        h.text = next.clone();
        assert!(h.record_fixture(&[65], next.len() as i32, 0, next.len() + 1));
        let loaded = History::validated(&serde_json::to_string(&h).unwrap()).unwrap();
        assert_eq!(loaded.text, h.text);
        assert_eq!(loaded.reconstruct(2).unwrap(), loaded.text);
        h.current = 1;
        h.nodes[2].text = "bad base64".into();
        assert!(History::validated(&serde_json::to_string(&h).unwrap()).is_none());
        h.nodes.pop();
        h.nodes[1].preferred = -1;
        h.nodes[0].text = "bad base64".into();
        assert!(History::validated(&serde_json::to_string(&h).unwrap()).is_none());
        h.nodes[0].text = pack(&root);
        h.nodes[1].cursors = vec![[0, next.len() as i32 + 1]];
        assert!(History::validated(&serde_json::to_string(&h).unwrap()).is_none());
    }
    #[test]
    fn validated_final_snapshot_rejects_bad_metadata_and_payload() {
        use base64::prelude::*;
        use flate2::{Compression, read::ZlibEncoder};
        use std::io::Read;
        let mut h = History::new();
        assert!(h.record_fixture(&[], -1, 0, 0));
        let empty = serde_json::to_string(&h).unwrap();
        assert!(History::validated(&empty).unwrap().text.is_empty());
        let root = "a😀日\n".encode_utf16().collect::<Vec<_>>();
        h.nodes[0].text = pack(&root);
        let json = serde_json::to_value(&h).unwrap();
        let node = json["nodes"][0].clone();
        // Root and preferred links, saved/current, negative/out-of-range
        // cursors, incomplete zlib, trailing bytes, and invalid UTF-8 must
        // retain the exact rejection behavior of the old validator.
        for (key, value) in [
            ("parent", json!(0)), ("offset", json!(-2)),
            ("preferred", json!(0)), ("cursors", json!([[-1, 0]])),
            ("cursors", json!([[0, root.len() + 1]])),
        ] {
            let mut bad = json.clone();
            bad["nodes"][0][key] = value;
            assert!(History::validated(&bad.to_string()).is_none(), "{key}");
        }
        for key in ["saved", "current"] {
            let mut bad = json.clone();
            bad[key] = json!(1);
            assert!(History::validated(&bad.to_string()).is_none(), "{key}");
        }
        let mut compressed = BASE64_STANDARD.decode(node["text"].as_str().unwrap()).unwrap();
        compressed.push(0);
        let mut bad = json.clone();
        bad["nodes"][0]["text"] = json!(BASE64_STANDARD.encode(&compressed));
        assert!(History::validated(&bad.to_string()).is_none());
        compressed.truncate(5);
        bad["nodes"][0]["text"] = json!(BASE64_STANDARD.encode(&compressed));
        assert!(History::validated(&bad.to_string()).is_none());
        let mut invalid_utf8 = 1_u32.to_be_bytes().to_vec();
        ZlibEncoder::new(&[0xff][..], Compression::fast())
            .read_to_end(&mut invalid_utf8).unwrap();
        bad["nodes"][0]["text"] = json!(BASE64_STANDARD.encode(invalid_utf8));
        assert!(History::validated(&bad.to_string()).is_none());
        bad["nodes"][0]["text"] = json!(BASE64_STANDARD.encode([0x20, 0x00, 0x00, 0x01]));
        assert!(History::validated(&bad.to_string()).is_none());
    }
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
    fn full_and_incremental_replacements_own_the_same_revision() {
        let mut h = History::new();
        let base: Vec<_> = "a😀z".encode_utf16().collect();
        assert!(h.record(&base, -1, 0, base.len(), String::new(), vec![]));
        let mut full = h.clone();
        let expected: Vec<_> = "a日🌱z".encode_utf16().collect();
        {
            let input = expected.clone();
            assert!(h.record(&input[1..4], 1, 2, input.len(), String::new(), vec![]));
            assert!(full.record(&input, -1, 0, input.len(), String::new(), vec![]));
        }
        assert_eq!(json!(h), json!(full));
        for history in [h, full] {
            assert_eq!(history.text, expected);
            assert_eq!(history.reconstruct(0).unwrap(), base);
            assert_eq!(history.reconstruct(1).unwrap(), expected);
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
            assert_eq!(&h.reconstruct(i).unwrap(), v);
            assert_eq!(&sequential(&h,i).unwrap(), v);
        }
        h.jump(4, &[], None).unwrap();
        assert!(h.record(&[65], -1, 0, 1, String::new(), vec![]));
        h.jump(-2, &[], None).unwrap();
        h.jump(-3, &[], None).unwrap();
        assert_eq!(h.text, [65]);
    }
    #[test]
    fn short_inverse_is_bounded_transient_and_branch_local() {
        let root: Vec<_> = "a😀\n日".repeat(1024).encode_utf16().collect();
        let mut h = History::new();
        assert!(h.record_fixture(&root, -1, 0, root.len()));
        assert!(h.record_fixture(&[90], 1, 3, root.len()-2));
        let first = h.current;
        assert_eq!(h.last_removed, root[1..4]);
        let mut reframed = h.clone();
        reframed.reframe(&[65], &[66], usize::MAX, usize::MAX).unwrap();
        assert!(reframed.last_removed.is_empty());
        assert!(reframed.jump_fixture(-2));
        assert_eq!(reframed.text, [&[65][..], root.as_slice(), &[66]].concat());
        let saved = serde_json::to_string(&h).unwrap();
        let restored = History::validated(&saved).unwrap();
        assert!(restored.last_removed.is_empty());
        assert_eq!(serde_json::to_string(&restored).unwrap(), saved);
        assert!(h.linewise_snapshot(true, usize::MAX).unwrap().last_removed.is_empty());
        h.checkpoint();
        for _ in 0..3 {
            let ptr = h.text.as_ptr();
            assert!(h.jump_fixture(-2));
            assert_eq!(h.text, root);
            assert_eq!(h.text.as_ptr(), ptr);
            assert!(h.jump_fixture(-3));
            assert_eq!(h.text, restored.text);
            assert!(h.changed.is_empty());
        }
        assert!(h.jump_fixture(-2));
        assert!(h.record_fixture(&[], 3, 3, root.len()-3));
        assert_eq!(h.last_removed, root[3..6]);
        assert!(h.jump_fixture(first));
        assert!(h.jump_fixture(-2));
        assert_eq!(h.text, root);
        assert!(h.record_fixture(&[], 0, 130, root.len()-130));
        assert!(h.last_removed.is_empty());
        assert!(h.jump_fixture(-2));
        assert_eq!(h.text, root);
    }

    #[test]
    fn history_jump_splices_match_reconstruction() {
        fn check(h: &mut History, target: i32, live: Option<&[u16]>) {
            let resolved = match target {-2=>h.nodes[h.current as usize].parent,
                -3=>h.nodes[h.current as usize].preferred,i=>i};
            let mut ui=live.unwrap_or(&h.text).to_vec();
            let oracle=h.reconstruct(resolved as usize).unwrap();
            let old=h.current;
            let bounds=h.jump(target,&[[0,0]],live).unwrap();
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
        // Replacement and deletion also restore the exact parent text.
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
        h.jump(branch,&[[i32::MAX,i32::MAX]],Some(&live)).unwrap();
        assert_eq!(h.nodes[previous as usize].cursors,kept);
        let mut h=History::validated(&serde_json::to_string(&h).unwrap()).unwrap();
        check(&mut h,100,None);
        // A prior lossy UTF-16 payload must not leak into the direct path.
        let mut bad=History::new();
        assert!(bad.record(&[0xd800],-1,0,1,String::new(),vec![[0,0]]));
        assert!(bad.record(&[65],1,0,2,String::new(),vec![[0,0]]));
        assert!(!bad.retained_lossless);
        // The fallback splice replaces the invalid standalone surrogate.
        let b=bad.jump(-2,&[[0,0]],None).unwrap();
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
        h.jump(-3,&[[i32::MAX,i32::MAX]],None).unwrap();
        assert_eq!(h.nodes[0].cursors,old);
        assert!(History::validated(&serde_json::to_string(&h).unwrap()).is_some());
    }
    #[test]
    fn checkpoint_budget_and_contiguous_replay_survive_reload() {
        let base = vec![65u16; 4 * MIB_UNITS];
        let mut h = History::new();
        assert!(h.record(&base,-1,0,base.len(),String::new(),vec![]));
        for _ in 0..192 {
            let pos=h.text.len();
            assert!(h.record(&[66],pos as i32,0,pos+1,String::new(),vec![]));
        }
        assert_eq!(snapshots(&h),1);
        assert_eq!(h.nodes[192].replay.groups,1);
        assert_eq!(h.nodes[192].replay.depth,192);
        for i in [1,63,127,191] {
            assert_eq!(h.reconstruct(i),sequential(&h,i));
        }
        let serialized=serde_json::to_string(&h).unwrap();
        let tree:serde_json::Value=serde_json::from_str(&serialized).unwrap();
        assert!(tree["nodes"].as_array().unwrap().iter().all(|n| n.get("replay").is_none() && n.get("depth").is_none()));
        let mut h=History::validated(&serialized).unwrap();
        assert_eq!(h.nodes[192].replay.groups,1);
        for _ in 192..256 {
            let pos=h.text.len();
            assert!(h.record(&[66],pos as i32,0,pos+1,String::new(),vec![]));
        }
        assert_eq!(snapshots(&h),2);
        assert_eq!(h.nodes[256].offset,-1);
        let far=h.reconstruct(255).unwrap();
        h.jump(64,&[],None).unwrap();
        assert!(h.record(&[67],h.text.len() as i32,0,h.text.len()+1,String::new(),vec![]));
        assert_eq!(h.nodes[h.current as usize].replay.depth,65);
        assert_eq!(h.nodes[h.current as usize].replay.groups,1);
        assert_eq!(h.reconstruct(255).unwrap(),far);
        assert_eq!(h.reconstruct(h.current as usize).unwrap(),sequential(&h,h.current as usize).unwrap());
        assert!(History::validated(&serde_json::to_string(&h).unwrap()).is_some());
    }
    #[test]
    fn scattered_small_and_payload_budgets_remain_bounded() {
        let base = vec![65u16; 4 * MIB_UNITS];
        let mut scattered=History::new();
        assert!(scattered.record(&base,-1,0,base.len(),String::new(),vec![]));
        for i in 0..64 {
            let pos=scattered.text.len()-if i%2==0 {8} else {16};
            assert!(scattered.record(&[66],pos as i32,0,scattered.text.len()+1,String::new(),vec![]));
        }
        assert_eq!(scattered.nodes[63].replay.groups,63);
        assert_eq!(snapshots(&scattered),2);
        assert_eq!(scattered.reconstruct(63),sequential(&scattered,63));
        let mut deletes=History::new();
        assert!(deletes.record(&base,-1,0,base.len(),String::new(),vec![]));
        for _ in 0..192 {
            assert!(deletes.record(&[],deletes.text.len() as i32-1,1,deletes.text.len()-1,String::new(),vec![]));
        }
        assert_eq!(snapshots(&deletes),1);
        assert_eq!(deletes.nodes[192].replay.groups,1);
        assert_eq!(deletes.reconstruct(191),sequential(&deletes,191));
        let mut payload=History::new();
        assert!(payload.record(&base,-1,0,base.len(),String::new(),vec![]));
        let large=vec![67u16;2*MIB_UNITS];
        assert!(payload.record(&large,base.len() as i32,0,base.len()+large.len(),String::new(),vec![]));
        assert_eq!(snapshots(&payload),1);
        for _ in 1..64 {
            assert!(payload.record(&[66],payload.text.len() as i32,0,payload.text.len()+1,String::new(),vec![]));
        }
        assert_eq!(snapshots(&payload),2);
        let mut small=History::new();
        assert!(small.record(&[65],-1,0,1,String::new(),vec![]));
        for _ in 0..64 {
            assert!(small.record(&[66],small.text.len() as i32,0,small.text.len()+1,String::new(),vec![]));
        }
        assert_eq!(snapshots(&small),2);
    }
    #[test]
    fn coalescing_does_not_hide_invalid_unicode_intermediates() {
        let base:Vec<_>="😀😃x".encode_utf16().collect();
        for positions in [[0,0],[2,0]] {
            let mut h=History::new();
            assert!(h.record(&base,-1,0,base.len(),String::new(),vec![]));
            for pos in positions {
                assert!(h.record(&[],pos,2,h.text.len()-2,String::new(),vec![]));
            }
            assert_eq!(h.reconstruct(2),Some(vec![b'x' as u16]));
            assert_eq!(h.reconstruct(2),sequential(&h,2));
        }
        for (first,second,removed,inserted) in [(0,0,1,vec![]),(1,0,1,vec![]),(1,2,0,vec![65])] {
            let mut h=History::new();
            assert!(h.record(&base,-1,0,base.len(),String::new(),vec![]));
            let mut tree=serde_json::to_value(h).unwrap();
            for (i,pos) in [first,second].into_iter().enumerate() {
                tree["nodes"].as_array_mut().unwrap().push(json!({
                    "parent":i,"preferred":-1,"text":pack(&inserted),"time":"","cursors":[],
                    "offset":pos,"removed":removed
                }));
            }
            tree["current"]=json!(2);
            let mut malformed:History=serde_json::from_value(tree.clone()).unwrap();
            malformed.nodes[2].replay.depth=2;
            malformed.nodes[2].replay.groups=1;
            assert!(sequential(&malformed,2).is_none());
            assert!(malformed.reconstruct(2).is_none());
            assert!(History::validated(&tree.to_string()).is_none());
        }
    }
    #[test]
    fn merged_insert_buffer_has_a_hard_bound() {
        let mut first=Delta{offset:0,removed:0,inserted:vec![65;MERGED_INSERT_LIMIT-1]};
        let mut next=Delta{offset:MERGED_INSERT_LIMIT-1,removed:0,inserted:vec![66]};
        assert!(merge_replay(&[],&mut first,&mut next));
        assert_eq!(first.inserted.len(),MERGED_INSERT_LIMIT);
        let mut overflow=Delta{offset:MERGED_INSERT_LIMIT,removed:0,inserted:vec![67]};
        assert!(!merge_replay(&[],&mut first,&mut overflow));
        assert_eq!(first.inserted.len(),MERGED_INSERT_LIMIT);
        assert_eq!(overflow.inserted,[67]);
    }
    #[test]
    fn cumulative_patch_tracks_only_prefix_and_bounds_escaped_json() {
        let mut h=History::new();
        assert!(h.record_fixture(&[65],-1,0,1));
        assert!(h.record_fixture(&[66],1,0,2));
        h.checkpoint();
        let cursor=[[0,1]];
        unsafe {
            let exported=history_export(&mut h,cursor.as_ptr(),cursor.len());
            crate::release_string(exported);
        }
        assert!(h.changed.contains(&1));
        for i in 0..128 {
            let pos=h.text.len();
            let time=if i==5 {"\u{0001}\n\"\\🙂".to_owned()}else{String::new()};
            assert!(h.record(&[67],pos as i32,0,pos+1,time,vec![[0,1],[1,2]]));
            if i==126 { assert_eq!(h.patch_tier(),Some(PatchTier::Legacy)); }
        }
        assert_eq!(h.changed.len(),1);
        assert!(h.changed.range(h.checkpoint..).next().is_none());
        assert_eq!(h.patch_tier(),Some(PatchTier::Extended));
        let mut patch=h.patch();
        patch["dirty"]=json!(true);patch["cursor"]=json!(h.position());
        assert!(serde_json::to_vec(&patch).unwrap().len() as u64<=h.patch_estimate());
        assert_eq!(patch["updates"].as_array().unwrap().len(),1);
        assert_eq!(patch["append"].as_array().unwrap().len(),128);
        for _ in 128..1024 {
            assert!(h.record_fixture(&[67],h.text.len() as i32,0,h.text.len()+1));
        }
        assert_eq!(h.patch_tier(),None);
    }
}
