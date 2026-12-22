use crate::{encoding, history::History, input, large, output};
use base64::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, ffi::c_char, io, path::Path, time::SystemTime};

#[derive(Default)]
struct Pager {
    offset: u64,
    size: u64,
    original: Vec<u8>,
    modified: Option<SystemTime>,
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
        let modified = path.metadata()?.modified()?;
        let (offset, size, bytes) = large::page(path, at)?;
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
        self.modified = Some(modified);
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
        if Some(path.metadata()?.modified()?) != self.modified {
            return Err(io::Error::other("File changed on disk"));
        }
        let bytes = encoding::encode(&String::from_utf16_lossy(&h.text), "UTF-8", newline);
        large::replace_page(path, self.size, self.offset, &self.original, &bytes)?;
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
        self.modified = path.metadata().and_then(|m| m.modified()).ok();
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
#[unsafe(no_mangle)]
extern "C" fn pager_snapshot(p: &Pager) -> *mut c_char {
    output(json!({"original":BASE64_STANDARD.encode(&p.original),"pages":p.pages,"offset":p.offset.to_string(),"large":true}).to_string())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn pager_restore(p: &mut Pager, data: *const c_char) -> bool {
    let Ok(mut v) = serde_json::from_str::<Value>(unsafe { input(data) }) else {
        return false;
    };
    p.pages = serde_json::from_value(v["pages"].take()).unwrap_or_default();
    v["original"] == BASE64_STANDARD.encode(&p.original)
}
#[unsafe(no_mangle)]
extern "C" fn pager_origin(p: &Pager, h: &History, pos: usize) -> u64 {
    let prefix = String::from_utf16_lossy(&h.text[..pos.min(h.text.len())]);
    p.offset + encoding::encode(&prefix, "UTF-8", p.newline.unwrap_or("LF")).len() as u64
}
