use crate::{encoding, history::History, input, large, output};
use base64::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, ffi::c_char, io, path::Path};

#[derive(Clone, Default)]
pub struct Pager {
    offset: u64,
    size: u64,
    original: Vec<u8>,
    stamp: Option<large::FileStamp>,
    previous: Vec<u64>,
    pages: BTreeMap<u64, Value>,
    newline: Option<&'static str>,
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
impl Pager {
    fn end(&self) -> u64 {
        self.offset + self.original.len() as u64
    }
    fn metadata(&self) -> Value {
        json!({"offset":self.offset,"size":self.size,"end":self.end(),"newline":self.newline})
    }
    fn load(&mut self, path: &Path, request: i64, history: &History) -> io::Result<Value> {
        let at = match request {
            -1 => self
                .previous
                .last()
                .copied()
                .unwrap_or(self.offset.saturating_sub(large::PAGE as u64)),
            -2 => self.end(),
            n => n.max(0) as u64,
        };
        let (offset, size, bytes, stamp) = large::page(path, at)?;
        if !self.original.is_empty() && history.len() > 1 {
            self.pages.insert(
                self.offset,
                json!({"hash":hash(&self.original),"history":history}),
            );
        }
        match request {
            -1 => {
                self.previous.pop();
            }
            -2 => self.previous.push(self.offset),
            _ => self.previous.clear(),
        }
        self.offset = offset;
        self.size = size;
        self.stamp = Some(stamp);
        self.newline = encoding::decode(&bytes)
            .filter(|d| d.encoding == "UTF-8" && d.newline != "Mixed")
            .map(|d| d.newline);
        self.original = bytes;
        let mut result = self.metadata();
        result["text"] = json!(String::from_utf8_lossy(&self.original));
        if let Some(mut cached) = self.pages.remove(&offset)
            && cached["hash"] == hash(&self.original)
        {
            result["history"] = cached["history"].take();
        }
        Ok(result)
    }
    fn save(&mut self, path: &Path, h: &History) -> io::Result<Value> {
        let newline = self
            .newline
            .ok_or_else(|| io::Error::other("Page is read-only"))?;
        let expected = self
            .stamp
            .ok_or_else(|| io::Error::other("File changed on disk"))?;
        let bytes = encoding::encode_utf16(&h.text, "UTF-8", newline);
        let stamp = large::replace_page(path, expected, self.offset, &self.original, &bytes)?;
        let end = self.end();
        let next = self.offset + bytes.len() as u64;
        if next != end {
            self.pages = std::mem::take(&mut self.pages)
                .into_iter()
                .filter_map(|(at, v)| {
                    if at >= end {
                        Some((next.checked_add(at - end)?, v))
                    } else if at < self.offset {
                        Some((at, v))
                    } else {
                        None
                    }
                })
                .collect();
            self.previous.clear();
        }
        self.size = self.size - end + next;
        self.original = bytes;
        self.stamp = Some(stamp);
        Ok(self.metadata())
    }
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
impl Pager {
    pub fn snapshot(&self) -> Value {
        json!({"original":BASE64_STANDARD.encode(&self.original),"pages":self.pages,"offset":self.offset.to_string(),"large":true,"pageStamp":self.stamp})
    }

    fn restore(&mut self, mut v: Value) -> bool {
        self.pages = serde_json::from_value(v["pages"].take()).unwrap_or_default();
        // Older checkpoints have no load-time file identity. Retain their
        // original page-byte check; new dirty checkpoints must also match
        // the file they were actually editing. The UI recovers a mismatch
        // as a scratch buffer rather than applying it to another revision.
        let stamp_matches = v["dirty"] != true
            || v.get("pageStamp").is_none()
            || (self.stamp.is_some()
                && serde_json::from_value::<large::FileStamp>(v["pageStamp"].take()).ok()
                    == self.stamp);
        stamp_matches && v["original"] == BASE64_STANDARD.encode(&self.original)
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

#[cfg(test)]
mod tests {
    use super::*;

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
