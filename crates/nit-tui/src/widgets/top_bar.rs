use std::path::Path;
use std::time::Duration;

use nit_core::AppState;
use ratatui::{
    layout::Alignment,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::theme::Theme;
use crate::vitals::{LabCriticality, LabVitalsSnapshot};

/// Render an absolute path as the shortest meaningful label for the
/// top-bar's "where am I" indicator.
///
/// Priority:
///   1. If `path` is under `workspace_root`, strip the prefix and return
///      the relative segment (`core/diagnostics.py` instead of the full
///      `/Users/.../source/loopseed/core/diagnostics.py`). This is the
///      common case once the operator has opened a project — paths are
///      almost always inside the workspace.
///   2. Otherwise, if `path` is under the user's home directory, fold
///      `$HOME` to `~` so a stray scratchpad like `~/Downloads/x.py` is
///      still readable even when it's outside the project root.
///   3. Otherwise, fall back to the full absolute path. Anything not
///      under home or workspace is presumed important enough to surface
///      verbatim (e.g. `/tmp/...`, `/etc/...`).
///
/// `home` is passed in rather than looked up from `env::var("HOME")` so
/// the function is pure and unit-testable on hosts whose `$HOME` doesn't
/// match the path the test wants to assert against.
pub(super) fn format_path_label(path: &Path, workspace_root: &Path, home: Option<&Path>) -> String {
    if let Ok(rel) = path.strip_prefix(workspace_root) {
        let rel_str = rel.to_string_lossy();
        if !rel_str.is_empty() {
            return rel_str.into_owned();
        }
        // path == workspace_root → no relative segment; fall through to
        // home/absolute so the operator still sees a meaningful label.
    }
    if let Some(home) = home {
        if let Ok(rel) = path.strip_prefix(home) {
            let rel_str = rel.to_string_lossy();
            if rel_str.is_empty() {
                return "~".into();
            }
            return format!("~/{rel_str}");
        }
    }
    path.display().to_string()
}

fn host_home_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(std::path::PathBuf::from)
}

pub fn render(
    frame: &mut Frame,
    area: ratatui::layout::Rect,
    state: &AppState,
    theme: &Theme,
    vitals: &LabVitalsSnapshot,
) {
    let muted = theme.status_idle_style();
    let accent = theme.status_ok_style();
    let auto = state.workspace_access.unattended(&state.workspace_root);
    let mut title = Line::from(Span::styled(" nit ", accent));
    if auto {
        title.push_span(Span::styled(
            " AUTO ",
            theme.status_warn_style().bg(theme.selection_bg),
        ));
    }
    let mut block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(Style::default().fg(theme.border))
        .style(Style::default().bg(theme.background));

    if let Some(label) = state
        .verification_status
        .as_deref()
        .filter(|text| !text.is_empty())
    {
        let available = area.width.saturating_sub(if auto { 18 } else { 12 }) as usize;
        if available > 4 {
            let title = format!(" {} ", truncate_end(label, available));
            block = block.title(Line::styled(title, muted).alignment(Alignment::Right));
        }
    }
    // Keep the last action separate from live health. In particular a long
    // save failure must not displace the filename or a heartbeat warning.
    if let Some(raw) = state.status.as_deref() {
        let text = if state.debug {
            raw.to_owned()
        } else {
            minify_status_text(raw)
        };
        let label = build_status_label(&text);
        if !label.is_empty() {
            let status = truncate_end(&label, area.width.saturating_sub(6) as usize);
            block = block.title_bottom(Line::styled(
                format!(" {status} "),
                status_style(&label, theme),
            ));
        }
    }

    let inner = block.inner(area);
    frame.render_widget(block, area);
    let width = inner.width.saturating_sub(2) as usize;
    if width == 0 || inner.height == 0 {
        return;
    }
    let editor = state.editor_buffer();
    let home = host_home_dir();
    let root = &state.workspace_root;
    let file = match editor.path() {
        Some(path) => format_path_label(path, root, home.as_deref()),
        None if editor.name() == "untitled" => format_path_label(root, root, home.as_deref()),
        None => editor.name().to_owned(),
    };
    let mode = match state.mode {
        nit_core::Mode::Normal => " NORMAL ",
        nit_core::Mode::Insert => " INSERT ",
        nit_core::Mode::Visual => " VISUAL ",
    };
    let mood = match state.substrate.mood {
        nit_core::mood::Mood::Exploration => "Exploration",
        nit_core::mood::Mood::Consolidation => "Consolidation",
        nit_core::mood::Mood::Defensive => "Defensive",
    };
    let mode = if width >= 26 { mode } else { "" };
    let mood = if width >= 104 { mood } else { "" };
    let missing = if editor.is_missing_on_disk() {
        "  Missing on disk"
    } else {
        ""
    };
    let marker = if editor.is_dirty() { "*" } else { "" };
    let fixed = mode.len()
        + mood.len()
        + missing.len()
        + marker.len()
        + usize::from(!mode.is_empty()) * 2
        + usize::from(!mood.is_empty()) * 2;
    let available = width.saturating_sub(fixed);
    let min_file = file.width().min(if width < 60 { 8 } else { 24 });
    let (health, health_width) =
        build_vitals_spans(vitals, theme, available.saturating_sub(min_file + 2));
    let file_width = available.saturating_sub(health_width + usize::from(health_width > 0) * 2);
    let mut left = Line::from(vec![
        Span::raw(" "),
        Span::styled(
            truncate_start(&file, file_width),
            Style::default().fg(theme.foreground),
        ),
        Span::styled(marker, accent),
        Span::styled(missing, theme.status_warn_style()),
    ]);
    if !mode.is_empty() {
        left.push_span(Span::raw("  "));
        left.push_span(Span::styled(mode, accent.bg(theme.selection_bg)));
    }
    if !mood.is_empty() {
        left.push_span(Span::styled(format!("  {mood}"), muted));
    }
    if health_width > 0 {
        left.push_span(Span::raw(
            " ".repeat((width + 1).saturating_sub(left.width() + health_width)),
        ));
        left.spans.extend(health);
    }
    frame.render_widget(Paragraph::new(left), inner);
}

fn build_vitals_spans(
    vitals: &LabVitalsSnapshot,
    theme: &Theme,
    max_width: usize,
) -> (Vec<Span<'static>>, usize) {
    let mut spans = Vec::with_capacity(5);
    let mut used = 0;
    let label_style = criticality_style(vitals.criticality, theme);
    if !vitals.reason.is_empty() {
        let reason = format!(" {} ", vitals.reason);
        if reason.width() > max_width {
            let text = vitals.criticality.label();
            return if text.len() <= max_width {
                (vec![Span::styled(text, label_style)], text.len())
            } else {
                (vec![], 0)
            };
        }
        used = reason.width();
        spans.push(Span::styled(reason, label_style));
    }
    let muted = theme.status_idle_style();
    if !vitals.job_running {
        if used == 0 && max_width >= "○ Agents idle".width() {
            spans.push(Span::styled("○ Agents idle", muted));
            used = "○ Agents idle".width();
        }
        return (spans, used);
    }

    let active = match vitals.running_agents {
        0 => "● Running".to_owned(),
        1 => "● 1 agent active".to_owned(),
        n => format!("● {n} agents active"),
    };
    let gap = if used == 0 { 0 } else { 2 };
    let accent = theme.status_ok_style();
    if active.width() + used + gap <= max_width {
        if gap > 0 {
            spans.push(Span::raw("  "));
        }
        used += active.width() + gap;
        spans.push(Span::styled(active, accent));
    } else if used == 0 && max_width >= 6 {
        spans.push(Span::styled("Active", accent));
        used = 6;
    }
    let age = format_duration(vitals.hb_age);
    let pulse = if vitals.reason.contains("heartbeat") {
        format!("  {age}")
    } else {
        format!("  Heartbeat {age}")
    };
    if used + pulse.width() <= max_width {
        used += pulse.width();
        let wave_width = max_width.saturating_sub(used + 2).min(16);
        if wave_width >= 8 {
            let wave_style = if vitals.criticality == LabCriticality::Crit {
                Style::default().fg(theme.error)
            } else {
                accent
            };
            spans.push(Span::raw("  "));
            spans.push(Span::styled(vitals.waveform(wave_width), wave_style));
            used += 2 + wave_width;
        }
        spans.push(Span::styled(pulse, muted));
    }
    (spans, used)
}

fn truncate_end(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut remaining = width - 1;
    let mut out = String::new();
    for ch in text.chars() {
        let Some(next) = remaining.checked_sub(ch.width().unwrap_or(0)) else {
            break;
        };
        remaining = next;
        out.push(ch);
    }
    out.push('…');
    out
}

fn truncate_start(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if text.width() <= max_width {
        return text.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let mut width = 0;
    let mut idx = text.len();
    for (i, ch) in text.char_indices().rev() {
        width += UnicodeWidthChar::width(ch).unwrap_or(0);
        if width > max_width - 1 {
            break;
        }
        idx = i;
    }
    format!("…{}", &text[idx..])
}

fn format_duration(age: Option<Duration>) -> String {
    let Some(age) = age else {
        return "--".to_string();
    };
    let secs = age.as_secs_f64();
    if secs < 9.95 {
        if secs > 0.0 && secs < 0.1 {
            "0.1s".to_string()
        } else {
            format!("{secs:.1}s")
        }
    } else if secs < 60.0 {
        format!("{secs:.0}s")
    } else if secs < 3600.0 {
        format!("{:.0}m", secs / 60.0)
    } else {
        format!("{:.0}h", secs / 3600.0)
    }
}

fn criticality_style(level: LabCriticality, theme: &Theme) -> Style {
    match level {
        LabCriticality::Idle => theme.status_idle_style(),
        LabCriticality::Ok => theme.status_ok_style(),
        LabCriticality::Warn => theme.status_warn_style(),
        LabCriticality::Hot => theme.status_hot_style(),
        LabCriticality::Crit => theme.status_crit_style(),
    }
}

fn status_style(status: &str, theme: &Theme) -> Style {
    let lower = status.to_ascii_lowercase();
    let color = if lower.contains("error")
        || lower.contains("failed")
        || lower.contains("invalid")
        || lower.contains("unknown")
    {
        theme.error
    } else {
        theme.foreground
    };
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

fn is_file_error(text: &str) -> bool {
    text.starts_with("Open failed:") || text.starts_with("Save failed:")
}

fn minify_status_text(status_text: &str) -> String {
    let text = status_text.trim();
    if text.is_empty() {
        return String::new();
    }

    match text {
        "NITTree: hidden files OFF" => return "Hidden files off".into(),
        "NITTree: hidden files ON" => return "Hidden files on".into(),
        "NITTree: ignored files OFF" => return "Ignored files off".into(),
        "NITTree: ignored files ON" => return "Ignored files on".into(),
        _ => {}
    }
    // A file open already updates the file label elsewhere (top-left), so avoid redundant paths.
    if text.starts_with("Opened ") {
        return "Opened".into();
    }
    if is_file_error(text) {
        return text.split(" (os error ").next().unwrap_or(text).to_owned();
    }

    // Keep the first clause for multi-part guidance strings.
    if let Some((left, _)) = text.split_once(" - ") {
        return left.trim().to_string();
    }

    // Prefer terse status verbs over repeating the chosen option/value.

    // If there's a long detail payload after a colon, keep just the label.
    if let Some((left, right)) = text.split_once(':') {
        let right = right.trim();
        if right.is_empty() {
            return left.trim().to_string();
        }
        let too_long = right.len() > 16;
        let has_pathish = right.contains('/') || right.contains('\\');
        let word_count = right.split_whitespace().count();
        if too_long || has_pathish || word_count > 3 {
            return left.trim().to_string();
        }
    }

    // Drop trailing parenthetical detail (usually debug-ish).
    if let Some((left, _)) = text.split_once(" (") {
        return left.trim().to_string();
    }

    text.to_string()
}

fn build_status_label(status_text: &str) -> String {
    let text = status_text.trim();
    if text.is_empty() {
        return String::new();
    }
    if is_file_error(text) {
        return text.to_string();
    }
    let lower = text.to_ascii_lowercase();
    if lower.contains("error")
        || lower.contains("failed")
        || lower.contains("invalid")
        || lower.contains("unknown")
        || lower.contains("panic")
        || lower.contains("fatal")
        || lower.contains("timeout")
        || lower.contains("crash")
    {
        return "Error · see diagnostics".into();
    }
    text.to_string()
}

#[cfg(test)]
#[path = "tests/top_bar.rs"]
mod tests;
