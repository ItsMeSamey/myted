use super::history;
use serde_json::{Value, json};
use std::{fs, io, io::{BufRead, Write}, os::unix::fs::{MetadataExt, OpenOptionsExt}, path::Path};

struct BoundedWriter<W> {
    inner: W,
    remaining: u64,
}
impl<W: Write> Write for BoundedWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.remaining {
            return Err(io::Error::other("Recovery patch exceeded its write budget"));
        }
        let written=self.inner.write(bytes)?;
        self.remaining-=written as u64;
        Ok(written)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

// Only a previously successful, synced session file may be treated as a
// durable no-op. Keep a small receipt, not another copy of recovery text.
// Atime is deliberately excluded: reading the file may update it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PatchStamp {
    dev: u64,
    ino: u64,
    size: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    mtime: (i64, i64),
    ctime: (i64, i64),
}
impl PatchStamp {
    fn from_meta(m: &fs::Metadata) -> Option<Self> {
        if !m.is_file() || m.uid() != unsafe { libc::geteuid() }
            || m.mode() & 0o077 != 0 || m.nlink() != 1 {
            return None;
        }
        Some(Self {
            dev: m.dev(), ino: m.ino(), size: m.len(), mode: m.mode(),
            uid: m.uid(), gid: m.gid(),
            mtime: (m.mtime(), m.mtime_nsec()), ctime: (m.ctime(), m.ctime_nsec()),
        })
    }

    fn capture(path: &Path, file: &fs::File) -> Option<Self> {
        let stamp = Self::from_meta(&file.metadata().ok()?)?;
        (Self::from_meta(&fs::symlink_metadata(path).ok()?) == Some(stamp)).then_some(stamp)
    }
}

struct PatchCompare<R> {
    reader: R,
    bytes: u64,
}
impl<R: BufRead> Write for PatchCompare<R> {
    fn write(&mut self, mut expected: &[u8]) -> io::Result<usize> {
        let len = expected.len();
        while !expected.is_empty() {
            let actual = self.reader.fill_buf()?;
            let count = actual.len().min(expected.len());
            if count == 0 || actual[..count] != expected[..count] {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.reader.consume(count);
            expected = &expected[count..];
        }
        self.bytes = self.bytes.checked_add(len as u64).ok_or(io::ErrorKind::InvalidData)?;
        Ok(len)
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

// Compare the actual current private regular file on one descriptor.
// Any uncertainty (including replacement, different permissions, extra
// bytes or a tighter budget) takes the usual atomic write path instead.
fn identical_file(path: &Path, root: &Value, limit: Option<u64>, stamp: PatchStamp) -> Option<u64> {
    if limit.is_some_and(|n| stamp.size > n)
        || PatchStamp::from_meta(&fs::symlink_metadata(path).ok()?) != Some(stamp) {
        return None;
    }
    let file = fs::OpenOptions::new().read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path).ok()?;
    if PatchStamp::capture(path, &file) != Some(stamp) { return None; }
    let mut cmp = PatchCompare { reader: io::BufReader::with_capacity(65536, &file), bytes: 0 };
    serde_json::to_writer(&mut cmp, root).ok()?;
    if cmp.bytes != stamp.size || !cmp.reader.fill_buf().ok()?.is_empty()
        || PatchStamp::capture(path, &file) != Some(stamp) {
        return None;
    }
    Some(cmp.bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PatchWrite {
    pub bytes: u64,
    pub written: u64,
}

// Stream directly to a private file in the same directory. There is no
// second session-sized JSON string in memory during a checkpoint.
#[cfg(test)]
fn save_at(path: &Path, root: &Value, limit: Option<u64>) -> io::Result<u64> {
    save_at_file(path, root, limit).map(|(bytes, _)| bytes)
}

fn save_at_file(path: &Path, root: &Value, limit: Option<u64>) -> io::Result<(u64, fs::File)> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    {
        let mut writer = io::BufWriter::with_capacity(65536, tmp.as_file_mut());
        if let Some(remaining)=limit {
            // Never publish an oversized extended patch, even if an estimate
            // was wrong. Legacy/full serialization retains its direct path.
            let mut bounded=BoundedWriter{inner:&mut writer,remaining};
            serde_json::to_writer(&mut bounded,root)?;
            bounded.flush()?;
        } else {
            serde_json::to_writer(&mut writer,root)?;
            writer.flush()?;
        }
    }
    let bytes=tmp.as_file().metadata()?.len();
    tmp.as_file().sync_all()?;
    let file = tmp.persist(path)?;
    fs::File::open(dir)?.sync_all()?;
    Ok((bytes, file))
}
fn load_at(path: &Path) -> io::Result<Option<Value>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if let Ok(root) = serde_json::from_slice::<Value>(&bytes)
        && root["documents"].is_array()
    {
        return Ok(Some(root));
    }
    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    fs::rename(path, path.with_extension(format!("corrupt-{suffix}")))?;
    Ok(None)
}

#[derive(Default)]
pub struct Session {
    pub(crate) generation: String,
    pub archived: Vec<Value>,
    pub(crate) base_stamp: Option<PatchStamp>,
    pub(crate) patch_stamp: Option<PatchStamp>,
}
fn replay(root: &mut Value, patch: Value) -> Option<()> {
    if root["generation"].as_str()? != patch["generation"].as_str()? {
        return Some(());
    }
    let docs = root["documents"].as_array_mut()?;
    let changes = patch["documents"].as_array()?;
    if docs.len() != changes.len() {
        return None;
    }
    for (doc, p) in docs.iter_mut().zip(changes) {
        if !doc.is_object() || !p["dirty"].is_boolean() {
            return None;
        }
        let large = doc["large"].as_bool().unwrap_or(false);
        let tree = &mut doc["history"];
        let nodes = tree["nodes"].as_array_mut()?;
        for change in p["updates"].as_array()? {
            let node = nodes.get_mut(change[0].as_u64()? as usize)?;
            if !node.is_object() {
                return None;
            }
            node["preferred"] = change[1].clone();
            node["cursors"] = change[2].clone();
        }
        nodes.extend_from_slice(p["append"].as_array()?);
        tree["current"] = p["current"].clone();
        tree["saved"] = p["saved"].clone();
        if !large || p["dirty"] == true {
            doc["text"] = Value::String(history::recovered_text(tree)?);
        }
        doc["cursor"] = p["cursor"].clone();
        doc["dirty"] = p["dirty"].clone();
    }
    root["active"] = patch["active"].clone();
    Some(())
}
impl Session {
    pub fn load(&mut self, path: &Path) -> io::Result<Value> {
        self.load_session(path, true)
    }

    pub(crate) fn load_session(&mut self, path: &Path, refresh: bool) -> io::Result<Value> {
        self.base_stamp = None;
        self.patch_stamp = None;
        let Some(mut root) = load_at(path)? else {
            return Ok(json!({}));
        };
        if root["generation"].is_string() {
            match fs::read(path.with_extension("patch")) {
                Ok(bytes) => {
                    let applied = serde_json::from_slice(&bytes)
                        .ok()
                        .and_then(|patch| replay(&mut root, patch));
                    if applied.is_none() {
                        // Never expose a partially replayed tree. Preserve both files
                        // before allowing a later checkpoint to replace the base.
                        let backup = tempfile::Builder::new()
                            .prefix("recovery-")
                            .tempdir_in(path.parent().unwrap())?
                            .keep();
                        let copy = backup.join("session.json");
                        fs::copy(path, &copy)?;
                        fs::File::open(&copy)?.sync_all()?;
                        root = load_at(&copy)?.ok_or(io::ErrorKind::InvalidData)?;
                        fs::rename(path.with_extension("patch"), backup.join("session.patch"))?;
                        root["recoveryBackup"] = json!(backup);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
        if let Some(docs) = root["documents"].as_array_mut() {
            for doc in docs {
                if !doc.is_object() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                if refresh { crate::document::refresh(doc); }
            }
        }
        self.archived = match root["archived"].take() {
            Value::Array(docs) => docs,
            _ => Vec::new(),
        };
        // The first write after opening establishes a new base, including any disk refresh.
        self.generation.clear();
        Ok(root)
    }
    pub(crate) fn save_patch(&mut self,path:&Path,mut root:Value,limit:Option<u64>)->io::Result<PatchWrite> {
        self.base_stamp = None;
        if self.generation.is_empty() || !path.is_file() {
            self.patch_stamp = None;
            return Err(io::ErrorKind::NotFound.into());
        }
        root["generation"]=json!(self.generation);
        let patch = path.with_extension("patch");
        if let Some(stamp) = self.patch_stamp
            && let Some(bytes) = identical_file(&patch, &root, limit, stamp) {
            return Ok(PatchWrite { bytes, written: 0 });
        }
        // A failed atomic write may have changed the pathname before the
        // final directory sync. Do not reuse the previous durable receipt.
        self.patch_stamp = None;
        let (bytes, file) = save_at_file(&patch, &root, limit)?;
        self.patch_stamp = PatchStamp::capture(&patch, &file);
        Ok(PatchWrite { bytes, written: bytes })
    }
    pub fn save(&mut self, path: &Path, mut root: Value, patch: bool) -> io::Result<u64> {
        if patch {
            return self.save_patch(path,root,None).map(|r| r.bytes);
        }
        self.patch_stamp = None;
        root["archived"] = Value::Array(std::mem::take(&mut self.archived));
        let result = self.save_base(path, &mut root);
        if let Value::Array(items) = root["archived"].take() {
            self.archived = items
        }
        result
    }

    fn save_base(&mut self, path: &Path, root: &mut Value) -> io::Result<u64> {
        let patch = path.with_extension("patch");
        let no_patch = || matches!(fs::symlink_metadata(&patch),
            Err(e) if e.kind() == io::ErrorKind::NotFound);
        // Reuse a generation only for a byte-identical durable checkpoint
        // with no intervening patch. A fresh generation otherwise prevents
        // stale recovery edits from being replayed after a crash.
        if let Some(stamp) = self.base_stamp.take()
            && no_patch()
        {
            root["generation"] = json!(self.generation);
            if let Some(bytes) = identical_file(path, root, None, stamp)
                && no_patch()
            {
                self.base_stamp = Some(stamp);
                return Ok(bytes);
            }
        }
        let generation = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .to_string();
        root["generation"] = json!(generation);
        let (bytes, file) = save_at_file(path, root, None)?;
        self.base_stamp = PatchStamp::capture(path, &file);
        self.generation = generation;
        // A crash before unlink is harmless because replay checks the generation.
        let _ = fs::remove_file(patch);
        Ok(bytes)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unchanged_checkpoint_requires_durable_base_and_absent_patch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let mut session = Session::default();
        let root = json!({"active":0,"documents":[]});
        session.archived.push(json!({"text":"😀".repeat(65536)}));
        let size = session.save(&path, root.clone(), false).unwrap();
        let stamp = session.base_stamp.unwrap();
        for _ in 0..2 {
            assert_eq!(session.save(&path, root.clone(), false).unwrap(), size);
            assert_eq!(PatchStamp::from_meta(&fs::metadata(&path).unwrap()), Some(stamp));
            assert_eq!(session.archived.len(), 1);
        }
        // A matching generation alone cannot prove that the base is current.
        let patch = path.with_extension("patch");
        fs::write(&patch, b"external").unwrap();
        session.save(&path, root.clone(), false).unwrap();
        assert_ne!(session.base_stamp.unwrap().ino, stamp.ino);
        assert!(!patch.exists());
        let generation = session.generation.clone();
        session.save(&path, root.clone(), true).unwrap();
        session.save(&path, root.clone(), false).unwrap();
        assert_ne!(session.generation, generation);
        assert!(!patch.exists());
        fs::write(&path, b"bad").unwrap();
        session.save(&path, root.clone(), false).unwrap();
        assert_eq!(load_at(&path).unwrap().unwrap()["active"], 0);
        session.archived.clear();
        assert!(session.save(&path, root, false).unwrap() < size);
    }

    #[test]
    fn corrupt_recovery() {
        let dir = std::env::temp_dir().join(format!("myted-corrupt-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.json");
        for bytes in [&b"\xffinvalid"[..], &b"{broken"[..], &b"[]"[..]] {
            fs::write(&path, bytes).unwrap();
            assert!(load_at(&path).unwrap().is_none());
            assert!(!path.exists());
            assert!(
                fs::read_dir(&dir)
                    .unwrap()
                    .any(|e| fs::read(e.unwrap().path()).unwrap() == bytes)
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn recovery() {
        let p =
            std::env::temp_dir().join(format!("myted-test-{}/session.json", std::process::id()));
        save_at(&p, &json!("first"),None).unwrap();
        save_at(&p, &json!("unsaved"),None).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), r#""unsaved""#);
        fs::remove_dir_all(p.parent().unwrap()).unwrap();
    }

    #[test]
    fn invalid_patch_keeps_the_checkpoint_and_the_failed_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let mut s = Session::default();
        s.save(
            &path,
            json!({"documents":[{"text":"base","dirty":true}]}),
            false,
        )
        .unwrap();
        let original = fs::read(&path).unwrap();
        fs::write(path.with_extension("patch"), b"broken").unwrap();
        let root = s.load(&path).unwrap();
        assert_eq!(root["documents"][0]["text"], "base");
        let backup = Path::new(root["recoveryBackup"].as_str().unwrap());
        assert_eq!(fs::read(backup.join("session.patch")).unwrap(), b"broken");
        assert_eq!(fs::read(backup.join("session.json")).unwrap(), original);
    }
    #[test]
    fn stale_patch_cannot_override_newer_session() {
        let mut root = json!({"generation":"new","active":0,"documents":[]});
        replay(
            &mut root,
            json!({"generation":"old","active":5,"documents":[]}),
        )
        .unwrap();
        assert_eq!(root["active"], 0);
    }
    #[test]
    fn identical_patch_needs_exact_durable_owned_file_and_budget() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("session.json");
        let patch=path.with_extension("patch");
        let mut s=Session::default();
        s.save(&path,json!({"documents":[],"active":0}),false).unwrap();
        let payload=json!({"documents":[],"active":1,"text":"x".repeat(131_073)});
        let first=s.save_patch(&path,payload.clone(),None).unwrap();
        assert_eq!(first.bytes,first.written);
        let original=fs::read(&patch).unwrap();
        let stamp=s.patch_stamp.unwrap();
        assert_eq!(s.save_patch(&path,payload.clone(),None).unwrap().written,0);
        assert_eq!(s.patch_stamp,Some(stamp));

        // Exact streaming comparison, not mere unchanged inode/size.
        let mut changed=payload.clone();changed["active"]=json!(2);
        let wrote=s.save_patch(&path,changed.clone(),None).unwrap();
        assert_eq!(wrote.written,wrote.bytes);
        assert_eq!(wrote.bytes,first.bytes);
        assert_ne!(s.patch_stamp,Some(stamp));
        assert_eq!(s.save_patch(&path,changed,None).unwrap().written,0);
        assert_eq!(s.save_patch(&path,payload.clone(),None).unwrap().written,first.bytes);
        // Mismatch beyond two read buffers, and shorter/longer JSON on
        // the same known durable file, must take the ordinary write path.
        let mut tail=payload.clone();tail["text"]=json!("x".repeat(131_072)+"y");
        assert_eq!(s.save_patch(&path,tail.clone(),None).unwrap().written,first.bytes);
        let mut shorter=tail.clone();shorter["text"]=json!("x".repeat(131_072));
        assert_eq!(s.save_patch(&path,shorter,None).unwrap().written,first.bytes-1);
        assert_eq!(s.save_patch(&path,payload.clone(),None).unwrap().written,first.bytes);

        // Equal bytes copied in by another writer lack our durable stamp.
        let detached=dir.path().join("replacement");
        fs::write(&detached,&original).unwrap();
        fs::set_permissions(&detached,fs::Permissions::from_mode(0o600)).unwrap();
        fs::rename(&detached,&patch).unwrap();
        let external=PatchStamp::from_meta(&fs::symlink_metadata(&patch).unwrap()).unwrap();
        assert_eq!(s.save_patch(&path,payload.clone(),None).unwrap().written,first.bytes);
        assert_ne!(s.patch_stamp,Some(external));

        fs::write(&patch,b"corrupt").unwrap();
        assert_eq!(s.save_patch(&path,payload.clone(),None).unwrap().written,first.bytes);
        assert_eq!(fs::read(&patch).unwrap(),original);
        fs::OpenOptions::new().append(true).open(&patch).unwrap().write_all(b"\n").unwrap();
        assert_eq!(s.save_patch(&path,payload.clone(),None).unwrap().written,first.bytes);
        assert_eq!(fs::read(&patch).unwrap(),original);
        fs::remove_file(&patch).unwrap();
        assert_eq!(s.save_patch(&path,payload.clone(),None).unwrap().written,first.bytes);

        // Nonprivate, symlink and nonregular paths never qualify.
        fs::set_permissions(&patch,fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(s.save_patch(&path,payload.clone(),None).unwrap().written,first.bytes);
        let target=dir.path().join("other");
        fs::write(&target,&original).unwrap();
        fs::remove_file(&patch).unwrap();
        symlink(&target,&patch).unwrap();
        assert_eq!(s.save_patch(&path,payload.clone(),None).unwrap().written,first.bytes);
        assert!(fs::symlink_metadata(&patch).unwrap().is_file());
        assert_eq!(fs::read(&target).unwrap(),original);
        fs::remove_file(&patch).unwrap();
        fs::create_dir(&patch).unwrap();
        assert!(s.save_patch(&path,payload.clone(),None).is_err());
        assert!(patch.is_dir());assert!(s.patch_stamp.is_none());
        fs::remove_dir(&patch).unwrap();
        let fifo=std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(patch.as_os_str())).unwrap();
        assert_eq!(unsafe{libc::mkfifo(fifo.as_ptr(),0o600)},0);
        assert_eq!(s.save_patch(&path,payload.clone(),None).unwrap().written,first.bytes);
        assert!(fs::symlink_metadata(&patch).unwrap().is_file());

        // No receipt may be inherited by a new process/session just
        // because its chosen generation happens to match.
        let mut unconfirmed=Session {generation:s.generation.clone(),..Default::default()};
        assert_eq!(unconfirmed.save_patch(&path,payload.clone(),None).unwrap().written,first.bytes);
        assert!(unconfirmed.save_patch(&path,payload,Some(first.bytes-1)).is_err());
        assert_eq!(fs::read(&patch).unwrap(),original);
        assert!(unconfirmed.patch_stamp.is_none());
        assert_eq!(unconfirmed.load(&path).unwrap()["active"],1);
    }

    #[test]
    fn bounded_patch_commits_exact_bytes_or_preserves_previous_file() {
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("session.json");
        let mut s=Session::default();
        let base_size=s.save(&path,json!({"documents":[],"active":0}),false).unwrap();
        assert_eq!(base_size,fs::metadata(&path).unwrap().len());
        let base=fs::read(&path).unwrap();
        let patch_path=path.with_extension("patch");
        let payload=json!({"documents":[],"active":1});
        let first=s.save_patch(&path,payload.clone(),Some(512)).unwrap();
        let bytes=first.bytes;
        assert_eq!(first.written,bytes);
        assert_eq!(bytes,fs::metadata(&patch_path).unwrap().len());
        let previous=fs::read(&patch_path).unwrap();
        let stamp=PatchStamp::from_meta(&fs::symlink_metadata(&patch_path).unwrap()).unwrap();
        assert_eq!(s.save_patch(&path,payload.clone(),Some(bytes)).unwrap(),PatchWrite{bytes,written:0});
        assert_eq!(PatchStamp::from_meta(&fs::symlink_metadata(&patch_path).unwrap()),Some(stamp));
        assert!(s.save_patch(&path,payload,Some(bytes-1)).is_err());
        assert_eq!(fs::read(&patch_path).unwrap(),previous);
        assert_eq!(fs::read(&path).unwrap(),base);
        assert_eq!(s.load(&path).unwrap()["active"],1);
    }
}
