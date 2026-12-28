use crate::encoding;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

pub(crate) const LIMIT: u64 = 32 * 1024 * 1024;
// QTextDocument positions are signed int UTF-16 units. Even UTF-32 with
// CRLF expansion needs at most eight bytes per unit plus its four-byte BOM.
const MAX_EDITOR_SAVE_BYTES: u64 = 8 * (i32::MAX as u64 - 1) + 4;
pub(crate) fn valid_recovered_saved_len(n: u64) -> bool {
    (LIMIT + 1..=MAX_EDITOR_SAVE_BYTES).contains(&n)
}
fn valid_baseline(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
/// Validate the actual descriptor, not a separate path lookup. O_NONBLOCK
/// lets us reject a FIFO even if nothing has opened its writer end.
pub(crate) fn open_regular(path: &Path) -> io::Result<(File, Metadata)> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("Expected a regular file"));
    }
    Ok((file, meta))
}

pub fn read(path: &Path) -> io::Result<Value> {
    let (f, meta) = open_regular(path)?;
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
        if let Some(fields) = doc.as_object_mut() {
            fields.remove("saved_len");
        }
        return;
    }
    if doc["baseline"] != fresh["baseline"] {
        for key in ["text", "encoding", "newline", "baseline"] {
            doc[key] = fresh[key].take()
        }
        doc["history"] = Value::Null;
        if let Some(fields) = doc.as_object_mut() {
            fields.remove("saved_len");
        }
    }
}
fn fingerprint(path: &Path, saved_len: Option<u64>) -> io::Result<String> {
    let (file, meta) = open_regular(path)?;
    let limit = saved_len.unwrap_or(LIMIT);
    if meta.len() > limit || saved_len.is_some_and(|n| n != meta.len()) {
        return Err(io::Error::other("File size differs from baseline"));
    }
    let mut hash = Sha256::new();
    let count = io::copy(&mut file.take(limit.saturating_add(1)), &mut hash)?;
    if count > limit || saved_len.is_some_and(|n| n != count) {
        return Err(io::Error::other("File size differs from baseline"));
    }
    Ok(format!("{:x}", hash.finalize()))
}

pub(crate) fn matches_baseline(path: &Path, expected: &str, saved_len: Option<u64>) -> bool {
    // Recovery metadata cannot trigger a scan for a malformed fingerprint
    // or a length beyond the editor's maximum representable document.
    valid_baseline(expected)
        && saved_len.is_none_or(|n| n <= MAX_EDITOR_SAVE_BYTES)
        && fingerprint(path, saved_len).ok().as_deref() == Some(expected)
}

pub fn save(path: &Path, bytes: &[u8], expected: Option<(&str, Option<u64>)>) -> io::Result<Value> {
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
    if let Some((hash, saved_len)) = expected
        && !matches_baseline(path, hash, saved_len)
    {
        return Ok(json!({"conflict":true}));
    }
    temp.persist(path)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(json!({"baseline":format!("{:x}",Sha256::digest(bytes))}))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn special_file_open_and_fingerprint_do_not_wait_for_a_writer() {
        use std::{ffi::CString, os::unix::ffi::OsStrExt, sync::mpsc, time::Duration};
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("no-writer");
        let path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: valid nul-terminated path in a private temporary directory.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        let (done, result) = mpsc::channel();
        std::thread::spawn(move || {
            let rejected = [
                read(&fifo).is_err(),
                fingerprint(&fifo, None).is_err(),
                crate::large::page(&fifo, 0).is_err(),
                crate::large::search(&fifo, b"needle", 0, false, |_, _| true).is_err(),
                crate::large::replace_page(&fifo, (&fifo.metadata().unwrap()).into(), 0, b"", b"x").is_err(),
            ];
            done.send(rejected).unwrap();
        });
        assert_eq!(
            result.recv_timeout(Duration::from_secs(1)).unwrap(),
            [true; 5]
        );
    }

    #[test]
    fn changed_files_are_protected() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("draft");
        let mut doc = save(&p, b"first", None).unwrap();
        doc["path"] = json!(p);
        fs::write(&p, "external").unwrap();
        assert_eq!(
            save(&p, b"mine", doc["baseline"].as_str().map(|hash| (hash, None))).unwrap()["conflict"],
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
