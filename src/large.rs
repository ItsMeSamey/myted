use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};
pub const PAGE: usize = 256 * 1024;
pub fn page(path: &Path, offset: u64) -> io::Result<(u64, u64, Vec<u8>)> {
    let mut f = File::open(path)?;
    let size = f.metadata()?.len();
    if size == 0 {
        return Ok((0, 0, vec![]));
    }
    let offset = offset.min(size - 1);
    let start = offset.saturating_sub(3);
    f.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0; (size - start).min(PAGE as u64 + 6) as usize];
    f.read_exact(&mut bytes)?;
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
    Ok((start + a as u64, size, bytes[a..b].to_vec()))
}
// Bounded buffered reads avoid SIGBUS when another process truncates a mapped file.
pub fn search(
    path: &Path,
    needle: &[u8],
    origin: u64,
    backwards: bool,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> io::Result<Option<u64>> {
    let mut f = File::open(path)?;
    let size = f.metadata()?.len();
    let origin = origin.min(size);
    if needle.is_empty() || needle.len() > PAGE {
        return Ok(None);
    }
    let chunk = 8 * 1024 * 1024u64;
    let mut buf = vec![0; chunk as usize + needle.len() - 1];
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
            let len = (size - start).min(end - start + needle.len() as u64 - 1) as usize;
            f.seek(SeekFrom::Start(start))?;
            f.read_exact(&mut buf[..len])?;
            let found = if backwards {
                let max = (end - start) as usize + needle.len() - 1;
                reverse.rfind(&buf[..len.min(max)])
            } else {
                finder.find(&buf[..len])
            };
            if let Some(i) = found {
                if start + (i as u64) < end {
                    return Ok(Some(start + i as u64));
                }
            }
            done += end - start;
            if !progress(done, size) {
                return Ok(None);
            }
            at = if backwards { start } else { end };
        }
    }
    Ok(None)
}
#[cfg(test)]
mod tests {
    use super::*;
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
fn copy_range(source: &mut File, target: &mut File, mut count: u64) -> io::Result<()> {
    use std::io::Write;
    let mut buf = vec![0; 1024 * 1024];
    while count > 0 {
        let n = count.min(buf.len() as u64) as usize;
        source.read_exact(&mut buf[..n])?;
        if buf[..n].iter().all(|&b| b == 0) {
            target.seek(SeekFrom::Current(n as i64))?;
        } else {
            target.write_all(&buf[..n])?;
        }
        count -= n as u64;
    }
    Ok(())
}
pub fn replace_page(
    path: &Path,
    size: u64,
    offset: u64,
    original: &[u8],
    replacement: &[u8],
) -> io::Result<()> {
    use std::{io::Write, os::unix::fs::MetadataExt};
    let changed = || io::Error::other("File changed on disk");
    let mut source = File::open(path)?;
    let baseline = source.metadata()?;
    let end = offset
        .checked_add(original.len() as u64)
        .filter(|&e| e <= size)
        .ok_or_else(changed)?;
    if baseline.len() != size {
        return Err(changed());
    }
    source.seek(SeekFrom::Start(offset))?;
    let mut check = vec![0; original.len()];
    source.read_exact(&mut check)?;
    if check != original {
        return Err(changed());
    }
    let parent = path.parent().ok_or_else(changed)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    source.seek(SeekFrom::Start(0))?;
    copy_range(&mut source, tmp.as_file_mut(), offset)?;
    tmp.write_all(replacement)?;
    source.seek(SeekFrom::Start(end))?;
    copy_range(&mut source, tmp.as_file_mut(), size - end)?;
    let final_len = size
        .checked_sub(original.len() as u64)
        .and_then(|n| n.checked_add(replacement.len() as u64))
        .ok_or_else(changed)?;
    tmp.as_file().set_len(final_len)?;
    tmp.as_file().set_permissions(baseline.permissions())?;
    tmp.as_file().sync_all()?;
    let current = std::fs::metadata(path)?;
    if current.dev() != baseline.dev()
        || current.ino() != baseline.ino()
        || current.len() != baseline.len()
        || current.mtime() != baseline.mtime()
        || current.mtime_nsec() != baseline.mtime_nsec()
        || current.ctime() != baseline.ctime()
        || current.ctime_nsec() != baseline.ctime_nsec()
    {
        return Err(changed());
    }
    tmp.persist(path).map_err(|e| e.error)?;
    File::open(parent)?.sync_all()?;
    Ok(())
}
#[cfg(test)]
mod replace_tests {
    use super::*;
    #[test]
    fn replace_and_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("file");
        std::fs::write(&p, b"abc123xyz").unwrap();
        assert!(replace_page(&p, 9, 3, b"wrong", b"new").is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"abc123xyz");
        replace_page(&p, 9, 3, b"123", b"longer").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"abclongerxyz");
    }
}
