use super::*;
use nit_core::Buffer;

fn fixture() -> (AppState, std::path::PathBuf) {
    let root = std::env::temp_dir();
    let path = root.join("路径.rs");
    let mut state = AppState::new(
        root,
        Buffer::empty("source", Some(path.clone())),
        Buffer::empty("notes", None),
    );
    let report = nit_core::compute_source_report(
        "fn simple() {}\nfn one() { if true {} }\nfn two() { if true { if true {} } }\nfn three() { if true { if true { if true {} } } }",
        &path,
    );
    assert!(!report.has_measurements());
    state.genome_reports.insert(path.clone(), report);
    (state, path)
}

fn render_text(state: &AppState) -> String {
    let scan = WorkspaceScanRuntime::new();
    build_lines(state, Some(&scan), &Theme::default(), 80)
        .into_iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn function_signals_survive_skipped_simulations_and_show_top_three_in_order() {
    let (mut state, _) = fixture();
    state.gate_monitor_sub_view = GateMonitorSubView::Stats;
    let stats = render_text(&state);
    assert!(!stats.contains("Simulation"));
    assert!(!stats.contains("tier"));
    assert!(!stats.contains("Consistency"));
    assert!(stats.contains("Nesting-weighted"));
    let rows: Vec<_> = stats
        .lines()
        .skip(2)
        .take(3)
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .collect();
    assert_eq!(
        rows,
        [["4-4", "3", "6"], ["3-3", "2", "3"], ["2-2", "1", "1"]]
    );
    assert!(!stats.contains("1-1"));
}

#[test]
fn source_reports_show_function_ranges_in_place_of_simulation_presets() {
    let (mut state, path) = fixture();
    let report = nit_core::genome_report::compute_source_report(
        "fn first() {}\nfn second() { if true {} }",
        &path,
    );
    state.genome_reports.insert(path, report);
    state.gate_monitor_sub_view = GateMonitorSubView::FileScores;
    let files = render_text(&state);
    assert!(files.contains("1  L2–2"), "{files}");
    state.gate_monitor_sub_view = GateMonitorSubView::Stats;
    let stats = render_text(&state);
    assert!(stats.contains("Function review"));
    for text in [stats, files] {
        assert!(!text.contains("Simulation"));
        assert!(!text.contains("unmeasured"));
    }
}
