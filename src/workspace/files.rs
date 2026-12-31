//! Disk jobs carry owned data. Only the UI may consult or update live tabs.
use super::*;

#[unsafe(no_mangle)]
unsafe extern "C" fn file_resolve(path: *const c_char) -> *mut c_char {
    response(canonical(unsafe { input(path) }).map(|path| json!({"path": path})))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn file_lookup(w: &Workspace, path: *const c_char) -> *mut c_char {
    output(w.existing(unsafe { input(path) }).unwrap_or_default().to_string())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn file_read(path: *const c_char) -> *mut c_char {
    response(document::read(Path::new(unsafe { input(path) })))
}

struct NamedWrite {
    original: String,
    destination: Option<(String, String)>,
    tab: Tab,
    text: Vec<u16>,
    revision: i32,
    dirty: bool,
    receipt: Option<Value>,
}

impl NamedWrite {
    fn new(tab: &Tab, h: &History, dirty: bool) -> Self {
        Self {
            original: tab.path.clone(),
            destination: None,
            tab: tab.clone(),
            text: if dirty { h.text.clone() } else { Vec::new() },
            revision: h.revision(),
            dirty,
            receipt: None,
        }
    }

    fn write(&mut self, normalize: bool, overwrite: bool) -> io::Result<Value> {
        if !self.dirty && (normalize || overwrite) {
            return Err(io::Error::other("A confirmed write needs a fresh text snapshot"));
        }
        if let Some((target, stamp)) = &self.destination {
            if !self.dirty || self.tab.large || canonical(target)? != *target {
                return Err(io::Error::other("The destination changed. Choose Save As again."));
            }
            return self.tab.write_text(target.clone(), &self.text, true, normalize, overwrite, Some(stamp));
        }
        let path = canonical(&self.tab.path)?;
        if path != self.tab.path || self.tab.large || self.tab.path.is_empty() {
            return Err(io::Error::other("The original path changed. Use Save As to choose a destination."));
        }
        self.tab.write_text(path, &self.text, self.dirty, normalize, overwrite, None)
    }

    fn finish(&mut self, w: &mut Workspace, index: usize, h: &mut History) -> io::Result<Value> {
        let tab = w.tabs.get_mut(index).ok_or(io::ErrorKind::InvalidInput)?;
        if tab.path != self.original || tab.large {
            return Err(io::Error::other("The saving tab changed"));
        }
        let mut result = self.receipt.take().ok_or(io::ErrorKind::InvalidInput)?;
        if result.get("path").is_some() {
            *tab = self.tab.clone();
            w.structural_change = true;
            result["clean"] = json!(h.mark_written(self.revision));
        }
        Ok(result)
    }
}

#[unsafe(no_mangle)]
extern "C" fn named_write_new(w: &Workspace, index: usize, h: &History, dirty: bool) -> *mut NamedWrite {
    let Some(tab) = w.tabs.get(index) else { return std::ptr::null_mut() };
    Box::into_raw(Box::new(NamedWrite::new(tab, h, dirty)))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn named_write_target(job: &mut NamedWrite, path: *const c_char, stamp: *const c_char) {
    let target = unsafe { input(path) };
    if target != job.original {
        job.destination = Some((target.to_owned(), unsafe { input(stamp) }.to_owned()));
    }
}

// Keep unrecovered documents in the worker-owned queue. A slow disk
// refresh for a later file cannot hold back earlier tabs or clone their graphs.
#[derive(Default)]
struct Recovery {
    session: Session,
    docs: std::collections::VecDeque<Value>,
    prefs: Preferences,
    serial: u64,
    blocked: bool,
}

#[unsafe(no_mangle)]
extern "C" fn recovery_new() -> *mut Recovery {
    Box::into_raw(Box::default())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn recovery_free(job: *mut Recovery) {
    drop(unsafe { Box::from_raw(job) });
}

#[unsafe(no_mangle)]
extern "C" fn recovery_start(job: &mut Recovery) -> *mut c_char {
    let mut root = job.session.load_session(&session_path(), false).unwrap_or_else(|_| {
        job.blocked = true;
        json!({"blocked":true})
    });
    job.prefs = Preferences::load(&root);
    job.serial = root["serial"].as_u64().unwrap_or(1);
    if let Value::Array(docs) = root["documents"].take() {
        job.docs = docs.into();
    }
    root["count"] = json!(job.docs.len());
    output(root.to_string())
}

#[unsafe(no_mangle)]
extern "C" fn recovery_next(job: &mut Recovery) -> *mut c_char {
    let mut doc = job.docs.pop_front().unwrap_or_default();
    document::refresh(&mut doc);
    output(doc.to_string())
}

#[unsafe(no_mangle)]
extern "C" fn workspace_adopt_session(live: &mut Workspace, loaded: &mut Recovery) {
    live.session = std::mem::take(&mut loaded.session);
    live.prefs = loaded.prefs;
    live.serial = live.serial.max(loaded.serial);
    live.blocked = loaded.blocked;
}

#[unsafe(no_mangle)]
extern "C" fn workspace_remove_placeholder(w: &mut Workspace, index: usize) {
    w.tabs.remove(index);
}

#[unsafe(no_mangle)]
extern "C" fn named_write_run(job: &mut NamedWrite, normalize: bool, overwrite: bool) {
    job.receipt = Some(job.write(normalize, overwrite).unwrap_or_else(|e| json!({"error":e.to_string()})));
}

#[unsafe(no_mangle)]
extern "C" fn named_write_finish(job: &mut NamedWrite, w: &mut Workspace, index: usize, h: &mut History) -> *mut c_char {
    response(job.finish(w, index, h))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn named_write_free(job: *mut NamedWrite) {
    drop(unsafe { Box::from_raw(job) });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn file_stamp(path: *const c_char) -> *mut c_char {
    let path = Path::new(unsafe { input(path) });
    output(path.metadata().ok().map(|m| {
        serde_json::to_string(&crate::large::FileStamp::from(&m)).unwrap()
    }).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn save_as_protects_concurrent_creation_replacement_and_tab_identity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes");
        let target = path.to_str().unwrap().to_owned();
        let mut w = Workspace::default();
        w.register(Tab { encoding:"UTF-8".into(), newline:"LF".into(), ..Tab::default() });
        let mut h = History::new();
        assert!(h.record_fixture(&[97], -1, 0, 1));
        let mut job = NamedWrite::new(&w.tabs[0], &h, true);
        job.destination = Some((target.clone(), String::new()));
        fs::write(&path, b"external").unwrap();
        assert!(job.write(false, false).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"external");
        let stamp = serde_json::to_string(&crate::large::FileStamp::from(&path.metadata().unwrap())).unwrap();
        job.destination = Some((target.clone(), stamp));
        fs::write(&path, b"changed").unwrap();
        assert!(job.write(false, false).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"changed");
        assert!(w.tabs[0].path.is_empty());
        let stamp = serde_json::to_string(&crate::large::FileStamp::from(&path.metadata().unwrap())).unwrap();
        job.destination = Some((target.clone(), stamp));
        named_write_run(&mut job, false, false);
        assert!(h.record_fixture(&[98], 1, 0, 2));
        assert_eq!(job.finish(&mut w, 0, &mut h).unwrap()["clean"], false);
        assert_eq!(w.tabs[0].path, target);
        assert_eq!(fs::read(path).unwrap(), b"a");
    }

    #[test]
    fn named_write_follows_reordered_tab_and_marks_only_the_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes");
        fs::write(&path, "a\r\n").unwrap();
        let mut w = Workspace::default();
        let tab = serde_json::from_value(w.open(path.to_str().unwrap()).unwrap()).unwrap();
        w.register(tab);
        w.register(Tab::default());
        let mut h = History::new();
        assert!(h.record_fixture(&[97, 10], -1, 0, 2));
        assert!(h.record_fixture(&[98], 0, 0, 3));
        let mut job = NamedWrite::new(&w.tabs[0], &h, true);
        w.reorder(0, 1);
        assert!(h.record_fixture(&[99], 0, 0, 4));
        named_write_run(&mut job, false, false);
        assert_eq!(fs::read(&path).unwrap(), b"ba\r\n");
        assert!(job.finish(&mut w, 0, &mut h).is_err());
        assert_eq!(job.finish(&mut w, 1, &mut h).unwrap()["clean"], false);
        assert!(h.jump_fixture(-2));
        assert_eq!(h.text, [98, 97, 10]);
        assert_eq!(serde_json::to_value(&h).unwrap()["saved"], h.revision());
        let mut check = NamedWrite::new(&w.tabs[1], &h, false);
        assert_eq!(check.write(false, false).unwrap()["unchanged"], true);
        fs::write(&path, b"other").unwrap();
        assert_eq!(check.write(false, false).unwrap()["conflict"], true);
        assert!(check.write(true, true).is_err());
        assert_eq!(fs::read(path).unwrap(), b"other");
    }
}
