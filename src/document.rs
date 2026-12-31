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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BaselineCheck {
    Match,
    Changed,
    Missing,
}

fn verification_error(path: &Path, operation: &str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!(
        "Cannot {operation} '{}' to verify the saved contents: {error}. Restore access or use Save As to choose a different file.",
        path.display(),
    ))
}

pub(crate) fn verify_baseline(path: &Path, expected: &str, saved_len: Option<u64>) -> io::Result<BaselineCheck> {
    // An invalid recovery receipt is not evidence that the on-disk file
    // changed. Never scan it or offer a blind overwrite based on it.
    if !valid_baseline(expected) || saved_len.is_some_and(|n| n > MAX_EDITOR_SAVE_BYTES) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!(
            "Cannot verify saved contents of '{}'. Saved content fingerprint or size is missing or invalid. Use Save As to choose a different file.",
            path.display(),
        )));
    }
    let (file, meta) = match open_regular(path) {
        Ok(result) => result,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BaselineCheck::Missing),
        Err(e) => return Err(verification_error(path, "open", e)),
    };
    // Retain the existing bounded size-mismatch policy. It must not be
    // confused with a failure to open or read the real file descriptor.
    let limit = saved_len.unwrap_or(LIMIT);
    if meta.len() > limit || saved_len.is_some_and(|n| n != meta.len()) {
        return Ok(BaselineCheck::Changed);
    }
    let mut hash = Sha256::new();
    let count = io::copy(&mut (&file).take(limit.saturating_add(1)), &mut hash)
        .map_err(|e| verification_error(path, "read", e))?;
    // Do not admit an old descriptor after a pathname replacement or a
    // concurrent in-place edit during the fingerprint read.
    let before = crate::large::FileStamp::from(&meta);
    let after = file.metadata().map_err(|e| verification_error(path, "stat", e))?;
    let current = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BaselineCheck::Missing),
        Err(e) => return Err(verification_error(path, "stat", e)),
    };
    if crate::large::FileStamp::from(&after) != before || crate::large::FileStamp::from(&current) != before {
        return Ok(BaselineCheck::Changed);
    }
    if count > limit || saved_len.is_some_and(|n| n != count) {
        return Ok(BaselineCheck::Changed);
    }
    Ok(if format!("{:x}", hash.finalize()) == expected {
        BaselineCheck::Match
    } else {
        BaselineCheck::Changed
    })
}

pub fn save(path: &Path, bytes: &[u8], expected: Option<(&str, Option<u64>)>) -> io::Result<Value> {
    save_checked(path, bytes, expected, None)
}

pub(crate) fn save_checked(
    path: &Path, bytes: &[u8], expected: Option<(&str, Option<u64>)>, destination: Option<&str>,
) -> io::Result<Value> {
    let baseline = format!("{:x}", Sha256::digest(bytes));
    // A dirty history can return to exactly the saved bytes without
    // returning to the saved undo node. Verify that baseline and return
    // the normal save receipt without creating or syncing a temporary file.
    // Do not extend this shortcut to Save As or a confirmed overwrite.
    if let Some((hash, saved_len)) = expected
        && baseline == hash
    {
        return Ok(if verify_baseline(path, hash, saved_len)? == BaselineCheck::Match {
            json!({"baseline":baseline})
        } else {
            json!({"conflict":true})
        });
    }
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
        && verify_baseline(path, hash, saved_len)? != BaselineCheck::Match
    {
        return Ok(json!({"conflict":true}));
    }
    // Save As owns the chosen file identity or the absence of a file.
    // Refuse to replace a concurrent creator or a retargeted symlink.
    if let Some(stamp) = destination {
        match path.symlink_metadata() {
            Ok(meta) if meta.is_file() && serde_json::to_string(&crate::large::FileStamp::from(&meta))? == stamp => {}
            Err(e) if stamp.is_empty() && e.kind() == io::ErrorKind::NotFound => {
                temp.persist_noclobber(path)?;
                fs::File::open(parent)?.sync_all()?;
                return Ok(json!({"baseline":baseline}));
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => return Err(io::Error::other("Save As destination changed. Choose the destination again.")),
        }
    }
    temp.persist(path)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(json!({"baseline":baseline}))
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
                verify_baseline(&fifo, &"0".repeat(64), None).is_err(),
                crate::large::page(&fifo, 0, None).is_err(),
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
    fn baseline_outcomes_do_not_treat_verification_errors_as_changes() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft");
        let original = b"initial";
        fs::write(&path, original).unwrap();
        let baseline = format!("{:x}", Sha256::digest(original));
        let inode = path.metadata().unwrap().ino();
        assert_eq!(verify_baseline(&path, &baseline, None).unwrap(), BaselineCheck::Match);
        assert_eq!(verify_baseline(&path, &baseline, Some(1)).unwrap(), BaselineCheck::Changed);
        assert_eq!(verify_baseline(&path, &"0".repeat(64), None).unwrap(), BaselineCheck::Changed);
        let error = verify_baseline(&path, "invalid", None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("Saved content fingerprint or size"));
        assert!(save(&path, b"mine", Some(("invalid", None))).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(path.metadata().unwrap().ino(), inode);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        fs::remove_file(&path).unwrap();
        assert_eq!(verify_baseline(&path, &baseline, None).unwrap(), BaselineCheck::Missing);
        assert_eq!(save(&path, b"mine", Some((&baseline, None))).unwrap()["conflict"], true);
        assert!(!path.exists());
        fs::create_dir(&path).unwrap();
        let error = verify_baseline(&path, &baseline, None).unwrap_err().to_string();
        assert!(error.contains("Expected a regular file"));
        assert!(error.contains(path.to_str().unwrap()));
    }
    #[test]
    fn byte_identical_dirty_save_preserves_inode_and_timestamp() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft");
        let content = "a😀\r\nz\r\n".as_bytes();
        fs::write(&path, content).unwrap();
        let baseline = format!("{:x}", Sha256::digest(content));
        let before = crate::large::FileStamp::from(&path.metadata().unwrap());
        let result = save(&path, content, Some((&baseline, Some(content.len() as u64)))).unwrap();
        assert_eq!(result["baseline"], baseline);
        assert_eq!(crate::large::FileStamp::from(&path.metadata().unwrap()), before);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        // A dirty return to the saved text is not an overwrite permission.
        assert_eq!(save(&path, content, Some((&baseline, Some(1)))).unwrap()["conflict"], true);
        fs::write(&path, b"external").unwrap();
        let after = path.metadata().unwrap().ino();
        assert_eq!(save(&path, content, Some((&baseline, None))).unwrap()["conflict"], true);
        assert_eq!(path.metadata().unwrap().ino(), after);
        assert_eq!(fs::read(&path).unwrap(), b"external");
        fs::remove_file(&path).unwrap();
        assert_eq!(save(&path, content, Some((&baseline, None))).unwrap()["conflict"], true);
        assert!(!path.exists());
        let fresh = save(&path, content, None).unwrap();
        assert_eq!(fresh["baseline"], baseline);
        let changed = save(&path, b"new", Some((&baseline, None))).unwrap();
        assert_eq!(changed["baseline"], format!("{:x}", Sha256::digest(b"new")));
        assert_eq!(fs::read(&path).unwrap(), b"new");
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
