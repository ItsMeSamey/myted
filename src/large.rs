use std::{
    fs::{File, Metadata},
    io::{self, Read, Seek, SeekFrom},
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

// Files can be truncated by another application. Never construct a Rust slice
// over a mutable file mapping: ordinary loads could also deliver SIGBUS.
// Linux can fault in this process's own pages with an error return instead.
#[cfg(target_os = "linux")]
fn copy_mapping(mapping: &memmap2::MmapRaw, dst: &mut [u8]) -> io::Result<()> {
    if mapping.len() != dst.len() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let to = libc::iovec {
        iov_base: dst.as_mut_ptr().cast(),
        iov_len: dst.len(),
    };
    let from = libc::iovec {
        iov_base: mapping.as_ptr().cast_mut().cast(),
        iov_len: mapping.len(),
    };
    // SAFETY: both iovecs remain live, are disjoint, and cover the lengths
    // above. The destination is exclusively borrowed and the source is raw.
    let n = unsafe { libc::process_vm_readv(libc::getpid(), &to, 1, &from, 1, 0) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    if n as usize != dst.len() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

fn read_window(f: &File, offset: u64, out: &mut [u8]) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    #[cfg(target_os = "linux")]
    if let Ok(mapping) = memmap2::MmapOptions::new()
        .offset(offset)
        .len(out.len())
        .map_raw_read_only(f)
        && copy_mapping(&mapping, out).is_ok()
    {
        return Ok(());
    }
    // Sandboxes and some filesystems disallow memory mapping or the copy.
    f.read_exact_at(out, offset)
}

pub(crate) fn page(path: &Path, offset: u64) -> io::Result<(u64, u64, Vec<u8>, FileStamp)> {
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
    let mut bytes = vec![0; (size - start).min(PAGE as u64 + 6) as usize];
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
    Ok((start + a as u64, size, bytes[a..b].to_vec(), stamp))
}
// Bounded buffered reads avoid SIGBUS when another process truncates a mapped file.
pub fn search(
    path: &Path,
    needle: &[u8],
    origin: u64,
    backwards: bool,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> io::Result<Option<u64>> {
    let (mut f, meta) = crate::document::open_regular(path)?;
    let size = meta.len();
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
    fn split_crlf_and_utf8() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        use std::io::Write;
        file.write_all(&vec![b'a'; PAGE - 1]).unwrap();
        file.write_all("\r\n😀b".as_bytes()).unwrap();
        let (_, _, bytes, _) = page(file.path(), 0).unwrap();
        assert_eq!(&bytes[PAGE - 1..], b"\r\n");
        let (at, _, rest, _) = page(file.path(), PAGE as u64 + 2).unwrap();
        assert_eq!(at, PAGE as u64 + 1);
        assert_eq!(rest, "😀b".as_bytes());
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn truncated_mapping_is_a_read_error() {
        let f = tempfile::tempfile().unwrap();
        f.set_len(PAGE as u64).unwrap();
        let map = memmap2::MmapOptions::new()
            .len(PAGE)
            .map_raw_read_only(&f)
            .unwrap();
        f.set_len(0).unwrap();
        assert!(copy_mapping(&map, &mut vec![0; PAGE]).is_err());
        assert!(read_window(&f, 0, &mut [0; 32]).is_err());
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
pub(crate) fn replace_page(
    path: &Path,
    expected: FileStamp,
    offset: u64,
    original: &[u8],
    replacement: &[u8],
) -> io::Result<FileStamp> {
    use std::io::Write;
    let changed = || io::Error::other("File changed on disk");
    let (mut source, baseline) = crate::document::open_regular(path)?;
    if FileStamp::from(&baseline) != expected {
        return Err(changed());
    }
    let size = expected.len;
    let end = offset
        .checked_add(original.len() as u64)
        .filter(|&e| e <= size)
        .ok_or_else(changed)?;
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
    if FileStamp::from(&current) != expected {
        return Err(changed());
    }
    let saved = tmp.persist(path).map_err(|e| e.error)?;
    File::open(parent)?.sync_all()?;
    // Read the inode we actually installed rather than a fresh pathname
    // lookup, which could already point at another writer's replacement.
    Ok(FileStamp::from(&saved.metadata()?))
}
#[cfg(test)]
mod replace_tests {
    use super::*;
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
