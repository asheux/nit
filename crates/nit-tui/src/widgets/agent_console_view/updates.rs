//! Ctrl+O opens a window of completed public updates in the conversation.
//! Count wrapped rows, not workers. Keep the rest of the pane for live work.
use super::*;
use nit_core::state::UpdatePage;

type Entry<'a> = (usize, &'a AgentMessage);

pub(super) fn append(
    history: &mut AgentConsoleRowsCache,
    state: &AppState,
    entries: &[Entry<'_>],
    width: usize,
) {
    let first = entries[0].0;
    let cache = &state.agents.console_rows_cache;
    if cache.expanded_updates != Some(first) {
        history
            .rows
            .push(finished::updates(first, entries.len(), false, width));
        return;
    }

    history.expanded_updates = Some(first);
    // The initial cold render (before a layout is measured) uses a standard
    // terminal height. Even the smallest split needs a speaker and one line.
    let height = match state.agents.console_page_height {
        0 => 24,
        h => h,
    };
    let room = height.div_ceil(3).saturating_sub(1).max(2);
    let anchor = cache.update_page.and_then(|page| {
        entries
            .iter()
            .position(|e| e.0 == page.message)
            .map(|i| (i, page))
    });
    let backwards = anchor.is_none_or(|(_, page)| page.older);
    let mut start = anchor.map_or(entries.len() - 1, |(i, _)| i);
    let mut end = start;
    let mut chunks = Vec::new();
    let mut remaining = room;
    let mut part = 0;
    let mut parts = 1;
    let mut i = start;
    loop {
        let (id, msg) = entries[i];
        let mut rows = finished::rows(state, msg, width, Some(id));
        if rows.len() > remaining {
            if !chunks.is_empty() {
                break;
            }
            // A single long report can span pages. Repeat its speaker and
            // link to the same artifact on every part, with no clipped text.
            let lines = room - 1;
            parts = (rows.len() - 1).div_ceil(lines);
            part = anchor.map_or(0, |(_, page)| page.part.min(parts - 1));
            rows.drain(1..1 + part * lines);
            rows.truncate(room);
        }
        start = start.min(i);
        end = end.max(i);
        remaining -= rows.len();
        chunks.push(rows);
        if remaining == 0 || parts > 1 {
            break;
        }
        if backwards && i > 0 {
            i -= 1;
        } else if !backwards && i + 1 < entries.len() {
            i += 1;
        } else {
            break;
        }
    }

    let older = if part > 0 {
        Some(UpdatePage {
            message: entries[start].0,
            part: part - 1,
            older: true,
        })
    } else {
        start.checked_sub(1).map(|i| UpdatePage {
            message: entries[i].0,
            part: usize::MAX,
            older: true,
        })
    };
    let newer = if part + 1 < parts {
        Some(UpdatePage {
            message: entries[end].0,
            part: part + 1,
            older: false,
        })
    } else {
        entries.get(end + 1).map(|entry| UpdatePage {
            message: entry.0,
            part: 0,
            older: false,
        })
    };
    // Follow arriving messages at the newest edge only. Older pages keep
    // their anchor even as the total changes.
    if newer.is_some() || parts > 1 {
        history.update_page = anchor.map(|(_, page)| UpdatePage { part, ..page });
    }
    let mut heading = finished::updates(first, entries.len(), true, width);
    if older.is_some() || newer.is_some() {
        let position = if parts > 1 {
            format!("{} · part {}/{}", start + 1, part + 1, parts)
        } else if start == end {
            (start + 1).to_string()
        } else {
            format!("{}–{}", start + 1, end + 1)
        };
        add_controls(&mut heading, width, entries.len(), &position, older, newer);
    }
    history.rows.push(heading);
    if backwards {
        chunks.reverse();
    }
    history.rows.extend(chunks.into_iter().flatten());
}

fn add_controls(
    row: &mut ThreadRow,
    width: usize,
    count: usize,
    position: &str,
    older: Option<UpdatePage>,
    newer: Option<UpdatePage>,
) {
    let ThreadRowKind::TeamUpdates { pages, .. } = &mut row.kind else {
        return;
    };
    let noun = if count == 1 { "update" } else { "updates" };
    let full = format!("  ▾ {count} team {noun}  ·  {position}");
    let compact = if position.contains('/') {
        format!("▾ {position}")
    } else {
        format!("▾ {position}/{count}")
    };
    let keys = match (older.is_some(), newer.is_some()) {
        (true, true) => "Alt+PgUp/PgDn",
        (true, false) => "Alt+PgUp",
        _ => "Alt+PgDn",
    };
    let buttons = older.iter().chain(newer.iter());
    let n = buttons.clone().count();
    let mut text = if full.width() + n * 9 <= width {
        full
    } else if compact.width() + n * 2 <= width {
        compact
    } else {
        "▾".into()
    };
    let words = text.width() + n * 9 <= width;
    let sep = if words { "  " } else { " " };
    for &target in buttons {
        let label = match (target.older, words) {
            (true, true) => "‹ Older",
            (false, true) => "Newer ›",
            (true, false) => "‹",
            (false, false) => "›",
        };
        if text.width() + label.width() + sep.len() <= width {
            text.push_str(sep);
        }
        if text.width() + label.width() > width {
            break;
        }
        let start = text.len();
        text.push_str(label);
        pages.push((start..text.len(), target));
    }
    for hint in [keys, "Ctrl+O"] {
        if text.width() + hint.len() + 3 <= width {
            text.push_str("   ");
            text.push_str(hint);
        }
    }
    row.text = text;
}

pub(super) fn line(row: &ThreadRow, theme: &Theme) -> Line<'static> {
    let ThreadRowKind::TeamUpdates { ref pages, .. } = row.kind else {
        unreachable!()
    };
    let mut spans = vec![];
    let mut start = 0;
    for (range, _) in pages {
        spans.push(Span::styled(
            row.text[start..range.start].to_owned(),
            theme.status_idle_style(),
        ));
        spans.push(Span::styled(
            row.text[range.clone()].to_owned(),
            Style::default().fg(theme.accent),
        ));
        start = range.end;
    }
    spans.push(Span::styled(
        row.text[start..].to_owned(),
        theme.status_idle_style(),
    ));
    Line::from(spans)
}
