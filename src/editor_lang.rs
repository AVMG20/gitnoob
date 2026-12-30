//! Which highlighter a file gets, and the grammars registered for it.
//!
//! gpui-component ships its own copies of most grammars behind features. For PHP, JavaScript,
//! Python and Go the core already links a (newer) copy for code navigation; linking a second
//! copy of a C grammar with the same symbol names is asking for one of them to be silently
//! replaced by the other, so those are registered here from the core's crates instead.
//!
//! The highlight queries in `src/highlight/` replace the minimal upstream ones. They are adapted
//! from Zed's, with one difference in ordering: gpui-component lets the first matching pattern
//! win where Zed lets the last one win, so specific patterns come before catch-alls.
use gpui::HighlightStyle;
use gpui_component::highlighter::{GrammarConfig, HighlightTheme, LanguageRegistry, SyntaxHighlighter};
use gpui_component::input::Rope;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Mutex, Once};

const PHP: &str = include_str!("highlight/php/highlights.scm");
const PHP_INJECTIONS: &str = include_str!("highlight/php/injections.scm");
const TYPESCRIPT: &str = include_str!("highlight/typescript/highlights.scm");
const JSX: &str = include_str!("highlight/javascript/jsx.scm");
const GO: &str = include_str!("highlight/go/highlights.scm");
const RUST: &str = include_str!("highlight/rust/highlights.scm");
const RUST_INJECTIONS: &str = include_str!("highlight/rust/injections.scm");
const BLOOD: &str = include_str!("highlight/blood/highlights.scm");
const JSON: &str = include_str!("highlight/json/highlights.scm");
const CSS: &str = include_str!("highlight/css/highlights.scm");
const HTML: &str = include_str!("highlight/html/highlights.scm");
const HTML_INJECTIONS: &str = include_str!("highlight/html/injections.scm");
const XML: &str = include_str!("highlight/xml/highlights.scm");
const DOCKERFILE: &str = include_str!("highlight/dockerfile/highlights.scm");
const DOCKERFILE_INJECTIONS: &str = include_str!("highlight/dockerfile/injections.scm");
const DOTENV: &str = include_str!("highlight/dotenv/highlights.scm");

/// The theme has a fixed set of syntax keys and a dotted name falls back to its first part
/// (`function.method` is styled as `function`). Parameters and namespaces need their own colour,
/// so the queries use the usual names and these are mapped onto keys nothing else uses.
fn theme_names(query: &str) -> String {
    let mut out = query.to_string();
    for (from, to) in [("@variable.parameter", "@hint"), ("@namespace", "@primary")] {
        // Only captures: CSS has an `"@namespace"` token.
        out = out.split(from).enumerate().fold(String::new(), |mut acc, (i, part)| {
            if i > 0 {
                acc.push_str(if acc.ends_with('"') { from } else { to });
            }
            acc.push_str(part);
            acc
        });
    }
    out
}

/// Every language registered here: (name, grammar, highlights, injections, injected languages).
fn grammars() -> Vec<(&'static str, tree_sitter::Language, String, &'static str, Vec<&'static str>)> {
    let tsx = || tree_sitter_typescript_grammar::LANGUAGE_TSX.into();
    let jsx = format!("{TYPESCRIPT}\n{JSX}");
    vec![
        ("php", tree_sitter_php::LANGUAGE_PHP.into(), PHP.into(), PHP_INJECTIONS, vec!["html", "javascript", "css"]),
        // Snippets without `<?php` (a hover's signature): the PHP-only grammar reads them as code.
        ("php_only", tree_sitter_php::LANGUAGE_PHP_ONLY.into(), PHP.into(), "", vec![]),
        // JavaScript goes through the TSX grammar (as in Zed), so one query covers JS, TS and JSX.
        ("javascript", tsx(), jsx.clone(), "", vec![]),
        ("typescript", tree_sitter_typescript_grammar::LANGUAGE_TYPESCRIPT.into(), TYPESCRIPT.into(), "", vec![]),
        ("tsx", tsx(), jsx, "", vec![]),
        ("go", tree_sitter_go::LANGUAGE.into(), GO.into(), "", vec![]),
        ("rust", tree_sitter_rust::LANGUAGE.into(), RUST.into(), RUST_INJECTIONS, vec!["rust"]),
        ("blood", blood_grammar::LANGUAGE.into(), BLOOD.into(), "", vec![]),
        ("json", tree_sitter_json::LANGUAGE.into(), JSON.into(), "", vec![]),
        ("css", tree_sitter_css::LANGUAGE.into(), CSS.into(), "", vec![]),
        ("html", tree_sitter_html::LANGUAGE.into(), HTML.into(), HTML_INJECTIONS, vec!["javascript", "css"]),
        ("xml", tree_sitter_xml::LANGUAGE_XML.into(), XML.into(), "", vec![]),
        ("dockerfile", tree_sitter_containerfile::LANGUAGE.into(), DOCKERFILE.into(), DOCKERFILE_INJECTIONS, vec!["bash"]),
        ("dotenv", tree_sitter_bash::LANGUAGE.into(), DOTENV.into(), "", vec![]),
        ("python", tree_sitter_python::LANGUAGE.into(), tree_sitter_python::HIGHLIGHTS_QUERY.into(), "", vec![]),
    ]
}

/// Other names a Markdown code fence may use.
const ALIASES: [(&str, &str); 12] = [
    ("js", "javascript"),
    ("jsx", "javascript"),
    ("ts", "typescript"),
    ("rs", "rust"),
    ("golang", "go"),
    ("py", "python"),
    ("svg", "xml"),
    ("docker", "dockerfile"),
    ("containerfile", "dockerfile"),
    ("env", "dotenv"),
    ("shell", "bash"),
    ("zsh", "bash"),
];

/// Registers the grammars once (re-registering a name replaces gpui-component's own entry).
pub fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let registry = LanguageRegistry::singleton();
        for (name, language, highlights, injections, inject) in grammars() {
            let config = GrammarConfig::new(name, language, inject.into_iter().map(Into::into).collect(), &theme_names(&highlights), injections, "");
            registry.register(name, &config);
        }
        for (alias, name) in ALIASES {
            if let Some(config) = registry.language(name) {
                registry.register(alias, &config);
            }
        }
    });
}

/// Highlights `text` in `language` and returns the styles of `range` (the diff view and the
/// search preview, which colour short snippets). Building a highlighter compiles its query, which
/// takes several milliseconds for the big grammars, so I keep one per language and clear its
/// text after each use. That holds at most one idle highlighter per language.
pub fn highlight(language: &str, text: &str, range: Range<usize>, theme: &HighlightTheme) -> Vec<(Range<usize>, HighlightStyle)> {
    init();
    static POOL: Mutex<Option<HashMap<String, SyntaxHighlighter>>> = Mutex::new(None);
    let take = || POOL.lock().ok()?.as_mut()?.remove(language);
    let mut hl = take().unwrap_or_else(|| SyntaxHighlighter::new(language));
    hl.update(None, &Rope::from_str(text), None);
    let styles = hl.styles(&range, theme);
    hl.update(None, &Rope::new(), None);
    if let Ok(mut pool) = POOL.lock() {
        pool.get_or_insert_with(HashMap::new).insert(language.to_string(), hl);
    }
    styles
}

/// Highlights a piece of a file (a review diff's hunk) with every style it has, as the review's
/// diff component wants them. A PHP piece without `<?php` gets one in front, like `highlight_lines`.
pub fn highlight_piece(language: &str, text: &str, theme: &HighlightTheme) -> Vec<(Range<usize>, HighlightStyle)> {
    let lead = if language == "php" && !text.contains("<?") { "<?php\n" } else { "" };
    let full = format!("{lead}{text}");
    highlight(language, &full, 0..full.len(), theme)
        .into_iter()
        .filter(|(r, s)| *s != HighlightStyle::default() && r.end > lead.len())
        .map(|(r, s)| (r.start.max(lead.len()) - lead.len()..r.end - lead.len(), s))
        .filter(|(r, _)| r.start < r.end)
        .collect()
}

/// Highlights short lines lifted out of a file (a change card's old lines, usage snippets) as
/// one snippet, and hands back each line's styles. Lines from the middle of a PHP file have no
/// `<?php`, without which tree-sitter reads them as HTML text, so one is put in front.
pub fn highlight_lines(language: &str, lines: &[String], theme: &HighlightTheme) -> Vec<Vec<(Range<usize>, HighlightStyle)>> {
    let mut text = if language == "php" && !lines.iter().any(|l| l.contains("<?")) { "<?php\n".to_string() } else { String::new() };
    let mut spans = Vec::with_capacity(lines.len());
    for l in lines {
        let start = text.len();
        text.push_str(l);
        spans.push(start..text.len());
        text.push('\n');
    }
    let all = highlight(language, &text, 0..text.len(), theme);
    spans
        .into_iter()
        .map(|span| {
            all.iter()
                .filter(|(r, s)| r.start < span.end && r.end > span.start && *s != HighlightStyle::default())
                .map(|(r, s)| (r.start.max(span.start) - span.start..r.end.min(span.end) - span.start, *s))
                .filter(|(r, _)| r.start < r.end)
                .collect()
        })
        .collect()
}

/// The highlighter language for a path ("text" when there is none).
pub fn for_path(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "cargo.lock" | "poetry.lock" | "uv.lock" | "pipfile" => return "toml",
        "composer.lock" | "flake.lock" | ".babelrc" | ".prettierrc" => return "json",
        "yarn.lock" | "pnpm-lock.yaml" => return "yaml",
        "makefile" => return "bash",
        ".bashrc" | ".zshrc" | ".profile" | ".bash_profile" => return "bash",
        _ => {}
    }
    if lower == ".env" || lower.starts_with(".env.") || lower.ends_with(".env") {
        return "dotenv";
    }
    if ["dockerfile", "containerfile"].iter().any(|d| lower == *d || lower.starts_with(&format!("{d}."))) || lower.ends_with(".dockerfile") || lower.ends_with(".containerfile") {
        return "dockerfile";
    }
    // phpunit.xml.dist and friends.
    let lower = lower.strip_suffix(".dist").unwrap_or(&lower);
    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "rs" => "rust",
        "blood" => "blood",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "vue" | "svelte" | "html" | "htm" | "xhtml" => "html",
        "xml" | "xsd" | "xsl" | "xslt" | "svg" | "plist" | "xliff" | "xlf" | "csproj" | "fsproj" | "vbproj" | "props" | "targets" | "resx" | "xaml" | "wsdl" | "rss" | "atom" => "xml",
        // Blade (`.blade.php`) and Magento templates (`.phtml`) are PHP with HTML around it.
        "php" | "phtml" | "inc" => "php",
        "py" | "pyi" => "python",
        "go" => "go",
        "css" | "scss" | "less" | "pcss" => "css",
        "json" | "jsonc" | "json5" | "webmanifest" => "json",
        "toml" => "toml",
        "yml" | "yaml" | "neon" => "yaml",
        "md" | "markdown" | "mdx" => "markdown",
        "sh" | "bash" | "zsh" | "fish" | "ps1" => "bash",
        _ => "text",
    }
}

/// The comment marks (opening, closing) for a line of `path` that has `before` in front of it.
/// Files that hold more than one language go by the block the line is in.
pub fn comment_marks(path: &str, before: &str) -> Option<(&'static str, &'static str)> {
    const SLASHES: Option<(&str, &str)> = Some(("//", ""));
    const HASH: Option<(&str, &str)> = Some(("#", ""));
    const BLOCK: Option<(&str, &str)> = Some(("/*", "*/"));
    const MARKUP: Option<(&str, &str)> = Some(("<!--", "-->"));
    let inside = |open: &str, close: &str| before.rfind(open) > before.rfind(close);
    let markup = || {
        if inside("<script", "</script") {
            SLASHES
        } else if inside("<style", "</style") {
            BLOCK
        } else {
            MARKUP
        }
    };
    let lower = path.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match for_path(path) {
        "rust" | "blood" | "typescript" | "tsx" | "javascript" | "go" => SLASHES,
        "php" if inside("<?", "?>") => SLASHES,
        "php" if lower.ends_with(".blade.php") => Some(("{{--", "--}}")),
        // The first line of a class file is `<?php` itself.
        "php" => markup(),
        "html" => markup(),
        "xml" | "markdown" => MARKUP,
        "css" => BLOCK,
        "python" | "toml" | "yaml" | "bash" | "dockerfile" | "dotenv" => HASH,
        "json" => matches!(ext, "jsonc" | "json5").then_some(("//", "")),
        _ => match ext {
            "c" | "h" | "cc" | "cpp" | "hpp" | "cs" | "java" | "kt" | "kts" | "swift" | "scala" | "dart" | "groovy" | "gradle" | "zig" | "proto" => SLASHES,
            "sql" | "lua" | "hs" => Some(("--", "")),
            "rb" | "pl" | "r" | "ex" | "exs" | "conf" | "tf" | "nix" | "graphql" | "properties" | "gitignore" | "gitattributes" | "dockerignore" | "editorconfig" => HASH,
            "ini" => Some((";", "")),
            _ => None,
        },
    }
}

/// A human name for the header ("Rust", "PHP template"...).
pub fn display_name(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".phtml") {
        return "PHP template";
    }
    if lower.ends_with(".blade.php") {
        return "Blade";
    }
    match for_path(path) {
        "rust" => "Rust",
        "blood" => "Blood",
        "typescript" => "TypeScript",
        "tsx" => "TSX",
        "javascript" => "JavaScript",
        "html" => {
            if lower.ends_with(".vue") {
                "Vue"
            } else {
                "HTML"
            }
        }
        "xml" => {
            if lower.ends_with(".svg") {
                "SVG"
            } else {
                "XML"
            }
        }
        "php" => "PHP",
        "python" => "Python",
        "go" => "Go",
        "css" => "CSS",
        "json" => "JSON",
        "toml" => "TOML",
        "yaml" => "YAML",
        "markdown" => "Markdown",
        "bash" => "Shell",
        "dockerfile" => "Dockerfile",
        "dotenv" => "Env",
        _ => "Plain text",
    }
}

/// Image files are drawn, not read as text.
pub fn is_image(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    ["png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "ico", "svg"].iter().any(|e| lower.ends_with(&format!(".{e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Hsla;

    #[::core::prelude::v1::test]
    fn picks_languages() {
        assert_eq!(for_path("src/main.rs"), "rust");
        assert_eq!(for_path("Cargo.lock"), "toml");
        assert_eq!(for_path("a/.env.local"), "dotenv");
        assert_eq!(for_path(".env"), "dotenv");
        assert_eq!(for_path("x/y.phtml"), "php");
        assert_eq!(for_path("resources/views/welcome.blade.php"), "php");
        assert_eq!(for_path("Dockerfile"), "dockerfile");
        assert_eq!(for_path("docker/Dockerfile.dev"), "dockerfile");
        assert_eq!(for_path("app.dockerfile"), "dockerfile");
        assert_eq!(for_path("Containerfile"), "dockerfile");
        assert_eq!(for_path("etc/di.xml"), "xml");
        assert_eq!(for_path("phpunit.xml.dist"), "xml");
        assert_eq!(for_path("Info.plist"), "xml");
        assert_eq!(for_path("README"), "text");
        assert_eq!(display_name("welcome.blade.php"), "Blade");
        assert_eq!(display_name("logo.svg"), "SVG");
    }

    #[::core::prelude::v1::test]
    fn comment_marks_go_by_the_block() {
        assert_eq!(comment_marks("a.rs", ""), Some(("//", "")));
        assert_eq!(comment_marks("a.php", "<?php\n"), Some(("//", "")));
        assert_eq!(comment_marks("a.phtml", "<?php $a ?>\n"), Some(("<!--", "-->")));
        assert_eq!(comment_marks("a.blade.php", "<div>\n"), Some(("{{--", "--}}")));
        assert_eq!(comment_marks("a.vue", "<script setup>\n"), Some(("//", "")));
        assert_eq!(comment_marks("a.vue", "<script></script>\n<style>\n"), Some(("/*", "*/")));
        assert_eq!(comment_marks("a.vue", "<template>\n"), Some(("<!--", "-->")));
        assert_eq!(comment_marks("a.yml", ""), Some(("#", "")));
        assert_eq!(comment_marks("a.json", ""), None);
        assert_eq!(comment_marks("LICENSE", ""), None);
    }

    /// The app's dark syntax theme.
    fn dark() -> HighlightTheme {
        let config: serde_json::Value = serde_json::from_str(crate::theme::THEME_JSON).unwrap();
        serde_json::from_value(serde_json::json!({ "name": "dark", "style": config["highlight"] })).unwrap()
    }

    /// The style of `token` (its `nth` occurrence) in `code`.
    fn style_of(lang: &str, code: &str, token: &str, nth: usize) -> HighlightStyle {
        init();
        let start = code.match_indices(token).nth(nth).unwrap_or_else(|| panic!("{token:?} not in sample")).0;
        let styles = highlight(lang, code, 0..code.len(), &dark());
        styles.into_iter().find(|(r, _)| r.start <= start && r.end > start).map(|(_, s)| s).unwrap_or_default()
    }

    fn colour_of(lang: &str, code: &str, token: &str, nth: usize) -> Option<Hsla> {
        style_of(lang, code, token, nth).color
    }

    fn key(name: &str) -> Hsla {
        dark().style.syntax.style(name).and_then(|s| s.color).unwrap_or_else(|| panic!("no colour for {name}"))
    }

    #[::core::prelude::v1::test]
    fn every_language_colours_its_sample() {
        let samples = [
            ("php", "<?php\nfunction ship(Order $order): array { return [$order->id => true]; }\n"),
            ("php_only", "private function ship(SalesOrder $order): array"),
            ("javascript", "const total = items.reduce((sum, x) => sum + x.price, 0); // sum\n"),
            ("typescript", "export function f(a: number): string { return `${a}`; }\n"),
            ("tsx", "const A = ({ n }: P) => <div className=\"x\">{n}</div>;\n"),
            ("go", "package main\nfunc main() { var n int = 1; fmt.Println(n) }\n"),
            ("rust", "fn main() { let s: &str = \"x\"; println!(\"{s}\"); }\n"),
            ("blood", "priv fn Repo.star(r: Repo) -> i64 needs { sql.Db } { sql\"SELECT 1\".scalar<i64>() }\n"),
            ("json", "{\"a\": [1, true, null, \"s\"]}\n"),
            ("css", ".a > b:hover { color: #fff; margin: 0 auto; }\n"),
            ("html", "<!DOCTYPE html><p class=\"x\">Hi &amp; bye</p><!-- c -->\n"),
            ("xml", "<?xml version=\"1.0\"?><config a=\"b\"><!-- c --><x>&amp;</x></config>\n"),
            ("dockerfile", "FROM php:8.3 AS base\nENV A=1\nRUN echo \"hi\"\n"),
            ("dotenv", "# c\nAPP_NAME=\"x\"\nPORT=80\n"),
            ("python", "def f(x):\n    return \"s\" if x else None\n"),
        ];
        init();
        for (lang, code) in samples {
            let styles = highlight(lang, code, 0..code.len(), &dark());
            let colours: std::collections::HashSet<String> = styles.iter().filter_map(|(_, s)| s.color).map(|c| format!("{c:?}")).collect();
            assert!(colours.len() >= 3, "{lang}: only {} colours", colours.len());
        }
    }

    /// Every bundled query compiles against its grammar (one bad node name drops the whole query).
    #[::core::prelude::v1::test]
    fn queries_compile() {
        for (name, language, highlights, injections, _) in grammars() {
            tree_sitter::Query::new(&language, &theme_names(&highlights)).unwrap_or_else(|e| panic!("{name} highlights: {e}"));
            if !injections.is_empty() {
                tree_sitter::Query::new(&language, injections).unwrap_or_else(|e| panic!("{name} injections: {e}"));
            }
        }
    }

    #[::core::prelude::v1::test]
    fn php_tokens() {
        let code = "<?php\nfunction plan(Order $order, ?string $note): array {\n    $orderNumber = $order->number ?? 'x';\n    $type = TaskType::Delivery;\n    $n = self::MAX_STOPS;\n    return $this->label($type) === $note;\n}\n";
        assert_eq!(colour_of("php", code, "$orderNumber", 0), Some(key("variable")));
        // Parameters are variables in italics.
        assert_eq!(style_of("php", code, "$order", 0), dark().style.syntax.style("hint").unwrap());
        assert_ne!(dark().style.syntax.style("hint"), dark().style.syntax.style("variable"));
        assert_eq!(colour_of("php", code, "TaskType", 0), Some(key("type")));
        assert_eq!(colour_of("php", code, "Delivery", 0), Some(key("variant")));
        assert_eq!(colour_of("php", code, "MAX_STOPS", 0), Some(key("constant")));
        assert_eq!(colour_of("php", code, "number", 0), Some(key("property")));
        assert_eq!(colour_of("php", code, "label", 0), Some(key("function")));
        assert_eq!(colour_of("php", code, "$this", 0), Some(key("variable.special")));
        assert_eq!(colour_of("php", code, "??", 0), Some(key("operator")));
        assert_eq!(colour_of("php", code, "===", 0), Some(key("operator")));
        assert_eq!(colour_of("php", code, "string", 0), Some(key("type")));
    }

    /// A hover's PHP signature has no `<?php`: the PHP-only grammar still finds its keywords.
    #[::core::prelude::v1::test]
    fn colours_php_without_an_open_tag() {
        let code = "private function ship(SalesOrder $order): array";
        assert_eq!(colour_of("php_only", code, "private", 0), Some(key("keyword")));
        assert_eq!(colour_of("php_only", code, "SalesOrder", 0), Some(key("type")));
    }

    /// Outside `<?php` a Blade or PHP template is HTML.
    #[::core::prelude::v1::test]
    fn php_templates_colour_their_html() {
        let code = "<div class=\"a\">{{ $x }}</div>\n<?php echo $y; ?>\n";
        assert_eq!(colour_of("php", code, "div", 0), Some(key("tag")));
        assert_eq!(colour_of("php", code, "class", 0), Some(key("attribute")));
        assert_eq!(colour_of("php", code, "$y", 0), Some(key("variable")));
    }

    #[::core::prelude::v1::test]
    fn rust_tokens() {
        let code = "impl<'a> P<'a> { fn f(&self) -> Option<i32> { println!(\"x\"); Some(1) } }\n";
        assert_eq!(colour_of("rust", code, "self", 0), Some(key("variable.special")));
        assert_eq!(colour_of("rust", code, "println", 0), Some(key("function")));
        assert_eq!(colour_of("rust", code, "'a", 0), Some(key("label")));
        assert_eq!(colour_of("rust", code, "i32", 0), Some(key("type")));
        assert_eq!(colour_of("rust", code, "Some", 0), Some(key("variant")));
    }

    #[::core::prelude::v1::test]
    fn blood_tokens() {
        let code = "/// A repository.\nnamespace hub\n\n@derive(sql.Row)\npriv struct Repo { id: i64, open: bool = false }\n\nfn Ctx.repo(c: Ctx) -> Repo needs { sql.Db } fails { Refused } {\n    let id = sql\"\"\"\n        SELECT id FROM repos WHERE kind = 'x' AND id = ${c.id}\n    \"\"\".scalar_opt<i64>()? ?? return .None\n    if !c.can_write { fail missing(\"Repo\") }\n    assert id > 0\n    c.load(id)\n}\n";
        for word in ["namespace", "priv", "struct", "fn", "needs", "fails", "let", "return", "if", "fail ", "assert"] {
            assert_eq!(colour_of("blood", code, word, 0), Some(key("keyword")), "{word}");
        }
        for (token, nth, name) in [("i64", 0, "type"), ("i64", 1, "type"), ("bool", 0, "type"), ("Ctx", 0, "type"), ("Db", 0, "type"), ("Refused", 0, "type"), ("None", 0, "variant"), ("SELECT", 0, "string"), ("'x'", 0, "string"), ("missing", 0, "function"), ("load", 0, "function"), ("derive", 0, "attribute"), ("/// A", 0, "comment.doc")] {
            assert_eq!(colour_of("blood", code, token, nth), Some(key(name)), "{token}");
        }
        // A quote inside `${..}` does not end the string.
        let nested = "let a = \"${b.replace(\"/\", \"-\")}.zip\"\nlet c = 1\ntest \"it\" { }\n";
        assert_eq!(colour_of("blood", nested, "zip", 0), Some(key("string")));
        assert_eq!(colour_of("blood", nested, "replace", 0), Some(key("function")));
        assert_eq!(colour_of("blood", nested, "let", 1), Some(key("keyword")));
        assert_eq!(colour_of("blood", nested, "test", 0), Some(key("keyword")));
        // A hunk from the middle of a function.
        let hunk = "    }\n    let a = 1\n}\n\nfn b() {\n    return a\n";
        assert_eq!(colour_of("blood", hunk, "let", 0), Some(key("keyword")));
        assert_eq!(colour_of("blood", hunk, "return", 0), Some(key("keyword")));
        assert_eq!(for_path("src/app.blood"), "blood");
    }

    #[::core::prelude::v1::test]
    fn go_tokens() {
        let code = "package p\nfunc f(n int) string { return fmt.Sprint(n) }\n";
        assert_eq!(colour_of("go", code, "int", 0), Some(key("type")));
        assert_eq!(colour_of("go", code, "fmt", 0), Some(key("primary")));
        assert_eq!(colour_of("go", code, "Sprint", 0), Some(key("function")));
    }

    #[::core::prelude::v1::test]
    fn config_files() {
        let json = "{\"name\": \"demo\"}";
        assert_eq!(colour_of("json", json, "\"name\"", 0), Some(key("property")));
        assert_eq!(colour_of("json", json, "\"demo\"", 0), Some(key("string")));
        let css = ".a { color: red; }";
        assert_eq!(colour_of("css", css, "color", 0), Some(key("property")));
        assert_eq!(colour_of("css", css, "red", 0), Some(key("constant")));
        let docker = "FROM php:8.3\nRUN echo hi\n";
        assert_eq!(colour_of("dockerfile", docker, "FROM", 0), Some(key("keyword")));
        assert_eq!(colour_of("dockerfile", docker, "RUN", 0), Some(key("keyword")));
        let env = "APP_NAME=\"Demo\"\nAPP_URL=http://x\n";
        assert_eq!(colour_of("dotenv", env, "APP_NAME", 0), Some(key("property")));
        assert_eq!(colour_of("dotenv", env, "\"Demo\"", 0), Some(key("string")));
        assert_eq!(colour_of("dotenv", env, "http", 0), Some(key("string")));
        let xml = "<config a=\"b\"/>";
        assert_eq!(colour_of("xml", xml, "config", 0), Some(key("tag")));
        assert_eq!(colour_of("xml", xml, "\"b\"", 0), Some(key("string")));
    }

    /// The pool keeps one highlighter per language and gives the same answer each time.
    #[::core::prelude::v1::test]
    fn pooled_highlighter_is_reused_cleanly() {
        let a = "<?php $a = 1;";
        let b = "<?php\n// only a comment\n";
        let first = colour_of("php", a, "$a", 0);
        assert_eq!(colour_of("php", b, "//", 0), Some(key("comment")));
        assert_eq!(colour_of("php", a, "$a", 0), first);
    }

    #[::core::prelude::v1::test]
    fn a_php_hunk_from_mid_file_is_coloured_where_it_is() {
        // A review hunk: no `<?php`, so without one in front it would all be HTML text.
        let hunk = "    private const REQUIRED_FOR_COUNTRY = 'NL';\n    if (! $this->request->isPost()) {\n";
        let styles = highlight_piece("php", hunk, &dark());
        let at = |token: &str| {
            let start = hunk.find(token).unwrap();
            styles.iter().find(|(r, _)| r.start <= start && r.end > start).and_then(|(_, s)| s.color)
        };
        assert_eq!(at("$this"), Some(key("variable.special")));
        assert_eq!(at("'NL'"), Some(key("string")));
        assert!(styles.iter().all(|(r, _)| r.end <= hunk.len()));
    }
}
