//! Installer integration tests use disposable homes and a local release mirror.
use std::process::Command;

#[test]
fn license_is_readable_offline_without_opening_a_workspace() {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_nit"))
        .arg("--license")
        .current_dir(home.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let terms = String::from_utf8(output.stdout).unwrap();
    assert!(terms.contains(env!("CARGO_PKG_LICENSE")));
    assert!(terms.contains(include_str!("../../../NOTICE")));
    assert!(terms.contains(include_str!("../../../LICENSE")));
    assert!(terms.contains(include_str!("../../../THIRD-PARTY.txt")));
    assert!(!home.path().join(".nit").exists());
}

#[test]
fn platform_installer_uses_local_release_and_isolated_user_paths() {
    let home = tempfile::tempdir().unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    #[cfg(unix)]
    let mut command = {
        let mut cmd = Command::new("/bin/bash");
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .arg("scripts/test_installer.sh")
            .arg(env!("CARGO_BIN_EXE_nit"));
        cmd
    };
    #[cfg(windows)]
    let mut command = {
        let mut cmd = Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("../../../scripts/test_installer.ps1"),
        ]);
        cmd
    };
    let output = command
        .current_dir(root)
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("TEMP", home.path())
        .env("TMPDIR", home.path())
        .env("NIT_NO_MODIFY_PATH", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
