#[path = "parse_edit.rs"]
mod parse_edit;
use std::sync::LazyLock;
use syntect::{
    easy::HighlightLines,
    highlighting::{HighlightState, Theme, ThemeSet},
    parsing::{ParseState, SyntaxReference, SyntaxSet},
    util::LinesWithEndings,
};
static SYNTAX: LazyLock<SyntaxSet> = LazyLock::new(|| {
    data_dir()
        .and_then(|d| std::fs::read(d.join("syntax.packdump")).ok())
        .and_then(|bytes| syntect::dumps::from_uncompressed_data(&bytes).ok())
        .unwrap_or_else(SyntaxSet::new)
});
static THEMES: LazyLock<ThemeSet> = LazyLock::new(ThemeSet::load_defaults);
// Count separators in logical records, ignoring quoted delimiters and newlines.
// Escaped double quotes toggle twice, leaving the quote state unchanged.
fn delimiter(text: &str) -> Option<char> {
    let mut quoted = false;
    let mut counts = [0usize; 3];
    let mut first = None;
    let mut rows = 0;
    let mut content = false;
    for c in text.chars().chain(std::iter::once('\n')) {
        if c == '"' {
            quoted = !quoted;
        }
        if c == '\n' && !quoted {
            if !content {
                continue;
            }
            let expected = first.get_or_insert(counts);
            for (n, current) in expected.iter_mut().zip(counts) {
                if *n != current {
                    *n = 0;
                }
            }
            rows += 1;
            if rows == 6 {
                break;
            }
            counts = [0; 3];
            content = false;
        } else {
            content |= !c.is_whitespace();
            if !quoted {
                match c {
                    '\t' => counts[0] += 1,
                    ',' => counts[1] += 1,
                    ';' => counts[2] += 1,
                    _ => {}
                }
            }
        }
    }
    let counts = first?;
    let i = counts.iter().position(|&n| n > 0)?;
    if rows < 2
        || (i == 2 && counts[i] == 1 && text.lines().take(6).all(|l| l.trim_end().ends_with(';')))
    {
        return None;
    }
    Some(['\t', ',', ';'][i])
}

fn detect(path: &str, text: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let text = &text[..text.floor_char_boundary(32 * 1024)];
    let t = text.trim_start_matches('\u{feff}').trim_start();
    let explicit = match ext.as_str() {
        "json" | "json5" | "jsonl" | "ndjson" => "JSON",
        "rs" => "Rust",
        "ts" | "mts" | "cts" => "TypeScript",
        "tsx" => "TSX",
        "jsx" => "JavaScript",
        "c" | "h" => "C",
        "cpp" | "cc" | "cxx" | "hpp" | "hh" => "C++",
        "go" => "Go",
        "java" => "Java",
        "lua" => "Lua",
        "zig" => "Zig",
        "kt" | "kts" => "Kotlin",
        "sql" => "SQL",
        "ini" | "cfg" | "conf" | "env" | "properties" => "INI",
        "csv" | "tsv" => "CSV",
        "diff" | "patch" => "Diff",
        "md" | "markdown" => "Markdown",
        "srt" | "vtt" => "Subtitles",
        "log" => "Log",
        "dockerfile" => "Dockerfile",
        "py" => "Python",
        "js" | "mjs" | "cjs" => "JavaScript",
        "html" | "htm" => "HTML",
        "css" => "CSS",
        "sh" | "bash" => "Bash",
        "toml" => "TOML",
        "yaml" | "yml" => "YAML",
        "xml" | "svg" => "XML",
        _ => "",
    };
    if let Some(name) = path.strip_prefix("syntax:") {
        let names = language_names();
        return names.binary_search(&name).map_or("Plain Text", |i| names[i]);
    }
    match name.to_ascii_lowercase().as_str() {
        "dockerfile" | "containerfile" => return "Dockerfile",
        "makefile" | "gnumakefile" => return "Makefile",
        ".env" | ".gitconfig" => return "INI",
        "cmakelists.txt" => return "CMake",
        _ => {}
    }
    if !explicit.is_empty() {
        return explicit;
    }
    if let Some(s) = SYNTAX
        .find_syntax_by_extension(&ext)
        .or_else(|| SYNTAX.find_syntax_by_token(name))
    {
        if s.name != "Plain Text" {
            return &s.name;
        }
    }
    if t.starts_with('{') || t.starts_with('[') {
        if serde_json::from_str::<serde_json::Value>(t).is_ok()
            || t.starts_with("{\"")
            || t.starts_with("{\n") && t.contains("\":")
        {
            return "JSON";
        }
    }
    if t.starts_with("<!DOCTYPE html") || t.starts_with("<html") || t.starts_with("<div") {
        return "HTML";
    }
    if t.starts_with("<?xml") || t.starts_with("<svg") {
        return "XML";
    }
    if t.starts_with("#!") {
        if t.lines().next().unwrap_or("").contains("python") {
            return "Python";
        }
        return "Bash";
    }
    if t.starts_with("fn ") || t.starts_with("use std::") || t.starts_with("pub fn ") {
        return "Rust";
    }
    if t.starts_with("def ") || t.starts_with("from ") && t.contains(" import ") {
        return "Python";
    }
    let lower = t.to_ascii_lowercase();
    if t.lines()
        .take(5)
        .any(|l| l.contains(" ERROR ") || l.contains(" WARN ") || l.contains(" INFO "))
    {
        return "Log";
    }
    if t.starts_with('[') && t.contains(']') && t.contains('=') && !t.contains(" = ") {
        return "INI";
    }

    if t.starts_with("package main") || t.starts_with("func ") {
        return "Go";
    }
    if t.starts_with("pub const ") || t.starts_with("const ") && t.contains("@import(") {
        return "Zig";
    }
    if t.starts_with("fun ") || t.starts_with("data class ") {
        return "Kotlin";
    }
    if t.starts_with("interface ") || t.starts_with("type ") && t.contains('=') {
        return "TypeScript";
    }
    if t.starts_with("#include") {
        return if t.contains("iostream") || t.contains("std::") {
            "C++"
        } else {
            "C"
        };
    }
    if t.starts_with("public class ") || t.starts_with("import java.") {
        return "Java";
    }
    if t.starts_with("local ") || t.starts_with("function ") && t.contains("\nend") {
        return "Lua";
    }
    if [
        "select ",
        "insert into ",
        "create table ",
        "update ",
        "delete from ",
        "with ",
    ]
    .iter()
    .any(|p| lower.starts_with(p))
        && (lower.contains(" from ")
            || lower.contains("table ")
            || lower.contains(" into ")
            || lower.contains(" set "))
    {
        return "SQL";
    }
    if t.starts_with("diff --git") || t.starts_with("--- a/") {
        return "Diff";
    }
    if t.starts_with("WEBVTT") || t.contains(" --> ") && t.contains(':') {
        return "Subtitles";
    }
    if t.starts_with("FROM ") && (t.contains("\nRUN ") || t.contains("\nCOPY ")) {
        return "Dockerfile";
    }
    if t.starts_with('[') && t.contains('=') {
        return "TOML";
    }
    if delimiter(t).is_some() {
        return "CSV";
    }
    if t.starts_with("const ")
        || t.starts_with("function ")
        || t.starts_with("let ") && t.contains("=>")
    {
        return "JavaScript";
    }
    if t.starts_with("---\n") || t.lines().take(8).filter(|l| l.contains(": ")).count() >= 2 {
        return "YAML";
    }
    if t.starts_with('[') && t.contains(" = ") {
        return "TOML";
    }
    if t.starts_with("# ") || t.contains("\n```") {
        return "Markdown";
    }
    if let Some(s) = SYNTAX.find_syntax_by_first_line(t.lines().next().unwrap_or("")) {
        return &s.name;
    }
    "Plain Text"
}
fn data_dir() -> Option<std::path::PathBuf> {
    use std::{env::var_os, path::PathBuf};
    let base = var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(var_os("HOME")?).join(".local/share")))?;
    base.is_absolute().then(|| base.join("myted/grammars"))
}

struct Grammar {
    language: tree_sitter::Language,
    query: Option<tree_sitter::Query>,
    _library: libloading::Library,
}

fn load(id: &str) -> Option<Grammar> {
    let dir = data_dir()?;
    // Only fixed IDs in the user's grammar directory. Keep the library alive
    // for all trees and queries that borrow its static language tables.
    let library = unsafe { libloading::Library::new(dir.join(format!("{id}.so"))).ok()? };
    type Entry = unsafe extern "C" fn() -> *const tree_sitter::ffi::TSLanguage;
    let language = unsafe {
        let entry = library
            .get::<Entry>(format!("tree_sitter_{id}").as_bytes())
            .ok()?;
        let ptr = entry();
        if ptr.is_null() {
            return None;
        }
        tree_sitter::Language::from_raw(ptr)
    };
    tree_sitter::Parser::new().set_language(&language).ok()?;
    let query = std::fs::read_to_string(dir.join(format!("{id}.scm")))
        .ok()
        .and_then(|q| tree_sitter::Query::new(&language, &q).ok());
    Some(Grammar {
        language,
        query,
        _library: library,
    })
}

fn grammar(name: &str) -> Option<&'static Grammar> {
    use std::sync::OnceLock;
    macro_rules! parser {
        ($id:literal) => {{
            static SLOT: OnceLock<Option<Grammar>> = OnceLock::new();
            SLOT.get_or_init(|| load($id)).as_ref()
        }};
    }
    match name {
        "JSON" => parser!("json"),
        "Rust" => parser!("rust"),
        "Python" => parser!("python"),
        "JavaScript" => parser!("javascript"),
        "HTML" => parser!("html"),
        "CSS" => parser!("css"),
        "Bash" => parser!("bash"),
        "TypeScript" => parser!("typescript"),
        "TSX" => parser!("tsx"),
        "C" => parser!("c"),
        "C++" => parser!("cpp"),
        "Go" => parser!("go"),
        "Java" => parser!("java"),
        "Lua" => parser!("lua"),
        "Zig" => parser!("zig"),
        "Kotlin" => parser!("kotlin"),
        "TOML" => parser!("toml"),
        "YAML" => parser!("yaml"),
        _ => None,
    }
}
fn capture_color(name: &str, dark: bool) -> Option<&'static str> {
    let key = name.split('.').next()?;
    let pair = match key {
        "comment" => ("#858b98", "#777777"),
        "string" | "character" => ("#a6da95", "#39733a"),
        "number" | "float" | "constant" | "boolean" => ("#e5b987", "#985b20"),
        "keyword" | "conditional" | "repeat" | "exception" | "include" => ("#c6a0f6", "#7746a8"),
        "function" | "method" | "constructor" => ("#91b9df", "#2459a6"),
        "type" | "namespace" | "module" => ("#8bd5ca", "#16736c"),
        "property" | "field" | "attribute" | "tag" | "label" => ("#ed8796", "#a02020"),
        "operator" | "punctuation" => ("#a9b9c9", "#606a76"),
        "variable" if name.contains("builtin") || name.contains("parameter") => {
            ("#f5bde6", "#925280")
        }
        "escape" => ("#f5bde6", "#925280"),
        _ => return None,
    };
    Some(if dark { pair.0 } else { pair.1 })
}
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyntaxSpan {
    pub start: u32,
    pub length: u32,
    pub rgb: u32,
}
impl SyntaxSpan {
    fn new(start: usize, length: usize, color: &str) -> Self {
        let rgb = u32::from_str_radix(&color[1..], 16).expect("fixed syntax color");
        Self::rgb(start, length, rgb)
    }
    fn rgb(start: usize, length: usize, rgb: u32) -> Self {
        Self {
            start: start as u32,
            length: length as u32,
            rgb,
        }
    }
}
pub struct SyntaxBatch {
    pub language: &'static str,
    pub engine: &'static str,
    pub spans: Vec<SyntaxSpan>,
}
impl SyntaxBatch {
    fn json(self) -> serde_json::Value {
        let spans: Vec<_> = self
            .spans
            .into_iter()
            .map(|s| serde_json::json!([s.start, s.length, format!("#{:06x}", s.rgb)]))
            .collect();
        serde_json::json!({"language":self.language,"spans":spans,"engine":self.engine})
    }
}
// Tree-sitter positions are UTF-8 byte offsets, while the Qt consumer
// uses UTF-16 units. ASCII is already an identity mapping, so do not
// allocate or fill a byte-indexed lookup table for the common case.
enum ByteOffsets {
    Ascii,
    Unicode(Vec<RankBlock>),
    #[cfg(test)]
    DenseReference(Vec<usize>),
}
// Each bit records the UTF-16 increment after that UTF-8 byte.
struct RankBlock {
    base: usize,
    ends: u64,
    supplementary: u64,
}
impl ByteOffsets {
    fn new(text: &str, cancelled: &dyn Fn() -> bool) -> Option<Self> {
        let mut ascii = true;
        for chunk in text.as_bytes().chunks(4096) {
            if cancelled() {
                return None;
            }
            if !chunk.is_ascii() {
                ascii = false;
                break;
            }
        }
        if cancelled() {
            return None;
        }
        if ascii {
            return Some(Self::Ascii);
        }
        // Record scalar endings rather than a word per byte. Interior byte
        // offsets still map to the preceding UTF-16 boundary.
        let bytes = text.as_bytes();
        let mut blocks = Vec::with_capacity(bytes.len() / 64 + 1);
        let mut base = 0;
        for (block, chunk) in bytes.chunks(64).enumerate() {
            if block % 16 == 0 && cancelled() {
                return None;
            }
            let start = block * 64;
            let (ends, supplementary) = if chunk.is_ascii() {
                (u64::MAX >> (64 - chunk.len()), 0)
            } else {
                let mut ends = 0u64;
                let mut supplementary = 0u64;
                // A scalar may start in the preceding block. Move back at most
                // three continuation bytes, then jump by each full scalar width.
                let mut i = start;
                while i > 0 && bytes[i] & 0xc0 == 0x80 { i -= 1; }
                let limit = start + chunk.len();
                while i < limit {
                    let lead = bytes[i];
                    let width = if lead < 0x80 { 1 }
                        else if lead < 0xe0 { 2 }
                        else if lead < 0xf0 { 3 }
                        else { 4 };
                    let end = i + width - 1;
                    if end >= limit { break; }
                    let bit = 1u64 << (end - start);
                    ends |= bit;
                    if width == 4 { supplementary |= bit; }
                    i += width;
                }

                (ends, supplementary)
            };
            blocks.push(RankBlock { base, ends, supplementary });
            base += ends.count_ones() as usize + supplementary.count_ones() as usize;
        }
        // A byte offset at an exact block boundary (including EOF) needs
        // a base of its own; short final blocks already contain EOF.
        if bytes.len() % 64 == 0 {
            blocks.push(RankBlock { base, ends: 0, supplementary: 0 });
        }
        (!cancelled()).then_some(Self::Unicode(blocks))
    }
    #[inline]
    fn get(&self, byte: usize) -> usize {
        match self {
            Self::Ascii => byte,
            Self::Unicode(blocks) => {
                let block = &blocks[byte / 64];
                let lower = (1u64 << (byte % 64)) - 1;
                block.base + (block.ends & lower).count_ones() as usize
                    + (block.supplementary & lower).count_ones() as usize
            }
            #[cfg(test)]
            Self::DenseReference(offsets) => offsets[byte],
        }
    }
}
fn query_spans(
    name: &str,
    tree: &tree_sitter::Tree,
    text: &str,
    offsets: &ByteOffsets,
    dark: bool,
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<SyntaxSpan>> {
    use std::ops::ControlFlow;
    use tree_sitter::StreamingIterator;
    let Some(query) = grammar(name).and_then(|g| g.query.as_ref()) else {
        return Some(vec![]);
    };
    let mut cursor = tree_sitter::QueryCursor::new();
    let mut progress = |_: &tree_sitter::QueryCursorState| {
        if cancelled() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let mut matches = cursor.matches_with_options(
        query,
        tree.root_node(),
        text.as_bytes(),
        tree_sitter::QueryCursorOptions::new().progress_callback(&mut progress),
    );
    let mut ranges = Vec::new();
    while let Some(m) = matches.next() {
        if cancelled() {
            return None;
        }
        for c in m.captures() {
            if let Some(color) = capture_color(query.capture_names()[c.index as usize], dark) {
                let a = offsets.get(c.node.start_byte());
                let b = offsets.get(c.node.end_byte());
                if b > a {
                    ranges.push(SyntaxSpan::new(a, b - a, color));
                }
            }
        }
    }
    if cancelled() {
        return None;
    }
    resolve_captures(ranges, cancelled)
}

// Position and ordered endpoint identity suffice. End keys occupy the
// first N values and begin keys the next N, preserving the old tuple
// order (position, end-before-begin, capture ordinal) exactly.
fn resolve_captures(
    ranges: Vec<SyntaxSpan>,
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<SyntaxSpan>> {
    // Most ordinary code arrives in display order with no overlap. These
    // captures are already the exact Qt transport, including touching spans.
    if ranges.windows(2).all(|w| w[0].start + w[0].length <= w[1].start) {
        return (!cancelled()).then_some(ranges);
    }
    let n = ranges.len();
    let mut events = Vec::with_capacity(n.checked_mul(2)?);
    for (i, span) in ranges.iter().enumerate() {
        events.push((span.start as usize, n + i));
        events.push(((span.start + span.length) as usize, i));
    }
    // Move the first sweep cancellation poll ahead of the sort.
    if cancelled() { return None; }
    events.sort_unstable();
    // Keep the same (length, capture ordinal) priority, but avoid one
    // tree-node allocation for each active capture. End events mark the
    // corresponding ordinal inactive; the heap lazily drops stale tops.
    // Compact when stale entries would exceed live + 64, so an old long
    // capture cannot pin arbitrarily many completed entries.
    let mut active = std::collections::BinaryHeap::<std::cmp::Reverse<(u32, usize)>>::new();
    let mut live_flags = vec![false; n];
    let mut live = 0usize;
    let mut out = Vec::new();
    let mut last = 0;
    for (ordinal, (pos, key)) in events.into_iter().enumerate() {
        if ordinal != 0 && ordinal % 256 == 0 && cancelled() {
            return None;
        }
        if pos > last {
            while active.peek().is_some_and(|std::cmp::Reverse((_, j))| !live_flags[*j]) {
                active.pop();
            }
            if let Some(&std::cmp::Reverse((_, j))) = active.peek() {
                let span: SyntaxSpan = ranges[j];
                out.push(SyntaxSpan::rgb(last, pos - last, span.rgb));
            }
        }
        let begin = key >= n;
        let i = if begin { key - n } else { key };
        let key = (ranges[i].length, i);
        if begin {
            live_flags[i] = true;
            live += 1;
            active.push(std::cmp::Reverse(key));
        } else if live_flags[i] {
            live_flags[i] = false;
            live -= 1;
            if active.len() > live.saturating_mul(2).saturating_add(64) {
                active.retain(|std::cmp::Reverse((_, j))| live_flags[*j]);
            }
        }
        debug_assert!(active.len() <= live.saturating_mul(2).saturating_add(64));
        last = pos;
    }
    (!cancelled()).then_some(out)
}
// The loaded syntax set is immutable. Reuse one sorted list across manual
// overrides and distant slices of the same detected document.
pub fn language_names() -> &'static [&'static str] {
    static NAMES: LazyLock<Vec<&'static str>> = LazyLock::new(build_language_names);
    &NAMES
}

fn build_language_names() -> Vec<&'static str> {
    let mut names: Vec<_> = SYNTAX.syntaxes().iter().map(|s| s.name.as_str()).collect();
    names.extend([
        "Plain Text",
        "Markdown",
        "Diff",
        "SQL",
        "XML",
        "JSON",
        "Rust",
        "Python",
        "JavaScript",
        "HTML",
        "CSS",
        "Bash",
        "TypeScript",
        "TSX",
        "C",
        "C++",
        "Go",
        "Java",
        "Lua",
        "Zig",
        "Kotlin",
        "TOML",
        "YAML",
        "CSV",
        "INI",
        "Subtitles",
        "Log",
        "Dockerfile",
    ]);
    names.sort_unstable();
    names.dedup();
    names
}
// Syntect's exact parser and style stack are both needed at a restart
// point. A sparse, bounded checkpoint list avoids per-line heap state and
// lets unchanged prefixes/suffixes reuse compact ranges. A suffix may be
// reused only at an old line boundary with byte-identical remaining text
// AND identical full state (including scopes, prototypes and captures).
const LEX_CHECKPOINTS: usize = 32;
const LEX_TEXT_LIMIT: usize = 256 * 1024;
const LEX_SPAN_LIMIT: usize = 65536;
#[derive(Clone)]
struct LexCheckpoint {
    byte: usize,
    units: usize,
    line: usize,
    spans: usize,
    highlight: HighlightState,
    parse: ParseState,
}
struct LexCache {
    name: &'static str,
    dark: bool,
    text: String,
    spans: Vec<SyntaxSpan>,
    checkpoints: Vec<LexCheckpoint>,
    #[cfg(test)]
    parsed_lines: usize,
}
fn lexical_spans(
    slot: &mut Option<LexCache>,
    name: &'static str,
    dark: bool,
    text: &str,
    syntax: &SyntaxReference,
    syntax_set: &SyntaxSet,
    theme: &Theme,
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<SyntaxSpan>> {
    if cancelled() {
        return None;
    }
    let old = slot
        .as_ref()
        .filter(|old| old.name == name && old.dark == dark);
    if let Some(old) = old.filter(|old| old.text == text) {
        return Some(old.spans.clone());
    }
    let (prefix, suffix) = old.map_or((0, 0), |old| parse_edit::common_edges(&old.text, text));
    let mut spans = Vec::new();
    let mut checkpoints = Vec::new();
    let mut byte = 0;
    let mut units = 0;
    let mut line_number = 0;
    let mut highlighter = HighlightLines::new(syntax, theme);
    let cacheable = text.len() <= LEX_TEXT_LIMIT;
    let stride = if cacheable {
        let lines = memchr::memchr_iter(b'\n', text.as_bytes()).count()
            + usize::from(!text.is_empty() && !text.ends_with('\n'));
        lines.div_ceil(LEX_CHECKPOINTS).max(32)
    } else {
        usize::MAX
    };
    if let Some(old) = old {
        // All checkpoint offsets are starts of complete lines. A common
        // byte prefix ending inside a UTF-8 scalar or line is never parsed
        // from that cut: choose the preceding checkpoint instead.
        if let Some((i, cp)) = old
            .checkpoints
            .iter()
            .enumerate()
            .rev()
            .find(|(_, cp)| cp.byte <= prefix)
        {
            checkpoints.extend_from_slice(&old.checkpoints[..i]);
            spans.extend_from_slice(&old.spans[..cp.spans]);
            byte = cp.byte;
            units = cp.units;
            line_number = cp.line;
            highlighter = HighlightLines::from_state(theme, cp.highlight.clone(), cp.parse.clone());
        }
    }
    #[cfg(test)]
    let mut parsed_lines = 0;
    while byte < text.len() {
        if cancelled() {
            return None;
        }
        let same_tail = old.and_then(|old| {
            if suffix == 0 || byte < text.len() - suffix {
                return None;
            }
            let old_byte = old.text.len() - (text.len() - byte);
            let i = old
                .checkpoints
                .binary_search_by_key(&old_byte, |cp| cp.byte)
                .ok()?;
            Some((old, i))
        });
        // Only clone state at sparse cache positions; for prospective
        // convergence we can inspect the owned state without cloning it.
        let save = cacheable && line_number % stride == 0 && checkpoints.len() < LEX_CHECKPOINTS;
        if save || same_tail.is_some() {
            let (highlight, parse) = highlighter.state();
            if let Some((old, i)) = same_tail {
                let cp = &old.checkpoints[i];
                if parse == cp.parse && highlight == cp.highlight {
                    let unit_shift = units as i64 - cp.units as i64;
                    let span_shift = spans.len() as i64 - cp.spans as i64;
                    let byte_shift = byte as i64 - cp.byte as i64;
                    let line_shift = line_number as i64 - cp.line as i64;
                    spans.extend(old.spans[cp.spans..].iter().map(|s| SyntaxSpan {
                        start: (i64::from(s.start) + unit_shift) as u32,
                        ..*s
                    }));
                    for previous in old.checkpoints[i..]
                        .iter()
                        .take(LEX_CHECKPOINTS - checkpoints.len())
                    {
                        let mut next = previous.clone();
                        next.byte = (next.byte as i64 + byte_shift) as usize;
                        next.units = (next.units as i64 + unit_shift) as usize;
                        next.line = (next.line as i64 + line_shift) as usize;
                        next.spans = (next.spans as i64 + span_shift) as usize;
                        checkpoints.push(next);
                    }
                    break;
                }
            }
            if save {
                checkpoints.push(LexCheckpoint {
                    byte,
                    units,
                    line: line_number,
                    spans: spans.len(),
                    highlight: highlight.clone(),
                    parse: parse.clone(),
                });
            }
            highlighter = HighlightLines::from_state(theme, highlight, parse);
        }
        let line = LinesWithEndings::from(&text[byte..])
            .next()
            .expect("nonempty tail");
        if let Ok(parts) = highlighter.highlight_line(line, syntax_set) {
            for (style, part) in parts {
                let len = part.encode_utf16().count();
                let c = style.foreground;
                spans.push(SyntaxSpan::rgb(
                    units,
                    len,
                    (u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b),
                ));
                units += len;
            }
        } else {
            units += line.encode_utf16().count();
        }
        byte += line.len();
        line_number += 1;
        #[cfg(test)]
        {
            parsed_lines += 1;
        }
    }
    if cancelled() {
        return None;
    }
    // The old coherent state remains available through a cancelled job.
    // Do not retain exceptionally large diagnostic-only inputs.
    if cacheable && spans.len() <= LEX_SPAN_LIMIT {
        *slot = Some(LexCache {
            name,
            dark,
            text: text.to_owned(),
            spans: spans.clone(),
            checkpoints,
            #[cfg(test)]
            parsed_lines,
        });
    } else {
        *slot = None;
    }
    Some(spans)
}
#[derive(Default)]
pub struct ParseCache {
    name: String,
    text: String,
    tree: Option<tree_sitter::Tree>,
    parser: Option<tree_sitter::Parser>,
    lexical: Option<LexCache>,
}
impl ParseCache {
    /// A hidden editor retains its already painted formats, not parser
    /// working memory. Called only after the UI's sole cache worker completes.
    pub fn release_hidden(&mut self) {
        *self = Self::default();
    }
    fn parse(
        &mut self,
        name: &str,
        text: &str,
        language: &tree_sitter::Language,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<tree_sitter::Tree> {
        if cancelled() {
            return None;
        }
        if self.name == name && self.text == text {
            if let Some(tree) = &self.tree {
                return Some(tree.clone());
            }
        }
        // A cancelled parse must not leave an edited tree paired with
        // the old input. Edit a cheap tree clone and commit only success.
        let mut old_tree = if self.name == name {
            self.tree.clone()
        } else {
            None
        };
        if let Some(tree) = old_tree.as_mut() {
            let old = self.text.as_bytes();
            let new = text.as_bytes();
            let (start, suffix) = parse_edit::common_edges(&self.text, text);
            let old_end = old.len() - suffix;
            let new_end = new.len() - suffix;
            let [start_position, old_end_position, new_end_position] =
                parse_edit::edit_positions(old, new, start, old_end, new_end)
                    .map(|p| tree_sitter::Point { row: p.row, column: p.column });
            tree.edit(&tree_sitter::InputEdit {
                start_byte: start,
                old_end_byte: old_end,
                new_end_byte: new_end,
                start_position,
                old_end_position,
                new_end_position,
            });
        }
        use std::ops::ControlFlow;
        let mut parser = self.parser.take().unwrap_or_else(tree_sitter::Parser::new);
        // Setting the language on a reused parser after an interrupted
        // request is safe after reset; keep the last coherent tree above.
        if parser.set_language(language).is_err() {
            return None;
        }
        let bytes = text.as_bytes();
        let mut progress = |_: &tree_sitter::ParseState| {
            if cancelled() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        };
        let tree = parser.parse_with_options(
            &mut |i, _| bytes.get(i..).unwrap_or_default(),
            old_tree.as_ref(),
            Some(tree_sitter::ParseOptions::new().progress_callback(&mut progress)),
        );
        parser.reset();
        self.parser = Some(parser);
        let tree = tree?;
        if cancelled() {
            return None;
        }
        self.name.clear();
        self.name.push_str(name);
        self.text.clear();
        self.text.push_str(text);
        self.tree = Some(tree.clone());
        Some(tree)
    }
}

pub fn highlight(path: &str, text: &str, dark: bool) -> serde_json::Value {
    highlight_cached(path, text, dark, &mut ParseCache::default())
}
pub fn highlight_cached(
    path: &str,
    text: &str,
    dark: bool,
    cache: &mut ParseCache,
) -> serde_json::Value {
    highlight_batch(path, text, dark, cache, &|| false)
        .expect("not cancelled")
        .json()
}
pub fn highlight_batch(
    path: &str,
    text: &str,
    dark: bool,
    cache: &mut ParseCache,
    cancelled: &dyn Fn() -> bool,
) -> Option<SyntaxBatch> {
    if cancelled() {
        return None;
    }
    let name = detect(path, text);
    let result = |engine, spans| {
        Some(SyntaxBatch {
            language: name,
            engine,
            spans,
        })
    };
    if matches!(name, "CSV" | "Log" | "Subtitles" | "INI" | "Dockerfile") {
        cache.lexical = None;
        cache.tree = None;
        cache.text.clear();
        let mut spans = Vec::new();
        let mut pos = 0;
        let colors = if dark {
            [0x91b9df, 0xa6da95, 0xe5b987, 0xc6a0f6]
        } else {
            [0x2459a6, 0x39733a, 0x985b20, 0x7746a8]
        };
        let mut quoted = false;
        let mut col = 0;
        let sep = if name != "CSV" || path.to_ascii_lowercase().ends_with(".tsv") {
            '\t'
        } else {
            delimiter(&text[..text.floor_char_boundary(32 * 1024)]).unwrap_or(',')
        };
        for line in text.split_inclusive('\n') {
            if cancelled() {
                return None;
            }
            if name == "CSV" {
                if !quoted {
                    col = 0;
                }
                let mut start = 0;

                let mut off = 0;
                for (index, c) in line.chars().enumerate() {
                    if index % 1024 == 0 && cancelled() {
                        return None;
                    }
                    if c == '"' {
                        quoted = !quoted;
                    }
                    if c == sep && !quoted {
                        spans.push(SyntaxSpan::rgb(pos + start, off - start, colors[col % 4]));
                        col += 1;
                        start = off + 1;
                    }
                    off += c.len_utf16();
                }
                if off > start {
                    spans.push(SyntaxSpan::rgb(pos + start, off - start, colors[col % 4]));
                }
                // The field scan already counted every UTF-16 unit,
                // including the newline and any quoted line continuation.
                pos += off;
            } else {
                let len = line.encode_utf16().count();
                let trimmed = line.trim_start();
                let color = if name == "Log" {
                    if trimmed.contains("ERROR") || trimmed.contains("FATAL") {
                        if dark { 0xed8796 } else { 0xa02020 }
                    } else if trimmed.contains("WARN") {
                        colors[2]
                    } else {
                        colors[0]
                    }
                } else if name == "Subtitles" {
                    if trimmed.contains(" --> ") {
                        colors[2]
                    } else if trimmed.trim().chars().all(|c| c.is_ascii_digit()) {
                        colors[0]
                    } else {
                        pos += len;
                        continue;
                    }
                } else if trimmed.starts_with('#') || trimmed.starts_with(';') {
                    if dark { 0x858b98 } else { 0x777777 }
                } else if trimmed.starts_with('[') {
                    colors[3]
                } else {
                    colors[0]
                };
                let mut start = pos;
                let n = if name == "INI" && line.contains('=') {
                    line.split_once('=').unwrap().0.encode_utf16().count()
                } else if name == "Dockerfile" {
                    // The directive begins after indentation. Count UTF-16
                    // units, since the prefix can contain non-ASCII spaces.
                    start += line[..line.len()-trimmed.len()].encode_utf16().count();
                    trimmed.split_whitespace()
                        .next()
                        .unwrap_or("")
                        .encode_utf16()
                        .count()
                } else {
                    len
                };
                spans.push(SyntaxSpan::rgb(start, n, color));
                pos += len;
            }
        }
        return if cancelled() {
            None
        } else {
            result("structured", spans)
        };
    }
    if name == "Plain Text" {
        cache.lexical = None;
        cache.tree = None;
        cache.text.clear();
        return result("plain", vec![]);
    }
    let mut spans = Vec::new();
    if let Some(language) = grammar(name) {
        cache.lexical = None;
        {
            if let Some(tree) = cache.parse(name, text, &language.language, cancelled) {
                let mut stack = vec![tree.root_node()];
                let offsets = ByteOffsets::new(text, cancelled)?;
                let queried = query_spans(name, &tree, text, &offsets, dark, cancelled)?;
                if !queried.is_empty() {
                    return result("tree-sitter", queried);
                }
                while let Some(n) = stack.pop() {
                    if cancelled() {
                        return None;
                    }
                    let k = n.kind();
                    let color = if k.contains("comment") {
                        if dark { "#858b98" } else { "#777777" }
                    } else if k.contains("string") || k == "char_literal" {
                        if dark { "#a6da95" } else { "#39733a" }
                    } else if k.contains("number") || k.contains("integer") || k.contains("float") {
                        if dark { "#e5b987" } else { "#985b20" }
                    } else if matches!(
                        k,
                        "true"
                            | "false"
                            | "null"
                            | "fn"
                            | "let"
                            | "const"
                            | "def"
                            | "class"
                            | "return"
                            | "if"
                            | "else"
                            | "for"
                            | "while"
                            | "import"
                            | "use"
                            | "pub"
                            | "struct"
                            | "enum"
                            | "function"
                            | "var"
                            | "async"
                            | "await"
                            | "match"
                            | "tag_name"
                            | "property_name"
                    ) {
                        if dark { "#c6a0f6" } else { "#7746a8" }
                    } else {
                        ""
                    };
                    if !color.is_empty() {
                        let a = offsets.get(n.start_byte());
                        let b = offsets.get(n.end_byte());
                        spans.push(SyntaxSpan::new(a, b - a, color));
                    } else {
                        let mut cursor = n.walk();
                        stack.extend(n.children(&mut cursor));
                    }
                }
                return result("tree-sitter", spans);
            }
        }
    }
    if cancelled() {
        return None;
    }
    cache.tree = None;
    cache.text.clear();
    let Some(syntax) = SYNTAX.find_syntax_by_name(name).or_else(|| {
        SYNTAX.find_syntax_by_token(match name {
            "Zig" => "rs",
            "Kotlin" => "java",
            "TypeScript" | "TSX" => "js",
            "TOML" => "ini",
            "Bash" => "sh",
            "INI" => "ini",
            "Dockerfile" => "Dockerfile",
            "Markdown" => "md",
            "Diff" => "diff",
            "SQL" => "sql",
            "XML" => "xml",
            _ => name,
        })
    }) else {
        cache.lexical = None;
        static TOKENS: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r#""(?:\\.|[^"\\\n])*"|\b(?:true|false|null|let|fn|return|class|def|const|[0-9]+)\b"#).unwrap()
        });
        let (mut byte, mut offset) = (0, 0);
        for token in TOKENS.find_iter(text) {
            if cancelled() {
                return None;
            }
            offset += text[byte..token.start()].encode_utf16().count();
            let len = token.as_str().encode_utf16().count();
            let color = match (token.as_str().starts_with('"'), dark) {
                (true, true) => "#a6da95",
                (true, false) => "#39733a",
                (false, true) => "#91b9df",
                (false, false) => "#2459a6",
            };
            spans.push(SyntaxSpan::new(offset, len, color));
            offset += len;
            byte = token.end();
        }
        return result("basic", spans);
    };
    let theme = &THEMES.themes[if dark {
        "base16-ocean.dark"
    } else {
        "InspiredGitHub"
    }];
    let spans = lexical_spans(
        &mut cache.lexical,
        name,
        dark,
        text,
        syntax,
        &SYNTAX,
        theme,
        cancelled,
    )?;
    result("syntect", spans)
}
#[cfg(test)]
mod tests {
    use super::*;
    // The old byte-by-byte mapping is the oracle, including UTF-8
    // interior offsets, and records actual eliminated indexed storage.
    fn dense_reference(text: &str) -> Vec<usize> {
        let mut offsets = vec![0; text.len() + 1];
        let mut pos = 0;
        for (i, c) in text.char_indices() {
            for j in i..i + c.len_utf8() {
                offsets[j] = pos;
            }
            pos += c.len_utf16();
        }
        offsets[text.len()] = pos;
        offsets
    }
    #[test]
    fn byte_offsets_preserve_exact_utf16_mapping_without_ascii_table() {
        for text in ["", "let a = 123;\r\n", "é中😀e\u{301}\u{fffd}\0\n", "x😀z"] {
            let reference = dense_reference(text);
            let mapped = ByteOffsets::new(text, &|| false).unwrap();
            assert_eq!(matches!(mapped, ByteOffsets::Ascii), text.is_ascii());
            for (byte, expected) in reference.into_iter().enumerate() {
                assert_eq!(mapped.get(byte), expected, "{text:?} byte {byte}");
            }
        }
        let ascii = "a".repeat(65535);
        let reference = dense_reference(&ascii);
        let mapped = ByteOffsets::new(&ascii, &|| false).unwrap();
        assert!(matches!(mapped, ByteOffsets::Ascii));
        assert_eq!(reference.len() * std::mem::size_of::<usize>(), 65536 * std::mem::size_of::<usize>());
        for (byte, expected) in reference.into_iter().enumerate() {
            assert_eq!(mapped.get(byte), expected);
        }
    }
    #[test]
    fn byte_offsets_rank_masks_at_every_scalar_block_seam() {
        let scalars = ["", "a", "é", "中", "😀", "e\u{301}", "\u{fffd}", "\0", "\r\n"];
        for prefix in 0..130 {
            for first in scalars {
                for last in scalars {
                    for suffix in [0, 1, 2, 3, 63, 64, 65, 127] {
                        let text = format!("{}{first}{last}{}", "a".repeat(prefix), "z".repeat(suffix));
                        let mapped = ByteOffsets::new(&text, &|| false).unwrap();
                        if let ByteOffsets::Unicode(ref blocks) = mapped {
                            assert_eq!(blocks.len(), text.len() / 64 + 1);
                            assert_eq!(blocks.capacity(), blocks.len());
                        }
                        for (byte, expected) in dense_reference(&text).into_iter().enumerate() {
                            assert_eq!(mapped.get(byte), expected, "{text:?} byte {byte}");
                        }
                    }
                }
            }
        }
        let sparse = format!("{}😀{}", "a".repeat(32765), "b".repeat(32765));
        let ByteOffsets::Unicode(blocks) = ByteOffsets::new(&sparse, &|| false).unwrap() else {
            panic!("expected Unicode mapping");
        };
        assert!(blocks.capacity() * std::mem::size_of::<RankBlock>()
            <= (sparse.len() + 1) * std::mem::size_of::<usize>() / 20);
    }
    #[test]
    fn byte_offsets_dense_mixed_scalars_cross_multiple_rank_blocks() {
        let scalars = ["é", "ࠀ", "😀", "a", "𐀀", "\u{ffff}", "\0"];
        for prefix in 0..64 {
            for &first in &scalars {
                for &second in &scalars {
                    let text = format!("{}{first}{second}{}", "a".repeat(prefix),
                        "é中😀\0𐀀a\u{fffd}".repeat(21));
                    let mapped = ByteOffsets::new(&text, &|| false).unwrap();
                    for (byte, expected) in dense_reference(&text).into_iter().enumerate() {
                        assert_eq!(mapped.get(byte), expected, "prefix {prefix}, byte {byte}");
                    }
                }
            }
        }
    }

    #[test]
    fn byte_offsets_cancel_ascii_scan_and_unicode_rebuild() {
        use std::cell::Cell;
        let ascii = "a".repeat(65535);
        let mixed = format!("é{ascii}");
        for (source, threshold) in [(&ascii, 3), (&mixed, 5)] {
            let calls = Cell::new(0);
            assert!(ByteOffsets::new(source, &|| {
                calls.set(calls.get() + 1);
                calls.get() >= threshold
            }).is_none());
            assert_eq!(calls.get(), threshold);
        }
    }
    #[test]
    fn query_spans_equal_dense_reference() {
        // The normal release fixture includes optional installed grammars.
        if std::env::var_os("MYTED_TEST_GRAMMARS").is_none() {
            return;
        }
        for (name, text) in [
            ("Rust", "fn main() { let x = 42; /* comment */ }"),
            ("JSON", r#"{"key": [42, true, "text"]}"#),
            ("Python", "def f():\n    return 42 # comment\n"),
            ("Rust", "fn main() { let 名 = \"你好😀\"; /* comment */ }"),
            ("JSON", r#"{"名": [42, true, "你好😀"]}"#),
            ("Python", "def f():\n    return \"你好😀\" # comment\n"),
        ] {
            let lang = grammar(name).unwrap();
            let tree = ParseCache::default().parse(name, text, &lang.language, &|| false).unwrap();
            let optimized = ByteOffsets::new(text, &|| false).unwrap();
            let reference = ByteOffsets::DenseReference(dense_reference(text));
            assert_eq!(matches!(optimized, ByteOffsets::Ascii), text.is_ascii());
            for dark in [false, true] {
                let fast = query_spans(name, &tree, text, &optimized, dark, &|| false).unwrap();
                let old = query_spans(name, &tree, text, &reference, dark, &|| false).unwrap();
                assert!(!old.is_empty());
                assert_eq!(fast, old);
            }
        }
    }
    #[test]
    fn queries() {
        if std::env::var_os("MYTED_TEST_GRAMMARS").is_none() {
            return;
        }
        assert!(grammar("Rust").unwrap().query.is_some());
        assert!(grammar("JSON").unwrap().query.is_some());
        assert!(grammar("Python").unwrap().query.is_some());
        let result = highlight(
            "a.rs",
            "fn main() { let x: i32 = 42; println!(\"hi\"); }",
            true,
        );
        let spans = result["spans"].as_array().unwrap();
        assert!(spans.len() > 5);
        let mut end = 0;
        for s in spans {
            let a = s[0].as_u64().unwrap();
            assert!(a >= end);
            end = a + s[1].as_u64().unwrap();
        }
    }
    #[test]
    fn hidden_cache_releases_all_owned_parser_state_and_restarts_equivalently() {
        let path = "a.rs";
        let source = "let value = 42; // 😀\n".repeat(1000);
        let edited = source.replacen("42", "/* 43 */ 44", 1);
        let mut cache = ParseCache::default();
        let original = highlight_cached(path, &source, true, &mut cache);
        assert_eq!(original, highlight(path, &source, true));
        if grammar("Rust").is_some() {
            assert!(cache.tree.is_some());
            assert_eq!(cache.text, source);
            assert!(cache.parser.is_some());
        }
        // The grammar can be optional in a test build. Exercise the owned
        // parser/string storage and lexical cache even in that configuration.
        cache.name.reserve(128);
        cache.text.reserve(65536);
        cache.parser.get_or_insert_with(tree_sitter::Parser::new);
        cache.lexical = Some(LexCache {
            name: "Fixture",
            dark: true,
            text: source.clone(),
            spans: Vec::with_capacity(1000),
            checkpoints: Vec::with_capacity(LEX_CHECKPOINTS),
            parsed_lines: 0,
        });
        cache.release_hidden();
        assert!(cache.name.is_empty() && cache.name.capacity() == 0);
        assert!(cache.text.is_empty() && cache.text.capacity() == 0);
        assert!(cache.tree.is_none());
        assert!(cache.parser.is_none());
        assert!(cache.lexical.is_none());
        assert_eq!(highlight_cached(path, &source, true, &mut cache), original);
        assert_eq!(
            highlight_cached(path, &edited, true, &mut cache),
            highlight(path, &edited, true)
        );
    }
    #[test]
    fn incremental() {
        let mut cache = ParseCache::default();
        for (path, text) in [
            ("a.json", "{\"x\":\"😀\"}"),
            ("a.json", "{\"x\":\"😃\",\"y\":2}"),
            ("a.json", "{}"),
            ("a.rs", "fn main() {}"),
            ("a.rs", "fn main() { let x = 1; }"),
        ] {
            assert_eq!(
                highlight_cached(path, text, true, &mut cache),
                highlight(path, text, true)
            );
        }
    }
    // A local in-memory syntect grammar exercises real multiline state
    // without depending on optional downloaded syntax definitions.
    #[test]
    fn syntect_sparse_state_converges_only_with_matching_scopes() {
        use syntect::parsing::{SyntaxDefinition, SyntaxSetBuilder};
        let pat = |regex: &str, scope: Vec<&str>, operation: serde_json::Value| {
            serde_json::json!({"Match":{"has_captures":false,"regex":regex,
                "scope":scope,"captures":null,"operation":operation,"with_prototype":null}})
        };
        let ctx = |meta: Vec<&str>, patterns: Vec<serde_json::Value>| {
            serde_json::json!({"meta_scope":meta,"meta_content_scope":[],
                "meta_include_prototype":false,"clear_scopes":null,"prototype":null,
                "uses_backrefs":false,"patterns":patterns})
        };
        let definition:SyntaxDefinition=serde_json::from_value(serde_json::json!({
            "name":"Fixture","file_extensions":[],"scope":"source.fixture",
            "first_line_match":null,"hidden":false,"variables":{},
            "contexts":{
                "__start":ctx(vec![],vec![pat("",vec![],serde_json::json!({"Push":[{"Named":"__main"}]}))]),
                "__main":ctx(vec![],vec![serde_json::json!({"Include":{"Named":"main"}})]),
                "main":ctx(vec![],vec![
                    pat(r"/\*",vec!["comment.block"],serde_json::json!({"Push":[{"Named":"comment"}]})),
                    pat(r"[0-9]+",vec!["constant.numeric"],serde_json::json!("None"))
                ]),
                "comment":ctx(vec!["comment.block"],vec![pat(r"\*/",vec![],serde_json::json!("Pop"))])
            }
        })).unwrap();
        let mut builder = SyntaxSetBuilder::new();
        builder.add(definition);
        let set = builder.build();
        let syntax = set.find_syntax_by_name("Fixture").unwrap();
        let theme = &THEMES.themes["base16-ocean.dark"];
        let source = "line 123 😀\n".repeat(1200);
        let mut slot = None;
        let mut fresh = None;
        let run = |slot: &mut Option<LexCache>, text: &str| {
            lexical_spans(slot, "Fixture", true, text, syntax, &set, theme, &|| false).unwrap()
        };
        let initial = run(&mut slot, &source);
        assert!(!initial.is_empty());
        assert!(slot.as_ref().unwrap().parsed_lines >= 1200);
        let edited = source.replacen("123", "4567", 1);
        let next = run(&mut slot, &edited);
        assert_eq!(next, run(&mut fresh, &edited));
        assert!(slot.as_ref().unwrap().parsed_lines < 80);
        // Open a comment far before an old checkpoint, and only close it
        // much later. State equality, not merely unchanged text, controls
        // suffix reuse. Insert a new line to shift all suffix coordinates.
        let mut multiline = edited.clone();
        let close = multiline.match_indices("line").nth(700).unwrap().0;
        multiline.insert_str(close, "*/ ");
        let open = multiline.match_indices("line").nth(200).unwrap().0;
        multiline.insert_str(open, "/* 😀\n");
        let actual = run(&mut slot, &multiline);
        fresh = None;
        assert_eq!(actual, run(&mut fresh, &multiline));
        assert!(slot.as_ref().unwrap().parsed_lines > 300);
        let restored = run(&mut slot, &edited);
        fresh = None;
        assert_eq!(restored, run(&mut fresh, &edited));
        let calls = std::cell::Cell::new(0);
        assert!(
            lexical_spans(
                &mut slot,
                "Fixture",
                true,
                &multiline,
                syntax,
                &set,
                theme,
                &|| {
                    calls.set(calls.get() + 1);
                    calls.get() > 6
                }
            )
            .is_none()
        );
        assert_eq!(slot.as_ref().unwrap().text, edited);
        assert_eq!(run(&mut slot, &multiline), actual);
        assert!(slot.as_ref().unwrap().checkpoints.len() <= LEX_CHECKPOINTS);

        // A bounded viewport must follow its logical end on local edits.
        // An absolute fixed end drops the last character after insertion,
        // destroying common-suffix detection even though the rest is exact.
        let end = source.match_indices("line").nth(900).unwrap().0;
        let at = source.match_indices("123").nth(250).unwrap().0;
        let initial_window = &source[..end];
        let mut inserted = source.clone();
        inserted.insert(at, '4');
        let fixed_window = &inserted[..inserted.floor_char_boundary(end)];
        let tracked_window = &inserted[..end + 1];
        let common_suffix = |a: &str, b: &str| {
            a.as_bytes().iter().rev().zip(b.as_bytes().iter().rev())
                .take_while(|(a,b)| a==b).count()
        };
        assert_eq!(common_suffix(initial_window, fixed_window), 0);
        assert_eq!(common_suffix(initial_window, tracked_window), end-at);
        let mut tracked_cache = None;
        let original = run(&mut tracked_cache, initial_window);
        for _ in 0..4 {
            fresh = None;
            let changed = run(&mut tracked_cache, tracked_window);
            assert_eq!(changed, run(&mut fresh, tracked_window));
            assert!(tracked_cache.as_ref().unwrap().parsed_lines < 80);
            assert_eq!(run(&mut tracked_cache, initial_window), original);
            assert!(tracked_cache.as_ref().unwrap().parsed_lines < 80);
        }
    }
    #[test]
    fn cancelled_batch_keeps_coherent_incremental_state() {
        use std::cell::Cell;
        let mut cache = ParseCache::default();
        let source = "let value = 1; // 😀\n".repeat(1400);
        let changed = source.replacen("let value", "/* let value", 1);
        let closed = format!("{}*/\nlet final_value = 42;\n", changed);
        let first = highlight_batch("a.rs", &source, true, &mut cache, &|| false).unwrap();
        assert!(!first.spans.is_empty());
        // Cancel somewhere within the work rather than only before launch.
        // On systems without the optional grammar this exercises fallback
        // scanning; grammar-enabled tests also exercise Tree::edit/cancel.
        let calls = Cell::new(0);
        assert!(
            highlight_batch("a.rs", &changed, true, &mut cache, &|| {
                calls.set(calls.get() + 1);
                calls.get() > 6
            })
            .is_none()
        );
        for (path, text, dark) in [
            ("a.rs", closed.as_str(), true),
            ("a.rs", changed.as_str(), false),
            ("a.rs", source.as_str(), true),
            ("a.json", "{\n\"x\":\"😃\",\n\"y\":123\n}", true),
            ("a.json", "{\n\"x\":\"😀\",\n\"y\":124\n}", true),
        ] {
            assert_eq!(
                highlight_cached(path, text, dark, &mut cache),
                highlight(path, text, dark)
            );
        }
    }
    #[test]
    fn packed_span_coordinates_and_color() {
        let input = "id,name,end\n1,\"😀,a\nb,c\",z\n";
        let mut cache = ParseCache::default();
        let result = highlight_batch("file.csv", input, true, &mut cache, &|| false).unwrap();
        assert_eq!(result.engine, "structured");
        let last = result.spans.last().unwrap();
        assert_eq!(
            last.start as usize,
            input.split_once('z').unwrap().0.encode_utf16().count()
        );
        assert_eq!(last.rgb, 0xe5b987);
        assert_eq!(result.json(), highlight("file.csv", input, true));
        // Native length-delimited input can contain NUL; do not truncate
        // following UTF-16 coordinates as the old C string bridge did.
        let input = "a=1\0\nb=2";
        let r = highlight_batch("a.ini", input, true, &mut cache, &|| false).unwrap();
        assert!(
            r.spans
                .iter()
                .any(|span| span.start == 5 && span.length == 1)
        );
    }
    #[test]
    fn structured_spans_keep_utf16_positions_and_theme_colors() {
        for dark in [false, true] {
            let colors = if dark { ["#91b9df", "#a6da95", "#e5b987"] }
                else { ["#2459a6", "#39733a", "#985b20"] };
            let mut cache = ParseCache::default();
            let batch = highlight_batch("a.tsv", "😀\t\t中\r\nx\ty", dark, &mut cache, &|| false).unwrap();
            assert_eq!(batch.spans, [
                SyntaxSpan::new(0, 2, colors[0]), SyntaxSpan::new(3, 0, colors[1]),
                SyntaxSpan::new(4, 3, colors[2]), SyntaxSpan::new(7, 1, colors[0]),
                SyntaxSpan::new(9, 1, colors[1]),
            ]);
            let batch = highlight_batch("x.srt", "😀\n1\n00 --> 01\n", dark, &mut cache, &|| false).unwrap();
            assert_eq!(batch.spans, [
                SyntaxSpan::new(3, 2, colors[0]), SyntaxSpan::new(5, 10, colors[2]),
            ]);
        }
    }
    #[test]
    fn indented_directives_preserve_utf16_offsets() {
        let mut cache = ParseCache::default();
        let text = "# 😀\r\n\t\u{2003}RUN echo\n  FROM base";
        for path in ["Dockerfile", "syntax:Dockerfile"] {
            let b = highlight_batch(path, text, true, &mut cache, &|| false).unwrap();
            assert_eq!(b.spans.iter().map(|s| (s.start,s.length)).collect::<Vec<_>>(),
                       [(0,1),(8,3),(19,4)]);
        }
        assert_eq!(detect("syntax:Missing", text), "Plain Text");
        for name in language_names() {
            assert_eq!(detect(&format!("syntax:{name}"), ""), *name);
        }
    }
    #[test]
    fn delimited_scratch() {
        let csv = "id,name,end\r\n1,\"😀,a\nb,c\",z\r\n";
        assert_eq!(detect("", csv), "CSV");
        assert_eq!(detect("", "a;b;c\n1;2;3"), "CSV");
        assert_eq!(detect("", "\u{feff}{\"a\":42}"), "JSON");
        assert_eq!(delimiter("\"hello, friend\"\n\"goodbye, friend\""), None);
        let result = highlight("", csv, true);
        let spans = result["spans"].as_array().unwrap();
        assert_eq!(spans.len(), 7);
        assert_eq!(spans[4][2], spans[5][2]);
        assert_eq!(
            spans[6][0],
            csv.split_once('z').unwrap().0.encode_utf16().count()
        );
    }

    #[test]
    fn scratch() {
        assert_eq!(detect("", "{\"a\":1}"), "JSON");
        assert_eq!(detect("", "fn main() {}"), "Rust");
        assert!(
            !highlight("", "{\"a\":1}", true)["spans"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(detect("x.py", ""), "Python");
        for (path, text, name) in [
            ("", "package main\nfunc main() {}", "Go"),
            ("", "const std = @import(\"std\");", "Zig"),
            ("", "fun main() {}", "Kotlin"),
            ("", "SELECT * FROM users", "SQL"),
            ("", "a,b\n1,2", "CSV"),
            ("x.ts", "const x: number = 1", "TypeScript"),
            ("x.kt", "fun main() {}", "Kotlin"),
            ("x.zig", "const x = 1;", "Zig"),
            ("x.toml", "x = 1", "TOML"),
            ("x.yaml", "x: 1", "YAML"),
        ] {
            assert_eq!(detect(path, text), name);
        }
        for name in [
            "Rust",
            "Python",
            "JavaScript",
            "HTML",
            "CSS",
            "JSON",
            "Bash",
            "TypeScript",
            "TSX",
            "C",
            "C++",
            "Go",
            "Java",
            "Lua",
            "Zig",
            "Kotlin",
            "TOML",
            "YAML",
        ] {
            let result = highlight(&format!("syntax:{name}"), "x = 1", true);
            if std::env::var_os("MYTED_TEST_GRAMMARS").is_some() || grammar(name).is_some() {
                assert_eq!(result["engine"], "tree-sitter", "{name}");
            } else {
                assert!(matches!(
                    result["engine"].as_str(),
                    Some("basic" | "syntect")
                ));
            }
        }
    }
}

#[cfg(test)]
fn flatten_query_ranges_reference(ranges:&[(usize,usize,&'static str)],cancelled:&dyn Fn()->bool)->Option<Vec<SyntaxSpan>> {
    // Flatten overlapping captures into disjoint spans; the narrowest capture wins.
    let mut events = Vec::with_capacity(ranges.len() * 2);
    for (i, &(a, b, _)) in ranges.iter().enumerate() {
        events.push((a, true, i));
        events.push((b, false, i));
    }
    events.sort_unstable();
    let mut active = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    let mut last = 0;
    for (ordinal, (pos, begin, i)) in events.into_iter().enumerate() {
        if ordinal % 256 == 0 && cancelled() {
            return None;
        }
        if pos > last {
            if let Some(&(_, j)) = active.first() {
                let (_, _, color) = ranges[j];
                out.push(SyntaxSpan::new(last, pos - last, color));
            }
        }
        let (a, b, _) = ranges[i];
        if begin {
            active.insert((b - a, i));
        } else {
            active.remove(&(b - a, i));
        }
        last = pos;
    }
    (!cancelled()).then_some(out)
}


#[cfg(test)]
mod packed_query_events_tests {
    use super::*;

    fn flatten_query_ranges(
        ranges: &[(usize,usize,&'static str)], cancelled: &dyn Fn() -> bool,
    ) -> Option<Vec<SyntaxSpan>> {
        resolve_captures(ranges.iter().map(|&(a,b,c)| SyntaxSpan::new(a,b-a,c)).collect(), cancelled)
    }

    #[test]
    fn ordered_captures_reuse_worker_storage() {
        let spans: Vec<_> = (0..32768).map(|i| SyntaxSpan::rgb(i*2,2,i as u32)).collect();
        let address = spans.as_ptr();
        let output = resolve_captures(spans, &|| false).unwrap();
        assert_eq!(output.as_ptr(), address);
        assert_eq!(output.len(), 32768);
        assert!(resolve_captures(output, &|| true).is_none());
    }

    #[test]
    fn packed_event_layout_and_exhaustive_capture_order() {
        #[cfg(target_pointer_width="64")]
        {
            assert_eq!(std::mem::size_of::<(usize,bool,usize)>(),24);
            assert_eq!(std::mem::size_of::<(usize,usize)>(),16);
        }
        let positions:Vec<_>=(0..5).flat_map(|a|((a+1)..6).map(move|b|(a,b))).collect();
        let colors=["#112233","#445566","#778899"];
        assert_eq!(flatten_query_ranges(&[],&||false),flatten_query_ranges_reference(&[],&||false));
        for &(a,b) in &positions {
            for &(c,d) in &positions {
                for &(e,f) in &positions {
                    let ranges=[(a,b,colors[0]),(c,d,colors[1]),(e,f,colors[2])];
                    let expected=flatten_query_ranges_reference(&ranges,&||false);
                    assert_eq!(flatten_query_ranges(&ranges,&||false),expected,"{ranges:?}");
                }
            }
        }
        let duplicate=[(1,4,colors[0]),(1,4,colors[1]),(2,3,colors[2])];
        assert_eq!(flatten_query_ranges(&duplicate,&||false),Some(vec![
            SyntaxSpan::new(1,1,colors[0]),SyntaxSpan::new(2,1,colors[2]),SyntaxSpan::new(3,1,colors[0])
        ]));
    }

    #[test]
    fn bounded_heap_expired_captures_and_zero_length_match_previous_order() {
        let colors = ["#112233", "#445566", "#778899"];
        // The short, repeated spans repeatedly win while longer expired
        // keys can remain below them. Force the stale-compaction path.
        let mut ranges = vec![(0, 5000, colors[0])];
        for i in 0..2048 {
            ranges.push((i, i + 512, colors[i % 3]));
            ranges.push((i, i + 1, colors[(i + 1) % 3]));
        }
        assert_eq!(flatten_query_ranges(&ranges, &|| false), flatten_query_ranges_reference(&ranges, &|| false));
        // Zero-length is not emitted by the real query, but preserve the
        // old end-before-begin behavior for the private generic resolver.
        let zero = [(0, 4, colors[0]), (1, 1, colors[1]), (1, 3, colors[2])];
        assert_eq!(flatten_query_ranges(&zero, &|| false), flatten_query_ranges_reference(&zero, &|| false));
    }

    #[test]
    fn packed_event_cancellation_cadence_and_large_order() {
        use std::cell::Cell;
        let ranges:Vec<_>=(0..10000).map(|i|(i%127,i%127+1+i%33,["#112233","#445566","#778899"][i%3])).collect();
        for stop in [0,1,2,3,4,17,79,80,81,usize::MAX] {
            let old_calls=Cell::new(0);let new_calls=Cell::new(0);
            let old=flatten_query_ranges_reference(&ranges,&||{
                let i=old_calls.get();old_calls.set(i+1);i>=stop
            });
            let new=flatten_query_ranges(&ranges,&||{
                let i=new_calls.get();new_calls.set(i+1);i>=stop
            });
            assert_eq!(old,new,"stop={stop}");
            assert_eq!(old_calls.get(),new_calls.get(),"stop={stop}");
        }
    }
}

#[cfg(test)]
fn query_spans_reference(
    name: &str,
    tree: &tree_sitter::Tree,
    text: &str,
    offsets: &ByteOffsets,
    dark: bool,
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<SyntaxSpan>> {
    use std::ops::ControlFlow;
    use tree_sitter::StreamingIterator;
    let Some(query) = grammar(name).and_then(|g| g.query.as_ref()) else {
        return Some(vec![]);
    };
    let mut cursor = tree_sitter::QueryCursor::new();
    let mut progress = |_: &tree_sitter::QueryCursorState| {
        if cancelled() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let mut matches = cursor.matches_with_options(
        query,
        tree.root_node(),
        text.as_bytes(),
        tree_sitter::QueryCursorOptions::new().progress_callback(&mut progress),
    );
    let mut ranges = Vec::new();
    while let Some(m) = matches.next() {
        if cancelled() {
            return None;
        }
        for c in m.captures() {
            if let Some(color) = capture_color(query.capture_names()[c.index as usize], dark) {
                let a = offsets.get(c.node.start_byte());
                let b = offsets.get(c.node.end_byte());
                if b > a {
                    ranges.push((a, b, color));
                }
            }
        }
    }
    if cancelled() {
        return None;
    }
    // Flatten overlapping captures into disjoint spans; the narrowest capture wins.
    let mut events = Vec::with_capacity(ranges.len() * 2);
    for (i, &(a, b, _)) in ranges.iter().enumerate() {
        events.push((a, true, i));
        events.push((b, false, i));
    }
    events.sort_unstable();
    let mut active = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    let mut last = 0;
    for (ordinal, (pos, begin, i)) in events.into_iter().enumerate() {
        if ordinal % 256 == 0 && cancelled() {
            return None;
        }
        if pos > last {
            if let Some(&(_, j)) = active.first() {
                let (_, _, color) = ranges[j];
                out.push(SyntaxSpan::new(last, pos - last, color));
            }
        }
        let (a, b, _) = ranges[i];
        if begin {
            active.insert((b - a, i));
        } else {
            active.remove(&(b - a, i));
        }
        last = pos;
    }
    (!cancelled()).then_some(out)
}
#[cfg(test)]
#[test]
fn packed_query_events_real_grammar_parity() {
    assert!(std::env::var_os("MYTED_TEST_GRAMMARS").is_some(),"fixture must expose real grammars");
    for (name,text) in [
        ("Rust", "fn main() { let x = 42; /* comment */ }"),
        ("JSON", r#"{"key": [42, true, "text"]}"#),
        ("Python", "def f():\n    return 42 # comment\n"),
        ("Rust", "fn main() { let 名 = \"你好😀\"; /* comment */ }"),
        ("JSON", r#"{"名": [42, true, "你好😀"]}"#),
        ("Python", "def f():\n    return \"你好😀\" # comment\n"),
    ]{
        let lang=grammar(name).unwrap();
        let tree=ParseCache::default().parse(name,text,&lang.language,&||false).unwrap();
        let offsets=ByteOffsets::new(text,&||false).unwrap();
        for dark in [false,true] {
            let old=query_spans_reference(name,&tree,text,&offsets,dark,&||false).unwrap();
            let new=query_spans(name,&tree,text,&offsets,dark,&||false).unwrap();
            assert!(!old.is_empty(),"{name}");
            assert_eq!(old,new,"{name} dark={dark}");
        }
    }
}

#[cfg(test)]
#[test]
fn incremental_parse_edit_points_real_grammar_parity() {
    // This qualified entry must actually exercise the pinned native grammar,
    // not pass by silently falling back to a lexical highlighter.
    assert!(std::env::var_os("MYTED_TEST_GRAMMARS").is_some());
    let lang = grammar("JSON").expect("private fixture must expose JSON grammar");
    assert!(lang.query.is_some());
    let prefix = format!("[\r\n{}", "  {\"name\":\"😀\",\"num\":1},\r\n".repeat(1024));
    let texts = [
        format!("{prefix}  {{\"value\":\"😀\"}}\r\n]"),
        format!("{prefix}  {{\"value\":\"😃\"}}\r\n]"),
        format!("{prefix}  {{\n\"value\":\"日\",\n\"extra\":true\n}}\r\n]"),
        format!("{prefix}  {{\"value\":0}}]"),
        format!(" \n{prefix}  {{\"value\":0}}]"),
        "[]".to_owned(),
        "{\"名\": [42, \"😀\"]}\r\n".to_owned(),
    ];
    let mut cache = ParseCache::default();
    for text in &texts {
        let incremental = cache.parse("JSON", text, &lang.language, &|| false).unwrap();
        let fresh = ParseCache::default()
            .parse("JSON", text, &lang.language, &|| false).unwrap();
        assert!(!fresh.root_node().has_error());
        assert!(!incremental.root_node().has_error());
        let mut stack = vec![(incremental.root_node(), fresh.root_node())];
        while let Some((a, b)) = stack.pop() {
            assert_eq!(a.kind(), b.kind());
            assert_eq!(a.is_named(), b.is_named());
            assert_eq!(a.start_byte(), b.start_byte());
            assert_eq!(a.end_byte(), b.end_byte());
            assert_eq!(a.start_position(), b.start_position());
            assert_eq!(a.end_position(), b.end_position());
            assert_eq!(a.is_missing(), b.is_missing());
            assert_eq!(a.is_error(), b.is_error());
            assert_eq!(a.child_count(), b.child_count());
            let mut ac = a.walk();
            let mut bc = b.walk();
            stack.extend(a.children(&mut ac).zip(b.children(&mut bc)));
        }
        let offsets = ByteOffsets::new(text, &|| false).unwrap();
        for dark in [false, true] {
            let from_incremental = query_spans("JSON", &incremental, text, &offsets, dark, &|| false).unwrap();
            let from_fresh = query_spans("JSON", &fresh, text, &offsets, dark, &|| false).unwrap();
            // Empty JSON arrays need not produce a nonempty capture list.
            if text != "[]" { assert!(!from_fresh.is_empty()); }
            assert_eq!(from_incremental, from_fresh);
        }
    }
}
