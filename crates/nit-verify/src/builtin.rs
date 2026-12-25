//! One reviewed property for the editor. Keep the trust anchors in this
//! crate, independent of both the checkout at runtime and build-time files
//! outside the package. Review both files before updating these BLAKE3 pins.

use crate::{read, Input, Plan};
use anyhow::{ensure, Result};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const HARNESS: &str = "examples/verification/swarm_size.rs";
const SOURCE: &str = "crates/nit-tui/src/swarm/capacity.rs";
// LF and CRLF respectively. Pin the exact variant found at discovery.
const HARNESS_DIGESTS: [&str; 2] = [
    "b0541c150fa20731af77d6b523810aac0239bd4f3ea51cc4a2d1a571de4adb77",
    "5189658bac7b0a3c86a0e611f377cb94e4eded19b77d8ea0cf7ea1285a8e10d5",
];
const SOURCE_DIGESTS: [&str; 2] = [
    "f08d8654735513fb558dabd99caaf6e2ffef088a5fc04cc807853dc0e4792012",
    "fd06dc541a9bb5b52d8aa38f48d48a69a5ba4c01acfdfce1ed3c78fbcbd84ef5",
];

/// Recognize this property by both reviewed inputs, never by filename alone.
pub fn is_capacity_proof(inputs: &[(String, String)]) -> bool {
    inputs.len() == 2
        && [
            ("swarm_size.rs", HARNESS_DIGESTS),
            ("capacity.rs", SOURCE_DIGESTS),
        ]
        .into_iter()
        .all(|(name, digests)| {
            inputs
                .iter()
                .any(|(file, digest)| file == name && digests.contains(&digest.as_str()))
        })
}

#[cfg(unix)]
const KANI_TOOLS: [&str; 5] = [
    "kani-driver",
    "kani-compiler",
    "cbmc",
    "goto-cc",
    "goto-instrument",
];

#[derive(Clone, Debug)]
pub(super) struct Builtin {
    root: PathBuf,
    pub source: blake3::Hash,
}

impl Plan {
    /// Recognize Nit's swarm capacity check at its exact workspace paths.
    /// No scanning, project configuration, or checker invocation. Both files
    /// must match the reviewed versions, including on all subsequent runs.
    pub fn discover_builtin(root: &Path) -> Option<Self> {
        let requested = std::env::current_dir().ok()?.join(root);
        let root = requested.canonicalize().ok()?;
        let audited = |relative: &str, allowed: [&str; 2]| {
            let file = Input {
                name: Path::new(relative).file_name()?.to_str()?.to_owned(),
                requested: requested.join(relative),
                // Construct the expected path instead of resolving an alias
                // in the project. check_path compares both paths to this one.
                resolved: root.join(relative),
            };
            file.check_path().ok()?;
            let hash = blake3::hash(&read(&file.resolved, 2048).ok()?);
            allowed
                .contains(&hash.to_hex().as_str())
                .then_some((file, hash))
        };
        let (harness, pinned) = audited(HARNESS, HARNESS_DIGESTS)?;
        let (implementation, source) = audited(SOURCE, SOURCE_DIGESTS)?;
        Some(Self {
            files: vec![harness, implementation],
            pinned,
            builtin: Some(Builtin { root, source }),
            rust: true,
            unwind: 16,
            timeout: Duration::from_secs(60),
        })
    }

    /// Preflight the local installation without launching it. Availability
    /// is advisory only. Check again at execution and validate real evidence.
    pub fn builtin_available(&self) -> bool {
        self.builtin
            .as_ref()
            .is_some_and(|b| b.scratch_parent().is_ok() && b.command().is_ok())
    }
}

impl Builtin {
    fn scratch_parent(&self) -> Result<PathBuf> {
        let temp = std::env::temp_dir();
        ensure!(temp.is_absolute(), "expected absolute temporary directory");
        let parent = temp.canonicalize()?;
        ensure!(
            !parent.starts_with(&self.root),
            "temporary directory inside workspace"
        );
        Ok(parent)
    }

    pub fn scratch(&self) -> Result<tempfile::TempDir> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            Ok(tempfile::Builder::new()
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir_in(self.scratch_parent()?)?)
        }
        #[cfg(not(unix))]
        Ok(tempfile::tempdir_in(self.scratch_parent()?)?)
    }

    #[cfg(not(unix))]
    pub fn command(&self) -> Result<Command> {
        anyhow::bail!("standalone Kani requires a supported Unix host")
    }

    #[cfg(unix)]
    pub fn command(&self) -> Result<Command> {
        use anyhow::Context;
        let home = std::env::var_os("HOME").context("missing home directory")?;
        self.installed_kani(Path::new(&home))
    }

    // The cargo-installed proxy can download and install tools on first
    // use. Invoke the existing release bundle directly in standalone mode.
    // Trust the user's installed bundle, its Rust toolchain and system tools.
    // Never inherit PATH, compiler flags, or any project tool selection.
    #[cfg(unix)]
    fn installed_kani(&self, home: &Path) -> Result<Command> {
        use std::os::unix::{fs::PermissionsExt, process::CommandExt};

        ensure!(home.is_absolute(), "expected absolute home directory");
        let bundle = home.canonicalize()?.join(".kani/kani-0.69.0");
        let bin = bundle.join("bin");
        ensure!(
            !bundle.starts_with(&self.root)
                && !self.root.starts_with(&bundle)
                && bin.canonicalize()? == bin,
            "unsafe Kani installation"
        );
        // cargo kani setup creates a link to a Rust toolchain.
        let rust = bundle.join("toolchain").canonicalize()?;
        ensure!(
            !rust.starts_with(&self.root) && !self.root.starts_with(&rust),
            "workspace overlaps Kani toolchain"
        );
        for tool in KANI_TOOLS {
            let meta = bin.join(tool).symlink_metadata()?;
            ensure!(
                meta.is_file() && meta.permissions().mode() & 0o111 != 0,
                "missing Kani executable: {tool}"
            );
        }
        let mut command = Command::new(bin.join("kani-driver"));
        command.arg0("kani").env_clear().env(
            "PATH",
            std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])?,
        );
        Ok(command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Report, Verdict};
    use std::{fs, sync::atomic::AtomicBool};

    fn checkout() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn fixture(crlf: bool) -> Result<tempfile::TempDir> {
        let dir = tempfile::tempdir()?;
        for relative in [HARNESS, SOURCE] {
            let path = dir.path().join(relative);
            fs::create_dir_all(path.parent().unwrap())?;
            let lf = fs::read_to_string(checkout().join(relative))?.replace("\r\n", "\n");
            fs::write(path, if crlf { lf.replace('\n', "\r\n") } else { lf })?;
        }
        Ok(dir)
    }

    #[test]
    fn only_reviewed_pairs_are_discovered() -> Result<()> {
        assert!(Plan::discover_builtin(&checkout()).is_some());
        for crlf in [false, true] {
            let dir = fixture(crlf)?;
            let root = dir.path();
            let plan = Plan::discover_builtin(root).unwrap();
            assert_eq!(plan.harness(), "swarm_size.rs");
            assert!(plan.sources().eq(["capacity.rs"]));
            assert!(plan.direct_inputs_within(&root.canonicalize()?));
            let staged = tempfile::tempdir()?;
            assert_eq!(
                plan.snapshot(Some(staged.path()))?,
                plan.input_fingerprint()?
            );
            for input in plan.input_paths() {
                assert_eq!(
                    fs::read(input)?,
                    fs::read(staged.path().join(input.file_name().unwrap()))?
                );
            }
            fs::rename(root.join(SOURCE), root.join("capacity.rs"))?;
            assert!(Plan::discover_builtin(root).is_none());
        }
        Ok(())
    }

    #[test]
    fn edits_after_discovery_block_staging_and_invalidate_old_results() -> Result<()> {
        for relative in [HARNESS, SOURCE] {
            let dir = fixture(false)?;
            let root = dir.path();
            let plan = Plan::discover_builtin(root).unwrap().clone();
            let mut stale = Report {
                verdict: Verdict::Verified,
                checker: "Kani".into(),
                harness: plan.harness().into(),
                unwind: plan.unwind(),
                inputs_blake3: plan.input_fingerprint()?,
                checks: vec![],
                reason: String::new(),
            };
            let path = root.join(relative);
            let approved = fs::read(&path)?;
            fs::write(&path, "include!(\"unreviewed.rs\");")?;
            assert!(Plan::discover_builtin(root).is_none());
            assert!(plan.input_fingerprint().is_err());
            let staged = tempfile::tempdir()?;
            assert!(plan.snapshot(Some(staged.path())).is_err());
            assert!(!staged.path().join(path.file_name().unwrap()).exists());
            let result = plan.verify(&AtomicBool::new(false));
            assert_eq!(result.verdict, Verdict::Inconclusive);
            assert!(result.inputs_blake3.is_empty());
            assert!(result.reason.contains("changed"), "{result:?}");
            plan.revalidate(&mut stale);
            assert_eq!(stale.verdict, Verdict::Inconclusive);
            fs::write(&path, approved)?;
            assert_eq!(plan.input_fingerprint()?, stale.inputs_blake3);
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn redirected_directories_are_rejected_even_with_approved_bytes() -> Result<()> {
        use std::os::unix::fs::symlink;
        let dir = fixture(false)?;
        let other = fixture(false)?;
        let root = dir.path();
        let alias = root.join("alias");
        symlink(other.path(), &alias)?;
        let via_alias = Plan::discover_builtin(&alias).unwrap();
        fs::remove_file(&alias)?;
        symlink(root, &alias)?;
        assert!(via_alias.input_fingerprint().is_err());
        for subtree in ["crates", "examples"] {
            let plan = Plan::discover_builtin(root).unwrap();
            let path = root.join(subtree);
            let saved = root.join("saved");
            fs::rename(&path, &saved)?;
            for target in [other.path().join(subtree), saved.clone()] {
                symlink(target, &path)?;
                assert!(Plan::discover_builtin(root).is_none());
                assert!(plan.input_fingerprint().is_err());
                fs::remove_file(&path)?;
            }
            fs::rename(saved, path)?;
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn local_bundle_and_toolchain_must_be_outside_the_workspace() -> Result<()> {
        use std::os::unix::{fs::symlink, fs::PermissionsExt};
        let dir = fixture(false)?;
        let builtin = Plan::discover_builtin(dir.path()).unwrap().builtin.unwrap();
        let home = tempfile::tempdir()?;
        let bundle = home.path().canonicalize()?.join(".kani/kani-0.69.0");
        let bin = bundle.join("bin");
        fs::create_dir_all(&bin)?;
        for name in KANI_TOOLS {
            fs::write(bin.join(name), "")?;
            fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o700))?;
        }
        let toolchain = bundle.join("toolchain");
        symlink(dir.path(), &toolchain)?;
        assert!(builtin.installed_kani(home.path()).is_err());
        fs::remove_file(&toolchain)?;
        fs::create_dir(&toolchain)?;
        let command = builtin.installed_kani(home.path())?;
        assert_eq!(command.get_program(), bin.join("kani-driver"));
        let path = command
            .get_envs()
            .find(|(key, _)| *key == "PATH")
            .unwrap()
            .1
            .unwrap();
        assert!(
            std::env::split_paths(path).all(|p| p.is_absolute() && !p.starts_with(&builtin.root))
        );

        fs::rename(home.path().join(".kani"), dir.path().join(".kani"))?;
        assert!(builtin.installed_kani(dir.path()).is_err());
        symlink(dir.path().join(".kani"), home.path().join(".kani"))?;
        assert!(builtin.installed_kani(home.path()).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "requires cargo kani setup for Kani 0.69.0"]
    fn verifies_the_checkout_with_the_installed_bundle() {
        let plan = Plan::discover_builtin(&checkout()).unwrap();
        assert!(plan.builtin_available());
        let report = plan.verify(&AtomicBool::new(false));
        assert_eq!(report.verdict, Verdict::Verified, "{report:#?}");
        assert_eq!(report.inputs_blake3, plan.input_fingerprint().unwrap());
        assert_eq!(report.checks[0].property, "respects_fd_budget");
    }
}
