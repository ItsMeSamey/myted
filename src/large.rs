use std::{
    fs::{File, Metadata},
    io::{self, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::Path,
};
pub const PAGE: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct FileStamp {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}
impl From<&Metadata> for FileStamp {
    fn from(meta: &Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            len: meta.len(),
            mtime: (meta.mtime(), meta.mtime_nsec()),
            ctime: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

// A page is owned by the editor. Read directly into that allocation so
// concurrent truncation returns an I/O error without a file-backed mapping.
fn read_window(f: &File, offset: u64, out: &mut [u8]) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    f.read_exact_at(out, offset)
}

pub(crate) fn page(
    path: &Path, offset: u64, before: Option<(FileStamp, u64)>,
) -> io::Result<(u64, u64, Vec<u8>, FileStamp)> {
    let (f, meta) = crate::document::open_regular(path)?;
    let stamp = FileStamp::from(&meta);
    let size = meta.len();
    if size == 0 {
        if FileStamp::from(&f.metadata()?) != stamp || FileStamp::from(&path.metadata()?) != stamp {
            return Err(io::Error::other("File changed while reading page"));
        }
        return Ok((0, 0, vec![], stamp));
    }
    let offset = offset.min(size - 1);
    let start = offset.saturating_sub(3);
    // A predecessor ends exactly where the current frame begins. That
    // boundary is trustworthy only on the same backing-file revision.
    let stop = before.filter(|&(owner, end)| owner == stamp && offset < end)
        .map_or(size, |(_, end)| end.min(size));
    let mut bytes = vec![0; (stop - start).min(PAGE as u64 + 6) as usize];
    read_window(&f, start, &mut bytes)?;
    if FileStamp::from(&f.metadata()?) != stamp || FileStamp::from(&path.metadata()?) != stamp {
        return Err(io::Error::other("File changed while reading page"));
    }
    let mut a = (offset - start) as usize;
    let mut b = (a + PAGE).min(bytes.len());
    while a > 0 && bytes[a] & 0xc0 == 0x80 {
        a -= 1;
    }
    while b < bytes.len() && bytes[b] & 0xc0 == 0x80 {
        b += 1;
    }
    // A CRLF pair must never straddle two independently editable pages.
    if a > 0 && bytes[a] == 10 && bytes[a - 1] == 13 {
        a -= 1
    }
    if b < bytes.len() && bytes[b] == 10 && bytes[b - 1] == 13 {
        b += 1
    }
    if a != 0 {
        bytes.copy_within(a..b, 0);
    }
    bytes.truncate(b - a);
    Ok((start + a as u64, size, bytes, stamp))
}
// The current visual page can begin/end inside a logical line. Resolve only
// the requested missing context from its exact absolute backing-file span.
// Never infer logical EOF from a page boundary, nor read a whole large file.
pub(crate) const MAX_LINEWISE_FRAME_BYTES: usize = 8 * 1024 * 1024;
const LINE_SCAN_CHUNK: usize = 64 * 1024;

pub(crate) struct LineContext {
    pub(crate) start: u64,
    pub(crate) end: u64,
    pub(crate) prefix: Vec<u8>,
    pub(crate) suffix: Vec<u8>,
}

fn line_limit() -> io::Error {
    io::Error::other("Logical line exceeds the safe mapped clipboard size")
}
fn changed() -> io::Error {
    io::Error::other("File changed on disk")
}

fn verify_file(path: &Path, file: &File, expected: FileStamp) -> io::Result<()> {
    if FileStamp::from(&file.metadata()?) != expected
        || FileStamp::from(&path.metadata()?) != expected
    {
        return Err(changed());
    }
    Ok(())
}

fn boundary_error() -> io::Error {
    io::Error::other("Mapped frame boundary splits a UTF-8 scalar or CRLF separator")
}
fn byte_at(file: &File, at: u64, size: u64) -> io::Result<Option<u8>> {
    use std::os::unix::fs::FileExt;
    if at >= size { return Ok(None); }
    let mut byte=[0];
    file.read_exact_at(&mut byte,at)?;
    Ok(Some(byte[0]))
}
fn previous_byte(file:&File,at:u64,size:u64)->io::Result<Option<u8>> {
    if at==0 {Ok(None)} else {byte_at(file,at-1,size)}
}
fn check_boundary(file:&File,at:u64,size:u64)->io::Result<()> {
    if at>size { return Err(io::ErrorKind::InvalidInput.into()); }
    if at>0 && at<size {
        let before=previous_byte(file,at,size)?;
        let after=byte_at(file,at,size)?;
        if after.is_some_and(|b| b&0xc0==0x80)
            || (before==Some(b'\r') && after==Some(b'\n'))
        {
            return Err(boundary_error());
        }
    }
    Ok(())
}

pub(crate) fn adjacent_line_styles(
    path:&Path, expected:FileStamp, span:std::ops::Range<u64>,
)->io::Result<(Option<&'static str>,Option<&'static str>)> {
    let (file,meta)=crate::document::open_regular(path)?;
    if FileStamp::from(&meta)!=expected {return Err(changed());}
    if span.start>span.end {return Err(io::ErrorKind::InvalidInput.into());}
    check_boundary(&file,span.start,expected.len)?;
    check_boundary(&file,span.end,expected.len)?;
    let left=match previous_byte(&file,span.start,expected.len)? {
        Some(b'\r')=>Some("CR"),
        Some(b'\n')=>Some(if span.start>=2 && byte_at(&file,span.start-2,expected.len)?==Some(b'\r') {"CRLF"} else {"LF"}),
        _=>None,
    };
    let right=match byte_at(&file,span.end,expected.len)? {
        Some(b'\r')=>Some(if byte_at(&file,span.end+1,expected.len)?==Some(b'\n') {"CRLF"} else {"CR"}),
        Some(b'\n')=>Some("LF"),
        _=>None,
    };
    verify_file(path,&file,expected)?;
    Ok((left,right))
}

// Include the previous complete separator, not the previous line. If the
// selected logical suffix reaches true EOF, Cut may need to remove this
// separator too. CRLF is one separator even across scan-chunk boundaries.
fn line_prefix_start(file: &File, at: u64, limit: u64) -> io::Result<u64> {
    use std::os::unix::fs::FileExt;
    let floor = at.saturating_sub(limit);
    let mut pos = at;
    let mut buf = vec![0; LINE_SCAN_CHUNK.min(limit as usize)];
    while pos > floor {
        let start = pos.saturating_sub(buf.len() as u64).max(floor);
        let n = (pos - start) as usize;
        file.read_exact_at(&mut buf[..n], start)?;
        if let Some(i) = memchr::memrchr2(b'\r', b'\n', &buf[..n]) {
            let mut sep = start + i as u64;
            if buf[i] == b'\n' && sep != 0 {
                let prev = if i != 0 { buf[i - 1] } else {
                    let mut byte = [0];
                    file.read_exact_at(&mut byte, sep - 1)?;
                    byte[0]
                };
                if prev == b'\r' { sep -= 1; }
            }
            if sep < floor { return Err(line_limit()); }
            return Ok(sep);
        }
        pos = start;
    }
    if floor == 0 { Ok(0) } else { Err(line_limit()) }
}

fn line_suffix_end(file: &File, at: u64, size: u64, limit: u64) -> io::Result<u64> {
    use std::os::unix::fs::FileExt;
    let ceiling = at.saturating_add(limit).min(size);
    let mut pos = at;
    let mut buf = vec![0; LINE_SCAN_CHUNK.min(limit as usize)];
    while pos < ceiling {
        let n = (ceiling - pos).min(buf.len() as u64) as usize;
        file.read_exact_at(&mut buf[..n], pos)?;
        if let Some(i) = memchr::memchr2(b'\r', b'\n', &buf[..n]) {
            let mut end = pos + i as u64 + 1;
            if buf[i] == b'\r' && end < size {
                let next = if i + 1 < n { buf[i + 1] } else {
                    let mut byte = [0];
                    file.read_exact_at(&mut byte, end)?;
                    byte[0]
                };
                if next == b'\n' { end += 1; }
            }
            if end > ceiling { return Err(line_limit()); }
            return Ok(end);
        }
        pos += n as u64;
    }
    if ceiling == size { Ok(size) } else { Err(line_limit()) }
}

pub(crate) fn line_context(
    path: &Path, expected: FileStamp, span: std::ops::Range<u64>,
    left: bool, right: bool, limit: usize,
) -> io::Result<LineContext> {
    use std::os::unix::fs::FileExt;
    if span.start > span.end || span.end > expected.len
        || limit > MAX_LINEWISE_FRAME_BYTES
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let (file, meta) = crate::document::open_regular(path)?;
    if FileStamp::from(&meta) != expected { return Err(changed()); }
    check_boundary(&file,span.start,expected.len)?;
    check_boundary(&file,span.end,expected.len)?;
    let start = if left {
        line_prefix_start(&file, span.start, limit as u64)?
    } else { span.start };
    let remain = (limit as u64).checked_sub(span.start - start).ok_or_else(line_limit)?;
    let end = if right {
        line_suffix_end(&file, span.end, expected.len, remain)?
    } else { span.end };
    let mut prefix = vec![0; (span.start - start) as usize];
    let mut suffix = vec![0; (end - span.end) as usize];
    file.read_exact_at(&mut prefix, start)?;
    file.read_exact_at(&mut suffix, span.end)?;
    verify_file(path, &file, expected)?;
    Ok(LineContext { start, end, prefix, suffix })
}

// Reopening an expanded frame must use its exact saved byte range; a new
// fixed-size visual page could silently omit the owned logical-line context.
pub(crate) fn exact_frame(
    path: &Path, offset: u64, len: usize, expected: Option<FileStamp>,
) -> io::Result<(u64, u64, Vec<u8>, FileStamp)> {
    use std::os::unix::fs::FileExt;
    if len > MAX_LINEWISE_FRAME_BYTES + PAGE + 6 {
        return Err(line_limit());
    }
    let (file, meta) = crate::document::open_regular(path)?;
    let stamp = FileStamp::from(&meta);
    if expected.is_some_and(|e| e != stamp)
        || offset.checked_add(len as u64).is_none_or(|end| end > stamp.len)
    {
        return Err(changed());
    }
    check_boundary(&file,offset,stamp.len)?;
    check_boundary(&file,offset+len as u64,stamp.len)?;
    let mut bytes = vec![0; len];
    file.read_exact_at(&mut bytes, offset)?;
    verify_file(path, &file, stamp)?;
    Ok((offset, stamp.len, bytes, stamp))
}

// Bounded buffered reads avoid SIGBUS when another process truncates a mapped file.
pub fn search(
    path: &Path,
    needle: &[u8],
    origin: u64,
    backwards: bool,
    progress: impl FnMut(u64, u64) -> bool,
) -> io::Result<Option<u64>> {
    search_with_stamp(path, needle, origin, backwards, progress)
        .map(|hit| hit.map(|(offset, _)| offset))
}

// Keep the verified file identity and byte extent attached to the result
// until the pager admits the exact same backing revision.
pub(crate) struct SearchHit {
    path: std::path::PathBuf,
    offset: u64,
    len: usize,
    stamp: FileStamp,
}

impl SearchHit {
    pub(crate) fn request(&self, path: &Path) -> io::Result<i64> {
        if self.path != path { return Err(changed()); }
        i64::try_from(self.offset).map_err(|_| io::ErrorKind::InvalidInput.into())
    }

    pub(crate) fn fits(&self, offset: u64, len: usize) -> bool {
        offset <= self.offset
            && self.offset.checked_add(self.len as u64).zip(offset.checked_add(len as u64))
                .is_some_and(|(hit_end, frame_end)| hit_end <= frame_end)
    }

    pub(crate) fn admit(
        &self, path: &Path, offset: u64, len: usize, stamp: FileStamp,
    ) -> io::Result<std::ops::Range<usize>> {
        self.request(path)?;
        if stamp != self.stamp || !self.fits(offset, len) { return Err(changed()); }
        let start = usize::try_from(self.offset - offset).map_err(|_| changed())?;
        Ok(start..start + self.len)
    }
}

pub(crate) fn search_owned(
    path: &Path, needle: &[u8], origin: u64, backwards: bool,
    progress: impl FnMut(u64, u64) -> bool,
) -> io::Result<Option<SearchHit>> {
    // The consumer selects UTF-16 text, not partial malformed UTF-8 bytes.
    if std::str::from_utf8(needle).is_err() { return Err(io::ErrorKind::InvalidInput.into()); }
    search_with_stamp(path, needle, origin, backwards, progress).map(|hit| {
        hit.map(|(offset, stamp)| SearchHit { path: path.to_owned(), offset, len: needle.len(), stamp })
    })
}

fn search_with_stamp(
    path: &Path, needle: &[u8], origin: u64, backwards: bool,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> io::Result<Option<(u64, FileStamp)>> {
    let (f, meta) = crate::document::open_regular(path)?;
    let stamp = FileStamp::from(&meta);
    let size = stamp.len;
    let origin = origin.min(size);
    if needle.is_empty() || needle.len() > PAGE {
        return Ok(None);
    }
    // Search one visual page at a time for ordinary queries. Bound
    // overlap reads to 1/32 of the window even for a page-sized needle.
    // All window sizes divide the existing progress/cancellation interval.
    const REPORT: u64 = 8 * 1024 * 1024;
    let overlap = (needle.len() - 1) as u64;
    let chunk = (PAGE as u64).max((overlap * 32).next_power_of_two());
    let mut buf = vec![0; size.min(chunk + overlap) as usize];
    let finder = memchr::memmem::Finder::new(needle);
    let reverse = memchr::memmem::FinderRev::new(needle);
    let ranges = if backwards {
        [(0, origin), (origin, size)]
    } else {
        [(origin, size), (0, origin)]
    };
    let mut done = 0;
    for (lo, hi) in ranges {
        let mut at = if backwards { hi } else { lo };
        while if backwards { at > lo } else { at < hi } {
            let (start, end) = if backwards {
                (at.saturating_sub(chunk).max(lo), at)
            } else {
                (at, (at + chunk).min(hi))
            };
            let len = (size - start).min(end - start + overlap) as usize;
            read_window(&f, start, &mut buf[..len])?;
            let found = if backwards {
                reverse.rfind(&buf[..len])
            } else {
                finder.find(&buf[..len])
            };
            if let Some(i) = found {
                if start + (i as u64) < end {
                    // The progress callback can process application events,
                    // including an external rewrite or pathname replacement.
                    // Do not return an offset from an old file revision.
                    verify_file(path, &f, stamp)?;
                    return Ok(Some((start + i as u64, stamp)));
                }
            }
            done += end - start;
            // Preserve the original callback positions on each side of
            // the wrap point. The callback may run arbitrary UI events.
            let covered = if backwards { hi - start } else { end - lo };
            if (covered == hi - lo || covered % REPORT == 0) && !progress(done, size) {
                return Ok(None);
            }
            at = if backwards { start } else { end };
        }
    }
    verify_file(path, &f, stamp)?;
    Ok(None)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn line_context_keeps_crlf_across_scan_chunks_and_budget_boundary() {
        use std::os::unix::fs::FileExt;
        let file=tempfile::NamedTempFile::new().unwrap();
        let f=file.as_file();
        let at=(LINE_SCAN_CHUNK+8) as u64;
        let end=at+10;
        let size=end+LINE_SCAN_CHUNK as u64+16;
        f.set_len(size).unwrap();
        f.write_all_at(b"\r\n",at-LINE_SCAN_CHUNK as u64-1).unwrap();
        f.write_all_at(b"\r\n",end+LINE_SCAN_CHUNK as u64-1).unwrap();
        let stamp=FileStamp::from(&f.metadata().unwrap());
        assert!(line_context(file.path(),stamp,at..end,true,false,LINE_SCAN_CHUNK).is_err());
        assert!(line_context(file.path(),stamp,at..end,false,true,LINE_SCAN_CHUNK).is_err());
        let both=line_context(file.path(),stamp,at..end,true,true,2*(LINE_SCAN_CHUNK+1)).unwrap();
        assert_eq!(both.start,at-LINE_SCAN_CHUNK as u64-1);
        assert_eq!(both.end,end+LINE_SCAN_CHUNK as u64+1);
        assert_eq!(&both.prefix[..2],b"\r\n");
        assert_eq!(&both.suffix[both.suffix.len()-2..],b"\r\n");
    }

    #[test]
    fn exact_frame_rejects_scalar_and_crlf_seams() {
        let dir=tempfile::tempdir().unwrap();let path=dir.path().join("seams");
        std::fs::write(&path,"a\r\n😀z").unwrap();
        assert!(exact_frame(&path,2,1,None).is_err());
        assert!(exact_frame(&path,0,2,None).is_err());
        assert!(exact_frame(&path,4,1,None).is_err());
        assert!(exact_frame(&path,3,2,None).is_err());
        assert!(exact_frame(&path,3,4,None).is_ok());
        let stamp=FileStamp::from(&path.metadata().unwrap());
        let path2=dir.path().join("delete");
        std::fs::write(&path2,b"\rx\n").unwrap();
        let stamp2=FileStamp::from(&path2.metadata().unwrap());
        assert!(replace_page(&path2,stamp2,1,b"x",b"").is_err());
        assert_eq!(std::fs::read(&path2).unwrap(),b"\rx\n");
        let _=stamp;
    }

    #[test]
    fn split_crlf_and_utf8() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        use std::io::Write;
        file.write_all(&vec![b'a'; PAGE - 1]).unwrap();
        file.write_all("\r\n😀b".as_bytes()).unwrap();
        let (_, _, bytes, _) = page(file.path(), 0, None).unwrap();
        assert_eq!(&bytes[PAGE - 1..], b"\r\n");
        let (at, _, rest, _) = page(file.path(), PAGE as u64 + 2, None).unwrap();
        assert_eq!(at, PAGE as u64 + 1);
        assert_eq!(rest, "😀b".as_bytes());
    }
    #[test]
    fn truncated_window_is_a_read_error() {
        let f = tempfile::tempfile().unwrap();
        f.set_len(PAGE as u64).unwrap();
        f.set_len(16).unwrap();
        assert_eq!(read_window(&f, 0, &mut [0; 32]).unwrap_err().kind(),
                   io::ErrorKind::UnexpectedEof);
    }
    #[test]
    fn boundary() {
        let p = std::env::temp_dir().join(format!("myted-large-{}", std::process::id()));
        let mut b = vec![b'a'; 8 * 1024 * 1024 + 32];
        let at = 8 * 1024 * 1024 - 2;
        b[at..at + 4].copy_from_slice(b"test");
        std::fs::write(&p, &b).unwrap();
        assert_eq!(
            search(&p, b"test", 0, false, |_, _| true).unwrap(),
            Some(at as u64)
        );
        assert_eq!(
            search(&p, b"test", b.len() as u64, true, |_, _| true).unwrap(),
            Some(at as u64)
        );
        std::fs::remove_file(p).unwrap();
    }
}

// Copy a range without allocating disk blocks for zero-filled chunks.
const COPY_CHUNK: usize = 1024 * 1024;

// A filesystem can decline extent queries. Resume buffered copying at
// the same logical offset in that case, even after a successful seek.
fn copy_range(source: &File, target: &mut File, range: std::ops::Range<u64>,
              mut sparse: bool, buf: &mut [u8], check: &dyn Fn(bool) -> io::Result<()>) -> io::Result<()> {
    use rustix::fs::{seek, SeekFrom::{Data, Hole}};
    use std::io::Write;
    let mut at = range.start;
    while at < range.end {
        let mut stop = range.end;
        if sparse {
            let data = match seek(source, Data(at)) {
                Ok(pos) if pos >= at => pos.min(stop),
                Err(rustix::io::Errno::NXIO) if source.metadata()?.len() >= stop => stop,
                _ => { sparse = false; at }
            };
            if data > at {
                target.seek(SeekFrom::Current((data - at) as i64))?;
                at = data;
                if at == stop { break; }
            }
            if sparse {
                match seek(source, Hole(at)) {
                    Ok(pos) if pos > at => stop = stop.min(pos),
                    _ => sparse = false,
                }
            }
        }
        while at < stop {
            check(false)?;
            let n = (stop - at).min(buf.len() as u64) as usize;
            read_window(source, at, &mut buf[..n])?;
            if buf[..n].iter().all(|&b| b == 0) {
                target.seek(SeekFrom::Current(n as i64))?;
            } else {
                target.write_all(&buf[..n])?;
            }
            at += n as u64;
        }
    }
    Ok(())
}
pub(crate) struct PageSave {
    pub(crate) stamp: FileStamp,
    pub(crate) warning: Option<String>,
}

fn mapped_save_error(path: &Path, operation: &str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!(
        "Cannot {operation} mapped file '{}': {error}", path.display()
    ))
}

pub(crate) fn sync_saved_parent(path: &Path, parent: &Path) -> Option<String> {
    let (operation, error) = match File::open(parent) {
        Err(e) => ("open", e),
        Ok(dir) => ("sync", dir.sync_all().err()?),
    };
    Some(format!(
        "Saved '{}', but cannot {operation} its containing directory '{}': {error}. The replacement is committed; crash durability could not be confirmed.",
        path.display(), parent.display()
    ))
}

#[cfg(test)]
pub(crate) fn replace_page(
    path: &Path,
    expected: FileStamp,
    offset: u64,
    original: &[u8],
    replacement: &[u8],
) -> io::Result<PageSave> {
    replace_page_checked(path, expected, offset, original, replacement, &|_| Ok(()))
}

pub(crate) fn replace_page_checked(
    path: &Path, expected: FileStamp, offset: u64, original: &[u8], replacement: &[u8],
    check: &dyn Fn(bool) -> io::Result<()>,
) -> io::Result<PageSave> {
    check(false)?;
    use std::io::Write;
    let changed = || io::Error::other(format!("Mapped file changed on disk: '{}'", path.display()));
    let context = |operation, error| mapped_save_error(path, operation, error);
    let (source, baseline) = crate::document::open_regular(path)
        .map_err(|e| context("open the original", e))?;
    if FileStamp::from(&baseline) != expected {
        return Err(changed());
    }
    let size = expected.len;
    let end = offset
        .checked_add(original.len() as u64)
        .filter(|&e| e <= size)
        .ok_or_else(changed)?;
    let mut buf = vec![0; original.len().min(COPY_CHUNK)];
    for (index, chunk) in original.chunks(COPY_CHUNK).enumerate() {
        read_window(&source, offset + (index * COPY_CHUNK) as u64, &mut buf[..chunk.len()])
            .map_err(|e| context("read the original page in", e))?;
        if &buf[..chunk.len()] != chunk {
            return Err(changed());
        }
    }
    check_boundary(&source,offset,size).map_err(|e| context("verify the beginning boundary of", e))?;
    check_boundary(&source,end,size).map_err(|e| context("verify the ending boundary of", e))?;
    if std::str::from_utf8(replacement).is_err() {
        return Err(context("encode the replacement page in", boundary_error()));
    }
    // No changed bytes, but the exact frame and backing identity were
    // still verified. Never copy the rest of a mapped file for this save.
    if original == replacement {
        verify_file(path, &source, expected).map_err(|e| context("verify the unchanged original", e))?;
        check(true)?;
        return Ok(PageSave { stamp: expected, warning: None });
    }
    let before=previous_byte(&source,offset,size).map_err(|e| context("read the preceding byte of", e))?;
    let after=byte_at(&source,end,size).map_err(|e| context("read the following byte of", e))?;
    let first=replacement.first().copied().or(after);
    let last=replacement.last().copied().or(before);
    // Two independently represented separators must not silently fuse
    // across a page splice. This can only happen with a mixed adjacent
    // newline convention; refuse before creating/writing a temporary file.
    if (before==Some(b'\r') && first==Some(b'\n'))
        || (last==Some(b'\r') && after==Some(b'\n'))
    {
        return Err(io::Error::other(format!(
            "Mapped save would merge mixed line separators across a page boundary in '{}'", path.display()
        )));
    }
    let parent = path.parent().ok_or_else(changed)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| context("create a temporary replacement for", e))?;
    let sparse = baseline.blocks().saturating_mul(512) < size;
    buf.resize(offset.max(size - end).min(COPY_CHUNK as u64) as usize, 0);
    copy_range(&source, tmp.as_file_mut(), 0..offset, sparse, &mut buf, check)
        .map_err(|e| context("copy the unchanged prefix of", e))?;
    tmp.write_all(replacement).map_err(|e| context("write the replacement page of", e))?;
    copy_range(&source, tmp.as_file_mut(), end..size, sparse, &mut buf, check)
        .map_err(|e| context("copy the unchanged suffix of", e))?;
    let final_len = size
        .checked_sub(original.len() as u64)
        .and_then(|n| n.checked_add(replacement.len() as u64))
        .ok_or_else(changed)?;
    tmp.as_file().set_len(final_len).map_err(|e| context("set the replacement size of", e))?;
    tmp.as_file().set_permissions(baseline.permissions())
        .map_err(|e| context("preserve the permissions of", e))?;
    check(false)?;
    tmp.as_file().sync_all().map_err(|e| context("sync the temporary replacement for", e))?;
    let current = std::fs::metadata(path).map_err(|e| context("recheck the original before replacing", e))?;
    if FileStamp::from(&current) != expected {
        return Err(changed());
    }
    // Cancellation and commit compete for one irreversible transition.
    check(true)?;
    let saved = tmp.persist(path).map_err(|e| context("commit the replacement of", e.error))?;
    // Rename already succeeded. A directory-sync failure is a durability
    // warning, not an uncommitted write: the pager must adopt the new stamp.
    let warning = sync_saved_parent(path, parent);
    // Read the inode we actually installed rather than a fresh pathname
    // lookup, which could already point at another writer's replacement.
    let meta = saved.metadata().map_err(|e| io::Error::new(e.kind(), format!(
        "Replacement committed to '{}', but cannot inspect the saved inode: {e}. Reopen the file before further mapped edits.{}",
        path.display(), warning.as_ref().map(|w| format!(" {w}")).unwrap_or_default(),
    )))?;
    Ok(PageSave { stamp: FileStamp::from(&meta), warning })
}

#[cfg(test)]
mod replace_tests {
    use super::*;
    #[test]
    fn sparse_and_buffered_splices_preserve_unaligned_ranges_and_detect_short_reads() {
        use std::os::unix::fs::FileExt;
        let source = tempfile::tempfile().unwrap();
        source.set_len(65536).unwrap();
        source.write_all_at(b"before", 4093).unwrap();
        source.write_all_at(b"after", 49154).unwrap();
        let mut bytes = vec![0; 65536];
        read_window(&source, 0, &mut bytes).unwrap();
        for sparse in [false, true] {
            for range in [1..65535, 4094..49155, 10000..30000, 49157..65536] {
                let mut out = tempfile::tempfile().unwrap();
                out.seek(SeekFrom::Start(7)).unwrap();
                copy_range(&source, &mut out, range.clone(), sparse, &mut [0; 509], &|_| Ok(())).unwrap();
                let len = range.end - range.start;
                assert_eq!(out.stream_position().unwrap(), len + 7);
                out.set_len(len + 7).unwrap();
                let mut observed = vec![0; len as usize];
                read_window(&out, 7, &mut observed).unwrap();
                assert_eq!(observed, &bytes[range.start as usize..range.end as usize]);
            }
            let mut out = tempfile::tempfile().unwrap();
            let err = copy_range(&source, &mut out, 65535..65537, sparse, &mut [0; 8], &|_| Ok(())).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        }
    }

    #[test]
    fn identical_mapped_replacement_preserves_backing_and_refuses_stale_owner() {
        use std::os::unix::fs::FileExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mapped");
        let file = std::fs::File::create(&path).unwrap();
        let size = 33 * 1024 * 1024;
        file.set_len(size).unwrap();
        let at = PAGE as u64;
        let content = "a😀\r\nz".as_bytes();
        file.write_all_at(content, at).unwrap();
        let stamp = FileStamp::from(&path.metadata().unwrap());
        let kept = replace_page(&path, stamp, at, content, content).unwrap();
        assert_eq!(kept.stamp, stamp); assert!(kept.warning.is_none());
        assert_eq!(FileStamp::from(&path.metadata().unwrap()), stamp);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(replace_page(&path, stamp, at, b"wrong", b"wrong").is_err());
        // Empty admitted frames also preserve their identity.
        let empty = replace_page(&path, stamp, at, b"", b"").unwrap();
        assert_eq!(empty.stamp, stamp); assert!(empty.warning.is_none());
        file.write_all_at(b"X", 0).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(12345)).unwrap();
        let next = FileStamp::from(&path.metadata().unwrap());
        assert_ne!(next, stamp);
        assert!(replace_page(&path, stamp, at, content, content).is_err());
        assert_eq!(FileStamp::from(&path.metadata().unwrap()), next);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        let saved = replace_page(&path, next, at, content, b"changed").unwrap();
        assert_ne!(saved.stamp, next); assert!(saved.warning.is_none());
        let mut got = [0; 7];
        std::fs::File::open(&path).unwrap().read_exact_at(&mut got, at).unwrap();
        assert_eq!(&got, b"changed");
    }

    #[test]
    fn mapped_save_errors_distinguish_precommit_and_postcommit_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("report.txt");
        std::fs::write(&path,b"first").unwrap();
        let stamp=FileStamp::from(&path.metadata().unwrap());
        if unsafe { libc::geteuid() } == 0 {
            // Root bypasses the Unix mode fixture, so exercise these
            // actual permission transitions as the ordinary build user.
            return;
        }
        std::fs::set_permissions(&path,std::fs::Permissions::from_mode(0)).unwrap();
        let result=replace_page(&path,stamp,0,b"first",b"second");
        std::fs::set_permissions(&path,std::fs::Permissions::from_mode(0o600)).unwrap();
        let err=result.err().expect("unreadable original must fail");
        assert_eq!(err.kind(),io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("open the original"));
        assert!(err.to_string().contains(path.to_str().unwrap()));
        assert!(err.to_string().contains("Permission denied (os error 13)"));
        assert_eq!(std::fs::read(&path).unwrap(),b"first");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(),1);
        let stamp=FileStamp::from(&path.metadata().unwrap());
        // Write+execute permit the temp create/rename but not opening the
        // directory for fsync. This is a real postcommit EACCES, not a
        // fabricated test-hook failure.
        std::fs::set_permissions(dir.path(),std::fs::Permissions::from_mode(0o300)).unwrap();
        let result=replace_page(&path,stamp,0,b"first",b"second");
        std::fs::set_permissions(dir.path(),std::fs::Permissions::from_mode(0o700)).unwrap();
        let saved=result.unwrap();
        assert_eq!(saved.stamp,FileStamp::from(&path.metadata().unwrap()));
        assert_ne!(saved.stamp,stamp);
        assert_eq!(std::fs::read(&path).unwrap(),b"second");
        let warning=saved.warning.expect("directory sync admission must warn");
        assert!(warning.contains("replacement is committed"));
        assert!(warning.contains("cannot open its containing directory"));
        assert!(warning.contains(dir.path().to_str().unwrap()));
        assert!(warning.contains("Permission denied (os error 13)"));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(),1);
    }

    #[test]
    fn replace_and_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("file");
        std::fs::write(&p, b"abc123xyz").unwrap();
        let stamp = FileStamp::from(&p.metadata().unwrap());
        assert!(replace_page(&p, stamp, 3, b"wrong", b"new").is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"abc123xyz");
        replace_page(&p, stamp, 3, b"123", b"longer").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"abclongerxyz");
    }
}

#[cfg(test)]
mod search_stability_tests {
    use crate::large;
    use std::{fs, io, os::unix::{fs::FileExt, fs::MetadataExt}};
    const CHUNK: u64 = 8 * 1024 * 1024;
    const SIZE: u64 = CHUNK + 4096;
    const AT: u64 = CHUNK + 128;
    const NEEDLE: &[u8] = b"myted-owned-match";
    fn changed(e: io::Result<Option<u64>>) {
        assert!(matches!(e, Err(ref e) if e.to_string() == "File changed on disk"), "stale search must fail: {e:?}");
    }
    fn file(dir: &tempfile::TempDir, name: &str, with_match: bool) -> (std::path::PathBuf, fs::File) {
        let path=dir.path().join(name);
        let f=fs::OpenOptions::new().create_new(true).read(true).write(true).open(&path).unwrap();
        f.set_len(SIZE).unwrap();
        if with_match { f.write_all_at(NEEDLE, AT).unwrap(); }
        (path,f)
    }
    #[test]
    fn search_windows_preserve_crossing_matches_and_wrap_progress() {
        let dir = tempfile::tempdir().unwrap();
        let page = large::PAGE as u64;
        for (i, needle) in ["😀\r\n漢".as_bytes(), &vec![b'x'; 8194][..]].into_iter().enumerate() {
            let (path, f) = file(&dir, &format!("seam-{i}"), false);
            let seam = page << i;
            let first = seam - 2;
            let last = SIZE - seam - 2;
            f.write_all_at(needle, first).unwrap();
            f.write_all_at(needle, last).unwrap();
            for (origin, backwards, expected) in [
                (0, false, first), (SIZE, true, last),
                (first + 1, false, last), (last, true, first),
                (last + 1, false, first), (first, true, last),
            ] {
                assert_eq!(large::search(&path, needle, origin, backwards, |_, _| true).unwrap(),
                           Some(expected));
            }
        }
        let (path, _) = file(&dir, "progress", false);
        for (origin, backwards) in [(123, false), (SIZE - 123, true)] {
            let mut positions = Vec::new();
            let result = large::search(&path, b"absent", origin, backwards, |done, total| {
                assert_eq!(total, SIZE);
                positions.push(done);
                true
            }).unwrap();
            assert_eq!(result, None);
            assert_eq!(positions, [CHUNK, SIZE - 123, SIZE]);
        }
    }

    #[test]
    fn reject_replaced_path_before_hit() {
        let dir=tempfile::tempdir().unwrap();
        let (path, old)=file(&dir,"search",true);
        let (replacement, new)=file(&dir,"replacement",false);
        new.write_all_at(b"WRONG-SELECTION!",AT).unwrap();
        let mut callbacks=0;
        let result=large::search(&path,NEEDLE,0,false,|done,total|{
            callbacks+=1;
            assert_eq!(total,SIZE);
            if callbacks==1 {
                assert_eq!(done,CHUNK);
                fs::rename(&replacement,&path).unwrap();
            }
            true
        });
        assert!(callbacks>=1);
        assert_ne!(old.metadata().unwrap().ino(),path.metadata().unwrap().ino());
        let mut observed=[0;16];
        fs::File::open(&path).unwrap().read_exact_at(&mut observed,AT).unwrap();
        assert_eq!(&observed,b"WRONG-SELECTION!");
        changed(result);
    }
    #[test]
    fn reject_same_inode_mutation_before_hit() {
        let dir=tempfile::tempdir().unwrap();
        let (path,f)=file(&dir,"search",true);
        let ino=f.metadata().unwrap().ino();
        let mut callbacks=0;
        let result=large::search(&path,NEEDLE,0,false,|done,total|{
            callbacks+=1;
            assert_eq!(total,SIZE);
            if callbacks==1 {
                assert_eq!(done,CHUNK);
                // Deterministic stamp change, not dependent on clock precision.
                f.write_all_at(b"X",0).unwrap();
                f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(12345)).unwrap();
            }
            true
        });
        assert!(callbacks>=1);
        assert_eq!(path.metadata().unwrap().ino(),ino);
        assert_eq!(path.metadata().unwrap().len(),SIZE);
        changed(result);
    }
    #[test]
    fn reject_replaced_path_before_backward_hit() {
        let dir=tempfile::tempdir().unwrap();
        let (path, old)=file(&dir,"search",false);
        old.write_all_at(NEEDLE,128).unwrap();
        let (replacement, _)=file(&dir,"replacement",false);
        let mut callbacks=0;
        let result=large::search(&path,NEEDLE,SIZE,true,|done,_|{
            callbacks+=1;
            if callbacks==1 {
                assert_eq!(done,CHUNK);
                fs::rename(&replacement,&path).unwrap();
            }
            true
        });
        assert!(callbacks>=1);
        changed(result);
    }
    #[test]
    fn reject_replaced_path_before_no_match() {
        let dir=tempfile::tempdir().unwrap();
        let (path, _)=file(&dir,"search",false);
        let (replacement, _)=file(&dir,"replacement",false);
        let mut callbacks=0;
        let result=large::search(&path,NEEDLE,0,false,|done,_|{
            callbacks+=1;
            if callbacks==1 { assert_eq!(done,CHUNK); fs::rename(&replacement,&path).unwrap(); }
            true
        });
        assert!(callbacks>=1);
        changed(result);
    }
    #[test]
    fn unchanged_forward_backward_and_cancel() {
        let dir=tempfile::tempdir().unwrap();
        let (path,f)=file(&dir,"search",true);
        assert_eq!(large::search(&path,NEEDLE,0,false,|_,_|true).unwrap(),Some(AT));
        assert_eq!(large::search(&path,NEEDLE,SIZE,true,|_,_|true).unwrap(),Some(AT));
        let cross=CHUNK-5;
        f.write_all_at(NEEDLE,cross).unwrap();
        assert_eq!(large::search(&path,NEEDLE,0,false,|_,_|true).unwrap(),Some(cross));
        assert_eq!(large::search(&path,NEEDLE,AT,true,|_,_|true).unwrap(),Some(cross));
        f.write_all_at(&[0;NEEDLE.len()],cross).unwrap();
        assert_eq!(large::search(&path,NEEDLE,0,false,|_,_|false).unwrap(),None);
        assert_eq!(large::search(&path,b"missing",0,false,|_,_|true).unwrap(),None);
    }
}
