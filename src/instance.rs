//! Single-instance transport. Qt retains the original QLockFile so an upgrade
//! can forward paths to a running older build. Only the lock owner binds.
use crate::{input, output, session_path};
use rustix::{
    buffer::spare_capacity,
    event::{Timespec, epoll},
};
use std::{
    collections::HashMap,
    ffi::c_char,
    fs,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{
            fs::{DirBuilderExt, FileTypeExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const LIMIT: usize = 1024 * 1024;
fn directory() -> PathBuf {
    session_path().parent().unwrap().to_owned()
}
fn prepare() -> io::Result<PathBuf> {
    let dir = directory();
    let old = dir.with_file_name("mytext");
    if !dir.try_exists()? && old.is_dir() {
        fs::rename(old, &dir)?
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    Ok(dir.join("session.lock"))
}
fn forward(endpoint: &Path, paths: Vec<PathBuf>) -> io::Result<()> {
    let paths = paths
        .into_iter()
        .map(std::path::absolute)
        .collect::<io::Result<Vec<_>>>()?;
    let mut payload = serde_json::to_vec(&paths)?;
    payload.push(b'\n');
    if payload.len() > LIMIT {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut socket = loop {
        match UnixStream::connect(endpoint) {
            Ok(s) => break s,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(e) => return Err(e),
        }
    };
    socket.set_write_timeout(Some(Duration::from_secs(1)))?;
    socket.write_all(&payload)
}
struct Client {
    stream: UnixStream,
    bytes: Vec<u8>,
    opened: Instant,
}
impl Client {
    fn receive(&mut self) -> io::Result<Option<Vec<String>>> {
        let mut buf = [0; 8192];
        loop {
            let n = match self.stream.read(&mut buf) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(e) => return Err(e),
            };
            if self.bytes.len() + n > LIMIT {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.bytes.extend_from_slice(&buf[..n]);
            if buf[..n].contains(&b'\n') {
                let args: Vec<String> = serde_json::from_slice(&self.bytes)?;
                if args
                    .iter()
                    .any(|p| !Path::new(p).is_absolute() || p.contains('\0'))
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                return Ok(Some(args));
            }
        }
    }
}
struct Server {
    endpoint: PathBuf,
    listener: UnixListener,
    poll: OwnedFd,
    clients: HashMap<u64, Client>,
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.endpoint);
    }
}
impl Server {
    fn bind(endpoint: PathBuf) -> io::Result<Self> {
        if let Ok(meta) = fs::symlink_metadata(&endpoint)
            && meta.file_type().is_socket()
        {
            fs::remove_file(&endpoint)?
        }
        let listener = UnixListener::bind(&endpoint)?;
        fs::set_permissions(&endpoint, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let poll = epoll::create(epoll::CreateFlags::CLOEXEC)?;
        epoll::add(
            &poll,
            &listener,
            epoll::EventData::new_u64(0),
            epoll::EventFlags::IN,
        )?;
        Ok(Self {
            endpoint,
            listener,
            poll,
            clients: HashMap::new(),
        })
    }
    fn ready(&mut self) -> io::Result<Vec<Vec<String>>> {
        let mut events = Vec::with_capacity(32);
        epoll::wait(
            &self.poll,
            spare_capacity(&mut events),
            Some(&Timespec::default()),
        )?;
        let mut requests = vec![];
        for event in events {
            let data = event.data;
            let id = data.u64();
            if id == 0 {
                let (stream, _) = self.listener.accept()?;
                self.clients
                    .retain(|_, c| c.opened.elapsed() < Duration::from_secs(5));
                if self.clients.len() >= 32 {
                    continue;
                }
                stream.set_nonblocking(true)?;
                let key = stream.as_raw_fd() as u64 + 1;
                epoll::add(
                    &self.poll,
                    &stream,
                    epoll::EventData::new_u64(key),
                    epoll::EventFlags::IN,
                )?;
                self.clients.insert(
                    key,
                    Client {
                        stream,
                        bytes: vec![],
                        opened: Instant::now(),
                    },
                );
            } else if let Some(client) = self.clients.get_mut(&id) {
                match client.receive() {
                    Ok(None) => continue,
                    Ok(Some(paths)) => requests.push(paths),
                    Err(_) => (),
                }
                self.clients.remove(&id);
            }
        }
        Ok(requests)
    }
}
#[unsafe(no_mangle)]
extern "C" fn instance_lock_path() -> *mut c_char {
    output(
        prepare()
            .ok()
            .and_then(|p| p.into_os_string().into_string().ok())
            .unwrap_or_default(),
    )
}
#[unsafe(no_mangle)]
unsafe extern "C" fn instance_forward(args: *const c_char) -> bool {
    let Ok(paths) = serde_json::from_str(unsafe { input(args) }) else {
        return false;
    };
    forward(&directory().join("instance.sock"), paths).is_ok()
}
#[unsafe(no_mangle)]
extern "C" fn instance_bind(fd: &mut i32) -> *mut Server {
    let Ok(server) = Server::bind(directory().join("instance.sock")) else {
        return std::ptr::null_mut();
    };
    *fd = server.poll.as_raw_fd();
    Box::into_raw(Box::new(server))
}
#[unsafe(no_mangle)]
extern "C" fn instance_ready(s: &mut Server) -> *mut c_char {
    output(serde_json::to_string(&s.ready().unwrap_or_default()).unwrap())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn instance_free(s: *mut Server) {
    drop(unsafe { Box::from_raw(s) })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragmented_and_concurrent_requests() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("instance.sock");
        let mut server = Server::bind(path.clone()).unwrap();
        let mut slow = UnixStream::connect(&path).unwrap();
        slow.write_all(b"[\"/slow").unwrap();
        assert!(server.ready().unwrap().is_empty());
        forward(&path, vec![PathBuf::from("/fast")]).unwrap();
        assert!(server.ready().unwrap().is_empty());
        assert_eq!(server.ready().unwrap(), vec![vec!["/fast"]]);
        slow.write_all(b"\"]\n").unwrap();
        assert_eq!(server.ready().unwrap(), vec![vec!["/slow"]]);
        drop(server);
        assert!(!path.exists());
    }
}
