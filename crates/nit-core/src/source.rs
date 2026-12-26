//! Tree-sitter grammars for source review and guard checks.
//!
//! Nit core cannot depend on the syntax highlighter, which imports core.
//! Both use the same language labels from [`crate::languages`]. Dotenv
//! assignments use Bash syntax. Dockerfile and Wolfram are highlight-only.

use std::path::Path;

use tree_sitter::{Parser, Tree};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum SourceLanguage {
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Tsx,
    Markdown,
    Html,
    Css,
    Json,
    Toml,
    Yaml,
    Bash,
    Awk,
    Go,
    C,
    Cpp,
    CSharp,
    Java,
    Ruby,
    Lua,
    Php,
    OCaml,
    Haskell,
    Elixir,
    Nix,
    Kotlin,
    Sql,
    Zig,
    Make,
    Lean,
    Swift,
    Dotenv,
}

impl SourceLanguage {
    pub(crate) fn from_label(label: &str) -> Option<Self> {
        Some(match label {
            "rust" => Self::Rust,
            "python" => Self::Python,
            "javascript" => Self::JavaScript,
            "typescript" => Self::TypeScript,
            "tsx" => Self::Tsx,
            "markdown" => Self::Markdown,
            "html" => Self::Html,
            "css" => Self::Css,
            "json" => Self::Json,
            "toml" => Self::Toml,
            "yaml" => Self::Yaml,
            "bash" => Self::Bash,
            "awk" => Self::Awk,
            "go" => Self::Go,
            "c" => Self::C,
            "cpp" => Self::Cpp,
            "csharp" => Self::CSharp,
            "java" => Self::Java,
            "ruby" => Self::Ruby,
            "lua" => Self::Lua,
            "php" => Self::Php,
            "ocaml" => Self::OCaml,
            "haskell" => Self::Haskell,
            "elixir" => Self::Elixir,
            "nix" => Self::Nix,
            "kotlin" => Self::Kotlin,
            "sql" => Self::Sql,
            "zig" => Self::Zig,
            "make" => Self::Make,
            "lean" => Self::Lean,
            "swift" => Self::Swift,
            "dotenv" => Self::Dotenv,
            _ => return None,
        })
    }

    pub(crate) fn detect(path: &Path) -> Result<Self, &'static str> {
        crate::languages::detect_by_path(path)
            .and_then(|info| Self::from_label(info.label))
            .ok_or("unsupported language")
    }

    pub(crate) fn ts_language(self) -> tree_sitter::Language {
        // All grammars on tree-sitter 0.25 expose `LANGUAGE: LanguageFn`;
        // lean4 still ships `fn language()`.
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::Markdown => tree_sitter_md::LANGUAGE.into(),
            Self::Html => tree_sitter_html::LANGUAGE.into(),
            Self::Css => tree_sitter_css::LANGUAGE.into(),
            Self::Json => tree_sitter_json::LANGUAGE.into(),
            Self::Toml => tree_sitter_toml_ng::LANGUAGE.into(),
            Self::Yaml => tree_sitter_yaml::LANGUAGE.into(),
            Self::Bash => tree_sitter_bash::LANGUAGE.into(),
            Self::Awk => tree_sitter_awk::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
            Self::C => tree_sitter_c::LANGUAGE.into(),
            Self::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Self::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
            Self::Java => tree_sitter_java::LANGUAGE.into(),
            Self::Ruby => tree_sitter_ruby::LANGUAGE.into(),
            Self::Lua => tree_sitter_lua::LANGUAGE.into(),
            Self::Php => tree_sitter_php::LANGUAGE_PHP.into(),
            Self::OCaml => tree_sitter_ocaml::LANGUAGE_OCAML.into(),
            Self::Haskell => tree_sitter_haskell::LANGUAGE.into(),
            Self::Elixir => tree_sitter_elixir::LANGUAGE.into(),
            Self::Nix => tree_sitter_nix::LANGUAGE.into(),
            Self::Kotlin => tree_sitter_kotlin_ng::LANGUAGE.into(),
            Self::Sql => tree_sitter_sequel::LANGUAGE.into(),
            Self::Zig => tree_sitter_zig::LANGUAGE.into(),
            Self::Make => tree_sitter_make::LANGUAGE.into(),
            Self::Lean => tree_sitter_lean4::LANGUAGE.into(),
            Self::Swift => tree_sitter_swift::LANGUAGE.into(),
            // Dotenv reuses the bash grammar; see the module-level
            // comment for the rationale.
            Self::Dotenv => tree_sitter_bash::LANGUAGE.into(),
        }
    }
}

/// The editor can use partial trees while the user is still typing.
pub(crate) fn parse(text: &str, path: &Path) -> Result<Tree, &'static str> {
    let lang = SourceLanguage::detect(path)?;
    let mut parser = Parser::new();
    parser
        .set_language(&lang.ts_language())
        .map_err(|_| "parser unavailable")?;
    parser.parse(text, None).ok_or("parser unavailable")
}

/// Reports and diffs require a complete tree before emitting any counts.
pub(crate) fn parse_complete(text: &str, path: &Path) -> Result<Tree, &'static str> {
    let tree = parse(text, path)?;
    if tree.root_node().has_error() {
        return Err("syntax error");
    }
    Ok(tree)
}

/// True only when a recognized code file parses as comments alone.
/// Include anonymous children so punctuation cannot be mistaken for a comment.
pub fn is_comment_only_source(text: &str, path: &Path) -> bool {
    if !crate::languages::detect_by_path(path).is_some_and(|lang| lang.is_code) {
        return false;
    }
    let Ok(tree) = parse_complete(text, path) else {
        return false;
    };
    let root = tree.root_node();
    let mut cursor = root.walk();
    root.child_count() > 0
        && root
            .children(&mut cursor)
            .all(|n| n.kind().ends_with("comment"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csharp_parses_classes_and_scripts_and_rejects_incomplete_source() {
        let path = Path::new("Reader.cs");
        let tree = parse_complete("class Reader { int Read() => 42; }", path).unwrap();
        assert_eq!(
            tree.root_node().named_child(0).unwrap().kind(),
            "class_declaration"
        );
        parse_complete("System.Console.WriteLine(42);", Path::new("example.csx")).unwrap();
        assert_eq!(
            parse_complete("class Reader {", path).unwrap_err(),
            "syntax error"
        );
    }

    #[test]
    fn comments_are_distinct_from_code_or_unrecognized_input() {
        for (path, text) in [
            ("lib.rs", "//! Placeholder.\n// No code yet."),
            ("lib.c", "/* not implemented */"),
            ("lib.py", "# Empty module"),
            ("lib.js", "// placeholder"),
        ] {
            assert!(is_comment_only_source(text, Path::new(path)), "{path}");
        }
        for (path, text) in [
            ("lib.rs", "/* comment */ pub fn f() {}"),
            ("lib.c", "/* incomplete"),
            ("lib.js", "// comment\n;"),
            ("lib.py", "'# this is a string'"),
            ("file.txt", "// valid replay data"),
            ("file.md", "# Title"),
            ("lib.rs", ""),
        ] {
            assert!(!is_comment_only_source(text, Path::new(path)), "{path}");
        }
    }

    #[test]
    fn every_analysis_grammar_loads() {
        let mut parser = Parser::new();
        for language in crate::languages::LANGUAGES {
            let label = language.label;
            if matches!(label, "dockerfile" | "wolfram") {
                continue;
            }
            let grammar = SourceLanguage::from_label(label)
                .unwrap_or_else(|| panic!("missing grammar for {label}"));
            parser
                .set_language(&grammar.ts_language())
                .unwrap_or_else(|err| panic!("{label}: {err}"));
        }
    }
}
