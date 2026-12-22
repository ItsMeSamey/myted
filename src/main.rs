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
#[unsafe(no_mangle)]
pub extern "C" fn session_load() -> *mut c_char {
    let path = session_path();
    let data = fs::read_to_string(&path).unwrap_or_default();
    if !data.is_empty() && serde_json::from_str::<serde_json::Value>(&data).is_err() {
        let backup = path.with_extension(format!(
            "corrupt-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        if fs::rename(&path, backup).is_err() {
            return output(data);
        }
        return output(String::new());
    }
    output(data)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn session_save(p: *const c_char) -> bool {
    save_at(&session_path(), unsafe { input(p) }).is_ok()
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
pub unsafe extern "C" fn rope_replace_batch(text: *const c_char, ranges: *const i32, count: usize, value: *const c_char) -> *mut c_char {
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
pub unsafe extern "C" fn rope_edit(p: *mut jumprope::JumpRope, start: usize, removed: usize, text: *const u16, len: usize) -> bool {
    let rope = unsafe { &mut *p };
    if start > rope.len_wchars() || removed > rope.len_wchars() - start { return false; }
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    rope.replace_at_wchar(start..start+removed, &text);
    true
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rope_text(p: *const jumprope::JumpRope, len: *mut usize) -> *mut u16 {
    let text: Box<[u16]> = unsafe { &*p }.to_string().encode_utf16().collect::<Vec<_>>().into_boxed_slice();
    unsafe { *len = text.len() };
    Box::into_raw(text) as *mut u16
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rope_text_free(p: *mut u16, len: usize) {
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, len)) });
}
