use std::io::Write;
use std::path::{Path, PathBuf};

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nit_{label}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("failed to create scratch directory");
        Self(dir)
    }
}

impl std::ops::Deref for ScratchDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn has_tmp_residue(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .expect("read_dir")
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().contains(".tmp."))
}

#[test]
fn write_atomic_creates_file() {
    let dir = ScratchDir::new("fs_create");
    let target = dir.join("out.txt");

    nit_utils::write_atomic(&target, |w| w.write_all(b"hello")).expect("write_atomic failed");

    assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello");
    assert!(!has_tmp_residue(&dir), "temp file should be cleaned up");
}

#[test]
fn write_atomic_overwrites_existing() {
    let dir = ScratchDir::new("fs_overwrite");
    let target = dir.join("out.txt");
    std::fs::write(&target, b"old").unwrap();

    nit_utils::write_atomic(&target, |w| w.write_all(b"new")).expect("write_atomic failed");

    assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
}

#[test]
fn write_atomic_cleans_up_on_failure() {
    let dir = ScratchDir::new("fs_failure");
    let target = dir.join("fail.txt");

    let result = nit_utils::write_atomic(&target, |_w| Err(std::io::Error::other("simulated")));

    assert!(result.is_err(), "should propagate callback error");
    assert!(
        !target.exists(),
        "destination should not exist after failure"
    );
    assert!(
        !has_tmp_residue(&dir),
        "temp file should be removed on failure"
    );
}

// Regression test for the old `path.with_extension("tmp")` behavior, which
// collapsed `foo.txt` and `foo.json` onto the same sibling path.
#[test]
fn write_atomic_preserves_unrelated_tmp_sibling() {
    let dir = ScratchDir::new("fs_sibling");
    let target = dir.join("out.txt");
    let bystander = dir.join("out.tmp");
    std::fs::write(&bystander, b"sentinel").unwrap();

    nit_utils::write_atomic(&target, |w| w.write_all(b"hello")).expect("write_atomic failed");

    assert_eq!(std::fs::read_to_string(&bystander).unwrap(), "sentinel");
}

// Pins the RAII contract: a panic inside the writer callback must still
// trigger TempGuard::drop and remove the tmp sibling. Without this test, a
// refactor that collapses the guard into `?`-style cleanup would silently
// regress the panic-safety invariant.
#[test]
fn write_atomic_cleans_tmp_when_callback_panics() {
    let dir = ScratchDir::new("fs_panic");
    let target = dir.join("boom.txt");
    let target_ref = target.clone();

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = nit_utils::write_atomic(&target_ref, |_w| -> std::io::Result<()> {
            panic!("simulated callback panic");
        });
    }));

    assert!(outcome.is_err(), "expected the panic to propagate");
    assert!(!target.exists(), "destination must not exist after panic");
    assert!(
        !has_tmp_residue(&dir),
        "temp file must be cleaned up when the callback panics"
    );
}

#[cfg(unix)]
#[test]
fn atomic_replacement_preserves_restricted_executable_mode() {
    use std::os::unix::fs::PermissionsExt;
    let dir = ScratchDir::new("fs_mode");
    let path = dir.join("deploy.sh");
    std::fs::write(&path, "old").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    nit_utils::write_atomic(&path, |w| w.write_all(b"new")).unwrap();
    assert_eq!(
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn atomic_replacement_preserves_extended_attributes() {
    let dir = ScratchDir::new("fs_xattr");
    let path = dir.join("sample.txt");
    std::fs::write(&path, "sample").unwrap();
    let markers = [
        ("user.com.example.reviewed", b"yes".as_slice()),
        ("user.com.example.binary", &[0, 255, 0]),
        ("user.com.example.empty", &[]),
    ];
    for (name, value) in markers {
        match xattr::set(&path, name, value) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::Unsupported => return,
            Err(err) => panic!("set marker: {err}"),
        }
    }
    #[cfg(target_os = "macos")]
    xattr::set(&path, "com.example.reviewed", b"yes").unwrap();

    for content in ["edited", "edited again"] {
        nit_utils::write_atomic(&path, |w| w.write_all(content.as_bytes())).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
        for (name, value) in markers {
            assert_eq!(xattr::get(&path, name).unwrap().as_deref(), Some(value));
        }
        #[cfg(target_os = "macos")]
        assert_eq!(
            xattr::get(&path, "com.example.reviewed").unwrap().unwrap(),
            b"yes"
        );
    }
    assert!(!has_tmp_residue(&dir));
}
