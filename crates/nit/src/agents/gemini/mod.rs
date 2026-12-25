mod classify;
mod js_parser;

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use classify::{classify_gemini_model, record_if_better, ModelCandidate};

pub(crate) use js_parser::parse_gemini_models_from_source;

pub(crate) fn select_current_gemini_models(raw_models: Vec<String>) -> Vec<String> {
    let mut deduplicated = raw_models;
    deduplicated.sort();
    deduplicated.dedup();

    let mut best_per_family: HashMap<String, ModelCandidate> = HashMap::new();

    for model_id in &deduplicated {
        let Some(classified) = classify_gemini_model(model_id) else {
            continue;
        };
        record_if_better(&mut best_per_family, classified, model_id);
    }

    let mut selected: Vec<String> = best_per_family
        .into_values()
        .map(|winner| winner.full_identifier)
        .collect();
    selected.sort();
    selected
}

// Positional Gemini CLI arguments are prompts. Discovery only reads the
// declarative set of model IDs shipped with the installed Node package.
const CATALOG: &str = "@google/gemini-cli-core/dist/src/config/models.js";
const MAX_BYTES: u64 = 256 * 1024;

pub(super) fn catalog_path(exe: &Path) -> Option<PathBuf> {
    let entry = fs::canonicalize(exe).ok()?;
    let dir = entry.parent()?;
    // npm/Homebrew symlinks point to the package's dist/index.js. Only
    // search a hoisted dependency inside the corresponding node_modules.
    let package = dir.parent().filter(|p| p.ends_with("@google/gemini-cli"));
    let hoisted = package
        .and_then(Path::parent)
        .and_then(Path::parent)
        .filter(|p| p.ends_with("node_modules"));
    // Windows npm launcher shims live alongside node_modules.
    let roots = [
        package.map(|p| p.join("node_modules")),
        hoisted.map(Path::to_path_buf),
        Some(dir.join("node_modules/@google/gemini-cli/node_modules")),
        Some(dir.join("node_modules")),
    ];
    roots
        .into_iter()
        .flatten()
        .map(|root| root.join(CATALOG))
        .find(|path| fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES))
}

pub(super) fn read_catalog(path: &Path) -> Vec<String> {
    let mut source = String::new();
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    if file
        .take(MAX_BYTES + 1)
        .read_to_string(&mut source)
        .is_err()
        || source.len() as u64 > MAX_BYTES
    {
        return Vec::new();
    }
    select_current_gemini_models(parse_gemini_models_from_source(&source))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_local_catalog_and_rejects_noise() {
        let tmp = tempfile::tempdir().unwrap();
        let package = tmp.path().join("node_modules/@google/gemini-cli");
        let entry = package.join("dist/index.js");
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(&entry, "throw new Error('do not execute');").unwrap();
        assert!(catalog_path(&entry).is_none());
        let hoisted = tmp.path().join("node_modules").join(CATALOG);
        let nested = package.join("node_modules").join(CATALOG);
        for file in [&hoisted, &nested] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(
                file,
                r#"export const MODEL = "gemini-2.5-pro";
export const VALID_GEMINI_MODELS = new Set([
    MODEL, 'gemini-3-flash', 'gemini-3-image', 'invalid', 'gemini-3-bad name',
]);"#,
            )
            .unwrap();
            let path = catalog_path(&entry).unwrap();
            assert_eq!(path, fs::canonicalize(file).unwrap());
            assert_eq!(read_catalog(&path), ["gemini-2.5-pro", "gemini-3-flash"]);
        }
        fs::write(&nested, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        assert!(read_catalog(&nested).is_empty());
        assert_eq!(
            catalog_path(&entry),
            Some(fs::canonicalize(hoisted).unwrap())
        );
        assert!(select_current_gemini_models(vec!["gemini-2.5-image".into()]).is_empty());
    }
}
