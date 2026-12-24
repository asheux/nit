//! Only explicit enrollment writes a profile. Never look in the checkout
//! for startup instructions, even when the workspace contains our state dir.

use anyhow::{ensure, Context, Result};
use nit_utils::{paths, stable_hash_bytes, write_atomic};
use nit_verify::Plan;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};

const MAX_PROFILE: u64 = 128 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    root: PathBuf,
    inputs: Vec<PathBuf>, // Harness first, then the implementation files.
    harness_blake3: String,
    unwind: u32,
}

struct Store {
    root: PathBuf,
    file: PathBuf,
}

fn store(root: &Path) -> Result<Option<Store>> {
    let Some(base) = paths::state_dir().or_else(paths::data_dir) else {
        return Ok(None);
    };
    Store::new(root, &base)
}

pub(crate) fn load(root: &Path) -> Result<Option<Plan>> {
    match store(root)? {
        Some(store) => store.load(),
        None => Ok(None),
    }
}

pub(crate) fn remember(root: &Path, plan: &Plan) -> Result<()> {
    store(root)?
        .context("remembering a proof requires a state directory outside the workspace")?
        .remember(plan)
}

pub(crate) fn forget(root: &Path) -> Result<bool> {
    let Some(store) = store(root)? else {
        return Ok(false);
    };
    match fs::remove_file(store.file) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

impl Store {
    fn new(root: &Path, base: &Path) -> Result<Option<Self>> {
        let root = root.canonicalize()?;
        let dir = base.join("proofs");
        // Check existing ancestors too, before creating anything. This also
        // catches a symlink in the state path pointing into the workspace.
        if !dir.is_absolute() || dir.starts_with(&root) {
            return Ok(None);
        }
        for ancestor in dir.ancestors() {
            match ancestor.canonicalize() {
                Ok(path) if path.starts_with(&root) => return Ok(None),
                Ok(_) => {}
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                Err(err) => return Err(err.into()),
            }
        }
        // The hash is just an index. Check the full workspace on every read.
        let key = stable_hash_bytes(root.as_os_str().as_encoded_bytes());
        let file = dir.join(format!("{key:016x}.json"));
        Ok(Some(Self { root, file }))
    }

    fn remember(&self, plan: &Plan) -> Result<()> {
        ensure!(
            plan.direct_inputs_within(&self.root) && plan.sources().next().is_some(),
            "remembered proofs require direct workspace paths and at least one implementation file"
        );
        let inputs = plan
            .input_paths()
            .map(|path| path.strip_prefix(&self.root).map(Path::to_path_buf))
            .collect::<Result<Vec<_>, _>>()?;
        let data = serde_json::to_vec(&Profile {
            root: self.root.clone(),
            inputs,
            harness_blake3: plan.harness_digest(),
            unwind: plan.unwind(),
        })?;
        ensure!(data.len() as u64 <= MAX_PROFILE, "proof profile too large");
        fs::create_dir_all(self.file.parent().context("invalid state path")?)?;
        write_atomic(&self.file, |writer| writer.write_all(&data))?;
        Ok(())
    }

    fn load(&self) -> Result<Option<Plan>> {
        let meta = match self.file.symlink_metadata() {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        ensure!(
            meta.is_file() && meta.len() <= MAX_PROFILE,
            "invalid proof profile"
        );
        let mut data = Vec::new();
        fs::File::open(&self.file)?
            .take(MAX_PROFILE + 1)
            .read_to_end(&mut data)?;
        ensure!(data.len() as u64 <= MAX_PROFILE, "proof profile too large");
        let profile: Profile = serde_json::from_slice(&data).context("invalid proof profile")?;
        ensure!(
            profile.root == self.root,
            "proof profile workspace mismatch"
        );
        ensure!(
            (2..=129).contains(&profile.inputs.len()),
            "invalid proof input count"
        );
        let mut inputs = Vec::new();
        for relative in profile.inputs {
            ensure!(
                relative
                    .components()
                    .all(|part| matches!(part, Component::Normal(_))),
                "invalid remembered proof path"
            );
            let path = self.root.join(relative);
            ensure!(
                path.canonicalize()? == path,
                "remembered proof input redirected"
            );
            inputs.push(path);
        }
        let plan = Plan::new(&inputs[0], &inputs[1..], profile.unwind, 60)?;
        ensure!(
            plan.input_paths().eq(inputs.iter().map(PathBuf::as_path)) && plan.within(&self.root),
            "remembered proof input redirected"
        );
        ensure!(
            plan.harness_digest() == profile.harness_blake3,
            "remembered proof harness changed"
        );
        Ok(Some(plan))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(base: &Path) -> Result<(Store, Plan)> {
        let root = base.join("workspace");
        fs::create_dir_all(root.join("src"))?;
        let harness = root.join("proof.c");
        let source = root.join("src/code.c");
        fs::write(&harness, "reviewed")?;
        fs::write(&source, "v1")?;
        let store = Store::new(&root, &base.join("state"))?.unwrap();
        Ok((store, Plan::new(&harness, &[source], 42, 60)?))
    }

    #[test]
    fn only_the_reviewed_harness_is_pinned() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (store, plan) = fixture(temp.path())?;
        assert!(store.load()?.is_none());
        store.remember(&plan)?;
        fs::write(store.root.join("src/code.c"), "v2")?;
        let loaded = store.load()?.unwrap();
        assert!(loaded.input_paths().eq(plan.input_paths()));
        assert_eq!(loaded.unwind(), 42);
        fs::write(store.root.join("proof.c"), "unreviewed")?;
        assert!(store
            .load()
            .unwrap_err()
            .to_string()
            .contains("harness changed"));
        Ok(())
    }

    #[test]
    fn profiles_are_external_bounded_and_workspace_specific() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (store, plan) = fixture(temp.path())?;
        assert!(Store::new(&store.root, &store.root.join(".nit"))?.is_none());
        store.remember(&plan)?;
        let other = temp.path().join("other");
        fs::create_dir(&other)?;
        let other = Store::new(&other, &temp.path().join("state"))?.unwrap();
        assert!(other.load()?.is_none());
        fs::copy(&store.file, &other.file)?;
        assert!(other.load().is_err());
        let mut data = fs::read(&store.file)?;
        data.resize(MAX_PROFILE as usize + 1, b' ');
        fs::write(&store.file, data)?;
        assert!(store.load().is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn redirected_sources_and_profile_files_are_refused() -> Result<()> {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir()?;
        let (store, plan) = fixture(temp.path())?;
        store.remember(&plan)?;
        fs::rename(store.root.join("src"), temp.path().join("outside"))?;
        symlink(temp.path().join("outside"), store.root.join("src"))?;
        assert!(store.load().is_err());
        fs::remove_file(store.root.join("src"))?;
        fs::rename(temp.path().join("outside"), store.root.join("src"))?;
        assert!(store.load()?.is_some());
        fs::rename(&store.file, store.root.join("profile"))?;
        symlink(store.root.join("profile"), &store.file)?;
        assert!(store.load().is_err());
        symlink(&store.root, temp.path().join("redirected"))?;
        assert!(Store::new(&store.root, &temp.path().join("redirected"))?.is_none());
        Ok(())
    }
    #[test]
    fn truncated_profiles_cannot_drop_the_implementation() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (store, plan) = fixture(temp.path())?;
        store.remember(&plan)?;
        let mut profile: Profile = serde_json::from_slice(&fs::read(&store.file)?)?;
        profile.inputs.truncate(1);
        fs::write(&store.file, serde_json::to_vec(&profile)?)?;
        assert!(store.load().is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn cannot_remember_an_in_tree_alias_to_a_source_directory() -> Result<()> {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir()?;
        let (store, _) = fixture(temp.path())?;
        symlink("src", store.root.join("current"))?;
        let plan = Plan::new(
            &store.root.join("proof.c"),
            &[store.root.join("current/code.c")],
            16,
            60,
        )?;
        assert!(plan.within(&store.root));
        assert!(store.remember(&plan).is_err());
        symlink(".", store.root.join("self"))?;
        let nested = Plan::new(
            &store.root.join("proof.c"),
            &[store.root.join("self/src/code.c")],
            16,
            60,
        )?;
        assert!(nested.within(&store.root));
        assert!(store.remember(&nested).is_err());
        assert!(store.load()?.is_none());
        Ok(())
    }
}
