//! File icons use the same language registry as the editor. The default
//! symbols fit ordinary terminal fonts. Nerd Fonts v3 code points are
//! listed at https://www.nerdfonts.com/cheat-sheet (no font is bundled).
use std::sync::LazyLock;

use nit_syntax::LanguageId;
use ratatui::style::Color;

use super::Theme;
use std::path::Path;

pub(super) static NERD: LazyLock<bool> =
    LazyLock::new(|| std::env::var("NIT_TREE_ICONS").is_ok_and(|s| s.eq_ignore_ascii_case("nerd")));

#[derive(Clone, Copy)]
pub(super) struct Icon {
    pub glyph: &'static str,
    pub color: Color,
}

pub(super) fn directory(open: bool, loading: bool, nerd: bool, theme: &Theme) -> Icon {
    let glyph = match (open, loading, nerd) {
        (_, true, _) => "…",
        (true, _, true) => "\u{f07c}",
        (false, _, true) => "\u{f07b}",
        (true, _, false) => "▾",
        (false, _, false) => "›",
    };
    Icon {
        glyph,
        color: if open { theme.accent } else { theme.hl.r#type },
    }
}

pub(super) fn file(name: &str, nerd: bool, theme: &Theme) -> Icon {
    use LanguageId::*;
    let hl = &theme.hl;
    // Keep the usual lowercase path entirely borrowed. The same
    // normalized name is used for special files, languages and extensions.
    let lower;
    let name = if name.bytes().any(|b| b.is_ascii_uppercase()) {
        lower = name.to_ascii_lowercase();
        lower.as_str()
    } else {
        name
    };
    let symbol = |plain, logo, color| Icon {
        glyph: if nerd { logo } else { plain },
        color,
    };
    // Match conventional project files before the more generic language.
    match name {
        "readme" | "readme.md" | "readme.rst" | "readme.txt" => {
            return symbol("≡", "\u{e66a}", hl.heading)
        }
        "agents.md" | "claude.md" | "gemini.md" | "copilot-instructions.md" => {
            return symbol("✦", "\u{e601}", hl.keyword)
        }
        "license" | "license.md" | "license.txt" | "licence" | "copying" | "notice" => {
            return symbol("§", "\u{e60a}", hl.function)
        }
        ".gitignore" | ".gitattributes" | ".gitmodules" | ".gitconfig" => {
            return symbol("±", "\u{e702}", hl.number)
        }
        "cargo.toml" => return symbol("◈", "\u{e68b}", hl.number),
        "package.json" => return symbol("◈", "\u{e616}", hl.string),
        "go.mod" => return symbol("Go", "\u{e724}", hl.link),
        "pyproject.toml" | "requirements.txt" | "setup.cfg" => {
            return symbol("Py", "\u{e73c}", hl.r#type)
        }
        "jsconfig.json" => return symbol("JS", "\u{e781}", hl.function),
        "tsconfig.json" => return symbol("TS", "\u{e69d}", hl.r#type),
        "justfile" | ".justfile" | "cmakelists.txt" | "procfile" | "build" | "meson.build" => {
            return symbol("⚙", "\u{e673}", hl.function)
        }
        "package-lock.json" | "pnpm-lock.yaml" | "go.sum" | "bun.lockb" => {
            return symbol("◇", "\u{e672}", theme.muted)
        }
        ".editorconfig" | ".npmrc" | ".prettierrc" | ".eslintrc" => {
            return symbol("⚙", "\u{e615}", hl.property)
        }
        ".bashrc" | ".zshrc" | ".profile" | ".bash_profile" => {
            return symbol(">_", "\u{e691}", hl.string)
        }
        _ => {}
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let language = nit_core::languages::detect_by_lowercase_name(name)
        .and_then(|info| LanguageId::from_label(info.label))
        .unwrap_or(PlainText);
    match language {
        Rust => symbol("Rs", "\u{e7a8}", hl.number),
        Python => symbol("Py", "\u{e73c}", hl.r#type),
        JavaScript if ext == "jsx" => symbol("⚛", "\u{e7ba}", hl.link),
        JavaScript => symbol("JS", "\u{e781}", hl.function),
        TypeScript => symbol("TS", "\u{e628}", hl.r#type),
        Tsx => symbol("⚛", "\u{e7ba}", hl.r#type),
        Markdown => symbol("#", "\u{e609}", hl.heading),
        Html => symbol("<>", "\u{e60e}", hl.number),
        Css => symbol("#", "\u{e614}", hl.keyword),
        Json => symbol("{}", "\u{e60b}", hl.function),
        Toml => symbol("[]", "\u{e6b2}", hl.property),
        Yaml => symbol("Y", "\u{e6a8}", hl.keyword_control),
        Bash => symbol(">_", "\u{e691}", hl.string),
        Awk => symbol("Aw", "\u{ea85}", hl.function),
        Go => symbol("Go", "\u{e724}", hl.link),
        C => symbol("C", "\u{e649}", hl.r#type),
        Cpp => symbol("C+", "\u{e646}", hl.r#type),
        CSharp => symbol("C#", "\u{e648}", hl.keyword),
        Java => symbol("J", "\u{e738}", hl.number),
        Ruby => symbol("◆", "\u{e739}", hl.keyword_control),
        Lua => symbol("Lu", "\u{e620}", hl.r#type),
        Php => symbol("Ph", "\u{e608}", hl.keyword),
        OCaml => symbol("ML", "\u{e67a}", hl.number),
        Haskell => symbol("λ", "\u{e61f}", hl.keyword),
        Elixir => symbol("Ex", "\u{e62d}", hl.keyword),
        Nix => symbol("✳", "\u{e843}", hl.r#type),
        Kotlin => symbol("Kt", "\u{e634}", hl.keyword),
        Sql => symbol("DB", "\u{e64d}", hl.link),
        Zig => symbol("Z", "\u{e6a9}", hl.function),
        Make => symbol("⚙", "\u{e673}", hl.function),
        Lean => symbol("∀", "\u{f0fc8}", hl.property),
        Swift => symbol("Sw", "\u{e699}", hl.number),
        Dockerfile => symbol("▦", "\u{e7b0}", hl.r#type),
        Dotenv => symbol("$", "\u{e690}", hl.function),
        Wolfram => symbol("W", "\u{e956}", hl.number),
        // Files commonly found in mixed-language projects without a grammar in nit.
        PlainText => match ext {
            "lock" => symbol("◇", "\u{e672}", theme.muted),
            "pyi" | "pyw" | "pyx" => symbol("Py", "\u{e73c}", hl.r#type),
            "ipynb" => symbol("Nb", "\u{e678}", hl.number),
            "mts" | "cts" => symbol("TS", "\u{e628}", hl.r#type),
            "mdx" => symbol("#", "\u{e609}", hl.heading),
            "ps1" | "psm1" | "psd1" => symbol("PS", "\u{e683}", hl.r#type),
            "bat" | "cmd" => symbol(">_", "\u{ea85}", hl.string),
            "vue" => symbol("V", "\u{e6a0}", hl.string),
            "svelte" => symbol("Sv", "\u{e697}", hl.number),
            "astro" => symbol("As", "\u{e6b3}", hl.keyword),
            "dart" => symbol("Da", "\u{e64c}", hl.link),
            "jl" => symbol("Jl", "\u{e624}", hl.keyword),
            "r" | "rmd" => symbol("R", "\u{e68a}", hl.r#type),
            "scala" | "sc" => symbol("Sc", "\u{e68e}", hl.number),
            "gradle" | "groovy" => symbol("Gr", "\u{e660}", hl.link),
            "fs" | "fsx" | "fsi" => symbol("F#", "\u{e65a}", hl.r#type),
            "erl" | "hrl" => symbol("Er", "\u{e7b1}", hl.keyword_control),
            "pl" | "pm" => symbol("Pl", "\u{e67e}", hl.r#type),
            "clj" | "cljs" | "cljc" | "edn" => symbol("Cl", "\u{e642}", hl.string),
            "lisp" | "el" | "scm" | "rkt" => symbol("λ", "\u{e6b0}", hl.r#type),
            "asm" | "s" => symbol("01", "\u{e637}", hl.number),
            "f" | "f90" | "f95" | "f03" | "f08" => symbol("F", "\u{e7de}", hl.keyword),
            "nim" => symbol("Ni", "\u{e677}", hl.function),
            "sol" => symbol("So", "\u{e8a6}", hl.property),
            "wasm" | "wat" => symbol("Wm", "\u{e6a1}", hl.keyword),
            "cu" | "cuh" => symbol("Cu", "\u{e64b}", hl.string),
            "tex" | "bib" | "sty" => symbol("Te", "\u{e69b}", hl.property),
            "tf" | "tfvars" | "hcl" => symbol("Tf", "\u{e69a}", hl.keyword),
            "graphql" | "gql" => symbol("Gq", "\u{e662}", hl.keyword_control),
            "db" | "sqlite" | "sqlite3" => symbol("DB", "\u{e64d}", hl.link),
            "xml" | "xsl" | "xsd" | "plist" | "csproj" => symbol("<>", "\u{e619}", hl.string),
            "csv" | "tsv" | "xlsx" | "parquet" => symbol("▦", "\u{e64a}", hl.string),
            "ini" | "conf" | "cfg" | "config" | "properties" => {
                symbol("⚙", "\u{e615}", hl.property)
            }
            "zip" | "tar" | "gz" | "bz2" | "xz" | "7z" | "rar" | "zst" => {
                symbol("▥", "\u{e6aa}", hl.function)
            }
            "png" | "jpg" | "jpeg" | "svg" | "gif" | "webp" | "avif" | "ico" | "bmp" | "heic" => {
                symbol("▧", "\u{e60d}", hl.keyword)
            }
            "mp3" | "wav" | "ogg" | "flac" | "m4a" => symbol("♫", "\u{e638}", hl.keyword_control),
            "mkv" | "mp4" | "mov" | "webm" => symbol("▶", "\u{e69f}", hl.keyword_control),
            "otf" | "ttf" | "woff" | "woff2" => symbol("Aa", "\u{e659}", hl.keyword),
            "pdf" => symbol("▤", "\u{e67d}", hl.number),
            "txt" | "rst" | "adoc" | "log" => symbol("≡", "\u{e64e}", theme.muted),
            _ => symbol("□", "\u{e64e}", theme.muted),
        },
    }
}
