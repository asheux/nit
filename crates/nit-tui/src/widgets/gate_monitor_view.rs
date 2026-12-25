//! Verification pane. `:skills` and `:quality` open playbooks and source review.

use nit_core::genome_report::GenomeReport;
use nit_core::{Action, AppState, GateMonitorSubView, PaneId, UiSelectionPane};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};

use crate::theme::Theme;
use crate::widgets::text_selection::apply_ui_selection;
use crate::widgets::text_utils::truncate_with_ellipsis;
use crate::workspace_scan::{WorkspaceScanItemState, WorkspaceScanRuntime};

pub(crate) mod skills;
pub(crate) mod verification;

// EVAL button uses an explicit verb-noun label so the operator knows the
// click triggers a full-project genome evaluation (not a tab switch).
// Counts ("stale/total") trail the verb so the operator can see at a
// glance how much work the click would queue without doing it. The bare
// labels are the fallback when no dry walk has run yet.
const BTN_EVAL_LABEL_IDLE: &str = " ▶ EVALUATE GENOME ";
const BTN_EVAL_LABEL_CLEAN: &str = " ✓ ALL EVALUATED ";

const LOADING_PERIOD_MS: f64 = 1600.0;

// Both the bottom-border title and mouse routing consume these exact cells.
fn footer_controls(state: &AppState, width: u16) -> Vec<(Action, std::borrow::Cow<'static, str>)> {
    use GateMonitorSubView::{FileScores, Live, Skills, Stats, Verification};

    let mut controls = Vec::new();
    if state.gate_monitor_sub_view == Verification {
        return controls;
    }

    let mut remaining = width.saturating_sub(2);
    let skills = state.gate_monitor_sub_view == Skills;
    // Reserve space for the source review tabs before expanding the back label.
    let tabs = [
        (Stats, " STATS "),
        (FileScores, " FILES "),
        (Live, " LIVE "),
    ];
    let tab_width = tabs
        .iter()
        .map(|(_, label)| display_width(label))
        .sum::<u16>();
    let reserve = if skills { 0 } else { tab_width + 4 };
    let back = [" ‹ VERIFICATION ", " ‹ Back "]
        .into_iter()
        .find(|s| display_width(s) + reserve <= remaining)
        .unwrap_or("‹");
    if remaining >= display_width(back) {
        controls.push((Action::GateMonitorSetSubView(Verification), back.into()));
        remaining -= display_width(back);
    }
    if skills {
        return controls;
    }
    let tabs = if remaining >= tab_width {
        tabs
    } else if remaining >= 9 {
        [(Stats, " S "), (FileScores, " F "), (Live, " L ")]
    } else {
        [(Stats, "S"), (FileScores, "F"), (Live, "L")]
    };
    for (tab, label) in tabs {
        if display_width(label) <= remaining {
            controls.push((Action::GateMonitorSetSubView(tab), label.into()));
            remaining -= display_width(label);
        }
    }

    let full = eval_button_label(state);
    let compact = if state.agents.workspace_scan_progress.is_some() {
        " ⟳ EVAL "
    } else if state.agents.workspace_scan_clean {
        " ✓ EVAL "
    } else {
        " ▶ EVAL "
    };
    for label in [full.as_str(), compact, " EVAL", "EVAL"] {
        if display_width(label) <= remaining {
            controls.push((Action::WorkspaceScanStart, label.to_owned().into()));
            break;
        }
    }
    controls
}

pub fn footer_hit(col: u16, width: u16, state: &AppState) -> Option<Action> {
    let mut start = 1;
    for (action, label) in footer_controls(state, width) {
        let end = start + display_width(&label);
        if (start..end).contains(&col) {
            return Some(action);
        }
        start = end;
    }
    None
}

/// Renders the EVAL button label. Three states:
/// - scanning: "⟳ EVALUATING done/queued" so the operator gets live
///   feedback inside the button itself.
/// - clean (dry walk found nothing stale, or scan just drained):
///   "✓ ALL EVALUATED total" — visually muted, still clickable for
///   re-verification.
/// - idle: "▶ EVALUATE GENOME stale/total" — green; the trailing
///   "stale/total" tells the operator how many files the click would
///   queue before they commit.
///
/// Returns an owned String so the caller can use the character width for
/// hit-testing without re-computing.
pub fn eval_button_label(state: &AppState) -> String {
    if let Some((done, queued)) = state.agents.workspace_scan_progress {
        format!(" ⟳ EVALUATING {done}/{queued} ")
    } else if state.agents.workspace_scan_clean {
        let total = state.agents.workspace_scan_total_files;
        if total > 0 {
            format!(" ✓ ALL EVALUATED {total} ")
        } else {
            BTN_EVAL_LABEL_CLEAN.to_string()
        }
    } else {
        let stale = state.agents.workspace_scan_stale_files;
        let total = state.agents.workspace_scan_total_files;
        if total > 0 {
            format!(" ▶ EVALUATE GENOME {stale}/{total} ")
        } else {
            // No dry walk has run yet (or the workspace has no code files).
            // Fall back to the bare verb so we don't render "0/0".
            BTN_EVAL_LABEL_IDLE.to_string()
        }
    }
}

/// Display width (in terminal cells) of a string. Use this for hit-test
/// math instead of `len()` — `len()` counts bytes, which over-counts
/// multibyte glyphs like ▶ / ⟳ and would shift the EVAL button's hit
/// region right by a few cells, breaking clicks on the trailing edge.
pub fn display_width(s: &str) -> u16 {
    use unicode_width::UnicodeWidthStr;
    s.width() as u16
}

pub fn render(
    frame: &mut Frame,
    area: ratatui::layout::Rect,
    state: &mut AppState,
    workspace_scan: &WorkspaceScanRuntime,
    theme: &Theme,
) {
    let focused = state.focus == PaneId::GateMonitor;
    let border_style = if focused {
        Style::default().fg(theme.border_focused)
    } else {
        Style::default().fg(theme.border)
    };
    let title_color = if focused {
        theme.title_focused
    } else {
        theme.title
    };

    let title_style = Style::default()
        .fg(title_color)
        .add_modifier(Modifier::BOLD);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .style(Style::default().bg(theme.background));
    let inner = block.inner(area);
    let sub_view = state.gate_monitor_sub_view;
    if sub_view == GateMonitorSubView::Verification {
        frame.render_widget(
            block.title(Span::styled(" VERIFICATION ", title_style)),
            area,
        );
        return verification::render(frame, inner, state, theme);
    }

    let genome_report = state
        .editor_buffer()
        .path()
        .and_then(|p| state.genome_reports.get(p));

    let title_prefix = match genome_report {
        _ if sub_view == GateMonitorSubView::Skills => " NITSKILLS ".to_owned(),
        Some(report) if report.has_measurements() => format!(
            " STRUCTURAL REVIEW [{}x{}] ",
            report.grid_size, report.grid_size,
        ),
        _ => " STRUCTURAL REVIEW ".to_string(),
    };

    let btn_active = Style::default()
        .fg(theme.background)
        .bg(title_color)
        .add_modifier(Modifier::BOLD);
    let btn_inactive = theme.status_idle_style();
    let scanning = state.agents.workspace_scan_progress.is_some();
    let clean = !scanning && state.agents.workspace_scan_clean;
    // EVAL button is intentionally distinct from the STATS / FILESCORES /
    // LIVE sub-view tabs because it does something — kicks off a CPU-heavy
    // genome scan of every file in the workspace — rather than just
    // switching sub-views.
    //   - amber (warning): scan in flight; "working, leave me alone"
    //   - muted text: cache is clean; clicking re-verifies
    //     but probably finds nothing
    //   - green (success): ready to evaluate; "click me to scan"
    let eval_style = if scanning {
        Style::default()
            .fg(theme.background)
            .bg(theme.warning)
            .add_modifier(Modifier::BOLD)
    } else if clean {
        theme.status_idle_style().bg(theme.background)
    } else {
        Style::default()
            .fg(theme.background)
            .bg(theme.success)
            .add_modifier(Modifier::BOLD)
    };

    let buttons: Vec<_> = footer_controls(state, area.width)
        .into_iter()
        .map(|(action, label)| {
            let style = match action {
                Action::GateMonitorSetSubView(tab) if tab == sub_view => btn_active,
                Action::GateMonitorSetSubView(_) => btn_inactive,
                _ => eval_style,
            };
            Span::styled(label, style)
        })
        .collect();

    let block = block
        .title(Span::styled(title_prefix, title_style))
        .title_bottom(Line::from(buttons));
    frame.render_widget(block, area);

    if sub_view == GateMonitorSubView::Skills {
        return skills::render(frame, inner, state, theme);
    }
    if sub_view == GateMonitorSubView::Stats && genome_report.is_none() {
        if state.genome_computing {
            draw_loading_bar(frame, inner, theme);
        } else {
            draw_no_file_placeholder(frame, inner, theme);
        }
        return;
    }

    let lines = build_lines(state, Some(workspace_scan), theme, inner.width as usize);
    let lines = apply_ui_selection(
        lines,
        state.ui_selection.as_ref(),
        UiSelectionPane::GateMonitor,
        theme.selection_bg,
        0,
    );
    // Cache max_scroll + clamp stored offset so scroll handlers can skip
    // rebuilding the genome report on every wheel tick.
    let max_scroll = lines.len().saturating_sub(inner.height as usize);
    let scroll = state.gate_monitor_scroll.min(max_scroll);
    state.gate_monitor_last_max_scroll = max_scroll;
    state.gate_monitor_scroll = scroll;
    let lines: Vec<Line<'static>> = lines
        .into_iter()
        .map(crate::widgets::tab_expand::expand_tabs_in_line)
        .collect();
    let para = Paragraph::new(lines)
        .style(Style::default().bg(theme.background).fg(theme.foreground))
        .scroll((scroll as u16, 0));
    frame.render_widget(para, inner);
}

// Used by tests and scroll-clamp callers that need the line count without a
// frame. `workspace_scan` is optional because some callers (mouse handlers
// doing pre-render scroll clamp math) don't thread it — the Live sub-view
// falls back to an empty result in that case and the cached max_scroll
// catches up on the next render.
pub fn build_lines(
    state: &AppState,
    workspace_scan: Option<&WorkspaceScanRuntime>,
    theme: &Theme,
    width: usize,
) -> Vec<Line<'static>> {
    match state.gate_monitor_sub_view {
        // Verification manages its own interactive rows and hit-testing.
        GateMonitorSubView::Verification => Vec::new(),
        GateMonitorSubView::Skills => skills::lines(state, theme, width),
        GateMonitorSubView::Stats => {
            let report = state
                .editor_buffer()
                .path()
                .and_then(|p| state.genome_reports.get(p));
            build_lines_genome(report, theme, width)
        }
        GateMonitorSubView::FileScores => build_lines_filescores(state, theme, width),
        GateMonitorSubView::Live => match workspace_scan {
            Some(ws) => build_lines_live(state, ws, theme, width),
            None => Vec::new(),
        },
    }
}

// ---------------------------------------------------------------------------
// Source review
// ---------------------------------------------------------------------------

fn build_lines_genome(
    report: Option<&GenomeReport>,
    theme: &Theme,
    width: usize,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let Some(report) = report else {
        return vec![Line::from("No file open")];
    };
    append_function_signals(&mut lines, report, width, theme);
    if report.function_scores.is_empty() {
        let reason = report
            .recommendations
            .first()
            .map_or("No recognized functions", |r| &r.message);
        lines.push(Line::from(Span::styled(
            truncate_with_ellipsis(reason, width),
            theme.status_idle_style(),
        )));
    }
    lines
}

fn append_function_signals(
    lines: &mut Vec<Line<'static>>,
    report: &GenomeReport,
    width: usize,
    theme: &Theme,
) {
    if report.function_scores.is_empty() {
        return;
    }
    lines.push(Line::from(Span::styled(
        truncate_with_ellipsis("Function review signals", width),
        Style::default()
            .fg(theme.title)
            .add_modifier(Modifier::BOLD),
    )));
    let header = if width >= 42 {
        "Lines         Flow nodes  Nesting-weighted"
    } else {
        "Lines       Flow  Weighted"
    };
    lines.push(Line::from(Span::styled(
        truncate_with_ellipsis(header, width),
        theme.status_idle_style(),
    )));
    // The source analyzer orders functions by descending nesting-weighted
    // control-flow count.
    for score in report.function_scores.iter().take(3) {
        let range = format!("{}-{}", score.start_line, score.end_line);
        let row = if width >= 42 {
            format!("{range:<14}{:<12}{}", score.cyclomatic, score.cognitive)
        } else {
            format!("{range:<12}{:<6}{}", score.cyclomatic, score.cognitive)
        };
        lines.push(Line::from(Span::styled(
            truncate_with_ellipsis(&row, width),
            Style::default().fg(theme.foreground),
        )));
    }
    lines.push(Line::from(""));
}

fn draw_no_file_placeholder(frame: &mut Frame, area: ratatui::layout::Rect, theme: &Theme) {
    if area.width < 4 || area.height < 1 {
        return;
    }
    let msg = "Open a file in the editor to view its code genome";
    let msg_len = msg.chars().count() as u16;
    if msg_len > area.width.saturating_sub(2) {
        return;
    }
    let text_x = area.x + area.width.saturating_sub(msg_len) / 2;
    let text_y = area.y + area.height / 2;
    let style = theme.status_idle_style();

    let buf = frame.buffer_mut();
    for (i, ch) in msg.chars().enumerate() {
        let cx = text_x + i as u16;
        if cx < area.x + area.width {
            let cell = buf.get_mut(cx, text_y);
            cell.set_char(ch);
            cell.set_style(style);
        }
    }
}

fn draw_loading_bar(frame: &mut Frame, area: ratatui::layout::Rect, theme: &Theme) {
    if area.width < 6 || area.height < 2 {
        return;
    }
    let bar_w = area.width / 3;
    let x = area.x + (area.width.saturating_sub(bar_w)) / 2;
    let y = area.y.saturating_add(area.height / 2);

    let label = "Genome loading";
    let label_y = y.saturating_sub(1);
    if label_y >= area.y {
        let label_x = x + bar_w.saturating_sub(label.len() as u16) / 2;
        let label_style = Style::default()
            .fg(theme.title_focused)
            .add_modifier(Modifier::DIM);
        let buf = frame.buffer_mut();
        for (i, ch) in label.chars().enumerate() {
            let cx = label_x + i as u16;
            if cx < x + bar_w {
                buf.get_mut(cx, label_y).set_char(ch).set_style(label_style);
            }
        }
    }

    let ratio = loading_ratio();
    let seg_w = (bar_w / 5).max(2);
    let travel = bar_w.saturating_sub(seg_w);
    let seg_x = x + (travel as f64 * ratio) as u16;

    let track_style = Style::default()
        .fg(theme.title_focused)
        .add_modifier(Modifier::DIM);
    let seg_style = Style::default()
        .fg(theme.title_focused)
        .add_modifier(Modifier::BOLD);
    let buf = frame.buffer_mut();
    for dx in 0..bar_w {
        let cx = x + dx;
        if cx >= seg_x && cx < seg_x + seg_w {
            buf.get_mut(cx, y).set_char('━').set_style(seg_style);
        } else {
            buf.get_mut(cx, y).set_char('─').set_style(track_style);
        }
    }
}

// Triangular wave 0→1→0 over LOADING_PERIOD_MS, driven by wall clock.
fn loading_ratio() -> f64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let millis = now.as_millis() as f64;
    let phase = (millis % LOADING_PERIOD_MS) / LOADING_PERIOD_MS;
    let tri = if phase <= 0.5 {
        phase * 2.0
    } else {
        (1.0 - phase) * 2.0
    };
    tri.clamp(0.0, 1.0)
}

fn build_lines_filescores(state: &AppState, theme: &Theme, width: usize) -> Vec<Line<'static>> {
    // Helper: check if a path contains a gitignored directory component.
    let is_gitignored = |path: &std::path::Path| -> bool {
        path.components().any(|c| {
            if let std::path::Component::Normal(s) = c {
                let s = s.to_string_lossy();
                state.gitignored_dirs.iter().any(|g| g == s.as_ref())
            } else {
                false
            }
        })
    };

    let mut rows: Vec<_> = state
        .genome_reports
        .iter()
        .filter(|(path, r)| r.is_source_only() && !is_gitignored(path))
        .map(|(path, r)| (relative_file_path(path, &state.workspace_root), r))
        .collect();
    rows.sort_by(|(a, x), (b, y)| {
        let key = |r: &GenomeReport| {
            r.function_scores
                .first()
                .map(|f| (f.cognitive, f.cyclomatic))
        };
        key(y).cmp(&key(x)).then_with(|| a.cmp(b))
    });
    let title = format!(
        "Function review ({} files) · highest weighted flow",
        rows.len()
    );
    let mut lines = vec![Line::from(Span::styled(
        truncate_with_ellipsis(&title, width),
        theme.status_idle_style(),
    ))];
    for (name, report) in rows {
        let signal = match report.function_scores.first() {
            Some(f) => format!("{}  L{}–{}", f.cognitive, f.start_line, f.end_line),
            None if report.recommendations.is_empty() => "No functions".into(),
            None => "Unavailable".into(),
        };
        let text = format!("{signal}  {name}");
        lines.push(Line::from(Span::styled(
            truncate_with_ellipsis(&text, width),
            Style::default().fg(theme.foreground),
        )));
    }
    lines
}

// macOS canonicalizes /var → /private/var, so strip_prefix alone isn't enough.
fn relative_file_path(path: &std::path::Path, workspace: &std::path::Path) -> String {
    if let Ok(rel) = path.strip_prefix(workspace) {
        let s = rel.to_string_lossy();
        if !s.is_empty() {
            return s.to_string();
        }
    }
    if let (Ok(canon_path), Ok(canon_ws)) = (path.canonicalize(), workspace.canonicalize()) {
        if let Ok(rel) = canon_path.strip_prefix(&canon_ws) {
            let s = rel.to_string_lossy();
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    let path_s = path.to_string_lossy();
    let ws_s = workspace.to_string_lossy();
    if let Some(rest) = path_s.strip_prefix(ws_s.as_ref()) {
        let rest = rest.strip_prefix('/').unwrap_or(rest);
        if !rest.is_empty() {
            return rest.to_string();
        }
    }
    path_s.to_string()
}

// ---------------------------------------------------------------------------
// LIVE sub-view: workspace-scan queue (evaluating + queued, session-local)
// ---------------------------------------------------------------------------

/// Rendering-local state tag: unifies workspace-scan queue items with
/// in-flight agent-turn evaluations, current-turn file edits, and
/// already-completed entries from this session. The enum doesn't leak
/// into `WorkspaceScanRuntime` because the runtime itself doesn't know
/// about agent turns — the unification happens at display time so the
/// LIVE view shows "what nit is doing right now" PLUS "what nit has
/// evaluated this session".
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum LiveItemKind {
    /// In workspace_scan.dispatched — background eval thread running.
    ScanEvaluating,
    /// In workspace_scan.pending — waiting for an in-flight slot.
    ScanQueued,
    /// Agent turn's authoritative eval batch is still draining for this file.
    AgentEvaluating,
    /// Agent is currently editing this file — the turn is active and wrote
    /// to it, but the post-turn eval hasn't dispatched yet.
    AgentEditing,
    /// Session-touched but no longer in any active pipeline — the eval has
    /// landed and the file sits in `state.genome_reports`. Kept visible so
    /// the operator can see a running log of what was evaluated.
    Done,
}

impl LiveItemKind {
    fn label(self) -> &'static str {
        match self {
            LiveItemKind::ScanEvaluating => "evaluating",
            LiveItemKind::ScanQueued => "queued",
            LiveItemKind::AgentEvaluating => "agent-eval",
            LiveItemKind::AgentEditing => "editing",
            LiveItemKind::Done => "done",
        }
    }

    fn marker(self) -> &'static str {
        match self {
            // ●: actively running work
            LiveItemKind::ScanEvaluating | LiveItemKind::AgentEvaluating => "\u{25cf}",
            // ◐: agent-modified but not yet evaluated
            LiveItemKind::AgentEditing => "\u{25d0}",
            // ○: queued
            LiveItemKind::ScanQueued => "\u{25cb}",
            // ✓: done
            LiveItemKind::Done => "\u{2713}",
        }
    }
}

/// Precedence when the same path appears in multiple sources. Higher number
/// wins — show the most-active state so the operator sees what's happening
/// now, not a stale lower-priority tag.
fn live_item_priority(kind: LiveItemKind) -> u8 {
    match kind {
        LiveItemKind::ScanEvaluating => 5,
        LiveItemKind::AgentEvaluating => 4,
        LiveItemKind::AgentEditing => 3,
        LiveItemKind::ScanQueued => 2,
        LiveItemKind::Done => 1,
    }
}

fn build_lines_live(
    state: &AppState,
    workspace_scan: &WorkspaceScanRuntime,
    theme: &Theme,
    width: usize,
) -> Vec<Line<'static>> {
    let label_style = theme.status_idle_style();
    let dim_style = theme.status_idle_style();
    let header_style = Style::default()
        .fg(theme.title)
        .add_modifier(Modifier::BOLD);

    let mut lines: Vec<Line<'static>> = Vec::new();

    // Unify all in-flight sources into a single deduped map keyed by path.
    // Higher-priority state wins when the same file appears in multiple
    // sources (e.g., an agent-eval batch is running on a path the background
    // scan also queued — show "agent-eval", not "queued").
    let mut combined: std::collections::HashMap<std::path::PathBuf, LiveItemKind> =
        std::collections::HashMap::new();
    let upsert = |combined: &mut std::collections::HashMap<_, LiveItemKind>,
                  path: std::path::PathBuf,
                  kind: LiveItemKind| {
        let entry = combined.entry(path).or_insert(kind);
        if live_item_priority(kind) > live_item_priority(*entry) {
            *entry = kind;
        }
    };

    // 1. Workspace-scan pending + dispatched.
    for (path, scan_state) in workspace_scan.in_flight_snapshot() {
        let kind = match scan_state {
            WorkspaceScanItemState::Evaluating => LiveItemKind::ScanEvaluating,
            WorkspaceScanItemState::Queued => LiveItemKind::ScanQueued,
        };
        upsert(&mut combined, path, kind);
    }

    // 2. Agent-turn authoritative eval batches that are still draining.
    for (agent_id, batch) in &state.genome_eval_batches {
        if batch.pending == 0 {
            continue;
        }
        if let Some(paths) = state.genome_turn_modified.get(agent_id) {
            for path in paths {
                upsert(&mut combined, path.clone(), LiveItemKind::AgentEvaluating);
            }
        }
    }

    // 3. Files an agent is currently editing mid-turn (no batch yet because
    //    the turn hasn't completed). These give the operator immediate
    //    feedback the moment a FileWrite event fires, without waiting for
    //    the 200 ms file-watcher poll or the post-turn dispatch.
    for agent_id in &state.genome_turn_active {
        let batch_empty = state
            .genome_eval_batches
            .get(agent_id)
            .map(|b| b.pending == 0)
            .unwrap_or(true);
        if !batch_empty {
            // Already covered by AgentEvaluating above — skip to avoid
            // downgrading the state tag.
            continue;
        }
        if let Some(paths) = state.genome_turn_modified.get(agent_id) {
            for path in paths {
                upsert(&mut combined, path.clone(), LiveItemKind::AgentEditing);
            }
        }
    }

    // 4. Session log: every path agents have touched this session. These
    //    show up as "done" once their eval batch drains — the entry stays
    //    visible for the rest of the session so the operator gets a
    //    running log of what was actually modified. `genome_turn_modified`
    //    is runtime-only (#[serde(skip)]) so it resets on every nit
    //    launch: LIVE is truly session-scoped, not carried across runs.
    for paths in state.genome_turn_modified.values() {
        for path in paths {
            combined.entry(path.clone()).or_insert(LiveItemKind::Done);
        }
    }

    if combined.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "No files are being evaluated",
            Style::default().fg(theme.border),
        )));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Files appear here in real time as agents edit code or the",
            dim_style,
        )));
        lines.push(Line::from(Span::styled(
            "workspace scan picks up file-watcher events.",
            dim_style,
        )));
        return lines;
    }

    // Sort: highest priority first, then alphabetically so rows stay stable
    // across ticks.
    let mut items: Vec<(std::path::PathBuf, LiveItemKind)> = combined.into_iter().collect();
    items.sort_by(|a, b| {
        live_item_priority(b.1)
            .cmp(&live_item_priority(a.1))
            .then_with(|| a.0.cmp(&b.0))
    });

    let (_scan_done, scan_total) = workspace_scan.progress();
    let scan_eval = items
        .iter()
        .filter(|(_, k)| matches!(k, LiveItemKind::ScanEvaluating))
        .count();
    let agent_eval = items
        .iter()
        .filter(|(_, k)| matches!(k, LiveItemKind::AgentEvaluating))
        .count();
    let editing = items
        .iter()
        .filter(|(_, k)| matches!(k, LiveItemKind::AgentEditing))
        .count();
    let queued = items
        .iter()
        .filter(|(_, k)| matches!(k, LiveItemKind::ScanQueued))
        .count();
    let done_count = items
        .iter()
        .filter(|(_, k)| matches!(k, LiveItemKind::Done))
        .count();
    let active = scan_eval + agent_eval + editing + queued;

    let header_text =
        format!("Live Session ({active} active, {done_count} done / {scan_total} scanned) ");
    lines.push(Line::from(vec![
        Span::styled(header_text.clone(), label_style),
        Span::styled(
            "\u{2500}".repeat(width.saturating_sub(header_text.len())),
            dim_style,
        ),
    ]));

    let status_w = 12;
    let prev_w = 12;
    let data_w = status_w + prev_w + 2;
    let name_w = width.saturating_sub(data_w).max(8);

    lines.push(Line::from(vec![
        Span::styled(
            format!(" {:<width$}", "FILE", width = name_w - 1),
            header_style,
        ),
        Span::styled(format!("{:<status_w$}", "STATUS"), header_style),
        Span::styled(format!("{:<prev_w$}", "RESULT"), header_style),
    ]));
    lines.push(Line::from(Span::styled(
        "\u{2500}".repeat(width),
        dim_style,
    )));

    for (path, kind) in &items {
        let rel = relative_file_path(path, &state.workspace_root);
        let display_name = truncate_with_ellipsis(&rel, name_w.saturating_sub(2));
        let marker = kind.marker();
        let status_color = match kind {
            LiveItemKind::ScanEvaluating | LiveItemKind::AgentEvaluating => theme.accent,
            LiveItemKind::AgentEditing => theme.title_focused,
            LiveItemKind::ScanQueued => theme.title,
            LiveItemKind::Done => theme.success,
        };
        let result = state
            .genome_reports
            .get(path)
            .map(|r| {
                if r.recommendations.is_empty() {
                    format!("{} fns", r.function_scores.len())
                } else {
                    "unavailable".into()
                }
            })
            .unwrap_or_else(|| "—".into());

        // Dim the whole row for completed entries so the eye finds active
        // work first.
        let name_style = if matches!(kind, LiveItemKind::Done) {
            theme.status_idle_style()
        } else {
            Style::default().fg(theme.foreground)
        };

        lines.push(Line::from(vec![
            Span::styled(
                format!("{marker} {display_name:<width$}", width = name_w - 2),
                name_style,
            ),
            Span::styled(
                format!("{:<status_w$}", kind.label()),
                Style::default().fg(status_color),
            ),
            Span::styled(
                format!("{result:<prev_w$}"),
                Style::default().fg(theme.border),
            ),
        ]));
    }

    lines
}

#[cfg(test)]
#[path = "tests/gate_monitor_view.rs"]
mod tests;
