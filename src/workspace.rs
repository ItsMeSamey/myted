//! One workspace per window. The ordered tab model owns file identity and close
//! policy. Qt lends the live editor state only for the duration of each call.
mod files;
use crate::preferences::Preferences;
use crate::{
    document, encoding, history::{History,PatchTier}, input, output, pager::Pager, session::{PatchStamp, Session},
    session_path,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{ffi::c_char, io, path::Path};

#[derive(Clone, Deserialize, Serialize, Default)]
#[serde(default)]
struct Tab {
    path: String,
    name: String,
    encoding: String,
    newline: String,
    baseline: String,
    // A normal tab can grow larger than the ordinary-open threshold.
    // Bound subsequent conflict checks by its exact successful save size.
    // Only the >ordinary-open case needs persistence across recovery; old
    // sessions and malformed lengths retain the ordinary bounded check.
    #[serde(default, deserialize_with = "recovered_saved_len", skip_serializing_if = "skip_saved_len")]
    saved_len: Option<u64>,
    large: bool,
}

fn recovered_saved_len<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<u64>, D::Error> {
    Ok(Value::deserialize(input)?.as_u64().filter(|&n| document::valid_recovered_saved_len(n)))
}
fn skip_saved_len(n: &Option<u64>) -> bool {
    n.is_none_or(|n| !document::valid_recovered_saved_len(n))
}

#[derive(Default)]
struct Workspace {
    session: Session,
    writer: Option<std::thread::JoinHandle<io::Result<WriteResult>>>,
    base_bytes: u64,
    extended_written: u64,
    prefs: Preferences,
    tabs: Vec<Tab>,
    serial: u64,
    closed: Vec<String>,
    structural_change: bool,
    blocked: bool,
}
const MAX_EXTENDED_PATCH_BYTES:u64=512*1024;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum WriteKind { Full, LegacyPatch, ExtendedPatch }
struct WriteResult {
    generation:String,
    kind:WriteKind,
    bytes:u64,
    base_stamp:Option<PatchStamp>,
    patch_stamp:Option<PatchStamp>,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum PatchPlan { Legacy, Extended{limit:u64} }

#[derive(Default)]
struct JsonCounter(u64);
impl io::Write for JsonCounter {
    fn write(&mut self,bytes:&[u8])->io::Result<usize> {
        self.0=self.0.saturating_add(bytes.len() as u64);
        Ok(bytes.len())
    }
    fn flush(&mut self)->io::Result<()> {Ok(())}
}

#[repr(C)]
struct View {
    history: *mut History,
    pager: *const Pager,
    syntax: *const c_char,
    dirty: bool,
}

struct Live<'a> {
    history: &'a mut History,
    pager: &'a Pager,
    syntax: &'a str,
    dirty: bool,
}
impl View {
    // SAFETY: the caller supplies one distinct, live editor per tab. No pointers
    // are retained after the synchronous window operation returns.
    unsafe fn borrow(&mut self) -> Live<'_> {
        unsafe {
            Live {
                history: &mut *self.history,
                pager: &*self.pager,
                syntax: input(self.syntax),
                dirty: self.dirty,
            }
        }
    }
}
impl Tab {
    fn snapshot(&self, v: &Live) -> Value {
        let mut doc = serde_json::to_value(self).unwrap();
        if self.large {
            doc.as_object_mut()
                .unwrap()
                .append(v.pager.snapshot().as_object_mut().unwrap())
        }
        if !self.large || v.dirty {
            doc["text"] = Value::String(String::from_utf16_lossy(&v.history.text))
        }
        doc["cursor"] = json!(v.history.position());
        doc["dirty"] = json!(v.dirty);
        doc["syntax"] = json!(v.syntax);
        doc["history"] = json!(v.history);
        doc
    }
    fn label(&self) -> Value {
        json!({"path":self.path,"name":self.name,"encoding":self.encoding,"newline":self.newline})
    }
}

fn canonical(path: &str) -> io::Result<String> {
    let path = Path::new(path);
    let resolved = match path.canonicalize() {
        Ok(p) => p,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let abs = std::path::absolute(path)?;
            let parent = abs.parent().ok_or(e)?.canonicalize()?;
            parent.join(abs.file_name().ok_or(io::ErrorKind::InvalidInput)?)
        }
        Err(e) => return Err(e),
    };
    resolved
        .into_os_string()
        .into_string()
        .map_err(|_| io::ErrorKind::InvalidData.into())
}
fn filename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
impl Workspace {
    fn register(&mut self, mut tab: Tab) -> Value {
        if tab.large || tab.path.is_empty() {
            tab.saved_len = None;
        }
        if tab.name.is_empty() {
            if tab.path.is_empty() {
                self.serial = self.serial.max(1);
                loop {
                    tab.name = format!("Untitled {}", self.serial);
                    self.serial = self.serial.checked_add(1).unwrap_or(1);
                    if !self.tabs.iter().any(|d| d.name == tab.name) {
                        break;
                    }
                }
            } else {
                tab.name = filename(&tab.path)
            }
        }
        let view = tab.label();
        self.tabs.push(tab);
        self.structural_change = true;
        view
    }
    fn reorder(&mut self, from: usize, to: usize) {
        if from < self.tabs.len() && to < self.tabs.len() {
            let tab = self.tabs.remove(from);
            self.tabs.insert(to, tab);
            self.structural_change = true;
        }
    }
    fn existing(&self, path: &str) -> Option<Value> {
        if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
            return Some(json!({"focus":i}));
        }
        if let Some(i) = self
            .session
            .archived
            .iter()
            .rposition(|d| d["path"] == path)
        {
            return Some(json!({"archive":i}));
        }
        None
    }
    fn open(&mut self, path: &str) -> io::Result<Value> {
        let path = canonical(path)?;
        if let Some(existing) = self.existing(&path) { return Ok(existing); }
        let mut doc = document::read(Path::new(&path))?;
        doc["path"] = json!(path);
        doc["name"] = json!(filename(&path));
        Ok(doc)
    }
    fn save_file(
        &mut self,
        i: usize,
        requested: &str,
        v: &Live,
        normalize: bool,
        overwrite: bool,
    ) -> io::Result<Value> {
        let path = canonical(requested)?;
        let original = &self.tabs.get(i).ok_or(io::ErrorKind::InvalidInput)?.path;
        // A normal Save owns the path established at open time. A new
        // symlink at that path (or in its parent) must not turn it into a
        // Save As, which would bypass the original content baseline.
        if !original.is_empty() && requested == original.as_str() && path.as_str() != original.as_str() {
            return Err(io::Error::other(
                "The original file path now points elsewhere. Use Save As to choose a destination.",
            ));
        }
        if self
            .tabs
            .iter()
            .enumerate()
            .any(|(j, t)| j != i && t.path == path)
        {
            return Err(io::Error::other(
                "This file is already open in another tab.",
            ));
        }
        let t = self.tabs.get_mut(i).ok_or(io::ErrorKind::InvalidInput)?;
        if t.large {
            return Err(io::Error::other("Save As is unavailable for paged files"));
        }
        let receipt = t.write_text(path, &v.history.text, v.dirty, normalize, overwrite, None)?;
        if receipt.get("path").is_some() {
            self.structural_change = true;
        }
        Ok(receipt)
    }
}

impl Tab {
    fn write_text(&mut self, path: String, text: &[u16], dirty: bool, normalize: bool, overwrite: bool, destination: Option<&str>) -> io::Result<Value> {
        let same = path == self.path;
        if same && !dirty && !normalize && !overwrite {
            // Preserve external-change checks, but avoid encoding, replacing
            // the inode, forcing fsync, or checkpointing an unchanged buffer.
            return Ok(
                if document::verify_baseline(Path::new(&path), &self.baseline, self.saved_len)? == document::BaselineCheck::Match {
                    json!({"unchanged": true})
                } else {
                    json!({"conflict": true})
                },
            );
        }
        if self.newline == "Mixed" && !normalize {
            return Ok(json!({"normalize":true}));
        }
        let expected = (same && !overwrite).then_some((self.baseline.as_str(), self.saved_len));
        let bytes = encoding::encode_utf16(text, &self.encoding, &self.newline);
        let result = match destination {
            Some(stamp) => document::save_checked(Path::new(&path), &bytes, expected, Some(stamp))?,
            None => document::save(Path::new(&path), &bytes, expected)?,
        };
        if result["conflict"] == true {
            return Ok(result);
        }
        self.path = path;
        self.name = filename(&self.path);
        self.baseline = result["baseline"].as_str().unwrap_or_default().to_owned();
        self.saved_len = Some(bytes.len() as u64);
        if self.newline == "Mixed" {
            self.newline = "LF".into()
        }
        Ok(self.label())
    }
}

impl Workspace {
    fn note_base(&mut self,bytes:u64) {
        self.base_bytes=bytes;
        self.extended_written=0;
    }
    fn finish_write(&mut self) -> bool {
        let Some(writer) = self.writer.take() else {
            return true;
        };
        if let Ok(Ok(result)) = writer.join() {
            self.session.generation = result.generation;
            self.session.base_stamp = result.base_stamp;
            self.session.patch_stamp = result.patch_stamp;
            match result.kind {
                WriteKind::Full=>self.note_base(result.bytes),
                WriteKind::ExtendedPatch=>self.extended_written=self.extended_written.saturating_add(result.bytes),
                WriteKind::LegacyPatch=>{},
            }
            true
        } else {
            self.session.base_stamp = None;
            self.session.patch_stamp = None;
            self.structural_change = true;
            false
        }
    }

    fn patch_plan(&self,settings:&Value,views:&[Live])->Option<PatchPlan> {
        if self.structural_change {return None;}
        let mut extended=false;
        for v in views {
            extended|=v.history.patch_tier()?==PatchTier::Extended;
        }
        if !extended {return Some(PatchPlan::Legacy);}
        // Extra cumulative replacements must cost no more than one deferred
        // full base write. Small buffers keep the old cutoff, and no tab can
        // push the aggregate extended patch above the bounded peak.
        let limit=self.base_bytes.saturating_sub(self.extended_written).min(MAX_EXTENDED_PATCH_BYTES);
        if limit==0{return None;}
        let mut settings_bytes=JsonCounter::default();
        serde_json::to_writer(&mut settings_bytes,settings).ok()?;
        let mut estimate=settings_bytes.0.saturating_add(128)
            .saturating_add((self.session.generation.len() as u64).saturating_mul(6));
        for v in views {
            estimate=estimate.saturating_add(v.history.patch_estimate());
            if estimate>limit{return None;}
        }
        (estimate<=limit).then_some(PatchPlan::Extended{limit})
    }

    fn autosave(&mut self, path: &Path, mut settings: Value, views: &mut [Live]) -> io::Result<()> {
        if self.writer.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let path = path.to_owned();
        let mut session = Session {
            generation: self.session.generation.clone(),
            base_stamp: self.session.base_stamp,
            patch_stamp: self.session.patch_stamp,
            ..Default::default()
        };
        if let Some(plan)=self.patch_plan(&settings,views) {
            let docs=views.iter().map(|v| {
                let mut patch=v.history.patch();
                patch["dirty"]=json!(v.dirty);
                patch["cursor"]=json!(v.history.position());
                patch
            }).collect();
            settings["documents"] = Value::Array(docs);
            let (limit,kind)=match plan {
                PatchPlan::Legacy=>(None,WriteKind::LegacyPatch),
                PatchPlan::Extended{limit}=>(Some(limit),WriteKind::ExtendedPatch),
            };
            self.writer = Some(std::thread::Builder::new().spawn(move || {
                let receipt=session.save_patch(&path,settings,limit)?;
                Ok(WriteResult{generation:session.generation,kind,bytes:receipt.written,base_stamp:session.base_stamp,patch_stamp:session.patch_stamp})
            })?);
        } else {
            // Only owned Rust data crosses threads. Convert UTF-16 and build
            // the full JSON tree away from the event loop.
            session.archived = self.session.archived.clone();
            settings["serial"] = json!(self.serial);
            let snapshots: Vec<_> = self
                .tabs
                .iter()
                .cloned()
                .zip(views.iter())
                .map(|(tab, v)| {
                    (
                        tab,
                        v.history.clone(),
                        v.pager.clone(),
                        v.syntax.to_owned(),
                        v.dirty,
                    )
                })
                .collect();
            self.writer = Some(std::thread::Builder::new().spawn(move || {
                settings["documents"] = Value::Array(
                    snapshots
                        .into_iter()
                        .map(|(tab, mut history, pager, syntax, dirty)| {
                            tab.snapshot(&Live {
                                history: &mut history,
                                pager: &pager,
                                syntax: &syntax,
                                dirty,
                            })
                        })
                        .collect(),
                );
                let bytes=session.save(&path,settings,false)?;
                Ok(WriteResult{generation:session.generation,kind:WriteKind::Full,bytes,base_stamp:session.base_stamp,patch_stamp:session.patch_stamp})
            })?);
            for v in views {
                v.history.checkpoint()
            }
            self.structural_change = false;
        }
        Ok(())
    }
    fn persist(
        &mut self,
        path: &Path,
        mut settings: Value,
        views: &mut [Live],
        auto: bool,
        close: Option<(usize, bool)>,
    ) -> io::Result<()> {
        if self.blocked || self.tabs.len() != views.len() || !settings.is_object() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut active = settings["active"].as_u64().unwrap_or(0) as usize;
        if auto && close.is_none() {
            return self.autosave(path, settings, views);
        }
        // Explicit commits must follow any in-flight patch. A full save also
        // repairs a failed background checkpoint.
        self.finish_write();
        let mut docs: Vec<_> = self
            .tabs
            .iter()
            .zip(views.iter())
            .map(|(t, v)| t.snapshot(v))
            .collect();
        let mut archive = false;
        if let Some((i, keep)) = close {
            let tab = self.tabs.get(i).ok_or(io::ErrorKind::InvalidInput)?;
            let snapshot = docs.remove(i);
            archive = keep || (tab.path.is_empty() && !views[i].dirty);
            if archive {
                self.session.archived.push(snapshot)
            }
            if i < active {
                active -= 1
            }
            active = active.min(docs.len().saturating_sub(1));
        }
        settings["serial"] = json!(self.serial);
        settings["active"] = json!(active);
        settings["documents"] = Value::Array(docs);
        // Never commit an archive entry and its still-open tab in separate writes.
        let bytes=match self.session.save(path,settings,false) {
            Ok(bytes)=>bytes,
            Err(e)=>{
                if archive {self.session.archived.pop();}
                // A directory fsync can fail after rename. Do not let the
                // next autosave publish a patch against an uncertain base.
                self.structural_change=true;
                return Err(e);
            }
        };
        self.note_base(bytes);
        if let Some((i, _)) = close {
            let removed = self.tabs.remove(i);
            if !removed.path.is_empty() && !archive {
                self.closed.retain(|p| *p != removed.path);
                self.closed.push(removed.path);
                if self.closed.len() > 20 {
                    self.closed.remove(0);
                }
            }
        }
        for v in views {
            v.history.checkpoint()
        }
        self.structural_change = false;
        Ok(())
    }
    fn rename(&mut self, index: usize, name: &str) -> io::Result<Value> {
        let t = self
            .tabs
            .get_mut(index)
            .ok_or(io::ErrorKind::InvalidInput)?;
        let name = name.trim();
        if !t.path.is_empty()
            || name.is_empty()
            || name.contains(['\n', '\r', '\u{2028}', '\u{2029}', '\0'])
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if t.name != name {
            t.name = name.to_owned();
            self.structural_change = true;
        }
        Ok(t.label())
    }
}

#[unsafe(no_mangle)]
extern "C" fn workspace_new() -> *mut Workspace {
    Box::into_raw(Box::default())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn workspace_free(w: *mut Workspace) {
    let mut workspace = unsafe { Box::from_raw(w) };
    workspace.finish_write();
}
#[unsafe(no_mangle)]
extern "C" fn workspace_poll(w: &mut Workspace) -> i32 {
    if w.writer.as_ref().is_some_and(|h| !h.is_finished()) {
        return 1;
    }
    if w.finish_write() { 0 } else { -1 }
}
#[unsafe(no_mangle)]
extern "C" fn workspace_load(w: &mut Workspace) -> *mut c_char {
    w.note_base(0);
    let root = w.session.load(&session_path()).unwrap_or_else(|_| {
        w.blocked = true;
        json!({"blocked":true})
    });
    w.prefs = Preferences::load(&root);
    w.serial = root["serial"].as_u64().unwrap_or(1);
    output(root.to_string())
}
fn response(r: io::Result<Value>) -> *mut c_char {
    output(
        r.unwrap_or_else(|e| json!({"error":e.to_string()}))
            .to_string(),
    )
}
#[unsafe(no_mangle)]
unsafe extern "C" fn workspace_add(w: &mut Workspace, meta: *const c_char) -> *mut c_char {
    let tab = serde_json::from_str(unsafe { input(meta) }).unwrap_or_default();
    output(w.register(tab).to_string())
}
#[unsafe(no_mangle)]
extern "C" fn workspace_move(w: &mut Workspace, from: usize, to: usize) {
    w.reorder(from, to)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn workspace_open(w: &mut Workspace, path: *const c_char) -> *mut c_char {
    response(w.open(unsafe { input(path) }))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn workspace_write(
    w: &mut Workspace,
    i: usize,
    path: *const c_char,
    v: &mut View,
    normalize: bool,
    overwrite: bool,
) -> *mut c_char {
    response(w.save_file(
        i,
        unsafe { input(path) },
        &unsafe { v.borrow() },
        normalize,
        overwrite,
    ))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn workspace_rename(
    w: &mut Workspace,
    i: usize,
    name: *const c_char,
) -> *mut c_char {
    response(w.rename(i, unsafe { input(name) }))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn workspace_persist(
    w: &mut Workspace,
    active: i32,
    views: *mut View,
    count: usize,
    auto: bool,
    closing: i32,
    keep: bool,
) -> bool {
    let mut settings = serde_json::to_value(w.prefs).unwrap();
    settings["active"] = json!(active);
    let mut live: Vec<_> = unsafe { std::slice::from_raw_parts_mut(views, count) }
        .iter_mut()
        .map(|v| unsafe { v.borrow() })
        .collect();
    let close = usize::try_from(closing).ok().map(|i| (i, keep));
    w.persist(&session_path(), settings, &mut live, auto, close)
        .is_ok()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn workspace_snapshot(w: &Workspace, i: usize, v: &mut View) -> *mut c_char {
    output(
        w.tabs
            .get(i)
            .map(|t| t.snapshot(&unsafe { v.borrow() }))
            .unwrap_or_default()
            .to_string(),
    )
}
#[unsafe(no_mangle)]
extern "C" fn archive_take(w: &mut Workspace, index: i32) -> *mut c_char {
    let items = &mut w.session.archived;
    let i = usize::try_from(index).unwrap_or_else(|_| items.len().saturating_sub(1));
    let v = if i < items.len() {
        w.structural_change = true;
        items.remove(i)
    } else if index < 0 {
        w.closed
            .pop()
            .map(|p| json!({"reopen":p}))
            .unwrap_or_else(|| json!({}))
    } else {
        json!({})
    };
    output(v.to_string())
}
// Peek without consuming. The exact serialized receipt stays valid only
// if that slot still contains the same archive/closed-file value.
fn archive_preview(w: &Workspace, index: i32) -> Option<std::borrow::Cow<'_, Value>> {
    let i = usize::try_from(index).unwrap_or_else(|_| w.session.archived.len().saturating_sub(1));
    if let Some(v) = w.session.archived.get(i) {
        Some(std::borrow::Cow::Borrowed(v))
    } else if index < 0 {
        w.closed.last().map(|p| std::borrow::Cow::Owned(json!({"reopen":p})))
    } else {
        None
    }
}
#[unsafe(no_mangle)]
extern "C" fn archive_peek(w: &Workspace, index: i32) -> *mut c_char {
    output(archive_preview(w,index).map(|v|v.to_string()).unwrap_or_else(|| "{}".into()))
}
// Compare serialization directly against the receipt without allocating a
// second large archive string or parsing a second copy of dirty history.
struct ArchiveReceipt<'a>(&'a [u8]);
impl io::Write for ArchiveReceipt<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if !self.0.starts_with(buf) {
            return Err(io::Error::new(io::ErrorKind::InvalidData,"archive receipt changed"));
        }
        self.0=&self.0[buf.len()..];
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}
fn consume_archive(w: &mut Workspace,index: i32,expected: &[u8]) -> bool {
    let Some(value)=archive_preview(w,index) else { return false; };
    let mut compare=ArchiveReceipt(expected);
    if serde_json::to_writer(&mut compare,value.as_ref()).is_err()||!compare.0.is_empty() {
        return false;
    }
    drop(value);
    let i=usize::try_from(index).unwrap_or_else(|_|w.session.archived.len().saturating_sub(1));
    if i<w.session.archived.len(){
        w.session.archived.remove(i);
        w.structural_change=true;
        true
    }else if index<0{
        w.closed.pop().is_some()
    }else{
        false
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn archive_consume(w: &mut Workspace,index: i32,expected: *const c_char) -> bool {
    if expected.is_null(){return false;}
    consume_archive(w,index,unsafe{input(expected)}.as_bytes())
}
#[unsafe(no_mangle)]
extern "C" fn archive_list(w: &Workspace) -> *mut c_char {
    output(
        Value::Array(
            w.session
                .archived
                .iter()
                .map(|v| json!({"name":v["name"],"path":v["path"]}))
                .collect(),
        )
        .to_string(),
    )
}

#[unsafe(no_mangle)]
unsafe extern "C" fn workspace_preferences(
    w: &mut Workspace,
    action: *const c_char,
    value: bool,
) -> Preferences {
    if !action.is_null() {
        let previous = w.prefs;
        w.prefs.change(unsafe { input(action) }, value);
        w.structural_change |= w.prefs != previous;
    }
    w.prefs
}
#[unsafe(no_mangle)]
extern "C" fn workspace_cycle(w: &Workspace, index: usize, back: bool) -> usize {
    let n = w.tabs.len();
    if n == 0 {
        return 0;
    }
    (index % n + if back { n - 1 } else { 1 }) % n
}
#[cfg(test)]
mod tests {
    #[test]
    fn archive_open_receipt_is_peek_then_exact_consume() {
        let mut w=Workspace::default();
        w.session.archived.push(json!({"path":"/fixture/missing","large":true,"dirty":false}));
        w.session.archived.push(json!({"path":"/fixture/other","text":"draft","dirty":true}));
        let receipt=archive_preview(&w,0).unwrap().to_string();
        assert_eq!(w.session.archived.len(),2);
        assert!(!consume_archive(&mut w,1,receipt.as_bytes()));
        assert!(!consume_archive(&mut w,0,b"{}"));
        assert_eq!(w.session.archived.len(),2);
        assert!(consume_archive(&mut w,0,receipt.as_bytes()));
        assert_eq!(w.session.archived[0]["path"],"/fixture/other");
        assert!(!consume_archive(&mut w,0,receipt.as_bytes()));
        let second=archive_preview(&w,-1).unwrap().to_string();
        assert!(consume_archive(&mut w,-1,second.as_bytes()));
        assert!(w.session.archived.is_empty());
        w.closed.push("/fixture/closed".into());
        let closed=archive_preview(&w,-1).unwrap().to_string();
        assert!(!consume_archive(&mut w,-1,b"{}"));
        assert_eq!(w.closed.len(),1);
        assert!(consume_archive(&mut w,-1,closed.as_bytes()));
        assert!(w.closed.is_empty());
    }


    use super::*;
    fn tab(path: &str) -> Tab {
        Tab {
            path: path.into(),
            encoding: "UTF-8".into(),
            newline: "LF".into(),
            ..Default::default()
        }
    }
    #[test]
    fn no_op_metadata_does_not_mark_structure_changed() {
        let mut w = Workspace::default();
        w.register(tab(""));
        w.structural_change = false; // a successfully checkpointed scratch tab
        let name = w.tabs[0].name.clone();
        w.rename(0, &format!("  {name}  ")).unwrap();
        assert!(!w.structural_change);
        w.prefs.font_size = 40;
        unsafe { workspace_preferences(&mut w, c"larger".as_ptr(), true) };
        assert!(!w.structural_change);
        unsafe { workspace_preferences(&mut w, c"smaller".as_ptr(), true) };
        assert_eq!(w.prefs.font_size, 39);
        assert!(w.structural_change);
        let enabled = w.prefs.line_numbers;
        unsafe { workspace_preferences(&mut w, c"lineNumbers".as_ptr(), enabled) };
        assert!(w.structural_change); // a no-op never clears pending changes
        w.structural_change = false;
        w.rename(0, "New name").unwrap();
        assert!(w.structural_change);
        assert_eq!(w.tabs[0].name, "New name");
    }
    #[test]
    fn clean_save_keeps_file_inode_and_still_reports_external_edits() {
        use std::{fs, os::unix::fs::MetadataExt};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft.txt");
        fs::write(&path, "on disk").unwrap();
        let path = path.to_str().unwrap();
        let mut w = Workspace::default();
        let opened = w.open(path).unwrap();
        w.register(serde_json::from_value(opened).unwrap());
        w.structural_change = false;
        let before = fs::metadata(path).unwrap();
        let mut history = History::new();
        history.text = "on disk".encode_utf16().collect();
        let pager = Pager::default();
        let view = Live {
            history: &mut history,
            pager: &pager,
            syntax: "",
            dirty: false,
        };
        assert_eq!(
            w.save_file(0, path, &view, false, false).unwrap()["unchanged"],
            true
        );
        let after = fs::metadata(path).unwrap();
        assert_eq!(
            (after.ino(), after.modified().unwrap()),
            (before.ino(), before.modified().unwrap())
        );
        assert!(!w.structural_change);

        fs::write(path, "external").unwrap();
        assert_eq!(
            w.save_file(0, path, &view, false, false).unwrap()["conflict"],
            true
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "external");

        let copy = dir.path().join("copy.txt");
        w.save_file(0, copy.to_str().unwrap(), &view, false, false)
            .unwrap();
        assert_eq!(fs::read_to_string(copy).unwrap(), "on disk");
    }

    #[test]
    fn clean_save_reports_an_unverifiable_current_file() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft.txt");
        fs::write(&path, "on disk").unwrap();
        let path = path.to_str().unwrap();
        let mut w = Workspace::default();
        let opened = w.open(path).unwrap();
        w.register(serde_json::from_value(opened).unwrap());
        w.structural_change = false;
        let mut history = History::new();
        history.text = "on disk".encode_utf16().collect();
        let pager = Pager::default();
        let view = Live { history: &mut history, pager: &pager, syntax: "", dirty: false };
        fs::remove_file(path).unwrap();
        assert_eq!(w.save_file(0, path, &view, false, false).unwrap()["conflict"], true);
        fs::create_dir(path).unwrap();
        let error = w.save_file(0, path, &view, false, false).unwrap_err().to_string();
        assert!(error.contains("Expected a regular file"));
        assert!(error.contains(path));
        assert!(Path::new(path).is_dir());
        assert!(!w.structural_change);
    }

    #[test]
    fn ordinary_save_never_becomes_save_as_after_path_retargeting() {
        use std::{fs, os::unix::fs::symlink};
        for parent_redirected in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let original_dir = dir.path().join("original");
            let other_dir = dir.path().join("other");
            fs::create_dir(&original_dir).unwrap();
            fs::create_dir(&other_dir).unwrap();
            let path = original_dir.join("draft.txt");
            let other = other_dir.join("draft.txt");
            fs::write(&path, "original bytes").unwrap();
            fs::write(&other, "unrelated bytes").unwrap();
            let mut w = Workspace::default();
            let opened = w.open(path.to_str().unwrap()).unwrap();
            w.register(serde_json::from_value(opened).unwrap());
            let stored = w.tabs[0].path.clone();
            w.structural_change = false;

            let retained = if parent_redirected {
                let moved = dir.path().join("old-original");
                fs::rename(&original_dir, &moved).unwrap();
                symlink(&other_dir, &original_dir).unwrap();
                moved.join("draft.txt")
            } else {
                let moved = original_dir.join("old-draft.txt");
                fs::rename(&path, &moved).unwrap();
                symlink(&other, &path).unwrap();
                moved
            };
            let mut history = History::new();
            history.text = "original bytes".encode_utf16().collect();
            let pager = Pager::default();
            let mut view = Live { history: &mut history, pager: &pager, syntax: "", dirty: false };
            for (dirty, overwrite) in [(false, false), (true, false), (true, true)] {
                view.dirty = dirty;
                if dirty {
                    view.history.text = "edited bytes".encode_utf16().collect();
                }
                let error = w.save_file(0, &stored, &view, false, overwrite).unwrap_err();
                assert!(error.to_string().contains("points elsewhere"));
                assert_eq!(w.tabs[0].path, stored);
                assert!(!w.structural_change);
                assert_eq!(fs::read(&other).unwrap(), b"unrelated bytes");
                assert_eq!(fs::read(&retained).unwrap(), b"original bytes");
                assert!(if parent_redirected { original_dir.is_symlink() } else { path.is_symlink() });
            }

            // Explicitly choosing a distinct destination still works.
            let new_path = dir.path().join("save-as.txt");
            w.save_file(0, new_path.to_str().unwrap(), &view, false, false).unwrap();
            assert_eq!(fs::read(&new_path).unwrap(), b"edited bytes");
            assert_eq!(w.tabs[0].path, canonical(new_path.to_str().unwrap()).unwrap());
            assert_eq!(fs::read(&other).unwrap(), b"unrelated bytes");
        }
    }

    #[test]
    fn clean_mixed_line_endings_preserve_bytes_and_detect_external_changes() {
        use std::{fs, os::unix::fs::MetadataExt};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mixed.txt");
        let path = file.to_str().unwrap();
        let original = b"a\r\nb\nc\r";
        fs::write(path, original).unwrap();
        let mut w = Workspace::default();
        let opened = w.open(path).unwrap();
        assert_eq!(opened["newline"], "Mixed");
        w.register(serde_json::from_value(opened).unwrap());
        w.structural_change = false;
        let before = fs::metadata(path).unwrap();
        let mut history = History::new();
        history.text = "a\nb\nc\n".encode_utf16().collect();
        let pager = Pager::default();
        let mut view = Live { history: &mut history, pager: &pager, syntax: "", dirty: false };
        assert_eq!(w.save_file(0, path, &view, false, false).unwrap()["unchanged"], true);
        let after = fs::metadata(path).unwrap();
        assert_eq!((after.ino(), after.modified().unwrap()), (before.ino(), before.modified().unwrap()));
        assert_eq!(fs::read(path).unwrap(), original);
        assert!(!w.structural_change);

        view.dirty = true;
        assert_eq!(w.save_file(0, path, &view, false, false).unwrap()["normalize"], true);
        assert_eq!(fs::read(path).unwrap(), original);
        view.dirty = false;

        fs::write(path, b"x\r\nb\nc\r").unwrap();
        assert_eq!(w.save_file(0, path, &view, false, false).unwrap()["conflict"], true);
        assert_eq!(fs::read(path).unwrap(), b"x\r\nb\nc\r");
        fs::remove_file(path).unwrap();
        assert_eq!(w.save_file(0, path, &view, false, false).unwrap()["conflict"], true);
        assert!(!file.exists());
    }

    #[test]
    fn grown_document_can_save_again_without_overwriting_conflicts() {
        use std::io::{Seek, SeekFrom, Write};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft.txt");
        std::fs::write(&path, b"small").unwrap();
        let mut w = Workspace::default();
        let opened = w.open(path.to_str().unwrap()).unwrap();
        w.register(serde_json::from_value(opened).unwrap());
        let mut history = History::new();
        history.text = vec![b'a' as u16; 32 * 1024 * 1024 + 1];
        let pager = Pager::default();
        let mut view = Live {
            history: &mut history,
            pager: &pager,
            syntax: "",
            dirty: true,
        };
        let path_str = path.to_str().unwrap();
        assert_ne!(w.save_file(0, path_str, &view, false, false).unwrap()["conflict"], true);
        view.dirty = false;
        assert_eq!(w.save_file(0, path_str, &view, false, false).unwrap()["unchanged"], true);
        view.history.text.push(b'b' as u16);
        view.dirty = true;
        assert_ne!(w.save_file(0, path_str, &view, false, false).unwrap()["conflict"], true);
        // Same-size external writes cannot bypass the fingerprint.
        let mut external = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        external.seek(SeekFrom::Start(0)).unwrap();
        external.write_all(b"X").unwrap();
        drop(external);
        assert_eq!(w.save_file(0, path_str, &view, false, false).unwrap()["conflict"], true);
        let mut first = [0];
        std::io::Read::read_exact(&mut std::fs::File::open(&path).unwrap(), &mut first).unwrap();
        assert_eq!(first, [b'X']);
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"Y").unwrap();
        assert_eq!(w.save_file(0, path_str, &view, false, false).unwrap()["conflict"], true);
        let copy = dir.path().join("copy.txt");
        let copy_str = copy.to_str().unwrap();
        assert_ne!(w.save_file(0, copy_str, &view, false, false).unwrap()["conflict"], true);
        view.dirty = false;
        assert_eq!(w.save_file(0, copy_str, &view, false, false).unwrap()["unchanged"], true);
        // Unknown baselines (e.g. restored old metadata) remain bounded.
        let hash = w.tabs[0].baseline.clone();
        assert_eq!(document::verify_baseline(&copy, &hash, None).unwrap(), document::BaselineCheck::Changed);
        assert_eq!(serde_json::to_value(&w.tabs[0]).unwrap()["saved_len"], w.tabs[0].saved_len.unwrap());
        let mut old = serde_json::to_value(&w.tabs[0]).unwrap();
        old.as_object_mut().unwrap().remove("saved_len");
        assert_eq!(serde_json::from_value::<Tab>(old).unwrap().saved_len, None);
    }

    #[test]
    fn recovered_large_saved_baseline_is_exact_and_bounded() {
        use sha2::{Digest, Sha256};
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sparse.txt");
        let len = document::LIMIT + 1;
        // The former ordinary limit is crossed without writing a huge file
        // to disk. A sparse regular file has the same exact hash semantics.
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(len).unwrap();
        drop(file);
        let mut hash = Sha256::new();
        std::io::copy(&mut std::fs::File::open(&path).unwrap(), &mut hash).unwrap();
        let baseline = format!("{:x}", hash.finalize());
        let tab = Tab {
            path: path.to_str().unwrap().to_owned(),
            baseline: baseline.clone(),
            saved_len: Some(len),
            ..Tab::default()
        };
        let mut doc = serde_json::to_value(&tab).unwrap();
        assert_eq!(doc["saved_len"], len);
        doc["dirty"] = json!(true);
        let session_path = dir.path().join("session.json");
        Session::default().save(&session_path, json!({"documents":[doc]}), false).unwrap();
        let root = Session::default().load(&session_path).unwrap();
        let mut doc = root["documents"][0].clone();
        let recovered: Tab = serde_json::from_value(doc.clone()).unwrap();
        assert_eq!(recovered.saved_len, Some(len));
        assert_eq!(document::verify_baseline(&path, &baseline, recovered.saved_len).unwrap(), document::BaselineCheck::Match);
        assert_eq!(document::verify_baseline(&path, &baseline, None).unwrap(), document::BaselineCheck::Changed);
        assert!(document::verify_baseline(&path, "not-a-hash", recovered.saved_len).is_err());

        for malformed in [json!(-1), json!(len.to_string()), json!(1.5),
                          json!(document::LIMIT), json!(u64::MAX), Value::Null] {
            let mut invalid = doc.clone();
            invalid["saved_len"] = malformed;
            assert_eq!(serde_json::from_value::<Tab>(invalid).unwrap().saved_len, None);
        }
        // A current file with the same size is not automatically trusted.
        std::fs::OpenOptions::new().write(true).open(&path).unwrap().write_all(b"X").unwrap();
        assert_eq!(document::verify_baseline(&path, &baseline, recovered.saved_len).unwrap(), document::BaselineCheck::Changed);
        // An external clean refresh replaces the old hash and drops its
        // stale size receipt. A small normal save still has no extra field.
        std::fs::write(&path, b"fresh").unwrap();
        doc["dirty"] = json!(false);
        document::refresh(&mut doc);
        assert_eq!(doc["text"], "fresh");
        assert!(doc.get("saved_len").is_none());
        let refreshed: Tab = serde_json::from_value(doc).unwrap();
        assert_eq!(document::verify_baseline(&path, &refreshed.baseline, refreshed.saved_len).unwrap(), document::BaselineCheck::Match);
        let small = Tab {saved_len: Some(5), ..Tab::default()};
        assert!(serde_json::to_value(small).unwrap().get("saved_len").is_none());
    }

    #[test]
    fn dirty_save_and_save_as_preserve_encoding_and_newline_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft.txt");
        let copy = dir.path().join("copy.txt");
        for enc in ["UTF-8", "UTF-8 BOM", "UTF-16LE", "UTF-16BE", "UTF-32LE", "UTF-32BE"] {
            for nl in ["LF", "CRLF", "CR"] {
                std::fs::write(&path, encoding::encode("old\nline\n", enc, nl)).unwrap();
                let mut w = Workspace::default();
                let opened = w.open(path.to_str().unwrap()).unwrap();
                assert_eq!(opened["encoding"], enc);
                assert_eq!(opened["newline"], nl);
                w.register(serde_json::from_value(opened).unwrap());
                let mut history = History::new();
                history.text = "日本語 😀\nnew\n".encode_utf16().collect();
                let pager = Pager::default();
                let view = Live {
                    history: &mut history,
                    pager: &pager,
                    syntax: "",
                    dirty: true,
                };
                let expected = encoding::encode("日本語 😀\nnew\n", enc, nl);
                let saved = w.save_file(0, path.to_str().unwrap(), &view, false, false).unwrap();
                assert_ne!(saved["conflict"], true);
                assert_eq!(std::fs::read(&path).unwrap(), expected);
                let saved_as = w.save_file(0, copy.to_str().unwrap(), &view, false, true).unwrap();
                assert_ne!(saved_as["conflict"], true);
                assert_eq!(std::fs::read(&copy).unwrap(), expected);
            }
        }
    }

    #[test]
    fn identical_full_checkpoint_survives_background_handoff() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let mut w = Workspace::default();
        w.register(tab(""));
        let mut history = History::new();
        let pager = Pager::default();
        let mut views = [Live { history: &mut history, pager: &pager, syntax: "", dirty: false }];
        let settings = json!({"active": 0});
        w.autosave(&path, settings.clone(), &mut views).unwrap();
        assert!(w.finish_write());
        let inode = std::fs::metadata(&path).unwrap().ino();
        w.persist(&path, settings.clone(), &mut views, false, None).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode);
        w.structural_change = true;
        w.autosave(&path, settings.clone(), &mut views).unwrap();
        assert!(w.finish_write());
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode);
        views[0].syntax = "Rust";
        w.persist(&path, settings, &mut views, false, None).unwrap();
        assert_ne!(std::fs::metadata(&path).unwrap().ino(), inode);
    }

    #[test]
    fn failed_background_checkpoint_retries_with_latest_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        std::fs::write(&path, "obstruction").unwrap();
        let mut w = Workspace::default();
        w.register(tab(""));
        let mut history = History::new();
        let pager = Pager::default();
        let mut views = [Live {
            history: &mut history,
            pager: &pager,
            syntax: "",
            dirty: true,
        }];
        w.autosave(&path.join("invalid"), json!({}), &mut views)
            .unwrap();
        assert!(!w.finish_write());
        assert!(w.structural_change);
        views[0].history.text = "最新".encode_utf16().collect();
        w.autosave(&path, json!({}), &mut views).unwrap();
        views[0].history.text.clear();
        assert!(w.finish_write());
        assert_eq!(
            Session::default().load(&path).unwrap()["documents"][0]["text"],
            "最新"
        );
        w.autosave(&path, json!({}), &mut views).unwrap();
        views[0].history.text = "final".encode_utf16().collect();
        w.persist(&path, json!({}), &mut views, false, None)
            .unwrap();
        assert_eq!(
            Session::default().load(&path).unwrap()["documents"][0]["text"],
            "final"
        );
    }
    #[test]
    fn close_is_atomic_and_reopen_keeps_the_disk_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft.txt");
        let state = dir.path().join("session.json");
        std::fs::write(&path, "disk").unwrap();
        let mut w = Workspace::default();
        w.register(tab(path.to_str().unwrap()));
        let mut history = History::new();
        history.text = "draft".encode_utf16().collect();
        let pager = Pager::default();
        let mut v = [Live {
            history: &mut history,
            pager: &pager,
            syntax: "",
            dirty: true,
        }];
        assert!(
            w.persist(
                &path.join("invalid"),
                json!({}),
                &mut v,
                false,
                Some((0, true))
            )
            .is_err()
        );
        assert_eq!(w.tabs.len(), 1);
        assert!(w.session.archived.is_empty());
        w.persist(&state, json!({}), &mut v, false, Some((0, true)))
            .unwrap();
        let mut resumed = Workspace::default();
        let root = resumed.session.load(&state).unwrap();
        assert_eq!(root["documents"], json!([]));
        assert_eq!(resumed.open(path.to_str().unwrap()).unwrap()["archive"], 0);
        assert_eq!(resumed.session.archived[0]["text"], "draft");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "disk");
    }
    #[test]
    fn reorder_and_aliases_share_one_file_identity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        let alias = dir.path().join("link");
        std::fs::write(&path, "a").unwrap();
        std::os::unix::fs::symlink(&path, &alias).unwrap();
        let mut w = Workspace::default();
        w.register(tab(path.to_str().unwrap()));
        w.register(tab(""));
        w.reorder(1, 0);
        assert_eq!(w.open(alias.to_str().unwrap()).unwrap()["focus"], 1);
        assert!(w.rename(1, "rename").is_err());
        assert!(w.rename(0, "a\u{2028}b").is_err());
        assert_eq!(w.rename(0, "  notes  ").unwrap()["name"], "notes");
        let mut history = History::new();
        let view = Live {
            history: &mut history,
            pager: &Pager::default(),
            syntax: "",
            dirty: true,
        };
        assert!(
            w.save_file(0, alias.to_str().unwrap(), &view, false, true)
                .is_err()
        );
    }
    #[test]
    fn extended_patch_counts_actual_successful_bytes_and_forces_full_on_failure() {
        use std::{fs,os::unix::fs::MetadataExt};
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("session.json");
        let patch=path.with_extension("patch");
        let mut w=Workspace::default();w.register(tab(""));
        let mut h=History::new();
        let base=vec![65u16;1024*1024];
        assert!(h.record_fixture(&base,-1,0,base.len()));
        let pager=Pager::default();
        let mut views=[Live{history:&mut h,pager:&pager,syntax:"",dirty:true}];
        let settings=json!({"active":0,"test":"\n\"🙂"});
        w.persist(&path,settings.clone(),&mut views,false,None).unwrap();
        let first=fs::metadata(&path).unwrap();
        assert_eq!(w.base_bytes,first.len());
        for _ in 0..128 {
            let h=&mut views[0].history;let pos=h.text.len();
            assert!(h.record_fixture(&[66],pos as i32,0,pos+1));
        }
        assert!(matches!(w.patch_plan(&settings,&views),Some(PatchPlan::Extended{..})));
        w.autosave(&path,settings.clone(),&mut views).unwrap();
        assert!(w.finish_write());
        let patch_bytes=fs::metadata(&patch).unwrap().len();
        assert_eq!(w.extended_written,patch_bytes);
        assert_eq!(fs::metadata(&path).unwrap().ino(),first.ino());
        // Identical cumulative recovery writes must not consume durability
        // budget, replace the inode or update its mtime.
        let unchanged=fs::metadata(&patch).unwrap();
        w.autosave(&path,settings.clone(),&mut views).unwrap();
        assert!(w.finish_write());
        let checked=fs::metadata(&patch).unwrap();
        assert_eq!(w.extended_written,patch_bytes);
        assert_eq!((checked.ino(),checked.mtime(),checked.mtime_nsec()),
                   (unchanged.ino(),unchanged.mtime(),unchanged.mtime_nsec()));
        // An actual metadata-only replacement still consumes committed bytes.
        views[0].dirty=false;
        w.autosave(&path,settings.clone(),&mut views).unwrap();
        assert!(w.finish_write());
        assert_ne!(fs::metadata(&patch).unwrap().ino(),unchanged.ino());
        assert_eq!(w.extended_written,patch_bytes+fs::metadata(&patch).unwrap().len());
        assert_eq!(Session::default().load(&path).unwrap()["documents"][0]["dirty"],false);
        views[0].dirty=true;
        w.extended_written=w.base_bytes-1;
        assert_eq!(w.patch_plan(&settings,&views),None);
        w.autosave(&path,settings.clone(),&mut views).unwrap();
        assert!(w.finish_write());
        let newer=fs::metadata(&path).unwrap();
        assert_ne!(newer.ino(),first.ino());
        assert_eq!(w.base_bytes,newer.len());
        assert_eq!(w.extended_written,0);
        assert!(!patch.exists());
        for _ in 0..128 {
            let h=&mut views[0].history;let pos=h.text.len();
            assert!(h.record_fixture(&[67],pos as i32,0,pos+1));
        }
        assert!(matches!(w.patch_plan(&settings,&views),Some(PatchPlan::Extended{..})));
        fs::create_dir(&patch).unwrap();
        w.autosave(&path,settings.clone(),&mut views).unwrap();
        assert!(!w.finish_write());
        assert!(w.structural_change);
        assert_eq!(w.base_bytes,newer.len());
        assert_eq!(w.extended_written,0);
        assert_eq!(fs::metadata(&path).unwrap().ino(),newer.ino());
        fs::remove_dir(&patch).unwrap();
        w.autosave(&path,settings,&mut views).unwrap();
        assert!(w.finish_write());
        let recovered=Session::default().load(&path).unwrap();
        assert_eq!(recovered["documents"][0]["text"],String::from_utf16(&views[0].history.text).unwrap());
        assert_eq!(w.base_bytes,fs::metadata(&path).unwrap().len());
        assert_eq!(w.extended_written,0);
        let good_base=w.base_bytes;
        assert!(!w.structural_change);
        assert!(w.persist(&path.join("invalid"),json!({"active":0}),&mut views,false,None).is_err());
        assert!(w.structural_change);
        assert_eq!(w.base_bytes,good_base);
    }
    #[test]
    fn in_flight_extended_patch_cannot_override_reordered_close() {
        use std::fs;
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("session.json");
        let patch=path.with_extension("patch");
        let mut w=Workspace::default();
        let mut a=tab("");a.name="A".into();w.register(a);
        let mut b=tab("");b.name="B".into();w.register(b);
        let mut first=History::new();let base=vec![65u16;1024*1024];
        assert!(first.record_fixture(&base,-1,0,base.len()));
        let mut second=History::new();assert!(second.record_fixture(&[66],-1,0,1));
        let pager=Pager::default();
        let mut views=[Live{history:&mut first,pager:&pager,syntax:"",dirty:true},
                       Live{history:&mut second,pager:&pager,syntax:"",dirty:true}];
        w.persist(&path,json!({"active":0}),&mut views,false,None).unwrap();
        let old_generation=w.session.generation.clone();
        for _ in 0..128 {
            let h=&mut views[0].history;let pos=h.text.len();
            assert!(h.record_fixture(&[67],pos as i32,0,pos+1));
        }
        assert!(matches!(w.patch_plan(&json!({"active":0}),&views),Some(PatchPlan::Extended{..})));
        w.autosave(&path,json!({"active":0}),&mut views).unwrap();
        assert!(w.writer.is_some());
        w.reorder(0,1);views.swap(0,1);
        w.persist(&path,json!({"active":1}),&mut views,false,Some((0,true))).unwrap();
        assert!(w.writer.is_none());
        assert_eq!(w.tabs.len(),1);
        assert_eq!(w.tabs[0].name,"A");
        assert_eq!(w.extended_written,0);
        assert_eq!(w.base_bytes,fs::metadata(&path).unwrap().len());
        assert_ne!(w.session.generation,old_generation);
        assert!(!patch.exists());
        // Even a stale patch surviving the unlink cannot replace the newer
        // tab order or archived entry after the generation changed.
        fs::write(&patch,serde_json::to_vec(&json!({"generation":old_generation,"documents":[],"active":99})).unwrap()).unwrap();
        let mut loaded=Session::default();
        let root=loaded.load(&path).unwrap();
        assert_eq!(root["active"],0);
        assert_eq!(root["documents"].as_array().unwrap().len(),1);
        assert_eq!(root["documents"][0]["name"],"A");
        assert_eq!(root["documents"][0]["text"],String::from_utf16(&views[1].history.text).unwrap());
        assert_eq!(loaded.archived[0]["name"],"B");
        assert_eq!(loaded.archived[0]["text"],"B");
    }
    #[test]
    fn aggregate_extension_cap_preserves_legacy_and_small_base_policy() {
        let pager=Pager::default();
        let mut histories:Vec<_>=(0..24).map(|_|{
            let mut h=History::new();
            assert!(h.record_fixture(&[65],-1,0,1));
            h.checkpoint();
            for _ in 0..128 {
                let pos=h.text.len();assert!(h.record_fixture(&[66],pos as i32,0,pos+1));
            }
            h
        }).collect();
        assert!(histories.iter().map(History::patch_estimate).sum::<u64>()>MAX_EXTENDED_PATCH_BYTES);
        let mut views:Vec<_>=histories.iter_mut().map(|h|Live{history:h,pager:&pager,syntax:"",dirty:true}).collect();
        let mut w=Workspace::default();
        let settings=json!({"active":0});
        w.base_bytes=10*1024*1024;
        assert!(matches!(w.patch_plan(&settings,&views[..1]),Some(PatchPlan::Extended{..})));
        assert_eq!(w.patch_plan(&settings,&views),None);
        w.base_bytes=1024;
        assert_eq!(w.patch_plan(&settings,&views[..1]),None);
        views.clear();
        // A large paste that was accepted by the old <128-node patch policy
        // is still accepted there, but never opts into a large extension.
        let mut large=History::new();assert!(large.record_fixture(&[65],-1,0,1));large.checkpoint();
        let mut seed=481u32;
        let random:Vec<u16>=(0..1024*1024).map(|_|{
            seed^=seed<<13;seed^=seed>>17;seed^=seed<<5;(33+seed%90) as u16
        }).collect();
        assert!(large.record_fixture(&random,1,0,random.len()+1));
        assert!(large.patch_estimate()>MAX_EXTENDED_PATCH_BYTES);
        w.base_bytes=10*1024*1024;
        let legacy=[Live{history:&mut large,pager:&pager,syntax:"",dirty:true}];
        assert_eq!(w.patch_plan(&settings,&legacy),Some(PatchPlan::Legacy));
        drop(legacy);
        for _ in 1..128 {
            let pos=large.text.len();assert!(large.record_fixture(&[66],pos as i32,0,pos+1));
        }
        let extended=[Live{history:&mut large,pager:&pager,syntax:"",dirty:true}];
        assert_eq!(w.patch_plan(&settings,&extended),None);
    }
}
