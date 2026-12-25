use std::{
    io,
    path::{Path, PathBuf},
};

use nit_core::{verification::ExportNotice, AppState, VerificationPanel};
use ratatui::{
    style::{Modifier, Style},
    text::Line,
};

use crate::{
    theme::Theme,
    widgets::{artifacts_popup::wrap_visual_line, text_utils::truncate_with_ellipsis},
};

fn filename(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("certificate.json")
}

pub(super) fn save(state: &mut AppState, record_id: u64, result: io::Result<PathBuf>) {
    let panel = &mut state.verification;
    if panel.workspace_snapshot.is_none() {
        panel.select(Some(record_id));
    } else {
        panel.scroll = 0;
    }
    panel.expanded = true;
    panel.notice = Some(match result {
        Ok(path) => {
            state.status = Some(format!("Saved {}", filename(&path)));
            ExportNotice::Saved {
                path,
                reveal: false,
            }
        }
        Err(error) => {
            state.status = Some("Export failed".into());
            // Tempfile errors can include the whole destination directory.
            let reason = error.to_string();
            ExportNotice::Failed(if reason.contains(['/', '\\']) {
                error.kind().to_string()
            } else {
                reason
            })
        }
    });
}

pub(super) fn path_label(panel: &VerificationPanel) -> Option<&'static str> {
    match panel.notice.as_ref()? {
        ExportNotice::Saved { reveal, .. } => Some(if *reveal { " p Hide " } else { " p Path " }),
        ExportNotice::Failed(_) => None,
    }
}

pub(super) fn toggle(panel: &mut VerificationPanel) {
    if let Some(ExportNotice::Saved { reveal, .. }) = &mut panel.notice {
        *reveal = !*reveal;
        panel.scroll = 0;
        panel.max_scroll = 0;
    }
}

pub(super) fn lines(note: &ExportNotice, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    match note {
        ExportNotice::Failed(reason) => {
            wrap_visual_line(&format!("Export failed · {reason}"), width)
                .into_iter()
                .map(|s| Line::styled(s, Style::default().fg(theme.error)))
                .collect()
        }
        ExportNotice::Saved { path, reveal } => {
            // The exporter always generates an ASCII nit-<digest>-<suffix>.json.
            let name = filename(path);
            let title = if width >= "✓ Saved  nit-….json".chars().count() {
                let stem = name.strip_suffix(".json").unwrap_or(name);
                let room = width - "✓ Saved  .json".chars().count();
                format!("✓ Saved  {}.json", truncate_with_ellipsis(stem, room))
            } else if width >= 7 {
                "✓ Saved".into()
            } else {
                "✓".into()
            };
            let style = Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD);
            let mut rows = vec![Line::styled(title, style)];
            if *reveal {
                let destination = path.to_string_lossy().replace(
                    |ch: char| {
                        ch.is_control()
                            || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                    },
                    "�",
                );
                rows.extend(
                    wrap_visual_line(&destination, width)
                        .into_iter()
                        .map(|s| Line::styled(s, Style::default().fg(theme.foreground))),
                );
            }
            rows
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nit_core::Buffer;

    fn state() -> AppState {
        AppState::new(
            std::env::temp_dir(),
            Buffer::empty("src", None),
            Buffer::empty("notes", None),
        )
    }

    #[test]
    fn save_only_displays_the_filename_until_revealed() {
        let mut state = state();
        let theme = Theme::default();
        let name = "nit-abcdef012345-abc123.json";
        let path = Path::new("private  directory with spaces").join(name);
        save(&mut state, 7, Ok(path.clone()));
        assert_eq!(state.status.unwrap(), format!("Saved {name}"));
        let panel = &mut state.verification;
        assert_eq!(panel.selected, Some(7));
        assert!(panel.expanded);
        assert_eq!(path_label(panel), Some(" p Path "));
        let note = panel.notice.as_ref().unwrap();
        let rows = lines(note, 44, &theme);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].to_string(), format!("✓ Saved  {name}"));
        for width in 1..44 {
            let rows = lines(note, width, &theme);
            assert_eq!(rows.len(), 1);
            assert!(rows[0].width() <= width);
        }
        assert_eq!(
            lines(note, 19, &theme)[0].to_string(),
            "✓ Saved  nit-….json"
        );

        panel.scroll = 20;
        toggle(panel);
        assert_eq!(panel.scroll, 0);
        assert_eq!(path_label(panel), Some(" p Hide "));
        let rows = lines(panel.notice.as_ref().unwrap(), 21, &theme);
        let shown: String = rows[1..].iter().map(ToString::to_string).collect();
        assert_eq!(shown, path.to_string_lossy());
        toggle(panel);
        assert_eq!(lines(panel.notice.as_ref().unwrap(), 21, &theme).len(), 1);
    }

    #[test]
    fn failed_workspace_export_keeps_the_snapshot_and_has_no_path_button() {
        let mut state = state();
        state.verification.workspace_snapshot = Some(Default::default());
        save(
            &mut state,
            0,
            Err(io::Error::other("Full certificate unavailable")),
        );
        assert_eq!(state.status.as_deref(), Some("Export failed"));
        let panel = &state.verification;
        assert!(panel.workspace_snapshot.is_some());
        assert!(panel.selected.is_none());
        assert!(path_label(panel).is_none());
        let rows = lines(panel.notice.as_ref().unwrap(), 60, &Theme::default());
        assert_eq!(
            rows[0].to_string(),
            "Export failed · Full certificate unavailable"
        );
    }
}
