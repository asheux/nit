use crate::config::Settings;

#[test]
fn settings_default_round_trips_through_toml() {
    let original = Settings::default();
    let serialized = toml::to_string(&original).expect("serialize defaults");
    let restored: Settings = toml::from_str(&serialized).expect("deserialize defaults");
    assert_eq!(original.intake_enabled, restored.intake_enabled);
    assert_eq!(
        original.editor.tab_width, restored.editor.tab_width,
        "editor tab_width must round-trip",
    );
    assert_eq!(
        original.swarm.gate_retry_limit,
        restored.swarm.gate_retry_limit,
    );
}

#[test]
fn editor_wrap_defaults_on_for_legacy_configs_and_preserves_an_opt_out() {
    let mut editor: crate::EditorConfig = toml::from_str("tab_width = 8").unwrap();
    assert_eq!(editor.tab_width, 8);
    assert!(editor.soft_wrap);

    editor.soft_wrap = false;
    let saved = toml::to_string(&editor).unwrap();
    let restored: crate::EditorConfig = toml::from_str(&saved).unwrap();
    assert!(!restored.soft_wrap);
    assert_eq!(restored.tab_width, 8);
}

#[test]
fn markdown_style_defaults_on_for_legacy_configs_and_preserves_an_opt_out() {
    let mut editor: crate::EditorConfig = toml::from_str("soft_wrap = false").unwrap();
    assert!(editor.markdown_style);

    editor.markdown_style = false;
    let saved = toml::to_string(&editor).unwrap();
    let restored: crate::EditorConfig = toml::from_str(&saved).unwrap();
    assert!(!restored.markdown_style);
    assert!(!restored.soft_wrap);
}

#[test]
fn settings_tolerates_missing_optional_keys() {
    // Older configs predating `swarm`, `genome`, and `intake_enabled` must
    // still deserialize — `#[serde(default)]` provides the back-compat hooks.
    let baseline = toml::to_string(&Settings::default()).expect("serialize defaults");
    let mut trimmed: toml::Table = toml::from_str(&baseline).expect("re-parse defaults");
    trimmed.remove("swarm");
    trimmed.remove("genome");
    trimmed.remove("intake_enabled");
    let serialized = toml::to_string(&trimmed).expect("serialize trimmed");
    let parsed: Settings = toml::from_str(&serialized).expect("deserialize trimmed config");
    assert!(parsed.intake_enabled, "intake_enabled defaults to true");
}

#[test]
fn obsolete_advisory_options_preserve_source_context_preference() {
    let legacy =
        "genome_context_enabled = false\ngenome_gate_enabled = true\n[genome_gate]\nmin_tier = 3";
    let options: crate::AgentGenomeConfig = toml::from_str(legacy).unwrap();
    assert!(!options.genome_context_enabled);
    assert!(!toml::to_string(&options).unwrap().contains("genome_gate"));
    assert!(crate::AgentGenomeConfig::default().genome_context_enabled);
}
