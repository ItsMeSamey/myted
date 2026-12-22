use std::{
    collections::BTreeSet,
    ffi::{CStr, CString, c_char},
    fs,
    path::PathBuf,
};
unsafe extern "C" {
    fn run_ui(argc: i32, argv: *mut *mut c_char) -> i32;
}
fn session_path() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        })
        .join("myted/session.json")
}
fn save_at(path: &std::path::Path, data: &str) -> std::io::Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    tmp.write_all(data.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    fs::File::open(path.parent().unwrap())?.sync_all()
}
fn suggestions(text: &str, prefix: &str) -> Vec<String> {
    if prefix.chars().count() < 2 {
        return vec![];
    }
    let lower = prefix.to_lowercase();
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| {
            w.chars().count() > prefix.chars().count() && w.to_lowercase().starts_with(&lower)
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .take(12)
        .map(str::to_owned)
        .collect()
}
fn output(s: String) -> *mut c_char {
    CString::new(s).unwrap_or_default().into_raw()
}
unsafe fn input<'a>(p: *const c_char) -> &'a str {
    unsafe { CStr::from_ptr(p) }.to_str().unwrap_or("")
}
static RECOVERY_BLOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
fn load_at(path: &std::path::Path) -> std::io::Result<String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(e),
    };
    if let Ok(data) = std::str::from_utf8(&bytes) {
        if serde_json::from_str::<serde_json::Value>(data)
            .is_ok_and(|v| v.get("documents").is_some_and(|d| d.is_array()))
        {
            return Ok(data.to_owned());
        }
    }
    let backup = path.with_extension(format!(
        "corrupt-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    fs::rename(path, backup)?;
    Ok(String::new())
}
mod session;
#[unsafe(no_mangle)]
pub unsafe extern "C" fn complete(text: *const c_char, prefix: *const c_char) -> *mut c_char {
    output(
        serde_json::to_string(&suggestions(unsafe { input(text) }, unsafe {
            input(prefix)
        }))
        .unwrap(),
    )
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn release_string(p: *mut c_char) {
    if !p.is_null() {
        drop(unsafe { CString::from_raw(p) });
    }
}
fn main() {
    use std::os::unix::ffi::OsStrExt;
    let args: Vec<CString> = std::env::args_os()
        .map(|s| CString::new(s.as_os_str().as_bytes()).unwrap())
        .collect();
    let mut pointers: Vec<*mut c_char> = args.iter().map(|s| s.as_ptr().cast_mut()).collect();
    pointers.push(std::ptr::null_mut());
    std::process::exit(unsafe { run_ui(args.len() as i32, pointers.as_mut_ptr()) });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completion() {
        assert_eq!(
            suggestions("hello help hello helmet", "hel"),
            ["hello", "helmet", "help"]
        );
    }
    #[test]
    fn short_prefix() {
        assert!(suggestions("hello", "h").is_empty());
    }
    #[test]
    fn corrupt_recovery() {
        let dir = std::env::temp_dir().join(format!("myted-corrupt-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.json");
        for bytes in [&b"\xffinvalid"[..], &b"{broken"[..], &b"[]"[..]] {
            fs::write(&path, bytes).unwrap();
            assert_eq!(load_at(&path).unwrap(), "");
            assert!(!path.exists());
            assert!(
                fs::read_dir(&dir)
                    .unwrap()
                    .any(|e| fs::read(e.unwrap().path()).unwrap() == bytes)
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn recovery() {
        let p =
            std::env::temp_dir().join(format!("myted-test-{}/session.json", std::process::id()));
        save_at(&p, "first").unwrap();
        save_at(&p, "unsaved").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "unsaved");
        fs::remove_dir_all(p.parent().unwrap()).unwrap();
    }
}

mod edit;

mod buffer;
mod history;
mod syntax;
#[unsafe(no_mangle)]
pub unsafe extern "C" fn syntax_highlight(
    path: *const c_char,
    text: *const c_char,
    dark: bool,
) -> *mut c_char {
    output(syntax::highlight(unsafe { input(path) }, unsafe { input(text) }, dark).to_string())
}
#[unsafe(no_mangle)]
pub extern "C" fn syntax_languages() -> *mut c_char {
    output(serde_json::to_string(&syntax::language_names()).unwrap())
}
#[unsafe(no_mangle)]
pub extern "C" fn syntax_cache_new() -> *mut syntax::ParseCache {
    Box::into_raw(Box::new(syntax::ParseCache::default()))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn syntax_cache_free(p: *mut syntax::ParseCache) {
    drop(unsafe { Box::from_raw(p) });
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn syntax_cached(
    p: *mut syntax::ParseCache,
    path: *const c_char,
    text: *const c_char,
    dark: bool,
) -> *mut c_char {
    output(
        syntax::highlight_cached(
            unsafe { input(path) },
            unsafe { input(text) },
            dark,
            unsafe { &mut *p },
        )
        .to_string(),
    )
}
mod encoding;
#[unsafe(no_mangle)]
pub unsafe extern "C" fn decode_file(bytes: *const u8, len: usize) -> *mut c_char {
    let Some(d) = encoding::decode(unsafe { std::slice::from_raw_parts(bytes, len) }) else {
        return std::ptr::null_mut();
    };
    output(serde_json::json!({"text":d.text,"encoding":d.encoding,"newline":d.newline}).to_string())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn encode_file(
    text: *const u8,
    len: usize,
    encoding: *const c_char,
    newline: *const c_char,
    out_len: *mut usize,
) -> *mut u8 {
    let text = String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    let bytes = encoding::encode(&text, unsafe { input(encoding) }, unsafe { input(newline) })
        .into_boxed_slice();
    unsafe {
        *out_len = bytes.len();
    }
    Box::into_raw(bytes) as *mut u8
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_bytes(p: *mut u8, len: usize) {
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, len)) });
}
mod large;
#[unsafe(no_mangle)]
pub unsafe extern "C" fn large_search(
    path: *const c_char,
    needle: *const u8,
    len: usize,
    origin: u64,
    backwards: bool,
    callback: extern "C" fn(*mut std::ffi::c_void, u64, u64) -> bool,
    ctx: *mut std::ffi::c_void,
) -> i64 {
    large::search(
        std::path::Path::new(unsafe { input(path) }),
        unsafe { std::slice::from_raw_parts(needle, len) },
        origin,
        backwards,
        |a, b| callback(ctx, a, b),
    )
    .ok()
    .flatten()
    .and_then(|v| i64::try_from(v).ok())
    .unwrap_or(-1)
}
mod commands;
mod document;
mod pager;
mod search;
