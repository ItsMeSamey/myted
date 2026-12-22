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
    let tmp = path.with_extension("tmp");
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    use std::os::unix::fs::PermissionsExt;
    f.set_permissions(fs::Permissions::from_mode(0o600))?;
    f.write_all(data.as_bytes())?;
    f.sync_all()?;
    fs::rename(tmp, path)?;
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
static LAST_SESSION: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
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
#[unsafe(no_mangle)]
pub extern "C" fn session_load() -> *mut c_char {
    match load_at(&session_path()) {
        Ok(data) => {
            if let Ok(mut last) = LAST_SESSION.lock() {
                *last = Some(data.clone());
            }
            output(data)
        }
        Err(_) => {
            RECOVERY_BLOCKED.store(true, std::sync::atomic::Ordering::Relaxed);
            output(String::new())
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn session_save(p: *const c_char) -> bool {
    if RECOVERY_BLOCKED.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    let data = unsafe { input(p) };
    let Ok(mut last) = LAST_SESSION.lock() else {
        return false;
    };
    let path = session_path();
    if last.as_deref() == Some(data) && path.is_file() {
        return true;
    }
    if save_at(&path, data).is_err() {
        return false;
    }
    *last = Some(data.to_owned());
    true
}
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

// Batch edits use Qt's UTF-16 offsets, converted by JumpRope itself.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rope_replace_batch(
    text: *const c_char,
    ranges: *const i32,
    count: usize,
    value: *const c_char,
) -> *mut c_char {
    let mut rope = jumprope::JumpRope::from(unsafe { input(text) });
    let value = unsafe { input(value) };
    let ranges = unsafe { std::slice::from_raw_parts(ranges, count * 2) };
    for r in ranges.chunks_exact(2).rev() {
        rope.replace_at_wchar(r[0] as usize..r[1] as usize, value);
    }
    output(rope.to_string())
}

#[unsafe(no_mangle)]
pub extern "C" fn rope_new() -> *mut jumprope::JumpRope {
    Box::into_raw(Box::new(jumprope::JumpRope::new()))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rope_free(p: *mut jumprope::JumpRope) {
    drop(unsafe { Box::from_raw(p) });
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rope_reset(p: *mut jumprope::JumpRope, text: *const u16, len: usize) {
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    unsafe { *p = jumprope::JumpRope::from(text.as_str()) };
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rope_edit(
    p: *mut jumprope::JumpRope,
    start: usize,
    removed: usize,
    text: *const u16,
    len: usize,
) -> bool {
    let rope = unsafe { &mut *p };
    if start > rope.len_wchars() || removed > rope.len_wchars() - start {
        return false;
    }
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    rope.replace_at_wchar(start..start + removed, &text);
    true
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rope_text(p: *const jumprope::JumpRope, len: *mut usize) -> *mut u16 {
    let rope = unsafe { &*p };
    let mut text = Vec::with_capacity(rope.len_wchars());
    for chunk in rope.substrings() {
        text.extend(chunk.encode_utf16());
    }
    let text = text.into_boxed_slice();
    unsafe { *len = text.len() };
    Box::into_raw(text) as *mut u16
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rope_text_free(p: *mut u16, len: usize) {
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, len)) });
}

mod history;
#[unsafe(no_mangle)]
pub unsafe extern "C" fn history_delta(
    old: *const u16,
    old_len: usize,
    new: *const u16,
    new_len: usize,
    offset: *mut usize,
    removed: *mut usize,
    inserted: *mut usize,
) {
    let delta = history::diff(
        unsafe { std::slice::from_raw_parts(old, old_len) },
        unsafe { std::slice::from_raw_parts(new, new_len) },
    );
    unsafe {
        *offset = delta.offset;
        *removed = delta.removed;
        *inserted = delta.inserted.len();
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn history_apply(
    text: *const u16,
    len: usize,
    offset: usize,
    removed: usize,
    insert: *const u16,
    insert_len: usize,
    out_len: *mut usize,
) -> *mut u16 {
    let mut text = unsafe { std::slice::from_raw_parts(text, len) }.to_vec();
    let delta = history::Delta {
        offset,
        removed,
        inserted: unsafe { std::slice::from_raw_parts(insert, insert_len) }.to_vec(),
    };
    if !history::apply(&mut text, delta) {
        return std::ptr::null_mut();
    }
    let text = text.into_boxed_slice();
    unsafe {
        *out_len = text.len();
    }
    Box::into_raw(text) as *mut u16
}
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
pub unsafe extern "C" fn large_page(
    path: *const c_char,
    offset: u64,
    start: *mut u64,
    size: *mut u64,
    len: *mut usize,
) -> *mut u8 {
    let Ok((a, b, bytes)) = large::page(std::path::Path::new(unsafe { input(path) }), offset)
    else {
        return std::ptr::null_mut();
    };
    let bytes = bytes.into_boxed_slice();
    unsafe {
        *start = a;
        *size = b;
        *len = bytes.len();
    }
    Box::into_raw(bytes) as *mut u8
}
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
#[unsafe(no_mangle)]
pub unsafe extern "C" fn large_replace(
    path: *const c_char,
    size: u64,
    offset: u64,
    original: *const u8,
    original_len: usize,
    replacement: *const u8,
    replacement_len: usize,
) -> bool {
    large::replace_page(
        std::path::Path::new(unsafe { input(path) }),
        size,
        offset,
        unsafe { std::slice::from_raw_parts(original, original_len) },
        unsafe { std::slice::from_raw_parts(replacement, replacement_len) },
    )
    .is_ok()
}
