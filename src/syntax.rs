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
        _ => return None,
    })
}
pub fn highlight(path: &str, text: &str, dark: bool) -> serde_json::Value {
    let name = detect(path, text);
    let mut spans = Vec::new();
    if let Some(language) = grammar(name) {
        let mut parser = tree_sitter::Parser::new();
        if parser.set_language(&language).is_ok() {
            if let Some(tree) = parser.parse(text, None) {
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
    fn scratch() {
        assert_eq!(detect("", "{\"a\":1}"), "JSON");
        assert_eq!(detect("", "fn main() {}"), "Rust");
        assert_eq!(highlight("", "{\"a\":1}", true)["engine"], "tree-sitter");
        assert_eq!(detect("x.py", ""), "Python");
    }
}
