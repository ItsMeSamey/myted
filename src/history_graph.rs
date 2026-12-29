//! Rust-owned incremental revision-graph topology. Qt borrows immutable rows
//! for a synchronous paint pass; no widget, font or painter is owned here.
use crate::history::History;
use std::{ffi::c_void, ptr};

const RESET: u32 = 1;
const APPENDED: u32 = 2;
const CHANGED: u32 = 4;
const NO_PARENT: i32 = i32::MAX;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GraphRow {
    parent: i32,
    lane: i32,
    time: [u8; 8],
    has_child: u8,
    padding: [u8; 3],
}

#[repr(C)]
pub struct GraphView {
    rows: *const GraphRow,
    count: usize,
    current: i32,
    saved: i32,
    lanes: i32,
    flags: u32,
}

#[repr(C)]
pub struct GraphLabel {
    bytes: [u8; 32],
    len: usize,
}
impl GraphLabel {
    fn empty() -> Self {
        Self {
            bytes: [0; 32],
            len: 0,
        }
    }
    fn append(&mut self, bytes: &[u8]) {
        let end = self.len + bytes.len();
        self.bytes[self.len..end].copy_from_slice(bytes);
        self.len = end;
    }
}

pub struct GraphModel {
    rows: Vec<GraphRow>,
    minimum_parent: Vec<i32>,
    tree_base: usize,
    current: i32,
    saved: i32,
    lanes: i32,
    #[cfg(any(test, feature = "qa-fixtures"))]
    imported: u64,
}
impl GraphModel {
    fn new() -> Self {
        Self {
            rows: Vec::new(),
            minimum_parent: Vec::new(),
            tree_base: 0,
            current: -1,
            saved: -1,
            lanes: 0,
            #[cfg(any(test, feature = "qa-fixtures"))]
            imported: 0,
        }
    }

    fn reset(&mut self, release: bool) {
        if release {
            self.rows = Vec::new();
            self.minimum_parent = Vec::new();
        } else {
            self.rows.clear();
            self.minimum_parent.clear();
        }
        self.tree_base = 0;
        self.current = -1;
        self.saved = -1;
        self.lanes = 0;
    }

    fn view(&self, flags: u32) -> GraphView {
        GraphView {
            rows: if self.rows.is_empty() {
                ptr::null()
            } else {
                self.rows.as_ptr()
            },
            count: self.rows.len(),
            current: self.current,
            saved: self.saved,
            lanes: self.lanes,
            flags,
        }
    }

    fn sync_rows(
        &mut self,
        count: usize,
        current: i32,
        saved: i32,
        force_reset: bool,
        rows: impl Iterator<Item = (i32, [u8; 8])>,
    ) -> GraphView {
        let reset = force_reset || count < self.rows.len();
        let appended = count != self.rows.len();
        let changed = reset || appended || current != self.current || saved != self.saved;
        if !changed {
            return self.view(0);
        }
        if count > i32::MAX as usize {
            self.reset(true);
            return self.view(RESET | CHANGED);
        }
        if reset {
            // A tab reset can replace a huge graph with a tiny one. Keep
            // one spare doubling beyond the next graph's existing
            // power-of-two sizing for similar histories, but retire a
            // substantially larger high-water allocation rather than
            // retaining it until the dock is closed.
            let target = count.checked_next_power_of_two().unwrap_or(usize::MAX);
            let release = count == 0
                || self.rows.capacity() > target.saturating_mul(2)
                || self.minimum_parent.capacity() > target.saturating_mul(4);
            self.reset(release);
        }
        let first = self.rows.len();
        let tree_base = if count > self.tree_base {
            // Revision indices fit i32; the two-slot segment tree fits usize
            // on all supported 64-bit hosts. Reject overflow defensively.
            match count.checked_next_power_of_two() {
                Some(base) => base,
                None => {
                    self.reset(true);
                    return self.view(RESET | CHANGED);
                }
            }
        } else {
            self.tree_base
        };
        let Some(tree_size) = tree_base.checked_mul(2) else {
            self.reset(true);
            return self.view(RESET | CHANGED);
        };
        if self.rows.try_reserve(count - first).is_err()
            || self
                .minimum_parent
                .try_reserve_exact(tree_size.saturating_sub(self.minimum_parent.len()))
                .is_err()
        {
            // A failed graph allocation must not leave an old tab's topology
            // active or expose a partially imported model.
            self.reset(true);
            return self.view(RESET | CHANGED);
        }
        for (parent, time) in rows.skip(first).take(count - first) {
            let parent = if parent >= 0 && (parent as usize) < self.rows.len() {
                parent
            } else {
                -1
            };
            let lane = if parent >= 0 && self.rows[parent as usize].has_child == 0 {
                let row = &mut self.rows[parent as usize];
                row.has_child = 1;
                row.lane
            } else {
                let lane = self.lanes;
                self.lanes += 1;
                lane
            };
            self.rows.push(GraphRow {
                parent,
                lane,
                time,
                has_child: 0,
                padding: [0; 3],
            });
            #[cfg(any(test, feature = "qa-fixtures"))]
            {
                self.imported = self.imported.saturating_add(1);
            }
        }
        if self.rows.len() != count {
            self.reset(true);
            return self.view(RESET | CHANGED);
        }
        if tree_base != self.tree_base {
            self.tree_base = tree_base;
            self.minimum_parent.resize(tree_size, NO_PARENT);
            self.minimum_parent.fill(NO_PARENT);
            for (i, row) in self.rows.iter().enumerate() {
                if row.parent >= 0 {
                    self.minimum_parent[tree_base + i] = row.parent;
                }
            }
            for i in (1..tree_base).rev() {
                self.minimum_parent[i] =
                    self.minimum_parent[i * 2].min(self.minimum_parent[i * 2 + 1]);
            }
        } else {
            for i in first..self.rows.len() {
                let parent = self.rows[i].parent;
                if parent < 0 {
                    continue;
                }
                let mut at = tree_base + i;
                self.minimum_parent[at] = parent;
                at /= 2;
                while at != 0 {
                    let next = self.minimum_parent[at * 2].min(self.minimum_parent[at * 2 + 1]);
                    if self.minimum_parent[at] == next {
                        break;
                    }
                    self.minimum_parent[at] = next;
                    at /= 2;
                }
            }
        }
        let valid = |i: i32| {
            if i >= 0 && (i as usize) < count {
                i
            } else {
                -1
            }
        };
        self.current = valid(current);
        self.saved = valid(saved);
        self.view(CHANGED | (if reset { RESET } else { 0 }) | (if appended { APPENDED } else { 0 }))
    }

    fn visit_edges(&self, first: i32, last: i32, mut draw: impl FnMut(i32)) {
        if self.tree_base == 0 || first > last || last < 0 {
            return;
        }
        self.visit(1, 0, self.tree_base, first.max(0) as usize, last, &mut draw);
    }

    fn visit(
        &self,
        node: usize,
        begin: usize,
        end: usize,
        first: usize,
        last: i32,
        draw: &mut impl FnMut(i32),
    ) {
        if begin >= self.rows.len() || end <= first || self.minimum_parent[node] > last {
            return;
        }
        if end - begin == 1 {
            draw(begin as i32);
            return;
        }
        let mid = begin + (end - begin) / 2;
        self.visit(node * 2, begin, mid, first, last, draw);
        self.visit(node * 2 + 1, mid, end, first, last, draw);
    }

    fn label(&self, index: usize) -> GraphLabel {
        let Some(row) = self.rows.get(index) else {
            return GraphLabel::empty();
        };
        let mut label = GraphLabel::empty();
        // At most 10 digits, 3 spaces, 8 time bytes and "  saved".
        let mut digits = [0u8; 10];
        let mut at = digits.len();
        let mut value = index;
        loop {
            at -= 1;
            digits[at] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        label.append(&digits[at..]);
        label.append(b"   ");
        let mut first = 0;
        let mut last = row.time.len();
        while first < last && row.time[first] == b' ' {
            first += 1;
        }
        while first < last && row.time[last - 1] == b' ' {
            last -= 1;
        }
        label.append(&row.time[first..last]);
        if index as i32 == self.saved {
            label.append(b"  saved");
        }
        label
    }
}

#[unsafe(no_mangle)]
extern "C" fn history_graph_new() -> *mut GraphModel {
    Box::into_raw(Box::new(GraphModel::new()))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn history_graph_free(model: *mut GraphModel) {
    if !model.is_null() {
        drop(unsafe { Box::from_raw(model) });
    }
}
#[unsafe(no_mangle)]
extern "C" fn history_graph_sync(
    model: &mut GraphModel,
    history: &History,
    reset: bool,
) -> GraphView {
    let (count, current, saved) = history.graph_state();
    model.sync_rows(count, current, saved, reset, history.graph_rows())
}
#[unsafe(no_mangle)]
extern "C" fn history_graph_clear(model: &mut GraphModel) -> GraphView {
    model.reset(true);
    model.view(RESET | CHANGED)
}
#[cfg(feature = "qa-fixtures")]
#[unsafe(no_mangle)]
extern "C" fn history_graph_qa_imported(model: &GraphModel) -> u64 {
    model.imported
}
#[unsafe(no_mangle)]
extern "C" fn history_graph_visit(
    model: &GraphModel,
    first: i32,
    last: i32,
    context: *mut c_void,
    draw: Option<extern "C" fn(*mut c_void, i32)>,
) {
    if let Some(draw) = draw {
        // Callback is synchronous and may only borrow the graph, not mutate it.
        model.visit_edges(first, last, |index| draw(context, index));
    }
}
#[unsafe(no_mangle)]
extern "C" fn history_graph_label(model: &GraphModel, index: usize) -> GraphLabel {
    model.label(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(parents: &[i32]) -> impl Iterator<Item = (i32, [u8; 8])> + '_ {
        parents.iter().map(|&parent| (parent, *b"12:34:56"))
    }
    fn label(model: &GraphModel, index: usize) -> String {
        let label = model.label(index);
        String::from_utf8(label.bytes[..label.len].to_vec()).unwrap()
    }

    #[test]
    fn incremental_lanes_labels_and_reset_match_full_graph() {
        assert_eq!(std::mem::size_of::<GraphRow>(), 20);
        assert_eq!(
            std::mem::size_of::<GraphView>(),
            2 * std::mem::size_of::<usize>() + 4 * std::mem::size_of::<i32>()
        );
        let parents = [-1, 0, 0, 1, 2, 1, 4];
        let mut incremental = GraphModel::new();
        for count in 1..=parents.len() {
            incremental.sync_rows(count, count as i32 - 1, 1, false, rows(&parents[..count]));
            assert_eq!(incremental.imported, count as u64);
        }
        let mut full = GraphModel::new();
        full.sync_rows(parents.len(), 6, 1, false, rows(&parents));
        assert_eq!(incremental.rows, full.rows);
        assert_eq!(incremental.minimum_parent, full.minimum_parent);
        assert_eq!(
            full.rows.iter().map(|r| r.lane).collect::<Vec<_>>(),
            [0, 0, 1, 0, 1, 2, 1]
        );
        assert_eq!(label(&full, 0), "0   12:34:56");
        assert_eq!(label(&full, 1), "1   12:34:56  saved");
        assert_eq!(label(&full, 99), "");
        let old = full.imported;
        let view = full.sync_rows(parents.len(), 6, 1, false, rows(&parents));
        assert_eq!(view.flags, 0);
        assert_eq!(full.imported, old);
        let view = full.sync_rows(2, 1, 0, true, rows(&[-1, 0]));
        assert_eq!(view.flags & RESET, RESET);
        assert_eq!(view.count, 2);
        assert_eq!(full.imported, old + 2);
        full.reset(true);
        let view = full.view(RESET);
        assert!(view.rows.is_null());
        assert_eq!((view.count, view.current, view.saved), (0, -1, -1));
        assert_eq!(
            (full.rows.capacity(), full.minimum_parent.capacity()),
            (0, 0)
        );
    }

    #[test]
    fn graph_reset_releases_large_high_water_only_when_target_is_much_smaller() {
        let mut graph = GraphModel::new();
        let large = 65_536usize;
        let chain = |n: usize| (0..n).map(|i| (i as i32 - 1, *b"12:34:56"));
        graph.sync_rows(large, large as i32 - 1, 0, false, chain(large));
        let high_water = (graph.rows.capacity(), graph.minimum_parent.capacity());
        assert!(high_water.0 >= large && high_water.1 >= large * 2);

        // A similarly sized tab reset reuses both backing allocations.
        let similar = large - 1;
        let view = graph.sync_rows(similar, similar as i32 - 1, 0, true, chain(similar));
        assert_eq!(view.flags & RESET, RESET);
        assert_eq!((graph.rows.capacity(), graph.minimum_parent.capacity()), high_water);

        // A tiny tab must not keep the old large presentation arrays.
        let tiny = [-1, 0, 0];
        let before = graph.imported;
        let view = graph.sync_rows(tiny.len(), 2, 1, true, rows(&tiny));
        assert_eq!((view.count, view.current, view.saved), (3, 2, 1));
        assert_eq!(view.flags & RESET, RESET);
        assert_eq!(graph.imported, before + tiny.len() as u64);
        assert!(graph.rows.capacity() <= 8);
        assert!(graph.minimum_parent.capacity() <= 16);
        let mut fresh = GraphModel::new();
        fresh.sync_rows(tiny.len(), 2, 1, false, rows(&tiny));
        assert_eq!(graph.rows, fresh.rows);
        assert_eq!(graph.minimum_parent, fresh.minimum_parent);

        // Incremental append after the release still preserves topology.
        let appended = [-1, 0, 0, 1];
        let before = graph.imported;
        let view = graph.sync_rows(appended.len(), 3, 1, false, rows(&appended));
        assert_eq!(view.flags & RESET, 0);
        assert_eq!(view.flags & APPENDED, APPENDED);
        assert_eq!(graph.imported, before + 1);
        fresh.sync_rows(appended.len(), 3, 1, false, rows(&appended));
        assert_eq!(graph.rows, fresh.rows);
        assert_eq!(graph.minimum_parent, fresh.minimum_parent);

        graph.sync_rows(0, -1, -1, true, std::iter::empty());
        assert_eq!((graph.rows.capacity(), graph.minimum_parent.capacity()), (0, 0));
    }

    #[test]
    fn visible_edge_index_matches_brute_force_after_each_append() {
        let mut parents = vec![-1];
        let mut seed = 721u32;
        for i in 1..2048 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            parents.push((seed as usize % i) as i32);
        }
        let mut graph = GraphModel::new();
        for n in [1, 2, 3, 15, 16, 17, 255, 256, 257, 1023, 1024, 2048] {
            graph.sync_rows(n, n as i32 - 1, 0, false, rows(&parents[..n]));
            for first in (0..n).step_by(13) {
                let last = (first + 25).min(n - 1);
                let expected: Vec<_> = (first..n)
                    .filter(|&i| parents[i] >= 0 && parents[i] <= last as i32)
                    .map(|i| i as i32)
                    .collect();
                let mut actual = Vec::new();
                graph.visit_edges(first as i32, last as i32, |i| actual.push(i));
                assert_eq!(actual, expected);
            }
        }
        graph.sync_rows(
            3,
            2,
            0,
            true,
            [(99, *b"        "), (-1, *b"  1:2   "), (2, *b"        ")].into_iter(),
        );
        assert!(graph.rows.iter().all(|r| r.parent == -1));
        assert_eq!(label(&graph, 1), "1   1:2");
    }
}
