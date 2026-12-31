//! Worker-owned mapped I/O. No borrowed editor or history crosses threads.
use super::*;
use std::ffi::c_void;

enum Receipt {
    Read(ReadFrame),
    Write(WrittenFrame),
}

struct Job {
    source: Pager,
    path: std::path::PathBuf,
    request: i64,
    text: Vec<u16>,
    revision: i32,
    retry_sync: bool,
    result: Option<io::Result<Receipt>>,
}

impl Job {
    fn new(p: &Pager, h: &History, path: &Path, request: i64) -> Self {
        let mut source = Pager {
            offset: p.offset,
            size: p.size,
            original: p.original.clone(),
            stamp: p.stamp,
            frame_id: p.frame_id,
            next_frame_id: p.next_frame_id,
            newline: p.newline,
            newline_known: p.newline_known,
            ..Pager::default()
        };
        let mut text = Vec::new();
        if request == -3 {
            text.clone_from(&h.text);
        } else {
            // Navigation needs frame identities and hashes, never cached undo graphs.
            source.previous.extend(p.previous.last());
            source.forward.extend(p.forward.last());
            for at in [p.offset, p.end()] {
                if let Some(group) = p.zero_order.get(&at) {
                    source.zero_order.insert(at, group.clone());
                }
            }
            for (&id, cached) in &p.pages {
                source.pages.insert(id, CachedFrame {
                    frame: cached.frame, hash: cached.hash.clone(), stamp: cached.stamp,
                    newline: cached.newline.clone(), history: Value::Null,
                });
            }
        }
        Self { source, path: path.to_owned(), request, text, revision: h.revision(), retry_sync: !h.has_saved_revision(), result: None }
    }

    fn run(&self, check: &dyn Fn(bool) -> io::Result<()>) -> io::Result<Receipt> {
        check(false)?;
        if self.request == -3 {
            let written = self.source.write_frame(&self.path, &self.text, check)?;
            if self.retry_sync && written.saved.stamp == written.expected {
                // The previous rename committed but its directory sync failed.
                // Retry durability on the verified inode without rewriting data.
                let parent = self.path.parent().ok_or_else(invalid_context)?;
                if let Some(warning) = large::sync_saved_parent(&self.path, parent) {
                    return Err(io::Error::other(warning));
                }
            }
            Ok(Receipt::Write(written))
        } else {
            self.source.read_frame(&self.path, self.request, None).map(Receipt::Read)
        }
    }

    fn finish(&mut self, p: &mut Pager, h: &mut History) -> io::Result<Value> {
        let receipt = self.result.take().ok_or_else(invalid_context)??;
        if self.source.frame_ref() != p.frame_ref() || self.source.stamp != p.stamp {
            return Err(invalid_context());
        }
        match receipt {
            Receipt::Read(frame) => {
                if self.revision != h.revision() || large::FileStamp::from(&self.path.metadata()?) != frame.stamp {
                    return Err(io::Error::other("Page changed during navigation"));
                }
                p.adopt_read(self.request, h, frame)
            }
            Receipt::Write(written) => {
                let mut result = p.adopt_write(written);
                // A failed directory sync still changes backing ownership. No
                // undo node is known durable until a successful retry.
                let saved = if result.get("warning").is_some() { -1 } else { self.revision };
                result["clean"] = json!(h.mark_written(saved));
                Ok(result)
            }
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn mapped_job_new(p: &Pager, h: &History, path: *const c_char, request: i64) -> *mut Job {
    Box::into_raw(Box::new(Job::new(p, h, Path::new(unsafe { input(path) }), request)))
}

#[unsafe(no_mangle)]
extern "C" fn mapped_job_run(job: &mut Job, ctx: *mut c_void, allow: extern "C" fn(*mut c_void, bool) -> bool) {
    job.result = Some(job.run(&|commit| {
        if allow(ctx, commit) { Ok(()) } else { Err(io::Error::other("Operation canceled")) }
    }));
}

#[unsafe(no_mangle)]
extern "C" fn mapped_job_hit(job: &mut Job, hit: &large::SearchHit) {
    job.result = Some(hit.request(&job.path).and_then(|request| {
        job.request = request;
        job.source.read_frame(&job.path, request, Some(hit)).map(Receipt::Read)
    }));
}

// Borrowed only during detached document preparation. Drop the redundant
// JSON text payload once Qt and the root history own the decoded content.
#[unsafe(no_mangle)]
extern "C" fn mapped_job_text(job: &Job, len: &mut usize) -> *const u8 {
    if let Some(Ok(Receipt::Read(frame))) = &job.result {
        *len = frame.text.len();
        frame.text.as_ptr()
    } else {
        std::ptr::null()
    }
}

#[unsafe(no_mangle)]
extern "C" fn mapped_job_prepared(job: &mut Job) {
    if let Some(Ok(Receipt::Read(frame))) = &mut job.result {
        frame.text = String::new();
    }
}

#[unsafe(no_mangle)]
extern "C" fn mapped_job_finish(job: &mut Job, p: &mut Pager, h: &mut History) -> *mut c_char {
    output(job.finish(p, h).unwrap_or_else(|e| json!({"error":e.to_string()})).to_string())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn mapped_job_free(job: *mut Job) {
    drop(unsafe { Box::from_raw(job) });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn cancel_after_sync_preserves_original_and_removes_staging_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dense");
        let bytes = vec![b'a'; 3 * 1024 * 1024];
        fs::write(&path, &bytes).unwrap();
        let mut pager = Pager::default();
        let mut history = History::new();
        pager.load(&path, 0, &history).unwrap();
        let before = pager.stamp;
        let text = vec![b'b' as u16; large::PAGE];
        assert!(history.record_fixture(&text, -1, 0, text.len()));
        let job = Job::new(&pager, &history, &path, -3);
        let result = job.run(&|commit| {
            if commit {Err(io::Error::other("late cancel"))} else {Ok(())}
        });
        assert!(matches!(result, Err(e) if e.to_string()=="late cancel"));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(Some(large::FileStamp::from(&path.metadata().unwrap())), before);
    }

    #[test]
    fn uncertain_directory_sync_keeps_dirty_until_verified_retry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        fs::write(&path, b"old").unwrap();
        let mut p = Pager::default();
        let mut h = History::new();
        p.load(&path, 0, &h).unwrap();
        assert!(h.record_fixture(&[65], -1, 0, 1));
        let mut job = Job::new(&p, &h, &path, -3);
        let Receipt::Write(mut written) = job.run(&|_| Ok(())).unwrap() else { panic!() };
        written.saved.warning = Some("directory sync failed".into());
        job.result = Some(Ok(Receipt::Write(written)));
        assert_eq!(job.finish(&mut p, &mut h).unwrap()["clean"], false);
        assert!(!h.has_saved_revision());
        let stamp = p.stamp;
        let mut retry = Job::new(&p, &h, &path, -3);
        assert!(retry.retry_sync);
        retry.result = Some(retry.run(&|_| Ok(())));
        assert_eq!(retry.finish(&mut p, &mut h).unwrap()["clean"], true);
        assert_eq!(p.stamp, stamp);
        assert_eq!(fs::read(path).unwrap(), b"A");
    }

    #[test]
    fn replacement_after_page_read_cannot_change_live_history_or_frame() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        fs::write(&path, vec![b'x'; large::PAGE + 20]).unwrap();
        let mut pager = Pager::default();
        let mut history = History::new();
        pager.load(&path, 0, &history).unwrap();
        let before = pager.snapshot();
        let mut job = Job::new(&pager, &history, &path, -2);
        job.result = Some(job.run(&|_| Ok(())));
        fs::write(&path, b"unrelated").unwrap();
        assert!(job.finish(&mut pager, &mut history).is_err());
        assert_eq!(pager.snapshot(), before);
    }
}
