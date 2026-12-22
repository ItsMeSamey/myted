use super::{RECOVERY_BLOCKED, history, input, load_at, output, save_at, session_path};
use serde_json::{Value, json};
use std::{
    ffi::c_char,
    fs, io,
    path::Path,
    sync::{Mutex, atomic::Ordering},
};

#[derive(Default)]
struct Session {
    generation: String,
    archived: Vec<Value>,
}
static SESSION: Mutex<Session> = Mutex::new(Session {
    generation: String::new(),
    archived: vec![],
});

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
    fn load(&mut self, path: &Path) -> io::Result<Value> {
        let data = load_at(path)?;
        if data.is_empty() {
            return Ok(json!({}));
        }
        let mut root: Value = serde_json::from_str(&data)?;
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
                        save_at(&backup.join("session.json"), &data)?;
                        fs::rename(path.with_extension("patch"), backup.join("session.patch"))?;
                        root = serde_json::from_str(&data)?;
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
    fn save(&mut self, path: &Path, mut root: Value, patch: bool) -> io::Result<()> {
        if patch {
            if self.generation.is_empty() || !path.is_file() {
                return Err(io::ErrorKind::NotFound.into());
            }
            root["generation"] = json!(self.generation);
            return save_at(&path.with_extension("patch"), &root.to_string());
        }
        let generation = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .to_string();
        root["generation"] = json!(generation);
        root["archived"] = json!(self.archived);
        save_at(path, &root.to_string())?;
        self.generation = generation;
        // A crash before unlink is harmless because replay checks the generation.
        let _ = fs::remove_file(path.with_extension("patch"));
        Ok(())
    }
}
#[unsafe(no_mangle)]
extern "C" fn session_load() -> *mut c_char {
    match SESSION.lock().unwrap().load(&session_path()) {
        Ok(data) => output(data.to_string()),
        Err(_) => {
            RECOVERY_BLOCKED.store(true, Ordering::Relaxed);
            output(String::new())
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn session_save(p: *const c_char, patch: bool) -> bool {
    if RECOVERY_BLOCKED.load(Ordering::Relaxed) {
        return false;
    }
    let Ok(data) = serde_json::from_str(unsafe { input(p) }) else {
        return false;
    };
    SESSION
        .lock()
        .unwrap()
        .save(&session_path(), data, patch)
        .is_ok()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn archive_push(data: *const c_char) -> bool {
    let Ok(doc) = serde_json::from_str(unsafe { input(data) }) else {
        return false;
    };
    SESSION.lock().unwrap().archived.push(doc);
    true
}
#[unsafe(no_mangle)]
extern "C" fn archive_take(index: usize) -> *mut c_char {
    let mut session = SESSION.lock().unwrap();
    if index >= session.archived.len() {
        return output("{}".into());
    }
    output(session.archived.remove(index).to_string())
}
#[unsafe(no_mangle)]
extern "C" fn archive_list() -> *mut c_char {
    let session = SESSION.lock().unwrap();
    output(
        Value::Array(
            session
                .archived
                .iter()
                .map(|v| json!({"name":v["name"],"path":v["path"]}))
                .collect(),
        )
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
