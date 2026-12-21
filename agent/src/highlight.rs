//! `irori-agent highlight <lang> <kw> <str> <num> <com>`: code on stdin -> colored RichText (HTML) on stdout.
//! tree-sitter parses the code and its highlight query names the pieces; the panel only picks the four colors.
//! An unknown language gives an empty output (the panel shows the code plain).

use anyhow::Result;
use tree_sitter_highlight::{Highlight, HighlightConfiguration, HighlightEvent, Highlighter};

/// Capture names we color (a capture such as `keyword.control` matches its longest prefix here).
const NAMES: [&str; 8] = ["keyword", "string", "escape", "number", "boolean", "constant.builtin", "comment", "string.special"];

fn config(lang: &str) -> Option<HighlightConfiguration> {
    let (language, name, query): (tree_sitter::Language, &str, String) = match lang {
        "js" | "javascript" | "mjs" | "jsx" | "node" => (tree_sitter_javascript::LANGUAGE.into(), "javascript", tree_sitter_javascript::HIGHLIGHT_QUERY.into()),
        // the TypeScript query only adds to the JavaScript one
        "ts" | "typescript" | "tsx" => (
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            "typescript",
            format!("{}\n{}", tree_sitter_javascript::HIGHLIGHT_QUERY, tree_sitter_typescript::HIGHLIGHTS_QUERY),
        ),
        "json" | "jsonc" => (tree_sitter_json::LANGUAGE.into(), "json", tree_sitter_json::HIGHLIGHTS_QUERY.into()),
        "sh" | "bash" | "shell" | "zsh" | "console" => (tree_sitter_bash::LANGUAGE.into(), "bash", tree_sitter_bash::HIGHLIGHT_QUERY.into()),
        "py" | "python" | "python3" => (tree_sitter_python::LANGUAGE.into(), "python", tree_sitter_python::HIGHLIGHTS_QUERY.into()),
        "rs" | "rust" => (tree_sitter_rust::LANGUAGE.into(), "rust", tree_sitter_rust::HIGHLIGHTS_QUERY.into()),
        "nix" => (tree_sitter_nix::LANGUAGE.into(), "nix", tree_sitter_nix::HIGHLIGHTS_QUERY.into()),
        _ => return None,
    };
    let mut c = HighlightConfiguration::new(language, name, &query, "", "").ok()?;
    c.configure(&NAMES);
    Some(c)
}

fn esc(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

/// colors = [keyword, string, number, comment]
pub fn html(code: &str, lang: &str, colors: &[String; 4]) -> Result<String> {
    let Some(cfg) = config(&lang.to_lowercase()) else { return Ok(String::new()) };
    let mut h = Highlighter::new();
    let mut out = String::from("<p style=\"white-space:pre-wrap;margin:0\">");
    let mut open = false;
    for ev in h.highlight(&cfg, code.as_bytes(), None, None, |_| None)? {
        match ev? {
            HighlightEvent::Source { start, end } => esc(&code[start..end], &mut out),
            HighlightEvent::HighlightStart(Highlight(i)) => {
                // 0 keyword, 1 string, 2 escape, 3 number, 4 boolean, 5 constant.builtin, 6 comment, 7 string.special
                let (color, italic) = match i {
                    0 => (&colors[0], false),
                    1 | 2 | 7 => (&colors[1], false),
                    3 | 4 | 5 => (&colors[2], false),
                    _ => (&colors[3], true),
                };
                out.push_str(&format!("<span style=\"color:{color}\">{}", if italic { "<i>" } else { "" }));
                open = italic;
            }
            HighlightEvent::HighlightEnd => out.push_str(if open { "</i></span>" } else { "</span>" }),
        }
    }
    out.push_str("</p>");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c() -> [String; 4] {
        ["#k".into(), "#s".into(), "#n".into(), "#c".into()]
    }

    #[test]
    fn js_pieces() {
        let h = html("// hi\nconst a = await f(\"x\", 26.4, true);", "js", &c()).unwrap();
        for part in ["<span style=\"color:#c\"><i>// hi", "color:#k\">const", "color:#s\">\"x\"", "color:#n\">26.4", "color:#n\">true"] {
            assert!(h.contains(part), "{part} missing in {h}");
        }
    }

    #[test]
    fn escapes_and_unknown_language() {
        assert!(html("x < y", "js", &c()).unwrap().contains("x &lt; y"));
        assert_eq!(html("x", "klingon", &c()).unwrap(), "");
    }

    #[test]
    fn every_language_loads() {
        for l in ["js", "ts", "json", "sh", "python", "rust", "nix"] {
            assert!(config(l).is_some(), "{l}");
        }
    }
}
