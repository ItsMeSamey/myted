#[cfg(all(feature = "qa-fixtures", not(debug_assertions), not(test)))]
compile_error!("MyTed QA fixtures require a debug-assertions build");

use std::{
    ffi::{CStr, CString, c_char},
    path::PathBuf,
};
unsafe extern "C" {
    fn run_ui(argc: i32, argv: *mut *mut c_char) -> i32;
}
fn session_path() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        })
        .join("myted/session.json")
}
fn suggestions(text: &str, prefix: &str) -> Vec<String> {
    let prefix_len = prefix.chars().count();
    if prefix_len < 2 {
        return vec![];
    }
    let lower = prefix.to_lowercase();
    let mut selected: Vec<&str> = Vec::with_capacity(12);
    for word in text.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if selected.len() == 12 && word >= selected[11] {
            continue;
        }
        let matches = if word.is_ascii() && lower.is_ascii() {
            word.len() > prefix_len
                && word
                    .get(..lower.len())
                    .is_some_and(|p| p.eq_ignore_ascii_case(&lower))
        } else {
            word.chars().count() > prefix_len && word.to_lowercase().starts_with(&lower)
        };
        if !matches {
            continue;
        }
        if let Err(i) = selected.binary_search(&word) {
            if selected.len() == 12 {
                selected.pop();
            }
            selected.insert(i, word);
        }
    }
    selected.into_iter().map(str::to_owned).collect()
}
fn output(s: String) -> *mut c_char {
    CString::new(s).unwrap_or_default().into_raw()
}
unsafe fn input<'a>(p: *const c_char) -> &'a str {
    unsafe { CStr::from_ptr(p) }.to_str().unwrap_or("")
}
mod completion;
mod grammars;
mod session;
mod workspace;
#[unsafe(no_mangle)]
pub unsafe extern "C" fn complete(text: *const c_char, prefix: *const c_char) -> *mut c_char {
    output(
        serde_json::to_string(&suggestions(unsafe { input(text) }, unsafe {
            input(prefix)
        }))
        .unwrap(),
    )
}
// The Qt caller owns both aligned buffers for this synchronous call only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn complete_utf16(
    text: *const u16,
    len: usize,
    prefix: *const u16,
    prefix_len: usize,
) -> *mut c_char {
    if len > isize::MAX as usize / 2
        || prefix_len > isize::MAX as usize / 2
        || (len != 0 && text.is_null())
        || (prefix_len != 0 && prefix.is_null())
    {
        return output("[]".to_owned());
    }
    let text = if len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(text, len) }
    };
    let prefix = if prefix_len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(prefix, prefix_len) }
    };
    output(serde_json::to_string(&completion::suggestions(text, prefix)).unwrap())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn release_string(p: *mut c_char) {
    if !p.is_null() {
        drop(unsafe { CString::from_raw(p) });
    }
}
fn main() {
    #[cfg(target_env = "gnu")]
    if std::env::var_os("MALLOC_ARENA_MAX").is_none()
        && std::env::var_os("GLIBC_TUNABLES").is_none()
    {
        unsafe extern "C" {
            fn mallopt(param: i32, value: i32) -> i32;
        }
        // Qt/UI and one syntax/search worker share a small number of arenas.
        unsafe {
            mallopt(-8, 2);
        } // glibc M_ARENA_MAX
    }
    let mut cli = std::env::args_os().skip(1);
    match cli.next().as_deref().and_then(|s| s.to_str()) {
        Some("grammars") => {
            let args = cli.map(|s| s.into_string().unwrap_or_default()).collect();
            std::process::exit(if grammars::cli(args) == std::process::ExitCode::SUCCESS {
                0
            } else {
                1
            });
        }
        Some("--desktop-entry") => {
            let args: Vec<_> = cli.collect();
            if let [exe, dest] = args.as_slice() {
                if let Err(e) =
                    grammars::desktop_entry(std::path::Path::new(exe), std::path::Path::new(dest))
                {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
                return;
            }
            eprintln!("Usage: myted --desktop-entry <executable> <destination>");
            std::process::exit(2);
        }
        _ => {}
    }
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
}

mod edit;

mod history;
mod history_codec;
mod history_graph;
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
#[unsafe(no_mangle)]
pub unsafe extern "C" fn syntax_cache_release_hidden(cache: *mut syntax::ParseCache) {
    unsafe { &mut *cache }.release_hidden();
}
// Worker-only compact syntax transport. The UTF-16 slice is valid for
// this call, cancellation is a borrowed atomic callback and the receiver
// copies sorted ranges before the Rust vector is dropped.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn syntax_batch_utf16(
    cache: *mut syntax::ParseCache,
    path: *const c_char,
    units: *const u16,
    length: usize,
    dark: bool,
    cancel_context: *const std::ffi::c_void,
    is_cancelled: unsafe extern "C" fn(*const std::ffi::c_void) -> bool,
    receiver_context: *mut std::ffi::c_void,
    receiver: unsafe extern "C" fn(
        *mut std::ffi::c_void,
        *const c_char,
        *const syntax::SyntaxSpan,
        usize,
    ),
) {
    let cancelled = || unsafe { is_cancelled(cancel_context) };
    if cancelled() {
        return;
    }
    let text = if length == 0 {
        String::new()
    } else {
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(units, length) })
    };
    if let Some(mut batch) = syntax::highlight_batch(
        unsafe { input(path) },
        &text,
        dark,
        unsafe { &mut *cache },
        &cancelled,
    ) {
        if cancelled() {
            return;
        }
        batch.spans.sort_unstable_by_key(|s| s.start);
        let language = std::ffi::CString::new(batch.language)
            .unwrap_or_else(|_| std::ffi::CString::new("Plain Text").unwrap());
        if !cancelled() {
            unsafe {
                receiver(
                    receiver_context,
                    language.as_ptr(),
                    batch.spans.as_ptr(),
                    batch.spans.len(),
                );
            }
        }
    }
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
// Opaque owned match. The progress callback may reenter Qt, so no live
// Pager/History pointer is borrowed during the search.
#[unsafe(no_mangle)]
unsafe extern "C" fn large_search_owned(
    path: *const c_char,
    needle: *const u8,
    len: usize,
    origin: u64,
    backwards: bool,
    callback: extern "C" fn(*mut std::ffi::c_void, u64, u64) -> bool,
    ctx: *mut std::ffi::c_void,
    error: &mut *mut c_char,
) -> *mut large::SearchHit {
    *error = std::ptr::null_mut();
    if len == 0 || len > large::PAGE { return std::ptr::null_mut(); }
    if needle.is_null() {
        *error = output("Invalid search pattern".to_owned());
        return std::ptr::null_mut();
    }
    match large::search_owned(
        std::path::Path::new(unsafe { input(path) }),
        unsafe { std::slice::from_raw_parts(needle, len) },
        origin,
        backwards,
        |a, b| callback(ctx, a, b),
    ) {
        Ok(Some(hit)) => Box::into_raw(Box::new(hit)),
        Ok(None) => std::ptr::null_mut(),
        Err(e) => {
            *error = output(e.to_string());
            std::ptr::null_mut()
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn large_search_hit_free(hit: *mut large::SearchHit) {
    if !hit.is_null() { drop(unsafe { Box::from_raw(hit) }); }
}
mod commands;
mod cursors;
mod document;
mod instance;
mod pager;
mod preferences;
mod search;

#[cfg(test)]
#[test]
fn bounded_completion_keeps_exact_order() {
    let text = (0..10_000)
        .rev()
        .map(|n| format!("word{n:05} "))
        .collect::<String>();
    let expected = (0..12).map(|n| format!("word{n:05}")).collect::<Vec<_>>();
    assert_eq!(suggestions(&text, "WoRd"), expected);
    assert_eq!(
        suggestions("Äpfel äpfel αβγ Äpfel ä", "ÄP"),
        ["Äpfel", "äpfel"]
    );
}
