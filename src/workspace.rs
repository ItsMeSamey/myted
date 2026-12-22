//! One workspace per window. The ordered tab model owns file identity and close
//! policy. Qt lends the live editor state only for the duration of each call.
use crate::preferences::Preferences;
use crate::{
    document, encoding, history::History, input, output, pager::Pager, session::Session,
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
    large: bool,
}

#[derive(Default)]
struct Workspace {
    session: Session,
    writer: Option<std::thread::JoinHandle<io::Result<String>>>,
    prefs: Preferences,
    tabs: Vec<Tab>,
    serial: u64,
    closed: Vec<String>,
    structural_change: bool,
    blocked: bool,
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
    fn open(&mut self, path: &str) -> io::Result<Value> {
        let path = canonical(path)?;
        if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
            return Ok(json!({"focus":i}));
        }
        if let Some(i) = self
            .session
            .archived
            .iter()
            .rposition(|d| d["path"] == path)
        {
            return Ok(json!({"archive":i}));
        }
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
        let same = path == t.path;
        if t.newline == "Mixed" && !normalize {
            if same && !v.dirty {
                return Ok(json!({"unchanged":true}));
            }
            return Ok(json!({"normalize":true}));
        }
        if same && !v.dirty && !normalize && !overwrite {
            // Preserve external-change checks, but avoid encoding, replacing
            // the inode, forcing fsync, or checkpointing an unchanged buffer.
            return Ok(
                if document::matches_baseline(Path::new(&path), &t.baseline) {
                    json!({"unchanged": true})
                } else {
                    json!({"conflict": true})
                },
            );
        }
        let expected = (same && !overwrite).then_some(t.baseline.as_str());
        let text = String::from_utf16_lossy(&v.history.text);
        let bytes = encoding::encode(&text, &t.encoding, &t.newline);
        let result = document::save(Path::new(&path), &bytes, expected)?;
        if result["conflict"] == true {
            return Ok(result);
        }
        t.path = path;
        t.name = filename(&t.path);
        t.baseline = result["baseline"].as_str().unwrap_or_default().to_owned();
        if t.newline == "Mixed" {
            t.newline = "LF".into()
        }
        self.structural_change = true;
        Ok(t.label())
    }
    fn finish_write(&mut self) -> bool {
        let Some(writer) = self.writer.take() else {
            return true;
        };
        if let Ok(Ok(generation)) = writer.join() {
            self.session.generation = generation;
            true
        } else {
            self.structural_change = true;
            false
        }
    }

    fn autosave(&mut self, path: &Path, mut settings: Value, views: &mut [Live]) -> io::Result<()> {
        if self.writer.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let path = path.to_owned();
        let mut session = Session {
            generation: self.session.generation.clone(),
            ..Default::default()
        };
        let patches: Option<Vec<_>> = if self.structural_change {
            None
        } else {
            views
                .iter()
                .map(|v| {
                    let mut patch = v.history.patch()?;
                    patch["dirty"] = json!(v.dirty);
                    patch["cursor"] = json!(v.history.position());
                    Some(patch)
                })
                .collect()
        };
        if let Some(docs) = patches {
            settings["documents"] = Value::Array(docs);
            self.writer = Some(std::thread::Builder::new().spawn(move || {
                session.save(&path, settings, true)?;
                Ok(session.generation)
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
                session.save(&path, settings, false)?;
                Ok(session.generation)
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
        if let Err(e) = self.session.save(path, settings, false) {
            if archive {
                self.session.archived.pop();
            }
            return Err(e);
        }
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
        t.name = name.to_owned();
        self.structural_change = true;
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
        w.prefs.change(unsafe { input(action) }, value);
        w.structural_change = true;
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
}
