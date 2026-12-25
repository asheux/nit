//! Verification accepts unregistered source languages without expanding the
//! polling watcher, fuzzy picker or parser-driven source review.
use std::path::{Component, Path};

pub(super) fn output_dir(name: &str) -> bool {
    matches!(
        name,
        "build"
            | "dist"
            | "out"
            | "_build"
            | "coverage"
            | "generated"
            | "__generated__"
            | "venv"
            | "site-packages"
            | "Pods"
            | "DerivedData"
    )
}

pub(crate) fn is_model_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.ends_with(".nit-model.json"))
}

// A name-only filter cannot establish that a candidate is source or even
// UTF-8. The worker checks size, regular-file status, containment and content.
const METADATA: &[&str] = &[
    "txt",
    "rst",
    "adoc",
    "mdx",
    "rtf",
    "pdf",
    "doc",
    "docx",
    "ppt",
    "pptx",
    "xls",
    "xlsx",
    "csv",
    "tsv",
    "jsonl",
    "ndjson",
    "json5",
    "xml",
    "ini",
    "cfg",
    "conf",
    "properties",
    "pbxproj",
    "env",
    "plist",
    "lock",
    "log",
    "map",
    "diff",
    "patch",
    "pem",
    "key",
    "crt",
    "p12",
];
const ASSETS: &[&str] = &[
    "png", "jpg", "jpeg", "bmp", "gif", "webp", "ico", "svg", "avif", "tif", "tiff", "heic", "mov",
    "mp4", "webm", "avi", "mkv", "mp3", "wav", "ogg", "flac", "m4a", "woff", "woff2", "ttf", "otf",
    "eot", "zip", "tar", "gz", "tgz", "bz2", "xz", "zst", "7z", "rar", "dmg",
];
const ARTIFACTS: &[&str] = &[
    "out", "exe", "dll", "so", "dylib", "a", "o", "obj", "lib", "bin", "wasm", "class", "jar",
    "war", "apk", "pyc", "pyo", "rlib", "rmeta", "pdb", "db", "sqlite", "sqlite3", "dat", "tmp",
    "bak", "swp", "ipynb",
];

/// Pass workspace-relative paths to also exclude hidden and output folders.
/// The workspace walker already makes that decision before visiting children.
pub(crate) fn is_verification_file(path: &Path) -> bool {
    if path.is_relative()
        && path.parent().is_some_and(|p| {
            p.components().any(|part| match part {
                Component::Normal(name) => {
                    let name = name.to_string_lossy();
                    super::is_excluded_directory(&name, &[]) || output_dir(&name)
                }
                Component::CurDir => false,
                _ => true,
            })
        })
    {
        return false;
    }
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if name.starts_with('.') || name.ends_with('~') {
        return false;
    }
    if is_model_file(path) {
        return true;
    }
    // Retain the worker's explicit generated/minified skip accounting for
    // recognised sources. Known data formats (including ordinary JSON) stay out.
    if let Some(language) = nit_core::languages::detect_by_path(path) {
        return language.is_code;
    }
    let name = name.to_ascii_lowercase();
    if matches!(
        name.as_str(),
        "readme"
            | "license"
            | "licence"
            | "copying"
            | "authors"
            | "notice"
            | "changelog"
            | "contributing"
            | "security"
            | "version"
            | "go.mod"
            | "go.sum"
            | "go.work"
            | "go.work.sum"
            | "bun.lockb"
    ) || nit_core::genome_report::delta::is_generated("", path)
    {
        return false;
    }
    !name.rsplit_once('.').is_some_and(|(_, ext)| {
        METADATA.contains(&ext) || ASSETS.contains(&ext) || ARTIFACTS.contains(&ext)
    })
}

/// Return the earliest suspicious character without reproducing file content.
/// Literal examples and intentional bidirectional text can also be flagged.
pub(crate) fn text_warning(text: &str) -> Option<String> {
    for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim_start();
        // Accept extended conflict-marker sizes and the diff3 base marker.
        // A run within a string or followed by an operator is not a marker.
        if let Some(c @ ('<' | '>' | '=' | '|')) = line.chars().next() {
            let tail = line.trim_start_matches(c);
            if line.len() - tail.len() >= 7
                && (tail.is_empty() || tail.starts_with(char::is_whitespace))
            {
                return Some(format!(
                    "Merge conflict marker on line {} (U+{:04X})",
                    index + 1,
                    c as u32
                ));
            }
        }
        if let Some(c) = line
            .chars()
            .find(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        {
            return Some(format!(
                "Unicode direction control on line {} (U+{:04X})",
                index + 1,
                c as u32
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_watcher::{is_trackable_source, startup_files, walk_source_files};
    use std::fs;

    #[test]
    fn verification_scope_is_independent_of_watching_and_parser_support() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let files = [
            "main.rs",
            "readme.md",
            "job.nit-model.json",
            "config.json",
            "src/run",
            "src/lib.newlang",
            "build/artifact.js",
            "private/skip.rs",
            ".hidden.py",
            "node_modules/helper.js",
            "assets/icon.png",
        ];
        for name in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let ignored = vec!["private".into()];
        let mut verification = startup_files(root, ignored.clone())
            .map(Result::unwrap)
            .collect::<Vec<_>>();
        verification.sort();
        assert_eq!(
            verification,
            [
                "job.nit-model.json",
                "main.rs",
                "src/lib.newlang",
                "src/run"
            ]
            .map(|p| root.join(p))
        );
        let mut tracked = walk_source_files(root, &ignored);
        tracked.sort();
        assert_eq!(
            tracked,
            [
                ".hidden.py",
                "build/artifact.js",
                "config.json",
                "job.nit-model.json",
                "main.rs",
                "readme.md"
            ]
            .map(|p| root.join(p))
        );
        assert!(!is_trackable_source(Path::new("src/run")));
        assert!(!is_trackable_source(Path::new("src/lib.newlang")));
    }

    #[test]
    fn keeps_unknown_languages_and_explicit_models_but_omits_metadata_and_outputs() {
        for name in [
            "src/run",
            "./src/engine.newlang",
            "module.m",
            "order.nit-model.json",
            "main.generated.rs",
        ] {
            assert!(is_verification_file(Path::new(name)), "{name}");
        }
        for name in [
            "readme",
            "LICENSE",
            "Cargo.toml",
            "Cargo.lock",
            "go.sum",
            "notes.md",
            "go.mod",
            "package.json",
            "sample.jsonc",
            "pnpm-lock.yaml",
            "order.nit-model.json.bak",
            "config.ini",
            "bundle.min.newlang",
            "data.sqlite",
            "compiled.wasm",
            "song.ogg",
            "img.PNG",
            "archive.tar.gz",
            ".env",
            ".hidden.rs",
            ".git/rules.newlang",
            "src/.hidden/tool",
            "dist/tool",
            "vendor/run",
            "target/release/nit",
            "generated/handler.rs",
            "../outside",
        ] {
            assert!(!is_verification_file(Path::new(name)), "{name}");
        }
        assert!(is_model_file(Path::new("subdir/test.nit-model.json")));
        assert!(!is_model_file(Path::new("order.json")));
        assert!(!is_model_file(Path::new("test.nit-model.json.bak")));
    }

    #[test]
    fn limits_are_applied_by_the_caller_and_the_walk_resumes_without_duplicates() {
        let temp = tempfile::tempdir().unwrap();
        for n in 0..20 {
            fs::write(temp.path().join(format!("file{n}.newlang")), [0, 255]).unwrap();
        }
        // Even invalid UTF-8 is offered for the worker's bounded content check.
        let mut walk = startup_files(temp.path(), vec![]).map(Result::unwrap);
        let mut paths: std::collections::BTreeSet<_> = walk.by_ref().take(3).collect();
        assert_eq!(paths.len(), 3);
        paths.extend(walk);
        assert_eq!(paths.len(), 20);
    }

    #[test]
    fn queued_directory_replaced_by_source_is_a_walk_failure() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        let mut files = startup_files(&root, Vec::new());
        fs::remove_dir(&root).unwrap();
        fs::write(&root, "now a regular file").unwrap();
        assert_eq!(files.next(), Some(Err(root.clone())));
        assert_eq!(files.next(), None);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_subdirectory_makes_an_otherwise_clean_scan_incomplete() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let private = root.join("private");
        fs::create_dir(&private).unwrap();
        fs::write(root.join("ok.py"), "if x > 3 and x < 6: pass").unwrap();
        fs::write(private.join("bad.py"), "if x > 7 and x < 6: pass").unwrap();
        let scan = || crate::app::scan_saved_sources(root).unwrap();
        assert_eq!(scan().status, "findings");

        let original = private.metadata().unwrap().permissions();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o000)).unwrap();
        // Elevated users may still read mode 000 directories.
        let blocked = fs::read_dir(&private).is_err();
        let result = crate::app::scan_saved_sources(root);
        fs::set_permissions(&private, original).unwrap();
        if blocked {
            let report = result.unwrap();
            assert_eq!(report.status, "incomplete");
            assert_eq!(report.coverage.parsed, 1);
            assert_eq!(report.coverage.skipped, 1);
            assert!(report.coverage.issues[0].contains("private"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn verification_walk_skips_linked_files_directories_and_roots() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let outside = temp.path().join("outside");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("run"), "").unwrap();
        symlink(outside.join("run"), workspace.join("run")).unwrap();
        symlink(&outside, workspace.join("dir")).unwrap();
        symlink(&workspace, workspace.join("recursive")).unwrap();
        assert_eq!(startup_files(&workspace, vec![]).next(), None);
        assert_eq!(
            startup_files(&workspace.join("dir"), vec![]).next(),
            Some(Err(workspace.join("dir")))
        );
    }

    #[test]
    fn reports_only_the_first_marker_with_its_line_and_codepoint() {
        for (marker, code) in [
            ("<<<<<<< HEAD", "003C"),
            ("||||||| base", "007C"),
            ("=======", "003D"),
            ("  >>>>>>>>> branch", "003E"),
        ] {
            let text = format!("ok\r\n{marker}\r\n\u{202e}");
            assert_eq!(
                text_warning(&text),
                Some(format!("Merge conflict marker on line 2 (U+{code})"))
            );
        }
        assert!(text_warning("\u{feff}<<<<<<< ours").is_some());
        assert_eq!(
            text_warning("let s = \"<<<<<<< HEAD\";\n<<<<<<\n=======x\n"),
            None
        );
    }

    #[test]
    fn warns_on_direction_controls_but_allows_multilingual_text() {
        assert_eq!(text_warning("שלום\nالعربية\nこんにちは\n"), None);
        for code in (0x202a..=0x202e).chain(0x2066..=0x2069) {
            let control = char::from_u32(code).unwrap();
            let text = format!("ok\nprint('hello{control}world')\n=======");
            assert_eq!(
                text_warning(&text),
                Some(format!(
                    "Unicode direction control on line 2 (U+{code:04X})"
                ))
            );
        }
        let long = format!("{}\u{2069}", "a\n".repeat(260_000));
        assert_eq!(
            text_warning(&long).as_deref(),
            Some("Unicode direction control on line 260001 (U+2069)")
        );
    }
}
