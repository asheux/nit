use std::path::Path;
use std::time::Duration;

use super::{
    build_status_label, build_vitals_spans, criticality_style, format_path_label,
    minify_status_text, status_style,
};
use crate::vitals::{LabCriticality, LabVitalsSnapshot};
use crate::Theme;

#[test]
fn format_path_label_strips_workspace_root_prefix() {
    // The operator-visible case: opened a project, opened a file inside
    // it. Top-bar should show the relative segment, not the
    // 8-directory-deep absolute path that drives the label off-screen.
    let workspace = Path::new("/Users/nitrika/Projects/Mywork/src/loopseed");
    let file = Path::new("/Users/nitrika/Projects/Mywork/src/loopseed/core/diagnostics.py");
    let home = Path::new("/Users/nitrika");
    assert_eq!(
        format_path_label(file, workspace, Some(home)),
        "core/diagnostics.py"
    );
}

#[test]
fn format_path_label_folds_home_for_files_outside_workspace() {
    // Operator opened a scratch file outside the project but inside
    // their home directory — fold `$HOME` to `~` so the label still
    // fits even when the workspace prefix doesn't apply.
    let workspace = Path::new("/Users/nitrika/Projects/Configs/nit");
    let file = Path::new("/Users/nitrika/Downloads/scratch.py");
    let home = Path::new("/Users/nitrika");
    assert_eq!(
        format_path_label(file, workspace, Some(home)),
        "~/Downloads/scratch.py"
    );
}

#[test]
fn format_path_label_preserves_absolute_when_outside_workspace_and_home() {
    // System paths like /tmp/, /etc/ stay verbatim — they're outside
    // both the project and the user's home, so the absolute path is the
    // only meaningful disambiguator. (Length isn't our concern at this
    // layer; the truncate_start pass downstream handles overflow.)
    let workspace = Path::new("/Users/nitrika/Projects/nit");
    let file = Path::new("/tmp/scratch.log");
    let home = Path::new("/Users/nitrika");
    assert_eq!(
        format_path_label(file, workspace, Some(home)),
        "/tmp/scratch.log"
    );
}

#[test]
fn format_path_label_handles_workspace_equal_to_path_via_home() {
    // Edge case: the buffer's path *is* the workspace root (only
    // happens for the file-tree-root fallback when the buffer is
    // `untitled`). `strip_prefix` returns an empty relative path, which
    // we treat as "no useful relative label" and fall through to the
    // home-fold branch so the operator at least sees `~/Projects/foo`
    // instead of an empty string or `/Users/...`.
    let workspace = Path::new("/Users/nitrika/Projects/foo");
    let home = Path::new("/Users/nitrika");
    assert_eq!(
        format_path_label(workspace, workspace, Some(home)),
        "~/Projects/foo"
    );
}

#[test]
fn format_path_label_handles_no_home_dir() {
    // If `$HOME` isn't set (CI sandbox, headless container), the home
    // branch is skipped and we fall straight to the absolute path.
    let workspace = Path::new("/srv/app");
    let file = Path::new("/var/log/app.log");
    assert_eq!(format_path_label(file, workspace, None), "/var/log/app.log");
}

#[test]
fn status_label_keeps_full_message() {
    assert_eq!(
        build_status_label("Verification queued"),
        "Verification queued"
    );
}

#[test]
fn status_label_sanitizes_error_detail() {
    assert_eq!(
        build_status_label("Verification failed: timeout"),
        "Error · see diagnostics"
    );
}

#[test]
fn minify_status_text_strips_opened_path() {
    assert_eq!(minify_status_text("Opened /tmp/foo.txt"), "Opened");
}

#[test]
fn minify_status_text_keeps_short_colon_values() {
    assert_eq!(minify_status_text("Heat: ON"), "Heat: ON");
}

#[test]
fn file_error_preserves_the_reason_in_the_station_header() {
    let status = minify_status_text("Save failed: permission denied (os error 13)");
    assert_eq!(
        build_status_label(&status),
        "Save failed: permission denied"
    );
}

#[test]
fn status_style_busy_avoids_warning_and_accent_yellow() {
    let theme = Theme::default();
    let style = status_style("STATUS: BUSY", &theme);
    assert_ne!(style.fg, Some(theme.warning));
    assert_ne!(style.fg, Some(theme.accent));
    assert_ne!(style.fg, Some(theme.border_focused));
    assert_ne!(style.fg, Some(theme.title));
    assert_ne!(style.fg, Some(theme.title_focused));
    assert_eq!(style.fg, Some(theme.foreground));
}

#[test]
fn criticality_styles_are_visually_distinct() {
    let theme = Theme::default();
    let ok = criticality_style(LabCriticality::Ok, &theme);
    let warn = criticality_style(LabCriticality::Warn, &theme);
    let hot = criticality_style(LabCriticality::Hot, &theme);
    let crit = criticality_style(LabCriticality::Crit, &theme);

    assert_ne!(ok, warn);
    assert_ne!(warn, hot);
    assert_ne!(hot, crit);
    assert_eq!(warn.fg, Some(theme.warning));
    assert_eq!(hot.fg, Some(theme.accent));
    assert_eq!(crit.bg, Some(theme.error));
}

#[test]
fn crit_ecg_waveform_avoids_reverse_background_style() {
    let theme = Theme::default();
    let vitals = LabVitalsSnapshot {
        running_agents: 2,
        criticality: LabCriticality::Crit,
        reason: "No heartbeat",
        hb_age: Some(Duration::from_secs(12)),
        ag_age: Some(Duration::from_secs(2)),
        job_running: true,
        agent_enabled: true,
        agent_connected: true,
        ecg_samples: vec![0, 20, 55, 80, 40, 95, 10],
    };
    let (spans, _) = build_vitals_spans(&vitals, &theme, 80);

    assert_eq!(spans[0].content, " No heartbeat ");
    let ecg = &spans[4];
    assert_eq!(ecg.style.bg, None);
    assert_eq!(ecg.style.fg, Some(theme.error));
    assert_eq!(ecg.content, vitals.waveform(16));
    assert!(ecg.content.starts_with('▁'), "quiet samples stay quiet");
    for width in 0..=90 {
        let (spans, used) = build_vitals_spans(&vitals, &theme, width);
        assert!(used <= width);
        assert_eq!(used, spans.iter().map(|s| s.width()).sum::<usize>());
        if width >= 22 {
            assert!(spans.iter().any(|s| s.content.contains("No heartbeat")));
        }
    }
}

#[test]
fn header_separates_work_status_from_live_health_at_different_widths() {
    use nit_core::{AppState, Buffer};
    use ratatui::{backend::TestBackend, Terminal};

    let root = Path::new("/work/blackstart");
    let entry = root.join("very/long/目录/subdirectory/grid.c");
    let mut state = AppState::new(
        root.into(),
        Buffer::from_str("grid.c", "", Some(entry)),
        Buffer::empty("notes", None),
    );
    state.status = Some("NITTree: hidden files OFF".into());
    state.verification_status = Some("Verification ready".into());
    let mut vitals = LabVitalsSnapshot {
        running_agents: 0,
        criticality: LabCriticality::Idle,
        reason: "",
        hb_age: None,
        ag_age: None,
        job_running: false,
        agent_enabled: true,
        agent_connected: false,
        ecg_samples: vec![0, 20, 75, 80, 40, 90, 10],
    };
    let draw = |width, snapshot: &LabVitalsSnapshot, state: &AppState| {
        let mut terminal = Terminal::new(TestBackend::new(width, 3)).unwrap();
        terminal
            .draw(|f| super::render(f, f.size(), state, &Theme::default(), snapshot))
            .unwrap();
        let buf = terminal.backend().buffer();
        (0..3)
            .map(|y| {
                (0..width)
                    .map(|x| buf.get(x, y).symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
    };
    let rows = draw(120, &vitals, &state);
    assert!(rows[0].contains(" nit ") && rows[0].contains("Verification ready"));
    assert!(rows[1].contains("Agents idle") && !rows[1].contains('▁'));
    assert!(rows[2].contains("Hidden files off"));
    vitals.job_running = true;
    vitals.running_agents = 3;
    vitals.criticality = LabCriticality::Ok;
    vitals.hb_age = Some(Duration::from_millis(1200));
    for width in [40, 58, 80, 108, 128, 256] {
        let rows = draw(width, &vitals, &state);
        assert!(
            rows[1].contains("grid.c") && rows[1].contains("NORMAL"),
            "{rows:?}"
        );
        assert!(rows[1].ends_with(" │"));
        if width >= 80 {
            assert!(
                rows[1].contains("3 agents active") && rows[1].contains("Heartbeat 1.2s"),
                "{rows:?}"
            );
        }
    }
    state.status = Some("Save failed: permission denied (os error 13)".into());
    state.workspace_access = nit_core::state::WorkspaceAccess::enable_auto(root.into());
    assert!(draw(40, &vitals, &state)[0].contains("AUTO"));
    state.workspace_access = nit_core::state::WorkspaceAccess::Ask;
    assert!(!draw(40, &vitals, &state)[0].contains("AUTO"));
    vitals.criticality = LabCriticality::Crit;
    vitals.reason = "No heartbeat";
    vitals.hb_age = Some(Duration::from_secs(12));
    let rows = draw(58, &vitals, &state);
    assert!(rows[1].contains("No heartbeat"));
    assert!(rows[2].contains("Save failed: permission denied"));
}

#[test]
fn truncation_never_splits_a_wide_cell() {
    use unicode_width::UnicodeWidthStr;
    let path = "目录/配置/🌊.txt";
    for width in 0..20 {
        assert!(super::truncate_start(path, width).width() <= width);
        assert!(super::truncate_end(path, width).width() <= width);
    }
}
