use std::{fs, process::Command};
#[test]
fn list_and_lookup_respect_the_requested_workspace() {
    let root = tempfile::tempdir().unwrap();
    for name in ["caller", "target"] {
        let dir = root.path().join(name).join(".nit/chat/followups");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(format!("{name}.json")),
            serde_json::json!({
                "id":name, "run_id":"run", "mission_id":"mission", "task_id":"task",
                "agent_id":"agent", "status":"accepted", "text":format!("private-{name}")
            })
            .to_string(),
        )
        .unwrap();
    }
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_nit"))
            .current_dir(root.path().join("caller"))
            .args(args)
            .output()
            .unwrap()
    };
    for args in [
        vec!["../target", "followups"],
        vec!["../target", "followups", "target"],
    ] {
        let output = run(&args);
        assert!(output.status.success(), "{output:?}");
        let s = String::from_utf8(output.stdout).unwrap();
        assert!(s.contains("target") && !s.contains("caller"), "{s}");
    }
    for args in [
        ["../target", "followups", "caller"],
        ["../missing", "followups", "caller"],
    ] {
        let out = run(&args);
        assert!(!out.status.success() && out.stdout.is_empty());
    }
    assert!(run(&["followups", "caller"]).status.success());
}
