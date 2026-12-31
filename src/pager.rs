use crate::{encoding, history::History, input, large, output};
use base64::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, ffi::c_char, io, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct FrameRef {
    id: u64,
    offset: u64,
    length: Option<usize>, // None only for legacy cached page histories
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct CachedFrame {
    frame: FrameRef,
    hash: String,
    stamp: Option<large::FileStamp>,
    #[serde(default)]
    newline: Option<String>,
    history: Value,
}
#[derive(Clone, Default)]
pub struct Pager {
    offset: u64,
    size: u64,
    original: Vec<u8>,
    stamp: Option<large::FileStamp>,
    frame_id: u64,
    next_frame_id: u64,
    previous: Vec<FrameRef>,
    forward: Vec<FrameRef>,
    pages: BTreeMap<u64, CachedFrame>,
    // At a shared byte boundary, empty history frames retain logical order.
    // Byte spans alone cannot tell whether a zero frame is before or after
    // another zero frame when one of them is restored by Undo.
    zero_order: BTreeMap<u64, Vec<u64>>,
    newline: Option<&'static str>,
    newline_known: bool,
}
const HISTORY_REFRAME_WORK: usize = 64 * 1024 * 1024;
const HISTORY_REFRAME_PACKED: usize = 32 * 1024 * 1024;
const FRAME_LIMIT: usize = large::MAX_LINEWISE_FRAME_BYTES + large::PAGE + 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinewiseOp { Copy, Cut, Paste }

#[derive(Clone, Copy, PartialEq, Eq)]
struct FrameOwner {
    id: u64,
    offset: u64,
    end: u64,
    size: u64,
    stamp: large::FileStamp,
}

struct FrameExpansion {
    offset: u64,
    original: Vec<u8>,
    newline: &'static str,
    newline_known: bool,
}

/// A fully planned whole-line operation. Clipboard copy is read-only.
/// Cut/Paste may admit additional backing bytes into the active frame;
/// the caller projects exactly prefix/suffix and shifted cursors into Qt
/// before using the existing ordinary insertion/deletion planner.
pub(crate) struct LinewisePlan {
    owner: FrameOwner,
    revision: (usize, i32, i32),
    live_len: usize,
    op: LinewiseOp,
    pub(crate) prefix: Vec<u16>,
    pub(crate) suffix: Vec<u16>,
    pub(crate) cursors: Vec<[usize; 2]>,
    pub(crate) clipboard: Option<Value>,
    pub(crate) paste_targets: Option<Vec<[usize; 2]>>,
    expansion: Option<FrameExpansion>,
    paste_style: Option<&'static str>,
    edit: Option<crate::edit::Batch>,
    positions: Vec<[i32;2]>,
    reframe: Option<crate::history::HistoryReframe>,
    admitted: bool,
}

// A worker owns just the current frame and the required immutable history
// snapshot, never live Pager/History pointers or unrelated cached pages.
pub(crate) struct LinewiseSnapshot {
    pager: Pager,
    history: History,
    revision: (usize,i32,i32),
    path: std::path::PathBuf,
    cursors: Vec<[usize;2]>,
    op: LinewiseOp,
    paste: Option<Vec<u16>>,
}
impl LinewiseSnapshot {
    pub(crate) fn plan(&self)->io::Result<LinewisePlan> {
        let mut plan=self.pager.plan_linewise(&self.path,&self.history,&self.cursors,self.op,self.paste.as_deref())?;
        plan.revision=self.revision;
        Ok(plan)
    }
}

fn line_limit() -> io::Error {
    io::Error::other("Logical line exceeds the safe mapped clipboard size")
}
fn invalid_context() -> io::Error {
    io::Error::other("Logical line requires valid UTF-8 mapped text")
}
fn newline_style(s:&str)->Option<&'static str> {
    match s {"LF"=>Some("LF"),"CRLF"=>Some("CRLF"),"CR"=>Some("CR"),_=>None}
}
fn detect_newline(bytes:&[u8], stored:Option<&str>)->io::Result<(Option<&'static str>,bool)> {
    let known=stored.map(|s|newline_style(s).ok_or_else(invalid_context)).transpose()?;
    let style = encoding::page_style(bytes);
    let decoded = style.map(|(name, _)| name);
    let observed = style.is_some_and(|(_, seen)| seen);
    if let Some(style)=known {
        if decoded.is_none() || (observed && decoded!=Some(style)) {return Err(invalid_context());}
        return Ok((Some(style),true));
    }
    Ok((decoded,decoded.is_some()&&observed))
}

fn normalize_context(bytes: &[u8]) -> io::Result<Vec<u16>> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid_context())?;
    if text.contains(['\0', '\u{2028}', '\u{2029}']) { return Err(invalid_context()); }
    let mut units = Vec::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') { chars.next(); }
            units.push(10);
        } else {
            units.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
        }
    }
    Ok(units)
}

fn adjacent_newline(path:&Path, stamp:large::FileStamp, span:std::ops::Range<u64>)->io::Result<Option<&'static str>> {
    let (left,right)=large::adjacent_line_styles(path,stamp,span)?;
    Ok(left.filter(|s|right.is_none_or(|r|r==*s)).or_else(||right.filter(|_|left.is_none())))
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
impl Pager {
    fn end(&self) -> u64 {
        self.offset + self.original.len() as u64
    }
    fn metadata(&self) -> Value {
        json!({"offset":self.offset,"size":self.size,"end":self.end(),"newline":self.newline,
               "canPrev":!self.previous.is_empty() || self.offset!=0 || self.zero_neighbor(-1).is_some(),
               "canNext":self.end()<self.size || self.forward.last().is_some_and(|f| f.offset==self.end()) || self.zero_neighbor(-2).is_some()})
    }
    fn owner(&self) -> Option<FrameOwner> {
        Some(FrameOwner {
            id: self.frame_id,
            offset: self.offset,
            end: self.offset.checked_add(self.original.len() as u64)?,
            size: self.size,
            stamp: self.stamp?,
        })
    }

    fn linewise_edges(&self, h:&History, cursors:&[[usize;2]], op:LinewiseOp)->io::Result<(bool,bool)> {
        if cursors.is_empty() || cursors.iter().any(|&[a,b]|a!=b || b>h.text.len()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let first_end=h.text.iter().position(|&c|c==10).unwrap_or(h.text.len());
        let last_start=h.text.iter().rposition(|&c|c==10).map_or(0,|i|i+1);
        let left=self.offset!=0 && cursors.iter().any(|&[_,p]|p<=first_end);
        let right=op!=LinewiseOp::Paste && self.end()<self.size && cursors.iter().any(|&[_,p]|p>=last_start);
        Ok((left,right))
    }

    /// UI-thread admission does only bounded ownership copies. The worker
    /// performs file I/O, clipboard planning and history repacking.
    pub(crate) fn snapshot_linewise(
        &self, path:&Path, history:&History, cursors:&[[usize;2]], op:LinewiseOp,
        paste:Option<&[u16]>,
    )->io::Result<LinewiseSnapshot> {
        self.owner().ok_or_else(invalid_context)?;
        if self.original.len()>FRAME_LIMIT || history.text.len()>FRAME_LIMIT
            || cursors.len()>FRAME_LIMIT/16
            || paste.is_some_and(|p|p.len()>large::MAX_LINEWISE_FRAME_BYTES) {
            return Err(line_limit());
        }
        let (left,right)=self.linewise_edges(history,cursors,op)?;
        let full=op!=LinewiseOp::Copy && (left||right);
        let copied=history.linewise_snapshot(full,HISTORY_REFRAME_PACKED)
            .ok_or_else(||io::Error::other("Mapped line history exceeds safe expansion budget"))?;
        Ok(LinewiseSnapshot {
            pager:Self {offset:self.offset,size:self.size,original:self.original.clone(),
                stamp:self.stamp,frame_id:self.frame_id,next_frame_id:self.next_frame_id,
                previous:vec![],forward:vec![],pages:BTreeMap::new(),zero_order:BTreeMap::new(),
                newline:self.newline,newline_known:self.newline_known},
            history:copied,revision:history.graph_state(),path:path.to_owned(),
            cursors:cursors.to_vec(),op,paste:paste.map(|p|p.to_vec()),
        })
    }

    /// Resolve whole logical lines against live edited UTF-16 and only
    /// those portions of the original file outside the owned frame.
    /// No history/view/file mutation or clipboard admission occurs here.
    pub(crate) fn plan_linewise(
        &self, path: &Path, history: &History, cursors: &[[usize; 2]],
        op: LinewiseOp, paste: Option<&[u16]>,
    ) -> io::Result<LinewisePlan> {
        let owner = self.owner().ok_or_else(invalid_context)?;
        if cursors.is_empty() || cursors.iter().any(|&[a,b]| a != b || b > history.text.len()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if op != LinewiseOp::Copy && self.newline.is_none() {
            return Err(io::Error::other("Page is read-only"));
        }
        if op == LinewiseOp::Paste {
            let text = paste.ok_or(io::ErrorKind::InvalidInput)?;
            if !text.ends_with(&[10]) { return Err(io::ErrorKind::InvalidInput.into()); }
            let bytes = char::decode_utf16(text.iter().copied())
                .try_fold(0usize, |n, ch| n.checked_add(ch.ok()?.len_utf8()))
                .ok_or_else(invalid_context)?;
            if bytes > large::MAX_LINEWISE_FRAME_BYTES { return Err(line_limit()); }
        } else if paste.is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let cursors: Vec<_> = cursors.iter().map(|&r| crate::commands::scalar_edit_range(&history.text, r)).collect();
        // An actual page-end caret can be the start of the next logical
        // line. A local EOF or a local first block is not a backing-file EOF/start.
        let (left,right)=self.linewise_edges(history,&cursors,op)?;
        let mut context = if left || right {
            let remaining = FRAME_LIMIT.checked_sub(self.original.len()).ok_or_else(line_limit)?;
            large::line_context(path, owner.stamp, owner.offset..owner.end, left, right,
                remaining.min(large::MAX_LINEWISE_FRAME_BYTES))?
        } else {
            large::LineContext { start: owner.offset, end: owner.end, prefix: vec![], suffix: vec![] }
        };
        // Inserting before an already aligned line needs no extra context
        // or history reframe merely for the preceding separator.
        if op == LinewiseOp::Paste && (context.prefix == b"\n"
            || context.prefix == b"\r" || context.prefix == b"\r\n")
        {
            context.prefix.clear();
            context.start = owner.offset;
        }
        let mut prefix = normalize_context(&context.prefix)?;
        let suffix = normalize_context(&context.suffix)?;
        let enlarged = !prefix.is_empty() || !suffix.is_empty();
        let shift = prefix.len();
        let mut cursors = cursors.into_iter()
            .map(|[a,b]| Some([a.checked_add(shift)?,b.checked_add(shift)?]))
            .collect::<Option<Vec<_>>>().ok_or_else(line_limit)?;
        let mut virtual_text = Vec::new();
        let mut text = if enlarged {
            let n = history.text.len().checked_add(prefix.len())
                .and_then(|n| n.checked_add(suffix.len())).ok_or_else(line_limit)?;
            if n > FRAME_LIMIT || n >= i32::MAX as usize { return Err(line_limit()); }
            virtual_text.reserve_exact(n);
            virtual_text.extend_from_slice(&prefix);
            virtual_text.extend_from_slice(&history.text);
            virtual_text.extend_from_slice(&suffix);
            virtual_text.as_slice()
        } else { history.text.as_slice() };
        let (mut clipboard, paste_targets) = if op == LinewiseOp::Paste {
            let targets = crate::commands::linewise_targets(text, &cursors)
                .ok_or_else(invalid_context)?;
            (None, Some(targets))
        } else {
            let clip = crate::commands::linewise_clipboard(text, &cursors,
                large::MAX_LINEWISE_FRAME_BYTES).ok_or_else(line_limit)?;
            (Some(clip), None)
        };
        let mut cut_ranges: Option<Vec<[usize;2]>> = if op==LinewiseOp::Cut {
            Some(serde_json::from_value(clipboard.as_ref().unwrap()["ranges"].clone())
                .map_err(|_|invalid_context())?)
        } else {None};
        // An aligned page starts exactly after a complete separator owned
        // by its predecessor. That separator is useful to plan a true EOF
        // suffix cut, but ordinary complete lines do not consume it. Do
        // not take unchanged predecessor bytes into our frame: doing so
        // would clear navigation and discard its otherwise untouched
        // cached undo history on save. Use the already-planned exact ranges
        // and preserve the prefix when any cut actually consumes it.
        if op==LinewiseOp::Cut && (context.prefix == b"\n"
            || context.prefix == b"\r" || context.prefix == b"\r\n")
            && cut_ranges.as_ref().is_some_and(|ranges|
                ranges.iter().all(|&[a,b]|a.min(b)>=shift))
        {
            text=&text[shift..];
            prefix.clear();
            context.prefix.clear();
            context.start=owner.offset;
            for range in &mut cursors {
                for p in range {*p-=shift;}
            }
            let ranges=cut_ranges.as_mut().unwrap();
            for range in &mut *ranges {
                for p in range {*p-=shift;}
            }
            clipboard.as_mut().unwrap()["ranges"]=json!(&*ranges);
        }
        let enlarged=!prefix.is_empty()||!suffix.is_empty();
        let expansion = if enlarged && op != LinewiseOp::Copy {
            let n = context.prefix.len().checked_add(self.original.len())
                .and_then(|n| n.checked_add(context.suffix.len())).ok_or_else(line_limit)?;
            if n > FRAME_LIMIT || context.start.checked_add(n as u64) != Some(context.end) {
                return Err(line_limit());
            }
            let mut original = Vec::with_capacity(n);
            original.extend_from_slice(&context.prefix);
            original.extend_from_slice(&self.original);
            original.extend_from_slice(&context.suffix);
            // Saving a frame must use one consistent original newline
            // representation. Mixed/invalid expanded backing bytes cannot
            // be normalized silently. A formerly separator-free page can
            // adopt the now-observed adjacent line convention.
            let known=self.newline.filter(|_|self.newline_known);
            let (newline,newline_known)=detect_newline(&original,known)?;
            let newline=newline.ok_or_else(invalid_context)?;
            Some(FrameExpansion { offset: context.start, original, newline,newline_known })
        } else { None };
        let mut paste_style=None;
        if let Some(targets) = &paste_targets {
            let (newline,known,span)=match &expansion {
                Some(e)=>(e.newline,e.newline_known,e.offset..context.end),
                None=>(self.newline.ok_or_else(invalid_context)?,self.newline_known,owner.offset..owner.end),
            };
            // Resolve the same adjacent convention Save would adopt, even
            // when the line is already aligned and no reframe is needed.
            // If genuinely unknown, CRLF is the conservative encoded bound.
            paste_style=if known {Some(newline)} else {adjacent_newline(path,owner.stamp,span)?};
            crate::edit::linewise_paste_fits(text, targets, paste.unwrap(), paste_style.unwrap_or("CRLF"), FRAME_LIMIT)
                .ok_or_else(line_limit)?;
        }
        // Build the exact ordinary edit plan on the worker, before any
        // history/frame mutation or clipboard publication. All offsets refer
        // to the admitted (possibly extended) live text.
        let ranges=if let Some(targets)=&paste_targets {targets.clone()}
            else {cut_ranges.unwrap_or_default()};
        let to_i32=|ranges:&[[usize;2]]| ranges.iter()
            .map(|&[a,b]|Some([i32::try_from(a).ok()?,i32::try_from(b).ok()?]))
            .collect::<Option<Vec<_>>>().ok_or_else(line_limit);
        let positions=to_i32(&cursors)?;
        let edit=if ranges.is_empty() {None} else {
            Some(crate::edit::prepare(text,&to_i32(&ranges)?,paste.unwrap_or(&[]),
                op==LinewiseOp::Paste&&cursors.len()>1,op==LinewiseOp::Paste).ok_or_else(invalid_context)?)
        };
        let reframe=if expansion.is_some() {
            Some(history.prepare_reframe(&prefix,&suffix,HISTORY_REFRAME_WORK,HISTORY_REFRAME_PACKED)
                .ok_or_else(||io::Error::other("Mapped line history exceeds safe expansion budget"))?)
        } else {None};
        Ok(LinewisePlan {
            owner, revision: history.graph_state(), live_len: history.text.len(), op,
            prefix, suffix, cursors, clipboard, paste_targets, expansion,paste_style,edit,positions,reframe,admitted:false,
        })
    }

    /// Admit an already prepared Cut/Paste frame in one synchronous call.
    /// The editor must then project unchanged context under its switching
    /// guard, not record it as a new user edit. No backing-file writes here.
    pub(crate) fn commit_linewise(
        &mut self, path: &Path, history: &mut History, plan: &mut LinewisePlan,
    ) -> io::Result<()> {
        if plan.admitted || self.owner() != Some(plan.owner)
            || history.graph_state() != plan.revision || history.text.len() != plan.live_len
        {
            return Err(io::Error::other("Mapped clipboard plan is stale"));
        }
        // Reconfirm the backing identity even for copy/local operations,
        // after the worker has completed all potentially expensive work.
        large::line_context(path,plan.owner.stamp,plan.owner.offset..plan.owner.end,
            false,false,0)?;
        plan.admitted=true;
        if let Some(expanded)=plan.expansion.take() {
            let reframe=plan.reframe.take().expect("expanded plan has prepared history");
            history.apply_reframe(reframe);
            self.offset = expanded.offset;
            self.original = expanded.original;
            self.newline = Some(expanded.newline);
            self.newline_known=expanded.newline_known;
            self.previous.clear();
            self.forward.clear();
            self.prune_zero_order();
        }
        if let Some(style)=plan.paste_style {
            self.newline=Some(style);
            self.newline_known=true;
        }
        Ok(())
    }

    fn frame_ref(&self) -> Option<FrameRef> {
        self.stamp?;
        Some(FrameRef {
            id: self.frame_id, offset: self.offset, length: Some(self.original.len()),
        })
    }

    fn register_zero(&mut self, frame:FrameRef) {
        if frame.length!=Some(0) {return;}
        let group=self.zero_order.entry(frame.offset).or_default();
        if group.contains(&frame.id) {return;}
        let after=self.forward.iter().rev().find_map(|f| {
            if f.offset==frame.offset && f.length==Some(0) {
                group.iter().position(|&id|id==f.id)
            } else {None}
        });
        let before=self.previous.iter().rev().find_map(|f| {
            if f.offset==frame.offset && f.length==Some(0) {
                group.iter().position(|&id|id==f.id).map(|i|i+1)
            } else {None}
        });
        group.insert(after.or(before).unwrap_or(group.len()),frame.id);
    }

    fn prune_zero_order(&mut self) {
        let mut known=BTreeMap::new();
        let current=self.frame_ref();
        for f in self.previous.iter().chain(&self.forward)
            .chain(self.pages.values().map(|p|&p.frame)).chain(current.as_ref())
        {
            if f.length==Some(0) {known.insert(f.id,f.offset);}
        }
        self.zero_order.retain(|&offset,ids| {
            ids.retain(|id|known.get(id)==Some(&offset));
            !ids.is_empty()
        });
    }

    fn translate_zero_order(&mut self,start:u64,end:u64,next:u64)->BTreeMap<u64,u64> {
        // Called only after the backing splice succeeded. Before/after
        // affinity at equal offsets comes from the active frame's exact ID.
        self.prune_zero_order();
        if let Some(frame)=self.frame_ref() {self.register_zero(frame);}
        let mut old=std::mem::take(&mut self.zero_order);
        let mut before=old.remove(&start).unwrap_or_default();
        let after=if start==end {
            let i=before.iter().position(|&id|id==self.frame_id)
                .expect("active empty frame has registered order");
            let after=before.split_off(i+1);
            before.pop(); // the active frame itself
            after
        } else { old.remove(&end).unwrap_or_default() };
        let mut translated=BTreeMap::<u64,Vec<u64>>::new();
        if next==start {
            before.push(self.frame_id);
            before.extend(after);
            translated.insert(start,before);
        } else {
            if !before.is_empty() {translated.insert(start,before);}
            if !after.is_empty() {translated.insert(next,after);}
        }
        for (at,ids) in old {
            if at<start {translated.insert(at,ids);}
            else if at>end {
                if let Some(pos)=next.checked_add(at-end) {translated.insert(pos,ids);}
            }
        }
        let positions=translated.iter().flat_map(|(&offset,ids)|ids.iter().map(move |&id|(id,offset))).collect();
        self.zero_order=translated;
        positions
    }

    // Go To deliberately opens a positive byte span, not an arbitrary
    // deleted frame. Its adjacent retained zero histories remain reachable
    // through Prev/Next in stable order when stack receipts are absent.
    fn zero_neighbor(&self, request:i64)->Option<FrameRef> {
        let current=self.frame_ref()?;
        let at=if request==-1 {current.offset} else if request==-2 {self.end()} else {return None};
        let group=self.zero_order.get(&at)?;
        let id=if current.length==Some(0) {
            let i=group.iter().position(|&id|id==current.id)?;
            if request==-1 {*group.get(i.checked_sub(1)?)?} else {*group.get(i+1)?}
        } else if request==-1 {*group.last()?} else {*group.first()?};
        let cached=self.pages.get(&id)?;
        (cached.frame.offset==at && cached.frame.length==Some(0) && cached.stamp==self.stamp).then_some(cached.frame)
    }

    fn load(&mut self, path: &Path, request: i64, history: &History) -> io::Result<Value> {
        self.load_verified(path, request, history, None)
    }

    fn load_search(&mut self, path: &Path, history: &History, hit: &large::SearchHit) -> io::Result<Value> {
        self.load_verified(path, hit.request(path)?, history, Some(hit))
    }

    fn load_verified(
        &mut self, path: &Path, request: i64, history: &History, hit: Option<&large::SearchHit>,
    ) -> io::Result<Value> {
        let prepared = self.read_frame(path, request, hit)?;
        self.adopt_read(request, history, prepared)
    }

    fn read_frame(&self, path: &Path, request: i64, hit: Option<&large::SearchHit>) -> io::Result<ReadFrame> {
        let current = self.frame_ref();
        let stack_nav = match request {
            -1 => self.previous.last().copied(),
            -2 => self.forward.last().copied().filter(|f| f.offset == self.end()),
            _ => None,
        };
        let nav=stack_nav.or_else(||self.zero_neighbor(request));
        if request == -2 && current.is_some() && self.end() >= self.size && nav.is_none() {
            return Err(io::Error::other("No next page"));
        }
        let at = nav.map(|f| f.offset).unwrap_or_else(|| match request {
            -1 => self.offset.saturating_sub(large::PAGE as u64),
            -2 => self.end(),
            n => n.max(0) as u64,
        });
        // Search and Go To can start at any valid byte boundary. Without
        // a stack receipt, an earlier frame must be adjacent or Next would
        // skip the location we came from (and its retained history).
        let before = self.stamp.filter(|_| request == -1 && nav.is_none() && self.offset > 0)
            .map(|stamp| (stamp, self.offset));
        // A frame has a stable ID even if an edit makes its span empty.
        // Next always advances to a distinct frame; an exact navigation
        // receipt or stable adjacent zero identity can reopen empty history.
        let hint = nav.or_else(|| {
            if request >= 0 && current.is_some_and(|f| f.offset == at && f.length != Some(0)) {
                return current;
            }
            self.pages.values().rev()
                .map(|p| p.frame)
                .find(|f| f.offset == at && f.length.is_some_and(|n| n != 0)
                    && before.is_none_or(|(_, end)| f.length == Some((end - at) as usize))
                    && current.is_none_or(|c| c.id != f.id))
        });
        let exact = hint.and_then(|f| {
            let len = f.length?;
            if hit.is_some_and(|hit| !hit.fits(f.offset, len)) { return None; }
            let cached = self.pages.get(&f.id);
            let old_stamp = if current.is_some_and(|c| c.id == f.id) { self.stamp }
                else { cached.and_then(|p| p.stamp) };
            if len == 0 && old_stamp.is_none() { return None; }
            let frame = large::exact_frame(path, f.offset, len, old_stamp).ok()?;
            let same = if current.is_some_and(|c| c.id == f.id) {
                frame.2 == self.original
            } else { cached.is_none_or(|p| hash(&frame.2) == p.hash) };
            same.then_some((f.id, frame))
        });
        let (id, (offset, size, bytes, stamp)) = match exact {
            Some(found) => found,
            None => {
                let frame = large::page(path, at, before)?;
                // Legacy caches may not know their original byte length.
                // The existing exact byte hash is still the admission test.
                let saved = if frame.2.is_empty() || self.stamp.is_some_and(|s| s != frame.3) { None } else {
                    let mut fingerprint = None;
                    self.pages.values().rev().find(|p| {
                        p.frame.offset == frame.0
                            && p.frame.length.is_none_or(|n| n == frame.2.len())
                            && p.stamp.is_none_or(|s| s == frame.3)
                            && &p.hash == fingerprint.get_or_insert_with(|| hash(&frame.2))
                    }).map(|p| p.frame.id)
                };
                let id = match saved {
                    Some(id) => id,
                    None => self.next_frame_id.checked_add(1).ok_or(io::ErrorKind::InvalidData)?,
                };
                (id, frame)
            }
        };
        // Admission precedes every mutation of the pager, its navigation
        // stacks, and cached histories. A separately opened replacement
        // must never inherit the old search offset.
        let selection = hit.map(|hit| {
            let range = hit.admit(path, offset, bytes.len(), stamp)?;
            Ok::<_, io::Error>([
                display_units_before(&bytes, range.start, false),
                display_units_before(&bytes, range.end, true),
            ])
        }).transpose()?;
        let external_change=self.stamp.is_some_and(|old| old!=stamp);
        let stored_style=if external_change { None } else if current.is_some_and(|f|f.id==id) {
            self.newline.filter(|_|self.newline_known)
        } else {
            self.pages.get(&id).and_then(|p|p.newline.as_deref())
        };
        let (newline,newline_known,style_matches)=match detect_newline(&bytes,stored_style) {
            Ok((style,known))=>(style,known,true),
            Err(_)=>{let (style,known)=detect_newline(&bytes,None).unwrap_or((None,false));(style,known,false)}
        };
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Ok(ReadFrame { id, offset, size, bytes, stamp, selection, text, newline, newline_known, style_matches, stacked: stack_nav.is_some() })
    }

    fn adopt_read(&mut self, request: i64, history: &History, frame: ReadFrame) -> io::Result<Value> {
        let ReadFrame { mut id, offset, size, bytes, stamp, selection, text, newline, newline_known, style_matches, stacked } = frame;
        let current = self.frame_ref();
        self.next_frame_id = self.next_frame_id.max(id);
        let external_change=self.stamp.is_some_and(|old| old!=stamp);
        if external_change {
            id=self.next_frame_id.checked_add(1).ok_or(io::ErrorKind::InvalidData)?;
            self.next_frame_id=id;
            // An external rewrite can move logical frames even when a
            // repeated byte pattern still happens to occur at the old offset.
            self.previous.clear();self.forward.clear();self.pages.clear();self.zero_order.clear();
        }
        if let Some(f) = current.filter(|f| !external_change && (history.len()>1 || f.length==Some(0))) {
            self.pages.insert(f.id, CachedFrame {
                frame:f, hash:hash(&self.original), stamp:self.stamp,
                newline:self.newline.filter(|_|self.newline_known).map(str::to_owned),
                history:if history.len()>1 {serde_json::to_value(history).unwrap()} else {Value::Null},
            });
        }
        match request {
            _ if external_change => {}
            -1 => {
                if stacked {self.previous.pop();}
                if let Some(f) = current.filter(|f| f.id != id) { self.forward.push(f); }
            }
            -2 => {
                if stacked { self.forward.pop(); } else { self.forward.clear(); }
                if let Some(f) = current.filter(|f| f.id != id) { self.previous.push(f); }
            }
            _ => { self.previous.clear(); self.forward.clear(); }
        }
        self.frame_id = id;
        self.offset = offset;
        self.size = size;
        self.stamp = Some(stamp);
        self.newline=newline;
        self.newline_known=newline_known;
        self.original = bytes;
        if let Some(frame)=self.frame_ref(){self.register_zero(frame);}
        let mut result = self.metadata();
        result["text"] = Value::String(text);
        if let Some(selection) = selection {
            result["matchRange"] = json!(selection);
        }
        if let Some(cached) = self.pages.remove(&id)
            && style_matches
            && cached.hash == hash(&self.original)
            && cached.stamp.is_none_or(|s| Some(s)==self.stamp)
            && (!self.original.is_empty() || cached.stamp == self.stamp)
        {
            result["history"] = cached.history;
        }
        self.prune_zero_order();
        Ok(result)
    }

    // Translate only frames outside a verified owned splice. Zero-byte
    // predecessors at its start remain before it; successors at its end
    // translate. Their distinct IDs are not collapsed by shared offsets.
    fn translate_frame(mut f: FrameRef, start: u64, end: u64, next: u64,
        zero_positions:&BTreeMap<u64,u64>) -> Option<FrameRef> {
        if f.length==Some(0) {f.offset=*zero_positions.get(&f.id)?;return Some(f);}
        if f.offset >= end {
            f.offset = next.checked_add(f.offset - end)?;
            return Some(f);
        }
        if f.offset < start && f.length
            .and_then(|n| f.offset.checked_add(n as u64)).is_some_and(|last| last <= start)
        {
            return Some(f);
        }
        None
    }
    fn save(&mut self, path: &Path, h: &History) -> io::Result<Value> {
        let written = self.write_frame(path, &h.text, &|_| Ok(()))?;
        Ok(self.adopt_write(written))
    }

    fn write_frame(&self, path: &Path, text: &[u16], check: &dyn Fn(bool) -> io::Result<()>) -> io::Result<WrittenFrame> {
        let mut newline = self
            .newline
            .ok_or_else(|| io::Error::other(format!("Cannot save mapped file '{}': the page is read-only (invalid UTF-8 or inconsistent line endings)", path.display())))?;
        let expected = self
            .stamp
            .ok_or_else(|| io::Error::other(format!("Cannot save mapped file '{}': no verified backing-file revision", path.display())))?;
        // A separator-free visible frame has no intrinsic newline style.
        // Adopt an actually observed adjacent convention when unambiguous
        // rather than default LF fusing with an outside standalone CR.
        let mut newline_known=self.newline_known;
        if !newline_known && !self.original.iter().any(|&b| b==b'\r' || b==b'\n') {
            let style=adjacent_newline(path,expected,self.offset..self.end()).map_err(|e| io::Error::new(e.kind(),format!(
                "Cannot verify adjacent line endings of mapped file '{}': {e}",path.display()
            )))?;
            if let Some(style)=style { newline=style;newline_known=true; }
        }
        let bytes = encoding::encode_utf16(text, "UTF-8", newline);
        let saved = large::replace_page_checked(path, expected, self.offset, &self.original, &bytes, check)?;
        Ok(WrittenFrame { saved, expected, bytes, newline, newline_known })
    }

    fn adopt_write(&mut self, written: WrittenFrame) -> Value {
        let WrittenFrame { saved, expected, bytes, newline, newline_known } = written;
        let stamp = saved.stamp;
        if stamp == expected && bytes == self.original {
            // The verified no-op save does not translate or invalidate
            // any cached page identities, including zero-history neighbors.
            self.newline_known = newline_known || bytes.iter().any(|&b| b==b'\r'||b==b'\n');
            self.newline = Some(newline);
            return self.metadata();
        }
        let end = self.end();
        let next = self.offset + bytes.len() as u64;
        let start = self.offset;
        let zero_positions=self.translate_zero_order(start,end,next);
        self.pages.retain(|_, cached| {
            let Some(frame) = Self::translate_frame(cached.frame,start,end,next,&zero_positions) else { return false };
            cached.frame = frame;
            // Only our own successful verified save can update a known
            // untouched frame's identity. Never upgrade a stale external stamp.
            if cached.stamp == Some(expected) { cached.stamp = Some(stamp); }
            true
        });
        for stack in [&mut self.previous, &mut self.forward] {
            stack.retain_mut(|f| {
                let Some(frame)=Self::translate_frame(*f,start,end,next,&zero_positions) else {return false};
                *f=frame;true
            });
        }
        self.size = self.size - end + next;
        self.newline_known=newline_known || bytes.iter().any(|&b|b==b'\r'||b==b'\n');
        self.original = bytes;
        self.stamp = Some(stamp);
        self.newline = Some(newline);
        self.prune_zero_order();
        let mut result = self.metadata();
        if let Some(warning) = saved.warning { result["warning"] = json!(warning); }
        result
    }
}
struct WrittenFrame {
    saved: large::PageSave,
    expected: large::FileStamp,
    bytes: Vec<u8>,
    newline: &'static str,
    newline_known: bool,
}

struct ReadFrame {
    id: u64,
    offset: u64,
    size: u64,
    bytes: Vec<u8>,
    stamp: large::FileStamp,
    selection: Option<[usize; 2]>,
    text: String,
    stacked: bool,
    newline: Option<&'static str>,
    newline_known: bool,
    style_matches: bool,
}

mod jobs;
#[repr(C)]
struct LinewiseView {
    prefix:*const u16, prefix_len:usize,
    suffix:*const u16, suffix_len:usize,
    positions:*const [i32;2], count:usize,
    clipboard:*const u8, clipboard_len:usize,
    edit:crate::edit::PlanView, has_edit:bool,
}
#[unsafe(no_mangle)]
unsafe extern "C" fn pager_linewise_snapshot(
    p:&Pager,h:&History,path:*const c_char,positions:*const [i32;2],count:usize,
    op:i32,paste:*const u16,len:usize,error:&mut *mut c_char,
)->*mut LinewiseSnapshot {
    let result=(|| {
        let op=match op {0=>LinewiseOp::Copy,1=>LinewiseOp::Cut,2=>LinewiseOp::Paste,_=>return Err(invalid_context())};
        if count==0 || count>FRAME_LIMIT/16 || positions.is_null() || len>large::MAX_LINEWISE_FRAME_BYTES
            || (len!=0&&paste.is_null()) {return Err(line_limit());}
        let cursors=unsafe{std::slice::from_raw_parts(positions,count)}.iter().map(|&[a,b]|
            Some([usize::try_from(a).ok()?,usize::try_from(b).ok()?]))
            .collect::<Option<Vec<_>>>().ok_or_else(invalid_context)?;
        let paste=if op==LinewiseOp::Paste {
            if len==0 {return Err(invalid_context());}
            Some(unsafe{std::slice::from_raw_parts(paste,len)})
        } else {None};
        p.snapshot_linewise(Path::new(unsafe{input(path)}),h,&cursors,op,paste)
    })();
    match result {Ok(s)=>Box::into_raw(Box::new(s)),Err(e)=>{*error=output(e.to_string());std::ptr::null_mut()}}
}
#[unsafe(no_mangle)]
unsafe extern "C" fn pager_linewise_snapshot_free(p:*mut LinewiseSnapshot) {
    drop(unsafe{Box::from_raw(p)});
}
#[unsafe(no_mangle)]
extern "C" fn pager_linewise_plan(s:&LinewiseSnapshot,error:&mut *mut c_char)->*mut LinewisePlan {
    match s.plan() {Ok(p)=>Box::into_raw(Box::new(p)),Err(e)=>{*error=output(e.to_string());std::ptr::null_mut()}}
}
#[unsafe(no_mangle)]
extern "C" fn pager_linewise_view(p:&LinewisePlan,out:&mut LinewiseView) {
    let clip=p.clipboard.as_ref().and_then(|v|v["text"].as_str()).unwrap_or("");
    out.prefix=p.prefix.as_ptr();out.prefix_len=p.prefix.len();
    out.suffix=p.suffix.as_ptr();out.suffix_len=p.suffix.len();
    out.positions=p.positions.as_ptr();out.count=p.positions.len();
    out.clipboard=clip.as_ptr();out.clipboard_len=clip.len();
    out.has_edit=p.edit.is_some();
    if let Some(edit)=&p.edit {out.edit=edit.view();}
}
#[unsafe(no_mangle)]
unsafe extern "C" fn pager_linewise_free(p:*mut LinewisePlan) {
    drop(unsafe{Box::from_raw(p)});
}
#[unsafe(no_mangle)]
unsafe extern "C" fn pager_linewise_commit(p:&mut Pager,h:&mut History,path:*const c_char,plan:&mut LinewisePlan)->*mut c_char {
    let result=p.commit_linewise(Path::new(unsafe{input(path)}),h,plan)
        .map(|_|p.metadata()).unwrap_or_else(|e|json!({"error":e.to_string()}));
    output(result.to_string())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn pager_reopen_exact(p:&mut Pager,path:*const c_char,data:*const c_char)->*mut c_char {
    let result=serde_json::from_str::<Value>(unsafe{input(data)}).map_err(|_|invalid_context())
        .and_then(|v|p.reopen_exact(Path::new(unsafe{input(path)}),v))
        .unwrap_or_else(|e|json!({"error":e.to_string()}));
    output(result.to_string())
}
#[unsafe(no_mangle)]
extern "C" fn pager_new() -> *mut Pager {
    Box::into_raw(Box::new(Pager::default()))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn pager_free(p: *mut Pager) {
    drop(unsafe { Box::from_raw(p) })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn pager_run(
    p: &mut Pager,
    path: *const c_char,
    request: i64,
    h: &History,
) -> *mut c_char {
    let path = Path::new(unsafe { input(path) });
    let result = if request == -3 {
        p.save(path, h)
    } else {
        p.load(path, request, h)
    };
    output(
        result
            .unwrap_or_else(|e| json!({"error":e.to_string()}))
            .to_string(),
    )
}
#[unsafe(no_mangle)]
unsafe extern "C" fn pager_run_search(
    p: &mut Pager,
    path: *const c_char,
    hit: &large::SearchHit,
    h: &History,
) -> *mut c_char {
    let result = p.load_search(Path::new(unsafe { input(path) }), h, hit);
    output(result.unwrap_or_else(|e|json!({"error":e.to_string()})).to_string())
}
impl Pager {
    pub fn snapshot(&self) -> Value {
        json!({"original":BASE64_STANDARD.encode(&self.original),"pages":self.pages,"offset":self.offset.to_string(),"large":true,"pageStamp":self.stamp,"frameLength":self.original.len(),
               "frameId":self.frame_id,"nextFrameId":self.next_frame_id,"previousFrames":self.previous,"forwardFrames":self.forward,
               "zeroOrder":self.zero_order,"pageNewline":self.newline.filter(|_|self.newline_known)})
    }

    fn restore_navigation(&mut self, v: &mut Value) {
        let mut pages = BTreeMap::new();
        let mut next = v["nextFrameId"].as_u64().unwrap_or(0);
        let current = v["frameId"].as_u64().filter(|&id| id != 0);
        next=next.max(current.unwrap_or(0));
        // Old snapshots keyed cached histories by absolute offset. Migrate
        // them to stable IDs; new snapshots carry the entire frame receipt.
        if let Value::Object(old) = v["pages"].take() {
            let mut by_offset = Vec::new();
            for (key, mut value) in old {
                if value.get("frame").is_none() {
                    by_offset.push((key, value));
                    continue;
                }
                // History is already JSON. Move its entire graph out before
                // deserializing just the frame metadata, preserving the
                // required-field check even for a null history.
                let Some(history) = value.get_mut("history").map(Value::take) else { continue };
                if let Ok(mut cached)=serde_json::from_value::<CachedFrame>(value) {
                    cached.history = history;
                    let id=cached.frame.id;
                    if id != 0 && key.parse::<u64>().ok()==Some(id) && Some(id)!=current {
                        next=next.max(id);pages.insert(id,cached);
                    }
                }
            }
            for (key, mut value) in by_offset {
                let Some(offset)=key.parse::<u64>().ok() else {continue};
                let Some(hash)=value["hash"].as_str() else {continue};
                let Some(id)=next.checked_add(1) else {continue};
                next=id;
                let length=value["length"].as_u64().and_then(|n| usize::try_from(n).ok());
                pages.insert(id,CachedFrame {
                    frame:FrameRef{id,offset,length},hash:hash.to_owned(),
                    stamp:serde_json::from_value(value["stamp"].clone()).ok(),
                    newline:value["newline"].as_str().and_then(newline_style).map(str::to_owned),
                    history:value.get_mut("history").map(Value::take).unwrap_or(Value::Null),
                });
            }
        }
        let mut previous:Vec<FrameRef>=serde_json::from_value(v["previousFrames"].take()).unwrap_or_default();
        let mut forward:Vec<FrameRef>=serde_json::from_value(v["forwardFrames"].take()).unwrap_or_default();
        // Noncurrent zero spans cannot prove identity with a content hash.
        pages.retain(|_,p|p.frame.length!=Some(0)||(p.stamp.is_some()&&p.stamp==self.stamp));
        for stack in [&mut previous,&mut forward] {
            stack.retain(|f| f.id!=0 && Some(f.id)!=current && f.length
                .and_then(|n| f.offset.checked_add(n as u64)).is_some_and(|end| end<=self.size)
                && (f.length!=Some(0)||pages.get(&f.id).is_some_and(|p|p.frame==*f)));
            for f in stack.iter() {next=next.max(f.id);}
        }
        let id=current.unwrap_or_else(|| next.saturating_add(1));
        self.frame_id=id;self.next_frame_id=next.max(id);
        self.pages=pages;self.previous=previous;self.forward=forward;
        self.zero_order=serde_json::from_value(v["zeroOrder"].take()).unwrap_or_default();
        self.prune_zero_order();
        for ids in self.zero_order.values_mut(){
            let mut seen=std::collections::BTreeSet::new();
            ids.retain(|id|seen.insert(*id));
        }
        // Legacy/malformed metadata may lack affinity. Derive what can
        // be proven from explicit navigation receipts; never resurrect
        // a cached zero frame whose relative order is unknown.
        let mut derived=BTreeMap::<u64,Vec<u64>>::new();
        let current=self.frame_ref();
        for f in self.previous.iter().chain(current.as_ref()).chain(self.forward.iter().rev()) {
            if f.length==Some(0) {
                let ids=derived.entry(f.offset).or_default();
                if !ids.contains(&f.id){ids.push(f.id);}
            }
        }
        for (offset,ids) in derived {
            let group=self.zero_order.entry(offset).or_default();
            let mut at=0;
            for &id in group.iter(){if ids.get(at)==Some(&id){at+=1;}}
            if at!=ids.len(){*group=ids;}
        }
        let known:std::collections::BTreeSet<_>=self.zero_order.values().flatten().copied().collect();
        self.pages.retain(|id,p|p.frame.length!=Some(0)||known.contains(id));
        self.prune_zero_order();
    }

    /// Restore an exact saved frame before hydrating its live branch history.
    /// Never trust persisted bytes as file content: reread the absolute
    /// span under its identity and compare. Legacy snapshots remain valid.
    pub(crate) fn reopen_exact(&mut self, path: &Path, mut v: Value) -> io::Result<Value> {
        let offset = v["offset"].as_str().and_then(|s| s.parse::<u64>().ok())
            .ok_or(io::ErrorKind::InvalidInput)?;
        let encoded = v["original"].as_str().ok_or(io::ErrorKind::InvalidInput)?;
        if encoded.len() > FRAME_LIMIT.div_ceil(3) * 4 { return Err(line_limit()); }
        let original = BASE64_STANDARD.decode(encoded).map_err(|_| invalid_context())?;
        if original.len() > FRAME_LIMIT
            || v.get("frameLength").is_some_and(|n| n.as_u64() != Some(original.len() as u64))
        {
            return Err(line_limit());
        }
        let stamp = if original.is_empty() || v.get("pageStamp").is_some() {
            Some(serde_json::from_value::<large::FileStamp>(v["pageStamp"].take())
                .map_err(|_| invalid_context())?)
        } else { None };
        let (offset, size, bytes, actual_stamp) = large::exact_frame(path, offset, original.len(), stamp)?;
        if bytes != original { return Err(io::Error::other("File changed on disk")); }
        if bytes.is_empty() && v.get("pageNewline").is_none() && (v["dirty"]==true||v["history"].is_object()) {
            return Err(io::Error::other("Legacy empty frame has no known newline convention"));
        }
        let stored=match v.get("pageNewline") {
            None|Some(Value::Null)=>None,
            Some(value)=>Some(value.as_str().ok_or_else(invalid_context)?),
        };
        let (newline,newline_known)=detect_newline(&bytes,stored)?;
        self.offset = offset;
        self.size = size;
        self.original = bytes;
        self.stamp = Some(actual_stamp);
        self.newline=newline;self.newline_known=newline_known;
        self.restore_navigation(&mut v);
        let mut result = self.metadata();
        result["text"] = Value::String(String::from_utf8_lossy(&self.original).into_owned());
        Ok(result)
    }

    fn restore(&mut self, mut v: Value) -> bool {
        // Older checkpoints have no load-time file identity. Retain their
        // original page-byte check; new dirty checkpoints must also match
        // the file they were actually editing. The UI recovers a mismatch
        // as a scratch buffer rather than applying it to another revision.
        let stamp_matches = v.get("pageStamp").is_none()
            || (self.stamp.is_some()
                && serde_json::from_value::<large::FileStamp>(v["pageStamp"].take()).ok()
                    == self.stamp);
        let matches=stamp_matches && v["original"] == BASE64_STANDARD.encode(&self.original);
        if !matches {return false;}
        if self.original.is_empty() && v.get("pageNewline").is_none()
            && (v["dirty"]==true||v["history"].is_object()) {return false;}
        let stored=match v.get("pageNewline") {
            None|Some(Value::Null)=>None,
            Some(value)=>{let Some(s)=value.as_str() else{return false};Some(s)},
        };
        let Ok((newline,known))=detect_newline(&self.original,stored) else{return false};
        self.newline=newline;self.newline_known=known;
        self.restore_navigation(&mut v);
        true
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn pager_restore(p: &mut Pager, data: *const c_char) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(unsafe { input(data) }) else {
        return false;
    };
    p.restore(v)
}
#[unsafe(no_mangle)]
extern "C" fn pager_origin(p: &Pager, h: &History, pos: usize) -> u64 {
    let mut pos = pos.min(h.text.len());
    if pos > 0
        && pos < h.text.len()
        && (0xd800..=0xdbff).contains(&h.text[pos - 1])
        && (0xdc00..=0xdfff).contains(&h.text[pos])
    {
        pos -= 1;
    }
    let bytes = match p.newline {
        Some(newline) => encoding::utf8_len_utf16(&h.text[..pos], newline),
        // Read-only pages can contain mixed line endings or malformed UTF-8.
        // Qt displays normalized CRLF and a replacement character per lossy
        // UTF-8 chunk; re-encoding that display does not yield file offsets.
        None => display_byte_offset(&p.original, pos),
    };
    p.offset + bytes as u64
}

fn display_byte_offset(bytes: &[u8], mut units: usize) -> usize {
    let mut offset = 0;
    for chunk in bytes.utf8_chunks() {
        let mut chars = chunk.valid().chars().peekable();
        while let Some(c) = chars.next() {
            if units < c.len_utf16() {
                return offset;
            }
            units -= c.len_utf16();
            offset += c.len_utf8();
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
                offset += 1;
            }
        }
        if !chunk.invalid().is_empty() {
            if units == 0 {
                return offset;
            }
            units -= 1;
            offset += chunk.invalid().len();
        }
    }
    offset
}

fn display_units_before(bytes: &[u8], mut at: usize, right: bool) -> usize {
    // A raw LF match can begin inside a CRLF pair. The displayed paragraph
    // separator is indivisible, so expand its endpoints instead of shifting
    // the whole selection by a byte or treating that pair as two units.
    if at > 0 && at < bytes.len() && bytes[at - 1] == b'\r' && bytes[at] == b'\n' {
        at = if right { at + 1 } else { at - 1 };
    }
    let mut units = 0;
    let mut cr = false;
    for chunk in bytes[..at].utf8_chunks() {
        for c in chunk.valid().chars() {
            if !(cr && c == '\n') { units += c.len_utf16(); }
            cr = c == '\r';
        }
        if !chunk.invalid().is_empty() {
            units += 1;
            cr = false;
        }
    }
    units
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SparseLine {
        _dir: tempfile::TempDir,
        path: std::path::PathBuf,
        offset: u64,
        start: u64,
        line: Vec<u8>,
        before: Vec<u8>,
        after: Vec<u8>,
    }

    fn sparse_line(sep: &[u8]) -> SparseLine {
        use std::os::unix::fs::FileExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sparse");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(33 * 1024 * 1024).unwrap();
        let offset = (4 * large::PAGE) as u64;
        let start = offset - 7;
        let mut line = vec![b'a'; large::PAGE + 40];
        let emoji = "😀".as_bytes();
        line[5..9].copy_from_slice(emoji);
        line[large::PAGE+3..large::PAGE+7].copy_from_slice(emoji);
        let before = [&b"previous"[..],sep].concat();
        let after = [sep,&b"next"[..],sep].concat();
        file.write_all_at(&before,start-before.len() as u64).unwrap();
        file.write_all_at(&line,start).unwrap();
        file.write_all_at(&after,start+line.len() as u64).unwrap();
        // Only the ~256KiB region is materialized, not a 33MiB test file.
        SparseLine { _dir:dir,path,offset,start,line,before,after }
    }

    fn load_history(path: &Path, offset: u64) -> (Pager, History) {
        let mut p = Pager::default();
        let mut h = History::new();
        p.load(path,offset as i64,&h).unwrap();
        let text = normalize_context(&p.original).unwrap();
        assert!(h.record_fixture(&text,-1,0,text.len()));
        (p,h)
    }

    fn read_at(path:&Path, at:u64, len:usize) -> Vec<u8> {
        use std::os::unix::fs::FileExt;
        let f=std::fs::File::open(path).unwrap();
        let mut out=vec![0;len];
        f.read_exact_at(&mut out,at).unwrap();
        out
    }

    fn apply_clip_cut(h: &mut History, clip: &Value) {
        let mut text=h.text.clone();
        let mut ranges:Vec<[usize;2]>=serde_json::from_value(clip["ranges"].clone()).unwrap();
        ranges.sort_unstable();
        for [a,b] in ranges.into_iter().rev() { text.drain(a..b); }
        assert!(h.record_fixture(&text,-1,0,text.len()));
    }

    #[test]
    fn mapped_whole_line_crosses_both_edges_dirty_cut_undo_save_reopen() {
        for (sep,nl) in [(&b"\n"[..],"LF"),(&b"\r\n"[..],"CRLF"),(&b"\r"[..],"CR")] {
            let f=sparse_line(sep);
            let (mut p,mut h)=load_history(&f.path,f.offset);
            assert!(p.offset>f.start && p.end()<f.start+f.line.len() as u64);
            let old_len=std::fs::metadata(&f.path).unwrap().len();
            assert!(h.record_fixture(&[90],100,0,h.text.len()+1)); // dirty in-page edit
            let mut wanted=normalize_context(&f.line).unwrap();
            let context_units=normalize_context(&f.line[..(p.offset-f.start) as usize]).unwrap().len();
            wanted.insert(context_units+100,90);
            wanted.push(10);
            let wanted=String::from_utf16(&wanted).unwrap();
            let owner_before=p.owner();
            let before_tree=serde_json::to_value(&h).unwrap();
            let copy=p.plan_linewise(&f.path,&h,&[[100,100]],LinewiseOp::Copy,None).unwrap();
            assert_eq!(copy.clipboard.as_ref().unwrap()["text"],wanted);
            assert!(copy.expansion.is_none());
            assert!(p.owner()==owner_before);
            assert_eq!(serde_json::to_value(&h).unwrap(),before_tree);
            let mut cut=p.plan_linewise(&f.path,&h,&[[100,100]],LinewiseOp::Cut,None).unwrap();
            assert_eq!(cut.clipboard,copy.clipboard);
            let graph=h.graph_state();
            p.commit_linewise(&f.path,&mut h,&mut cut).unwrap();
            assert_eq!(h.graph_state(),graph);
            assert_eq!(p.offset,f.start-sep.len() as u64);
            assert_eq!(p.end(),f.start+f.line.len() as u64+sep.len() as u64);
            assert_eq!(p.newline,Some(nl));
            assert_eq!(h.text.first(),Some(&10)); // preceding real separator is retained
            let expanded=h.text.clone();
            apply_clip_cut(&mut h,cut.clipboard.as_ref().unwrap());
            assert_eq!(h.text,[10]);
            assert!(h.jump_fixture(-2));
            assert_eq!(h.text,expanded);
            assert!(h.jump_fixture(-3));
            assert_eq!(h.text,[10]);
            // Clipboard edit/reframe are RAM-only until explicit Save.
            assert_eq!(std::fs::metadata(&f.path).unwrap().len(),old_len);
            assert_eq!(read_at(&f.path,f.start,f.line.len()),f.line);
            let mut dirty=p.snapshot();dirty["dirty"]=json!(true);
            let mut recovered=Pager::default();
            let page=recovered.reopen_exact(&f.path,dirty.clone()).unwrap();
            assert_eq!(page["offset"],json!(p.offset));
            assert_eq!(recovered.original,p.original);
            assert_eq!(crate::history::recovered_text(&serde_json::to_value(&h).unwrap()).as_deref(),Some("\n"));
            // The save deletes exactly the complete original logical line,
            // not the previous line separator or the next line continuation.
            p.save(&f.path,&h).unwrap();
            assert_eq!(std::fs::metadata(&f.path).unwrap().len(),old_len-f.line.len() as u64-sep.len() as u64);
            let expected=[&f.before[..],&f.after[sep.len()..]].concat();
            assert_eq!(read_at(&f.path,f.start-f.before.len() as u64,expected.len()),expected);
            assert!(recovered.reopen_exact(&f.path,dirty).is_err());
            // Reopening the same cached expanded frame uses its exact byte
            // span (now one separator), not the default 256KiB window.
            let offset=p.offset;let original=p.original.clone();
            p.load(&f.path,-2,&h).unwrap();
            let page=p.load(&f.path,-1,&History::new()).unwrap();
            assert_eq!(p.offset,offset);assert_eq!(p.original,original);
            assert!(page["history"].is_object());
        }
    }

    #[test]
    fn committed_mapped_save_adopts_owner_even_when_directory_sync_is_denied() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 { return; }
        let f=sparse_line(b"\n");
        let (mut p,mut h)=load_history(&f.path,f.offset);
        let old_owner=p.owner();
        assert!(h.record_fixture(&[90],16,0,h.text.len()+1));
        let parent=f.path.parent().unwrap();
        std::fs::set_permissions(parent,std::fs::Permissions::from_mode(0o300)).unwrap();
        let result=p.save(&f.path,&h);
        std::fs::set_permissions(parent,std::fs::Permissions::from_mode(0o700)).unwrap();
        let result=result.unwrap();
        assert!(result["warning"].as_str().unwrap().contains("replacement is committed"));
        assert!(result["warning"].as_str().unwrap().contains("Permission denied (os error 13)"));
        assert!(p.owner()!=old_owner);
        assert_eq!(p.stamp,Some(large::FileStamp::from(&std::fs::metadata(&f.path).unwrap())));
        assert_eq!(read_at(&f.path,p.offset,p.original.len()),p.original);
        let owner=p.owner();
        let retry=p.save(&f.path,&h).unwrap();
        assert!(retry.get("warning").is_none());
        assert!(p.owner()==owner);
    }

    #[test]
    fn dirty_history_equal_to_mapped_bytes_does_not_replace_or_reframe() {
        let f=sparse_line(b"\r\n");
        let (mut p,mut h)=load_history(&f.path,f.offset);
        let original=h.text.clone();
        let point=16;
        assert!(h.record_fixture(&[90],point,0,original.len()+1));
        assert!(h.record_fixture(&[],point,1,original.len()));
        assert_eq!(h.text,original);
        assert!(h.len()>1);
        let owner=p.owner();
        let snapshot=p.snapshot();
        let graph=serde_json::to_value(&h).unwrap();
        p.save(&f.path,&h).unwrap();
        assert!(p.owner()==owner);
        assert_eq!(p.snapshot(),snapshot);
        assert_eq!(serde_json::to_value(&h).unwrap(),graph);
    }

    #[test]
    fn mapped_linewise_paste_uses_true_start_and_preserves_off_frame_tail() {
        for sep in [&b"\n"[..],&b"\r\n"[..],&b"\r"[..]] {
            let f=sparse_line(sep);
            let (mut p,mut h)=load_history(&f.path,f.offset);
            let old_end=p.end();
            let paste:Vec<_>="X\n".encode_utf16().collect();
            let mut plan=p.plan_linewise(&f.path,&h,&[[100,100]],LinewiseOp::Paste,Some(&paste)).unwrap();
            assert_eq!(plan.paste_targets,Some(vec![[1,1]]));
            assert!(plan.suffix.is_empty());
            p.commit_linewise(&f.path,&mut h,&mut plan).unwrap();
            assert_eq!(p.end(),old_end);
            assert!(h.record_fixture(&paste,1,0,h.text.len()+paste.len()));
            assert_eq!(read_at(&f.path,f.start,f.line.len()),f.line);
            p.save(&f.path,&h).unwrap();
            let expected=[&f.before[..],&b"X"[..],sep,&f.line[..],&f.after[..]].concat();
            assert_eq!(read_at(&f.path,f.start-f.before.len() as u64,expected.len()),expected);
        }
    }

    #[test]
    fn mapped_linewise_paste_adopts_adjacent_crlf_before_bounded_admission() {
        use std::os::unix::fs::FileExt;
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("unknown-crlf");
        let file=std::fs::File::create(&path).unwrap();
        file.set_len(33*1024*1024).unwrap();
        let page=vec![b'a';large::PAGE];
        file.write_all_at(&page,0).unwrap();
        file.write_all_at(b"\r\n",large::PAGE as u64).unwrap();
        let (mut p,mut h)=load_history(&path,0);
        assert_eq!(p.newline,Some("LF"));assert!(!p.newline_known);
        let n=(FRAME_LIMIT-page.len())/2;
        let too_large=vec![10;n+1];
        assert!(p.plan_linewise(&path,&h,&[[1,1]],LinewiseOp::Paste,Some(&too_large)).is_err());
        assert!(!p.newline_known);assert_eq!(p.original,page);
        let paste=vec![10;n];
        let mut plan=p.plan_linewise(&path,&h,&[[1,1]],LinewiseOp::Paste,Some(&paste)).unwrap();
        assert!(plan.expansion.is_none());assert_eq!(plan.paste_style,Some("CRLF"));
        p.commit_linewise(&path,&mut h,&mut plan).unwrap();
        assert!(p.newline_known);assert_eq!(p.newline,Some("CRLF"));
        assert!(h.record_fixture(&paste,0,0,h.text.len()+paste.len()));
        p.save(&path,&h).unwrap();
        assert_eq!(p.original.len(),page.len()+n*2);
        assert!(p.original[..n*2].chunks_exact(2).all(|b|b==b"\r\n"));
        assert_eq!(&p.original[n*2..],&page);
        let snapshot=p.snapshot();
        let mut reopened=Pager::default();
        reopened.reopen_exact(&path,snapshot).unwrap();
        assert_eq!(reopened.original,p.original);
        assert_eq!(reopened.newline,Some("CRLF"));
    }

    #[test]
    fn mapped_aligned_non_eof_cut_keeps_preceding_undo_frame() {
        use std::os::unix::fs::FileExt;
        let dir=tempfile::tempdir().unwrap();
        for (sep,nl) in [(&b"\n"[..],"LF"),(&b"\r\n"[..],"CRLF"),(&b"\r"[..],"CR")] {
            let path=dir.path().join(nl);
            let file=std::fs::File::create(&path).unwrap();
            let size=33*1024*1024u64;
            file.set_len(size).unwrap();
            let mut first=vec![b'a';large::PAGE-sep.len()];
            first.extend_from_slice(sep);
            let mut second=[&b"target"[..],sep].concat();
            let removed=second.len();
            second.resize(large::PAGE-sep.len(),b'b');
            second.extend_from_slice(sep);
            file.write_all_at(&first,0).unwrap();
            file.write_all_at(&second,large::PAGE as u64).unwrap();
            let (mut p,mut h)=load_history(&path,0);
            let first_id=p.frame_id;
            // Make a real saved predecessor revision worth retaining.
            assert!(h.record_fixture(&[90],0,1,h.text.len()));
            p.save(&path,&h).unwrap();
            first[0]=b'Z';
            assert_eq!(p.original,first);
            let first_graph=serde_json::to_value(&h).unwrap();
            p.load(&path,-2,&h).unwrap();
            assert_eq!(p.offset,large::PAGE as u64);
            assert_eq!(p.original,second);
            assert_eq!(p.pages[&first_id].history,first_graph);
            let mut current=History::new();
            let units=normalize_context(&p.original).unwrap();
            assert!(current.record_fixture(&units,-1,0,units.len()));
            let current_id=p.frame_id;
            let mut cut=p.plan_linewise(&path,&current,&[[1,1]],LinewiseOp::Cut,None).unwrap();
            assert_eq!(cut.clipboard.as_ref().unwrap()["text"],"target\n");
            // Under the former frame expansion, the cut's retained prefix
            // moved our byte start into the preceding frame. Save then
            // discarded that frame's graph even though its bytes survived.
            let planned_ranges=cut.clipboard.as_ref().unwrap()["ranges"].clone();
            let planned_cursors=cut.cursors.clone();
            let no_expansion=cut.prefix.is_empty()&&cut.suffix.is_empty()&&cut.expansion.is_none();
            p.commit_linewise(&path,&mut current,&mut cut).unwrap();
            apply_clip_cut(&mut current,cut.clipboard.as_ref().unwrap());
            p.save(&path,&current).unwrap();
            assert_eq!(std::fs::metadata(&path).unwrap().len(),size-removed as u64);
            assert_eq!(read_at(&path,0,large::PAGE),first);
            let cached=p.pages.get(&first_id).expect("unchanged preceding page lost its undo frame");
            assert_eq!(planned_ranges,json!([[0,7]]));
            assert_eq!(planned_cursors,vec![[1,1]]);
            assert!(no_expansion);
            assert_eq!(p.original.as_slice(),&second[removed..]);
            assert_eq!(cached.history,first_graph);
            assert_eq!(cached.stamp,p.stamp);
            let previous=p.load(&path,-1,&current).unwrap();
            assert_eq!(p.frame_id,first_id);
            assert_eq!(p.original,first);
            assert_eq!(previous["history"],first_graph);
            let next=p.load(&path,-2,&h).unwrap();
            assert_eq!(p.frame_id,current_id);
            assert_eq!(p.original.as_slice(),&second[removed..]);
            assert!(next["history"].is_object());
        }
    }

    #[test]
    fn mapped_aligned_true_eof_cut_still_consumes_preceding_separator() {
        use std::os::unix::fs::FileExt;
        let dir=tempfile::tempdir().unwrap();
        for (sep,nl) in [(&b"\n"[..],"LF"),(&b"\r\n"[..],"CRLF"),(&b"\r"[..],"CR")] {
            let path=dir.path().join(nl);
            let file=std::fs::File::create(&path).unwrap();
            let size=33*1024*1024u64;
            file.set_len(size).unwrap();
            let start=size-6;
            file.write_all_at(sep,start-sep.len() as u64).unwrap();
            file.write_all_at(b"target",start).unwrap();
            let (mut p,mut h)=load_history(&path,start);
            assert_eq!(p.original.as_slice(),b"target");
            let mut cut=p.plan_linewise(&path,&h,&[[1,1]],LinewiseOp::Cut,None).unwrap();
            assert_eq!(cut.clipboard.as_ref().unwrap()["text"],"target\n");
            assert_eq!(cut.clipboard.as_ref().unwrap()["ranges"],json!([[0,7]]));
            assert_eq!(cut.prefix,vec![10]);
            assert!(cut.expansion.is_some());
            p.commit_linewise(&path,&mut h,&mut cut).unwrap();
            apply_clip_cut(&mut h,cut.clipboard.as_ref().unwrap());
            p.save(&path,&h).unwrap();
            assert!(p.original.is_empty());
            assert_eq!(p.offset,start-sep.len() as u64);
            assert_eq!(std::fs::metadata(&path).unwrap().len(),p.offset);
            assert!(h.jump_fixture(-2));
            p.save(&path,&h).unwrap();
            assert_eq!(std::fs::metadata(&path).unwrap().len(),size);
            assert_eq!(read_at(&path,start-sep.len() as u64,sep.len()+6),
                [sep,&b"target"[..]].concat());
        }
    }

    #[test]
    fn mapped_page_end_caret_and_true_eof_separator() {
        use std::os::unix::fs::FileExt;
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("ends");
        let file=std::fs::File::create(&path).unwrap();
        let size=33*1024*1024u64;
        file.set_len(size).unwrap();
        let mut page=vec![b'a';large::PAGE];page[large::PAGE-1]=10;
        file.write_all_at(&page,0).unwrap();
        file.write_all_at(b"next\n",large::PAGE as u64).unwrap();
        let (p,h)=load_history(&path,0);
        let end=h.text.len();
        let plan=p.plan_linewise(&path,&h,&[[end,end]],LinewiseOp::Copy,None).unwrap();
        assert_eq!(plan.clipboard.as_ref().unwrap()["text"],"next\n");
        assert_eq!(plan.clipboard.as_ref().unwrap()["ranges"],json!([[end,end+5]]));
        // A final line whose previous separator is outside the visible
        // frame must delete that separator only at actual backing EOF.
        let body=vec![b'b';200];
        let before=b"previous\r\n";
        let start=size-body.len() as u64;
        file.write_all_at(before,start-before.len() as u64).unwrap();
        file.write_all_at(&body,start).unwrap();
        let (mut p,mut h)=load_history(&path,size-100);
        let mut plan=p.plan_linewise(&path,&h,&[[42,42]],LinewiseOp::Cut,None).unwrap();
        assert_eq!(plan.clipboard.as_ref().unwrap()["text"],format!("{}\n","b".repeat(200)));
        p.commit_linewise(&path,&mut h,&mut plan).unwrap();
        apply_clip_cut(&mut h,plan.clipboard.as_ref().unwrap());
        assert!(h.text.is_empty());
        p.save(&path,&h).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(),start-2);
        assert_eq!(read_at(&path,start-before.len() as u64,8),b"previous");
        // Zero-length expanded frames still own their undo graph while
        // the exact backing identity remains valid.
        let clean=p.snapshot();
        let mut reopened=Pager::default();
        assert!(reopened.reopen_exact(&path,clean.clone()).is_ok());
        p.load(&path,-1,&h).unwrap();
        let end=start-2;
        let loaded=p.load(&path,-2,&History::new()).unwrap();
        assert!(p.original.is_empty());assert!(loaded["history"].is_object());
        let replacement=path.with_extension("replacement");
        std::fs::File::create(&replacement).unwrap().set_len(end).unwrap();
        std::fs::rename(&replacement,&path).unwrap();
        assert!(reopened.reopen_exact(&path,clean).is_err());
    }

    #[test]
    fn mapped_zero_predecessor_next_prev_successor_save_keeps_distinct_history() {
        use std::os::unix::fs::FileExt;
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("zero");
        let f=std::fs::File::create(&path).unwrap();
        f.set_len(33*1024*1024).unwrap();
        let mut first=vec![b'a';large::PAGE];first[large::PAGE-1]=10;
        let mut second=vec![b'b';large::PAGE];second[large::PAGE-1]=10;
        f.write_all_at(&first,0).unwrap();f.write_all_at(&second,large::PAGE as u64).unwrap();
        let (mut p,mut h)=load_history(&path,0);
        let first_id=p.frame_id;
        let mut cut=p.plan_linewise(&path,&h,&[[5,5]],LinewiseOp::Cut,None).unwrap();
        p.commit_linewise(&path,&mut h,&mut cut).unwrap();
        apply_clip_cut(&mut h,cut.clipboard.as_ref().unwrap());
        p.save(&path,&h).unwrap();
        assert_eq!((p.offset,p.end(),p.frame_id),(0,0,first_id));
        let next=p.load(&path,-2,&h).unwrap();
        assert_eq!(p.offset,0);assert!(p.end()>0);assert_ne!(p.frame_id,first_id);
        let successor_id=p.frame_id;
        let mut successor=History::new();let data=normalize_context(&p.original).unwrap();
        assert!(successor.record_fixture(&data,-1,0,data.len()));
        assert!(successor.record_fixture(&[90],1,0,data.len()+1));
        p.save(&path,&successor).unwrap();
        let previous=p.load(&path,-1,&successor).unwrap();
        assert_eq!((p.offset,p.end(),p.frame_id),(0,0,first_id));
        assert!(previous["history"].is_object());
        assert_eq!(crate::history::recovered_text(&previous["history"]).as_deref(),Some(""));
        let next=p.load(&path,-2,&h).unwrap();
        assert_eq!(p.frame_id,successor_id);
        assert_eq!(crate::history::recovered_text(&next["history"]).unwrap().as_bytes()[1],b'Z');
        // A second round trip still resolves the same two distinct IDs.
        let old=p.load(&path,-1,&successor).unwrap();
        assert_eq!(p.frame_id,first_id);assert!(old["history"].is_object());
        assert_eq!(p.end(),0);
        let next=p.load(&path,-2,&h).unwrap();
        assert_eq!(p.frame_id,successor_id);assert!(next["history"].is_object());
        let _=next;
    }

    #[test]
    fn mapped_consecutive_empty_frames_restore_earliest_and_translate_successors() {
        use std::os::unix::fs::FileExt;
        let dir=tempfile::tempdir().unwrap();let path=dir.path().join("ordered-zero");
        let file=std::fs::File::create(&path).unwrap();
        let size=33*1024*1024u64;file.set_len(size).unwrap();
        let mut originals=Vec::new();
        for (i,ch) in [b'a',b'b',b'c',b'd',b'e',b'f'].into_iter().enumerate() {
            let mut page=vec![ch;large::PAGE];page[large::PAGE-1]=10;
            file.write_all_at(&page,(i*large::PAGE) as u64).unwrap();originals.push(page);
        }
        let (mut p,mut h)=load_history(&path,0);
        let mut histories=Vec::new();let mut ids=Vec::new();
        for i in 0..3 {
            assert_eq!(p.original,originals[i]);ids.push(p.frame_id);
            let mut cut=p.plan_linewise(&path,&h,&[[1,1]],LinewiseOp::Cut,None).unwrap();
            p.commit_linewise(&path,&mut h,&mut cut).unwrap();apply_clip_cut(&mut h,cut.clipboard.as_ref().unwrap());
            p.save(&path,&h).unwrap();assert_eq!((p.offset,p.end()),(0,0));
            histories.push(h);
            if i!=2 {
                p.load(&path,-2,histories.last().unwrap()).unwrap();
                h=History::new();let text=normalize_context(&p.original).unwrap();
                assert!(h.record_fixture(&text,-1,0,text.len()));
            } else {h=History::new();}
        }
        assert_eq!(p.zero_order.get(&0),Some(&ids));
        // Manual edit/revert is still a dirty graph, but its backing
        // frame is empty. The other zero frames and all navigation
        // receipts must survive the byte-identical save untouched.
        let owner_before=p.owner();
        let state_before=p.snapshot();
        assert!(histories[2].record_fixture(&[90],0,0,1));
        assert!(histories[2].record_fixture(&[],0,1,0));
        let graph_before=serde_json::to_value(&histories[2]).unwrap();
        p.save(&path,&histories[2]).unwrap();
        assert!(p.owner()==owner_before);
        assert_eq!(p.snapshot(),state_before);
        assert_eq!(serde_json::to_value(&histories[2]).unwrap(),graph_before);
        // Retain explicit ordering and distinct history identities through
        // recovery, not just the current session's navigation stack.
        let saved=p.snapshot();let mut restored=Pager::default();
        restored.reopen_exact(&path,saved).unwrap();p=restored;
        // Go To deliberately opens a normal physical page, but must not
        // orphan the ordered empty histories at its byte boundary.
        p.load(&path,(2*large::PAGE) as i64,&histories[2]).unwrap();
        assert_eq!(p.original,originals[5]);
        let mut other=History::new();
        let text=normalize_context(&p.original).unwrap();
        assert!(other.record_fixture(&text,-1,0,text.len()));
        let normal=p.load(&path,0,&other).unwrap();
        assert_eq!(p.original,originals[3]);
        assert_eq!(normal["canPrev"],true);
        let mut normal_history=History::new();
        let text=normalize_context(&p.original).unwrap();
        assert!(normal_history.record_fixture(&text,-1,0,text.len()));
        let zero=p.load(&path,-1,&normal_history).unwrap();
        assert_eq!(p.frame_id,ids[2]);assert!(zero["history"].is_object());
        for i in (0..2).rev() {
            let page=p.load(&path,-1,&histories[i+1]).unwrap();
            assert_eq!(p.frame_id,ids[i]);assert!(page["history"].is_object());
        }
        assert!(histories[0].jump_fixture(-2));
        p.save(&path,&histories[0]).unwrap();
        assert_eq!(p.zero_order.get(&(large::PAGE as u64)),Some(&ids[1..].to_vec()));
        assert_eq!(read_at(&path,0,large::PAGE),originals[0]);
        let page=p.load(&path,-2,&histories[0]).unwrap();
        assert_eq!((p.frame_id,p.offset,p.end()),(ids[1],large::PAGE as u64,large::PAGE as u64));
        assert!(page["history"].is_object());
        let page=p.load(&path,-2,&histories[1]).unwrap();
        assert_eq!((p.frame_id,p.offset),(ids[2],large::PAGE as u64));assert!(page["history"].is_object());
        p.load(&path,-1,&histories[2]).unwrap();
        assert!(histories[1].jump_fixture(-2));
        p.save(&path,&histories[1]).unwrap();
        let page=p.load(&path,-2,&histories[1]).unwrap();
        assert_eq!((p.frame_id,p.offset),(ids[2],(2*large::PAGE) as u64));assert!(page["history"].is_object());
        assert_eq!(read_at(&path,large::PAGE as u64,large::PAGE),originals[1]);
        assert_eq!(std::fs::metadata(&path).unwrap().len(),size-large::PAGE as u64);
    }

    #[test]
    fn mapped_empty_frame_known_crlf_cr_survives_reopen_prev_undo_save_byte_exact() {
        use std::os::unix::fs::FileExt;
        let dir=tempfile::tempdir().unwrap();
        for (sep,nl) in [(&b"\r\n"[..],"CRLF"),(&b"\r"[..],"CR")] {
            let path=dir.path().join(nl);let file=std::fs::File::create(&path).unwrap();
            let size=33*1024*1024u64;file.set_len(size).unwrap();
            let mut first=vec![b'a';large::PAGE-sep.len()];first.extend_from_slice(sep);
            let mut second=vec![b'b';large::PAGE-sep.len()];second.extend_from_slice(sep);
            file.write_all_at(&first,0).unwrap();file.write_all_at(&second,large::PAGE as u64).unwrap();
            let (mut p,mut h)=load_history(&path,0);
            assert_eq!(p.newline,Some(nl));assert!(p.newline_known);
            let id=p.frame_id;
            let mut cut=p.plan_linewise(&path,&h,&[[1,1]],LinewiseOp::Cut,None).unwrap();
            p.commit_linewise(&path,&mut h,&mut cut).unwrap();apply_clip_cut(&mut h,cut.clipboard.as_ref().unwrap());
            p.save(&path,&h).unwrap();assert!(p.original.is_empty());
            assert_eq!(p.newline,Some(nl));assert!(p.newline_known);
            let saved=p.snapshot();assert_eq!(saved["pageNewline"],nl);
            let mut invalid=saved.clone();invalid["pageNewline"]=json!("invalid");
            assert!(Pager::default().reopen_exact(&path,invalid).is_err());
            let mut legacy=saved.clone();legacy.as_object_mut().unwrap().remove("pageNewline");
            legacy["dirty"]=json!(true);
            assert!(Pager::default().reopen_exact(&path,legacy).is_err());
            let mut reopened=Pager::default();reopened.reopen_exact(&path,saved.clone()).unwrap();p=reopened;
            assert_eq!(p.newline,Some(nl));assert!(p.newline_known);
            p.load(&path,-2,&h).unwrap();
            let mut other=History::new();let text=normalize_context(&p.original).unwrap();
            assert!(other.record_fixture(&text,-1,0,text.len()));
            let previous=p.load(&path,-1,&other).unwrap();
            assert_eq!(p.frame_id,id);assert!(previous["history"].is_object());
            assert_eq!(p.newline,Some(nl));assert!(p.newline_known);
            assert!(h.jump_fixture(-2));
            p.save(&path,&h).unwrap();
            assert_eq!(read_at(&path,0,large::PAGE),first);
            assert_eq!(read_at(&path,large::PAGE as u64,large::PAGE),second);
            assert_eq!(std::fs::metadata(&path).unwrap().len(),size);
        }
    }

    #[test]
    fn mapped_worker_plan_one_use_and_stale_local_copy_refusal() {
        let f=sparse_line(b"\n");
        let (mut p,mut h)=load_history(&f.path,f.offset);
        let snapshot=p.snapshot_linewise(&f.path,&h,&[[100,100]],LinewiseOp::Cut,None).unwrap();
        let mut plan=snapshot.plan().unwrap();
        assert!(h.record_fixture(&[88],100,0,h.text.len()+1));
        let before=h.text.clone();let owner=p.owner();
        assert!(p.commit_linewise(&f.path,&mut h,&mut plan).is_err());
        assert_eq!(h.text,before);assert!(p.owner()==owner);
        let mut plan=p.snapshot_linewise(&f.path,&h,&[[100,100]],LinewiseOp::Copy,None).unwrap().plan().unwrap();
        p.commit_linewise(&f.path,&mut h,&mut plan).unwrap();
        assert!(p.commit_linewise(&f.path,&mut h,&mut plan).is_err());
        assert_eq!(h.text,before);assert!(p.owner()==owner);
        // No extension: clipboard publication still requires the same
        // backing stamp, not merely the same local editor revision.
        use std::os::unix::fs::FileExt;
        let dir=tempfile::tempdir().unwrap();let path=dir.path().join("local");
        let file=std::fs::File::create(&path).unwrap();file.set_len(33*1024*1024).unwrap();
        let mut page=vec![b'a';large::PAGE];page[20]=10;
        file.write_all_at(&page,0).unwrap();
        let (mut p,mut h)=load_history(&path,0);
        let mut plan=p.snapshot_linewise(&path,&h,&[[1,1]],LinewiseOp::Copy,None).unwrap().plan().unwrap();
        assert!(plan.prefix.is_empty()&&plan.suffix.is_empty());
        std::fs::rename(&path,path.with_extension("old")).unwrap();
        std::fs::File::create(&path).unwrap().set_len(33*1024*1024).unwrap();
        assert!(p.commit_linewise(&path,&mut h,&mut plan).is_err());
    }

    #[test]
    fn mapped_save_refuses_mixed_fusing_seams_and_adopts_observed_style() {
        use std::os::unix::fs::FileExt;
        let dir=tempfile::tempdir().unwrap();
        for leading in [false,true] {
            let path=dir.path().join(if leading {"leading"} else {"trailing"});
            let file=std::fs::File::create(&path).unwrap();
            file.set_len(33*1024*1024).unwrap();
            let at=large::PAGE as u64;
            let mut page=vec![b'a';large::PAGE];
            page[20]=if leading {10} else {13};
            file.write_all_at(&page,at).unwrap();
            if leading {file.write_all_at(b"\r",at-1).unwrap();}
            else {file.write_all_at(b"\n",at+large::PAGE as u64).unwrap();}
            let (mut p,mut h)=load_history(&path,at);
            let pos=if leading {0} else {h.text.len()};
            assert!(h.record_fixture(&[10],pos as i32,0,h.text.len()+1));
            let owner=p.owner();
            let err=p.save(&path,&h).err().unwrap();
            assert!(err.to_string().contains("merge mixed line separators"));
            assert!(p.owner()==owner);assert_eq!(read_at(&path,at,page.len()),page);
        }
        // With no separator in the owned frame, adopt an adjacent actual
        // CR-only convention rather than inventing LF and merging it.
        let path=dir.path().join("observed");
        let f=std::fs::File::create(&path).unwrap();f.set_len(33*1024*1024).unwrap();
        let at=large::PAGE as u64;
        f.write_all_at(b"\r",at-1).unwrap();f.write_all_at(&vec![b'a';large::PAGE],at).unwrap();
        let (mut p,mut h)=load_history(&path,at);
        assert_eq!(p.newline,Some("LF"));
        assert!(h.record_fixture(&[10],0,0,h.text.len()+1));
        p.save(&path,&h).unwrap();
        assert_eq!(p.newline,Some("CR"));
        assert_eq!(read_at(&path,at-1,3),b"\r\ra");
        assert!(large::exact_frame(&path,p.offset,p.original.len(),p.stamp).is_ok());
    }

    #[test]
    fn mapped_linewise_oversize_invalid_or_stale_plan_changes_nothing() {
        use std::os::unix::fs::FileExt;
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("oversize");
        let file=std::fs::File::create(&path).unwrap();
        file.set_len(33*1024*1024).unwrap();
        file.write_all_at(&vec![b'a';large::PAGE],0).unwrap();
        let (p,h)=load_history(&path,0);
        let owner=p.owner();
        let graph=serde_json::to_value(&h).unwrap();
        let err=p.plan_linewise(&path,&h,&[[10,10]],LinewiseOp::Copy,None).err().unwrap();
        assert!(err.to_string().contains("safe mapped clipboard size"));
        assert!(p.owner()==owner);assert_eq!(serde_json::to_value(&h).unwrap(),graph);
        file.write_all_at(b"\xff\n",large::PAGE as u64).unwrap();
        let (p,h)=load_history(&path,0);
        let err=p.plan_linewise(&path,&h,&[[10,10]],LinewiseOp::Copy,None).err().unwrap();
        assert!(err.to_string().contains("valid UTF-8"));
        let mixed=sparse_line(b"\r\n");
        let mixed_file=std::fs::OpenOptions::new().write(true).open(&mixed.path).unwrap();
        mixed_file.write_all_at(b"\n\n",mixed.start+mixed.line.len() as u64).unwrap();
        let (p,h)=load_history(&mixed.path,mixed.offset);
        assert!(p.plan_linewise(&mixed.path,&h,&[[100,100]],LinewiseOp::Copy,None).is_ok());
        assert!(p.plan_linewise(&mixed.path,&h,&[[100,100]],LinewiseOp::Cut,None).is_err());
        let f=sparse_line(b"\n");
        let (mut p,mut h)=load_history(&f.path,f.offset);
        let mut plan=p.plan_linewise(&f.path,&h,&[[100,100]],LinewiseOp::Cut,None).unwrap();
        let owner=p.owner();let graph=serde_json::to_value(&h).unwrap();let text=h.text.clone();
        std::fs::rename(&f.path,f.path.with_extension("old")).unwrap();
        std::fs::File::create(&f.path).unwrap().set_len(33*1024*1024).unwrap();
        assert!(p.commit_linewise(&f.path,&mut h,&mut plan).is_err());
        assert!(p.owner()==owner);assert_eq!(serde_json::to_value(&h).unwrap(),graph);assert_eq!(h.text,text);
    }

    #[test]
    fn paged_save_and_search_origin_preserve_utf8_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("document");
        std::fs::write(&path, "😀\r\n日本語\r\n".as_bytes()).unwrap();
        let mut pager = Pager::default();
        let mut history = History::new();
        pager.load(&path, 0, &history).unwrap();
        history.text = "😀\n日本語\n".encode_utf16().collect();
        assert_eq!(pager_origin(&pager, &history, 1), 0);
        assert_eq!(pager_origin(&pager, &history, 2), 4);
        assert_eq!(pager_origin(&pager, &history, 3), 6);
        assert_eq!(pager_origin(&pager, &history, history.text.len()), 17);
        history.text = "😀\n新\n".encode_utf16().collect();
        pager.save(&path, &history).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), "😀\r\n新\r\n".as_bytes());
        assert_eq!(pager_origin(&pager, &history, history.text.len()), 11);
        history.text = "😀\n二\n".encode_utf16().collect();
        pager.save(&path, &history).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), "😀\r\n二\r\n".as_bytes());
    }

    #[test]
    fn paged_save_rejects_same_mtime_replacement_and_in_place_edit() {
        use std::{
            fs,
            os::unix::fs::FileExt,
            time::{Duration, SystemTime},
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("document");
        let replacement = dir.path().join("new");
        let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(1700000000);
        let write_at_mtime = |path: &Path, bytes: &[u8]| {
            fs::write(path, bytes).unwrap();
            fs::File::open(path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(mtime))
                .unwrap();
        };
        let mut bytes = vec![b'a'; large::PAGE + 1];
        write_at_mtime(&path, &bytes);
        let mut pager = Pager::default();
        let mut history = History::new();
        pager.load(&path, 0, &history).unwrap();
        history.text = "my edit".encode_utf16().collect();
        let mut snapshot = pager.snapshot();
        snapshot["dirty"] = json!(true);

        // Same first page, size and mtime, but an externally replaced inode.
        bytes[large::PAGE] = b'b';
        write_at_mtime(&replacement, &bytes);
        fs::rename(&replacement, &path).unwrap();
        assert_eq!(path.metadata().unwrap().modified().unwrap(), mtime);
        assert!(pager.save(&path, &history).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);

        let mut fresh = Pager::default();
        fresh.load(&path, 0, &history).unwrap();
        assert!(!fresh.restore(snapshot.clone()));
        snapshot.as_object_mut().unwrap().remove("pageStamp");
        assert!(fresh.restore(snapshot)); // older recovery format

        // Same inode and restored mtime must also conflict when activity
        // outside the editable page changes the actual file revision.
        std::thread::sleep(Duration::from_millis(20));
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.write_at(b"c", large::PAGE as u64).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(mtime))
            .unwrap();
        bytes[large::PAGE] = b'c';
        assert_eq!(path.metadata().unwrap().modified().unwrap(), mtime);
        assert!(fresh.save(&path, &history).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn mapped_search_receipt_rejects_replaced_path_and_preserves_pager() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("search");
        let replacement = dir.path().join("replacement");
        std::fs::write(&path, "before needle").unwrap();
        std::fs::write(&replacement, "before WRONG!").unwrap();
        let (mut pager, history) = load_history(&path, 0);
        let before = pager.snapshot();
        let hit = large::search_owned(&path,b"needle",0,false,|_,_|true).unwrap().unwrap();
        assert_eq!(hit.request(&path).unwrap(),7);
        std::fs::rename(replacement,&path).unwrap();
        let loaded = pager.load_search(&path,&history,&hit);
        assert!(loaded.is_err(),"old search offset admitted replacement: {loaded:?}");
        assert_eq!(pager.snapshot(),before);
        // Ordinary explicit navigation is still allowed to load the new
        // backing revision. Only the stale search owner is refused.
        assert_eq!(pager.load(&path,7,&history).unwrap()["text"],"WRONG!");
    }

    #[test]
    fn mapped_search_receipt_ffi_refuses_stale_match() {
        use std::{ffi::{c_void,CString},os::unix::ffi::OsStrExt};
        extern "C" fn progress(_: *mut c_void, _:u64, _:u64)->bool { true }
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("search");
        let replacement=dir.path().join("replacement");
        std::fs::write(&path,"before needle").unwrap();
        std::fs::write(&replacement,"before WRONG!").unwrap();
        let (mut pager,history)=load_history(&path,0);
        let before=pager.snapshot();
        let path_c=CString::new(path.as_os_str().as_bytes()).unwrap();
        let mut error=std::ptr::null_mut();
        let hit=unsafe{crate::large_search_owned(path_c.as_ptr(),b"needle".as_ptr(),6,0,false,
            progress,std::ptr::null_mut(),&mut error)};
        assert!(error.is_null()&&!hit.is_null());
        std::fs::rename(replacement,&path).unwrap();
        let result=unsafe{pager_run_search(&mut pager,path_c.as_ptr(),&*hit,&history)};
        let json_result:Value=serde_json::from_str(unsafe{input(result)}).unwrap();
        unsafe{crate::release_string(result);crate::large_search_hit_free(hit);}
        assert_eq!(json_result["error"],"File changed on disk");
        assert_eq!(pager.snapshot(),before);
    }

    #[test]
    fn mapped_search_receipt_rejects_same_inode_and_other_path() {
        use std::os::unix::fs::FileExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("search");
        let alias = dir.path().join("alias");
        std::fs::write(&path, "before needle").unwrap();
        std::fs::hard_link(&path,&alias).unwrap();
        let (mut pager, history) = load_history(&path, 0);
        let before = pager.snapshot();
        let hit = large::search_owned(&path,b"needle",0,false,|_,_|true).unwrap().unwrap();
        assert!(pager.load_search(&alias,&history,&hit).is_err());
        assert_eq!(pager.snapshot(),before);
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.write_all_at(b"WRONG!",7).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(12345)).unwrap();
        assert!(pager.load_search(&path,&history,&hit).is_err());
        assert_eq!(pager.snapshot(),before);
    }

    #[test]
    fn recovery_moves_cached_graphs_and_rejects_missing_history() {
        let mut state = json!({"frameId":1, "pages":{
            "2":{"frame":{"id":2,"offset":1,"length":2},"hash":"a","history":{"nodes":[1,2]}},
            "3":{"frame":{"id":3,"offset":3,"length":2},"hash":"b"},
            "4":{"frame":{"id":4,"offset":5,"length":2},"hash":"c","history":null},
            "0":{"length":1,"hash":"d","history":{"nodes":[3,4]}}
        }});
        let storage = |v: &Value| v["history"]["nodes"].as_array().unwrap().as_ptr();
        let current = storage(&state["pages"]["2"]);
        let older = storage(&state["pages"]["0"]);
        let mut pager = Pager::default();
        pager.restore_navigation(&mut state);
        assert_eq!(pager.pages.len(), 3);
        assert!(!pager.pages.contains_key(&3));
        assert!(pager.pages[&4].history.is_null());
        for (id, ptr, nodes) in [(2,current,json!([1,2])), (5,older,json!([3,4]))] {
            let recovered = &pager.pages[&id].history["nodes"];
            assert_eq!(recovered, &nodes);
            assert_eq!(recovered.as_array().unwrap().as_ptr(), ptr);
        }
    }

    #[test]
    fn previous_after_jump_is_adjacent_and_preserves_both_histories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jump");
        let data = format!("😀\r\nneedle{}", "x".repeat(large::PAGE));
        std::fs::write(&path, &data).unwrap();
        let (mut pager, mut first) = load_history(&path, 0);
        let first_id = pager.frame_id;
        assert!(first.record_fixture(&[65], 0, 0, first.text.len()+1));
        assert!(first.jump_fixture(-2));
        // The original full page at zero overlaps the search hit. Reusing
        // that cached frame as Previous would skip the hit on Next.
        let hit = large::search_owned(&path,b"needle",0,false,|_,_|true).unwrap().unwrap();
        pager.load_search(&path, &first, &hit).unwrap();
        let id = pager.frame_id;
        let mut current = History::new();
        let text = normalize_context(&pager.original).unwrap();
        assert!(current.record_fixture(&text,-1,0,text.len()));
        assert!(current.record_fixture(&[66],1,0,text.len()+1));
        assert!(current.jump_fixture(-2));
        let page = pager.load(&path,-1,&current).unwrap();
        assert_eq!(pager.original, "😀\r\n".as_bytes());
        assert_eq!(page["end"], 6);
        assert_eq!(page["canPrev"], false);
        assert_eq!(page["canNext"], true);
        assert_ne!(pager.frame_id, first_id);
        let mut reopened = Pager::default();
        reopened.reopen_exact(&path,pager.snapshot()).unwrap();
        let returned = reopened.load(&path,-2,&History::new()).unwrap();
        assert_eq!(reopened.frame_id,id);
        assert_eq!(reopened.offset,6);
        assert_eq!(returned["history"],serde_json::to_value(&current).unwrap());
        let old = reopened.load(&path,0,&current).unwrap();
        assert_eq!(reopened.frame_id,first_id);
        assert_eq!(old["history"],serde_json::to_value(&first).unwrap());
    }

    #[test]
    fn previous_after_jump_uses_only_current_file_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jump");
        std::fs::write(&path, "x😀\r\nmore").unwrap();
        for (request, start) in [(1,1),(3,1),(6,5),(7,7)] {
            let (mut pager, h) = load_history(&path, request);
            assert_eq!(pager.offset,start);
            pager.load(&path,-1,&h).unwrap();
            assert_eq!(pager.end(),start);
            assert!(std::str::from_utf8(&pager.original).is_ok());
            pager.load(&path,-2,&History::new()).unwrap();
            assert_eq!(pager.offset,start);
        }
        let (mut pager,h) = load_history(&path,1);
        let other = dir.path().join("new");
        std::fs::write(&other, "😀different").unwrap();
        std::fs::rename(other,&path).unwrap();
        pager.load(&path,-1,&h).unwrap();
        assert_eq!(pager.original,"😀different".as_bytes());
        assert!(pager.forward.is_empty());
    }

    #[test]
    fn mapped_search_receipt_loads_exact_display_range() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("search");
        std::fs::write(&path, "before 😀needle").unwrap();
        let (mut pager, history) = load_history(&path,0);
        let hit=large::search_owned(&path,"😀needle".as_bytes(),0,false,|_,_|true).unwrap().unwrap();
        let page=pager.load_search(&path,&history,&hit).unwrap();
        assert_eq!(page["text"],"😀needle");
        assert_eq!(page["matchRange"],json!([0,8]));

        std::fs::write(&path, b"before\r\nneedle").unwrap();
        let (mut pager,history)=load_history(&path,0);
        let hit=large::search_owned(&path,b"\nneedle",0,false,|_,_|true).unwrap().unwrap();
        let page=pager.load_search(&path,&history,&hit).unwrap();
        assert_eq!(page["text"],"\r\nneedle");
        assert_eq!(page["matchRange"],json!([0,7]));
    }

    #[test]
    fn mapped_search_receipt_skips_short_exact_frame() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("search");
        std::fs::write(&path,"before needle tail").unwrap();
        let (mut pager, mut history) = load_history(&path,7);
        // A prior edited frame may have retained a shorter owned span at
        // this offset. The larger literal hit must not be truncated to it.
        pager.original.truncate(4);
        history.text.truncate(4);
        let hit=large::search_owned(&path,b"needle",0,false,|_,_|true).unwrap().unwrap();
        let page=pager.load_search(&path,&history,&hit).unwrap();
        assert_eq!(page["text"],"needle tail");
        assert_eq!(page["matchRange"],json!([0,6]));
    }

    #[test]
    fn read_only_page_search_uses_original_byte_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed");
        let mut history = History::new();
        let mut pager = Pager::default();
        for bytes in [
            b"x\r\nneedle\nneedle".as_slice(),
            b"x\xe2\x82needle\nneedle",
        ] {
            std::fs::write(&path, bytes).unwrap();
            pager.load(&path, 0, &history).unwrap();
            assert_eq!(pager.newline, None);
            history.text = String::from_utf8_lossy(bytes)
                .replace("\r\n", "\n")
                .encode_utf16()
                .collect();
            // Both files display two UTF-16 units before the first needle,
            // but they occupy three bytes, not the display's two or four.
            assert_eq!(pager_origin(&pager, &history, 2), 3);
            assert_eq!(pager_origin(&pager, &history, 8), 9);
            assert_eq!(
                large::search(
                    &path,
                    b"needle",
                    pager_origin(&pager, &history, 8),
                    false,
                    |_, _| true
                )
                .unwrap(),
                Some(10)
            );
            assert_eq!(
                large::search(
                    &path,
                    b"needle",
                    pager_origin(&pager, &history, 2),
                    true,
                    |_, _| true
                )
                .unwrap(),
                Some(10)
            );
            assert_eq!(
                pager_origin(&pager, &history, history.text.len()),
                bytes.len() as u64
            );
        }
        assert_eq!(display_byte_offset("😀\r\nx".as_bytes(), 1), 0);
        assert_eq!(display_byte_offset("😀\r\nx".as_bytes(), 2), 4);
        assert_eq!(display_byte_offset("😀\r\nx".as_bytes(), 3), 6);
    }
}
