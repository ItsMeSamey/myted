use super::history;
use serde_json::{Value, json};
use std::{fs, io, io::Write, path::Path};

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

// Stream directly to a private file in the same directory. There is no
// second session-sized JSON string in memory during a checkpoint.
fn save_at(path: &Path, root: &Value, limit: Option<u64>) -> io::Result<u64> {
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
    tmp.persist(path)?;
    fs::File::open(dir)?.sync_all()?;
    Ok(bytes)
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
                crate::document::refresh(doc)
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
    pub(crate) fn save_patch(&mut self,path:&Path,mut root:Value,limit:Option<u64>)->io::Result<u64> {
        if self.generation.is_empty() || !path.is_file() {
            return Err(io::ErrorKind::NotFound.into());
        }
        root["generation"]=json!(self.generation);
        save_at(&path.with_extension("patch"),&root,limit)
    }
    pub fn save(&mut self, path: &Path, mut root: Value, patch: bool) -> io::Result<u64> {
        if patch {
            return self.save_patch(path,root,None);
        }
        let generation = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .to_string();
        root["generation"] = json!(generation);
        root["archived"] = Value::Array(std::mem::take(&mut self.archived));
        let result = save_at(path, &root,None);
        if let Value::Array(items) = root["archived"].take() {
            self.archived = items
        }
        let bytes=result?;
        self.generation = generation;
        // A crash before unlink is harmless because replay checks the generation.
        let _ = fs::remove_file(path.with_extension("patch"));
        Ok(bytes)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
    fn bounded_patch_commits_exact_bytes_or_preserves_previous_file() {
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("session.json");
        let mut s=Session::default();
        let base_size=s.save(&path,json!({"documents":[],"active":0}),false).unwrap();
        assert_eq!(base_size,fs::metadata(&path).unwrap().len());
        let base=fs::read(&path).unwrap();
        let patch_path=path.with_extension("patch");
        let payload=json!({"documents":[],"active":1});
        let bytes=s.save_patch(&path,payload.clone(),Some(512)).unwrap();
        assert_eq!(bytes,fs::metadata(&patch_path).unwrap().len());
        let previous=fs::read(&patch_path).unwrap();
        assert_eq!(s.save_patch(&path,payload.clone(),Some(bytes)).unwrap(),bytes);
        assert!(s.save_patch(&path,payload,Some(bytes-1)).is_err());
        assert_eq!(fs::read(&patch_path).unwrap(),previous);
        assert_eq!(fs::read(&path).unwrap(),base);
        assert_eq!(s.load(&path).unwrap()["active"],1);
    }
}
