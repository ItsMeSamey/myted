use crate::{encoding, input, output};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    ffi::c_char,
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};

const LIMIT: u64 = 32 * 1024 * 1024;
fn read(path: &Path) -> io::Result<Value> {
    let f = File::open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("Expected a regular file"));
    }
    if meta.len() > LIMIT {
        return Ok(json!({"large":true}));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    f.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Ok(json!({"large":true}));
    }
    let d = encoding::decode(&bytes).ok_or_else(|| {
        io::Error::other("Invalid Unicode, binary data or unsupported file encoding.")
    })?;
    Ok(
        json!({"text":d.text,"encoding":d.encoding,"newline":d.newline,"baseline":format!("{:x}",Sha256::digest(&bytes))}),
    )
}
pub fn refresh(doc: &mut Value) {
    if doc["dirty"] == true || doc["large"] == true {
        return;
    }
    let Some(path) = doc["path"].as_str().filter(|s| !s.is_empty()) else {
        return;
    };
    let Ok(mut fresh) = read(Path::new(path)) else {
        return;
    };
    if fresh["large"] == true {
        doc["large"] = json!(true);
        return;
    }
    if doc["baseline"] != fresh["baseline"] {
        for key in ["text", "encoding", "newline", "baseline"] {
            doc[key] = fresh[key].take()
        }
        doc["history"] = Value::Null;
    }
}
fn fingerprint(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}
fn save(path: &Path, bytes: &[u8], expected: Option<&str>) -> io::Result<Value> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing parent directory"))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    if let Ok(meta) = path.metadata() {
        if !meta.is_file() {
            return Err(io::Error::other("Expected a regular file"));
        }
        temp.as_file().set_permissions(meta.permissions())?;
    }
    temp.as_file().sync_all()?;
    if let Some(hash) = expected
        && fingerprint(path).ok().as_deref() != Some(hash)
    {
        return Ok(json!({"conflict":true}));
    }
    temp.persist(path)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(json!({"baseline":format!("{:x}",Sha256::digest(bytes))}))
}
fn result(r: io::Result<Value>) -> *mut c_char {
    output(
        r.unwrap_or_else(|e| json!({"error":e.to_string()}))
            .to_string(),
    )
}
#[unsafe(no_mangle)]
unsafe extern "C" fn document_open(path: *const c_char) -> *mut c_char {
    result(read(Path::new(unsafe { input(path) })))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn document_save(
    path: *const c_char,
    h: &crate::history::History,
    encoding: *const c_char,
    newline: *const c_char,
    baseline: *const c_char,
) -> *mut c_char {
    let text = String::from_utf16_lossy(&h.text);
    let bytes = encoding::encode(&text, unsafe { input(encoding) }, unsafe { input(newline) });
    result(save(
        Path::new(unsafe { input(path) }),
        &bytes,
        (!baseline.is_null()).then(|| unsafe { input(baseline) }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changed_files_are_protected() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("draft");
        let mut doc = save(&p, b"first", None).unwrap();
        doc["path"] = json!(p);
        fs::write(&p, "external").unwrap();
        assert_eq!(
            save(&p, b"mine", doc["baseline"].as_str()).unwrap()["conflict"],
            true
        );
        assert_eq!(fs::read(&p).unwrap(), b"external");
        doc["dirty"] = json!(true);
        refresh(&mut doc);
        assert!(doc["text"].is_null());
        doc["dirty"] = json!(false);
        refresh(&mut doc);
        assert_eq!(doc["text"], "external");
    }
}
