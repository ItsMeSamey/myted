use std::sync::LazyLock;
use syntect::{
    easy::HighlightLines, highlighting::ThemeSet, parsing::SyntaxSet, util::LinesWithEndings,
};
static SYNTAX: LazyLock<SyntaxSet> = LazyLock::new(SyntaxSet::load_defaults_newlines);
static THEMES: LazyLock<ThemeSet> = LazyLock::new(ThemeSet::load_defaults);
fn detect(path: &str, text: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let t = text.trim_start();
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
        return language_names()
            .into_iter()
            .find(|n| *n == name)
            .unwrap_or("Plain Text");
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
    let rows: Vec<_> = t.lines().take(6).collect();
    if rows.len() >= 2
        && [',', '\t'].iter().any(|&sep| {
            let n = rows[0].matches(sep).count();
            n > 0 && rows.iter().all(|r| r.matches(sep).count() == n)
        })
    {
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
fn grammar(name: &str) -> Option<tree_sitter::Language> {
    Some(match name {
        "JSON" => tree_sitter_json::LANGUAGE.into(),
        "Rust" => tree_sitter_rust::LANGUAGE.into(),
        "Python" => tree_sitter_python::LANGUAGE.into(),
        "JavaScript" => tree_sitter_javascript::LANGUAGE.into(),
        "HTML" => tree_sitter_html::LANGUAGE.into(),
        "CSS" => tree_sitter_css::LANGUAGE.into(),
        "Bash" => tree_sitter_bash::LANGUAGE.into(),
        "TypeScript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "TSX" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "C" => tree_sitter_c::LANGUAGE.into(),
        "C++" => tree_sitter_cpp::LANGUAGE.into(),
        "Go" => tree_sitter_go::LANGUAGE.into(),
        "Java" => tree_sitter_java::LANGUAGE.into(),
        "Lua" => tree_sitter_lua::LANGUAGE.into(),
        "Zig" => tree_sitter_zig::LANGUAGE.into(),
        "Kotlin" => tree_sitter_kotlin_ng::LANGUAGE.into(),
        "TOML" => tree_sitter_toml_ng::LANGUAGE.into(),
        "YAML" => tree_sitter_yaml::LANGUAGE.into(),
        _ => return None,
    })
}
fn query_source(name: &str) -> Option<&'static str> {
    Some(match name {
        "Rust" => tree_sitter_rust::HIGHLIGHTS_QUERY,
        "JSON" => tree_sitter_json::HIGHLIGHTS_QUERY,
        "Python" => tree_sitter_python::HIGHLIGHTS_QUERY,
        "JavaScript" => tree_sitter_javascript::HIGHLIGHT_QUERY,
        "HTML" => tree_sitter_html::HIGHLIGHTS_QUERY,
        "CSS" => tree_sitter_css::HIGHLIGHTS_QUERY,
        "Bash" => tree_sitter_bash::HIGHLIGHT_QUERY,
        "TypeScript" | "TSX" => tree_sitter_typescript::HIGHLIGHTS_QUERY,
        "C" => tree_sitter_c::HIGHLIGHT_QUERY,
        "C++" => tree_sitter_cpp::HIGHLIGHT_QUERY,
        "Go" => tree_sitter_go::HIGHLIGHTS_QUERY,
        "Java" => tree_sitter_java::HIGHLIGHTS_QUERY,
        "Lua" => tree_sitter_lua::HIGHLIGHTS_QUERY,
        "Zig" => tree_sitter_zig::HIGHLIGHTS_QUERY,
        "TOML" => tree_sitter_toml_ng::HIGHLIGHTS_QUERY,
        "YAML" => tree_sitter_yaml::HIGHLIGHTS_QUERY,
        _ => return None,
    })
}
static QUERIES: LazyLock<std::collections::HashMap<&'static str, tree_sitter::Query>> =
    LazyLock::new(|| {
        language_names()
            .into_iter()
            .filter_map(|name| {
                Some((
                    name,
                    tree_sitter::Query::new(&grammar(name)?, query_source(name)?).ok()?,
                ))
            })
            .collect()
    });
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
fn query_spans(
    name: &str,
    tree: &tree_sitter::Tree,
    text: &str,
    offsets: &[usize],
    dark: bool,
) -> Vec<serde_json::Value> {
    use tree_sitter::StreamingIterator;
    let Some(query) = QUERIES.get(name) else {
        return vec![];
    };
    let mut cursor = tree_sitter::QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), text.as_bytes());
    let mut ranges = Vec::new();
    while let Some(m) = matches.next() {
        for c in m.captures() {
            if let Some(color) = capture_color(query.capture_names()[c.index as usize], dark) {
                let a = offsets[c.node.start_byte()];
                let b = offsets[c.node.end_byte()];
                if b > a {
                    ranges.push((a, b, color));
                }
            }
        }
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
    for (pos, begin, i) in events {
        if pos > last {
            if let Some(&(_, j)) = active.first() {
                let (_, _, color) = ranges[j];
                out.push(serde_json::json!([last, pos - last, color]));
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
    out
}
pub fn language_names() -> Vec<&'static str> {
    let mut names: Vec<_> = SYNTAX.syntaxes().iter().map(|s| s.name.as_str()).collect();
    names.extend([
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
#[derive(Default)]
pub struct ParseCache {
    name: String,
    text: String,
    tree: Option<tree_sitter::Tree>,
}
impl ParseCache {
    fn parse(
        &mut self,
        name: &str,
        text: &str,
        language: &tree_sitter::Language,
    ) -> Option<tree_sitter::Tree> {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(language).ok()?;
        if self.name == name && self.text == text {
            if let Some(tree) = &self.tree {
                return Some(tree.clone());
            }
        }
        if self.name != name {
            self.tree = None;
        }
        if let Some(tree) = self.tree.as_mut() {
            let old = self.text.as_bytes();
            let new = text.as_bytes();
            let mut start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
            while !self.text.is_char_boundary(start) || !text.is_char_boundary(start) {
                start -= 1;
            }
            let mut suffix = old[start..]
                .iter()
                .rev()
                .zip(new[start..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            while !self.text.is_char_boundary(old.len() - suffix)
                || !text.is_char_boundary(new.len() - suffix)
            {
                suffix -= 1;
            }
            fn point(s: &[u8], n: usize) -> tree_sitter::Point {
                let prefix = &s[..n];
                tree_sitter::Point {
                    row: prefix.iter().filter(|&&c| c == b'\n').count(),
                    column: prefix.iter().rev().take_while(|&&c| c != b'\n').count(),
                }
            }
            let old_end = old.len() - suffix;
            let new_end = new.len() - suffix;
            tree.edit(&tree_sitter::InputEdit {
                start_byte: start,
                old_end_byte: old_end,
                new_end_byte: new_end,
                start_position: point(old, start),
                old_end_position: point(old, old_end),
                new_end_position: point(new, new_end),
            });
        }
        let tree = parser.parse(text, self.tree.as_ref())?;
        self.name = name.to_owned();
        self.text = text.to_owned();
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
    let name = detect(path, text);
    if matches!(name, "CSV" | "Log" | "Subtitles" | "INI" | "Dockerfile") {
        let mut spans = Vec::new();
        let mut pos = 0;
        let colors = if dark {
            ["#91b9df", "#a6da95", "#e5b987", "#c6a0f6"]
        } else {
            ["#2459a6", "#39733a", "#985b20", "#7746a8"]
        };
        for line in text.split_inclusive('\n') {
            let len = line.encode_utf16().count();
            if name == "CSV" {
                let sep = if line.contains('\t') { '\t' } else { ',' };
                let mut quoted = false;
                let mut start = 0;
                let mut col = 0;
                let mut off = 0;
                for c in line.chars() {
                    if c == '"' {
                        quoted = !quoted;
                    }
                    if c == sep && !quoted {
                        spans.push(serde_json::json!([
                            pos + start,
                            off - start,
                            colors[col % 4]
                        ]));
                        col += 1;
                        start = off + 1;
                    }
                    off += c.len_utf16();
                }
                if off > start {
                    spans.push(serde_json::json!([
                        pos + start,
                        off - start,
                        colors[col % 4]
                    ]));
                }
            } else {
                let trimmed = line.trim_start();
                let color = if name == "Log" {
                    if trimmed.contains("ERROR") || trimmed.contains("FATAL") {
                        if dark { "#ed8796" } else { "#a02020" }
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
                        ""
                    }
                } else if trimmed.starts_with('#') || trimmed.starts_with(';') {
                    if dark { "#858b98" } else { "#777777" }
                } else if trimmed.starts_with('[') {
                    colors[3]
                } else {
                    colors[0]
                };
                if !color.is_empty() {
                    let n = if name == "INI" && line.contains('=') {
                        line.split_once('=').unwrap().0.encode_utf16().count()
                    } else if name == "Dockerfile" {
                        line.split_whitespace()
                            .next()
                            .unwrap_or("")
                            .encode_utf16()
                            .count()
                    } else {
                        len
                    };
                    spans.push(serde_json::json!([pos, n, color]));
                }
            }
            pos += len;
        }
        return serde_json::json!({"language":name,"spans":spans,"engine":"structured"});
    }
    if name == "Plain Text" {
        return serde_json::json!({"language":name,"spans":[],"engine":"plain"});
    }
    let mut spans = Vec::new();
    if let Some(language) = grammar(name) {
        {
            if let Some(tree) = cache.parse(name, text, &language) {
                let mut stack = vec![tree.root_node()];
                // Convert byte offsets once, including supplementary Unicode characters.
                let mut offsets = vec![0; text.len() + 1];
                let mut pos = 0;
                for (i, c) in text.char_indices() {
                    for j in i..i + c.len_utf8() {
                        offsets[j] = pos;
                    }
                    pos += c.len_utf16();
                }
                offsets[text.len()] = pos;
                let queried = query_spans(name, &tree, text, &offsets, dark);
                if !queried.is_empty() {
                    return serde_json::json!({"language":name,"spans":queried,"engine":"tree-sitter"});
                }
                while let Some(n) = stack.pop() {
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
                        let a = offsets[n.start_byte()];
                        let b = offsets[n.end_byte()];
                        spans.push(serde_json::json!([a, b - a, color]));
                    } else {
                        let mut cursor = n.walk();
                        stack.extend(n.children(&mut cursor));
                    }
                }
                return serde_json::json!({"language":name,"spans":spans,"engine":"tree-sitter"});
            }
        }
    }
    let syntax = SYNTAX
        .find_syntax_by_name(name)
        .or_else(|| {
            SYNTAX.find_syntax_by_token(match name {
                "INI" => "ini",
                "Dockerfile" => "Dockerfile",
                "Markdown" => "md",
                "Diff" => "diff",
                "SQL" => "sql",
                "XML" => "xml",
                _ => name,
            })
        })
        .unwrap_or_else(|| SYNTAX.find_syntax_plain_text());
    let theme = &THEMES.themes[if dark {
        "base16-ocean.dark"
    } else {
        "InspiredGitHub"
    }];
    let mut h = HighlightLines::new(syntax, theme);
    let mut pos = 0;
    for line in LinesWithEndings::from(text) {
        if let Ok(parts) = h.highlight_line(line, &SYNTAX) {
            for (style, part) in parts {
                let len = part.encode_utf16().count();
                let c = style.foreground;
                spans.push(serde_json::json!([
                    pos,
                    len,
                    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
                ]));
                pos += len;
            }
        } else {
            pos += line.encode_utf16().count();
        }
    }
    serde_json::json!({"language":name,"spans":spans,"engine":"syntect"})
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queries() {
        assert!(QUERIES.contains_key("Rust"));
        assert!(QUERIES.contains_key("JSON"));
        assert!(QUERIES.contains_key("Python"));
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
    #[test]
    fn scratch() {
        assert_eq!(detect("", "{\"a\":1}"), "JSON");
        assert_eq!(detect("", "fn main() {}"), "Rust");
        assert_eq!(highlight("", "{\"a\":1}", true)["engine"], "tree-sitter");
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
            assert_eq!(
                highlight(&format!("syntax:{name}"), "x = 1", true)["engine"],
                "tree-sitter",
                "{name}"
            );
        }
    }
}
