//! File icons by name / extension (port of `fileIcons.ts`): a Lucide glyph or a 1–2 letter
//! badge, tinted per language. OWNER: shell agent.
use crate::assets::Lucide;
use crate::theme::u;
use gpui::*;
use gpui_component::Icon;

#[derive(Clone, Copy)]
pub enum Glyph {
    Icon(&'static str),
    Letters(&'static str),
}

#[derive(Clone, Copy)]
pub struct FileIcon {
    pub glyph: Glyph,
    pub tone: u32,
}

const PLAIN: u32 = 0x8b8e90;

fn letters(t: &'static str, tone: u32) -> FileIcon {
    FileIcon { glyph: Glyph::Letters(t), tone }
}
fn icon(i: &'static str, tone: u32) -> FileIcon {
    FileIcon { glyph: Glyph::Icon(i), tone }
}

pub fn for_name(name: &str) -> FileIcon {
    let lower = name.to_lowercase();
    match lower.as_str() {
        "dockerfile" | "containerfile" | "docker-compose.yml" | "docker-compose.yaml" | "compose.yml" | "compose.yaml" => return icon("box", 0x4f9cf9),
        "readme" | "readme.md" | "readme.txt" => return icon("book-open", 0x74ade8),
        "license" | "license.md" | "licence" | "copying" => return icon("scale", 0xe5c07b),
        ".gitignore" | ".gitattributes" | ".gitmodules" | ".gitkeep" => return icon("git-branch", 0xd19a66),
        ".env" | ".env.local" | ".env.example" | ".env.dist" => return icon("key", 0xe5c07b),
        "makefile" | "justfile" => return icon("terminal", 0x7ec699),
        "cargo.lock" | "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml" | "composer.lock" | "bun.lockb" | "go.sum" => return icon("lock", PLAIN),
        _ => {}
    }
    if lower.starts_with(".env.") {
        return icon("key", 0xe5c07b);
    }
    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "php" | "phtml" => letters("P", 0x8892bf),
        "js" | "mjs" | "cjs" => letters("JS", 0xe5c07b),
        "ts" | "mts" | "cts" => letters("TS", 0x4f8ff7),
        "jsx" | "tsx" => letters(if ext == "jsx" { "JX" } else { "TX" }, 0x56b6c2),
        "vue" => letters("V", 0x7ec699),
        "go" => letters("GO", 0x56b6c2),
        "rs" => letters("RS", 0xd19a66),
        "blood" => icon("blood", 0xc4283a),
        "py" => letters("PY", 0x74ade8),
        "rb" => letters("RB", 0xe06c75),
        "java" => letters("J", 0xd19a66),
        "kt" | "kts" => letters("KT", 0xc678dd),
        "swift" => letters("SW", 0xe06c75),
        "c" => letters("C", 0x74ade8),
        "h" => letters("H", 0x74ade8),
        "cpp" | "cc" | "cxx" => letters("C+", 0x74ade8),
        "hpp" => letters("H+", 0x74ade8),
        "cs" => letters("C#", 0xc678dd),
        "md" | "markdown" | "mdx" => letters("M", 0x74ade8),
        "sql" => letters("SQ", 0xe5c07b),
        "sh" | "bash" | "zsh" | "fish" | "nu" | "ps1" => icon("terminal", 0x7ec699),
        "json" | "jsonc" => icon("braces", 0xe5c07b),
        "yaml" | "yml" | "toml" | "ini" | "conf" | "cfg" | "properties" | "editorconfig" | "neon" => icon("settings-2", 0x8b8e90),
        "xml" | "html" | "htm" | "xsd" | "svg" => icon("code", if ext == "svg" { 0xd19a66 } else { 0xe06c75 }),
        "css" | "scss" | "sass" | "less" => icon("hash", 0xc678dd),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico" | "bmp" | "avif" => icon("image", 0xc678dd),
        "lock" => icon("lock", PLAIN),
        "env" => icon("key", 0xe5c07b),
        "txt" | "log" | "pdf" => icon("file-text", PLAIN),
        "csv" | "tsv" => icon("table", 0x7ec699),
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" | "phar" | "jar" => icon("archive", 0xd19a66),
        "pem" | "key" | "crt" | "pub" => icon("key", 0xe5c07b),
        "mp4" | "mov" | "webm" => icon("file-video", PLAIN),
        "mp3" | "wav" | "ogg" | "flac" => icon("file-audio", PLAIN),
        _ => icon("file", PLAIN),
    }
}

/// The icon element for a file name, `size` px at 100% zoom; `colored` false draws it muted.
pub fn element(name: &str, size: f32, colored: bool, muted: Hsla) -> AnyElement {
    let spec = for_name(name);
    let tone: Hsla = if colored { rgb(spec.tone).into() } else { muted };
    match spec.glyph {
        Glyph::Icon(i) => Icon::new(Lucide(i)).size(u(size)).text_color(tone).into_any_element(),
        Glyph::Letters(t) => div()
            .w(u(size + 2.))
            .flex_none()
            .flex()
            .justify_center()
            .text_size(u(if t.len() > 1 { size * 0.62 } else { size * 0.8 }))
            .font_weight(FontWeight::BOLD)
            .text_color(tone)
            .child(t)
            .into_any_element(),
    }
}
