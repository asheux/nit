//! The roster uses a single row per model. Omit entire columns at small
//! widths so that a clipped numeric value can never look like a smaller one.
use super::*;

fn content_width(width: usize) -> usize {
    width - roster_header::inset(width)
}

// Paint the inset too, so the selection still fills the entire row.
fn padded_row(mut row: String, width: usize) -> String {
    if roster_header::inset(width) > 0 {
        row.push(' ');
    }
    row
}

pub(super) fn roster_column_widths(width: usize) -> [usize; 5] {
    // Model, mission, heartbeat, queue depth, status. Each nonzero field
    // after the model owns its leading gap. Size HB and Q for their
    // values so the right edges stay fixed as the numbers change.
    let [mission, beat, queue, status] = match width {
        0..=19 => [0, 0, 0, 0],
        20..=30 => [0, 0, 0, 4],
        31..=39 => [0, 0, 0, 7],
        40..=46 => [8, 0, 0, 7],
        47..=58 => [9, 4, 2, 7],
        59..=65 => [10, 5, 5, 8],
        _ => [10, 6, 5, 9],
    };
    let used = [mission, beat, queue, status]
        .iter()
        .filter(|&&n| n != 0)
        .map(|n| n + 1)
        .sum::<usize>();
    let model = content_width(width).saturating_sub(1 + used);
    [model, mission, beat, queue, status]
}

// An idle model can use otherwise empty telemetry cells for a long name.
pub(super) fn agent_columns(width: usize, agent: &nit_core::AgentLane) -> [usize; 5] {
    if agent.status == AgentStatus::Idle && agent.current_mission.is_none() && agent.queue_len == 0
    {
        let status = if width >= 26 { 4 } else { 0 };
        return [
            content_width(width).saturating_sub(1 + status + usize::from(status > 0)),
            0,
            0,
            0,
            status,
        ];
    }
    roster_column_widths(width)
}

fn fields(width: usize, cols: [usize; 5], marker: char, model: &str, values: [&str; 4]) -> String {
    if width == 0 {
        return String::new();
    }
    let mut row = String::with_capacity(width);
    row.push(marker);
    row.push_str(&fit_left(model, cols[0]));
    for (&cells, value) in cols[1..].iter().zip(values) {
        if cells > 0 {
            row.push(' ');
            row.push_str(&fit_right(value, cells));
        }
    }
    padded_row(row, width)
}

fn heading(state: &AppState, layout: &RosterLayout, width: usize, ascii: bool) -> String {
    let quiet = layout.groups.iter().all(|&(kind, _)| {
        let count = layout.counts(kind);
        count.total == count.idle && !count.has_mission
    });
    if quiet {
        let total = state.agents.swarm_priority_agent_ids.len();
        let symbol = match (total, ascii) {
            (0, true) => "[ ]",
            (_, true) => "[x]",
            (0, false) => "◇",
            _ => "◆",
        };
        let right = if total == 0 {
            format!("{symbol} Priority")
        } else {
            format!("{symbol} {total} priority")
        };
        return padded_row(
            aligned(" Models & roles", &right, content_width(width)),
            width,
        );
    }
    let cols = roster_column_widths(width);
    fields(
        width,
        cols,
        ' ',
        match cols[0] {
            16.. => "    Model / role",
            9.. => "    Model",
            _ => "Model",
        },
        [
            "Mission",
            "HB",
            "Q",
            if cols[4] >= 6 { "Status" } else { "Stat" },
        ],
    )
}

fn aligned(left: &str, right: &str, width: usize) -> String {
    if !right.is_empty() && left.width() + right.width() + 2 <= width {
        format!("{}{right}", fit_left(left, width - right.width()))
    } else {
        fit_left(left, width)
    }
}

fn group(state: &AppState, layout: &RosterLayout, backend: AgentLaneKind, width: usize) -> String {
    let [.., queue, status] = roster_column_widths(width);
    let width = content_width(width);
    let a = &state.agents;
    let expanded = roster_backend_is_expanded(state, backend);
    let marker = if layout.selected == Some(RosterSelectableRow::Backend { backend }) {
        cursor_glyph()
    } else {
        ' '
    };
    let arrow = if expanded {
        tree_open_glyph()
    } else {
        tree_closed_glyph()
    };
    let mut label = format!("{marker}{arrow} {}", roster_backend_group_label(backend));
    let loading = match backend {
        AgentLaneKind::Claude => a.claude_models_loading,
        AgentLaneKind::Gemini => a.gemini_models_loading,
        _ => false,
    };
    if loading || claude_default_only(state, backend) {
        let note = if loading {
            "loading models"
        } else if width >= 28 {
            "CLI default only"
        } else {
            "default"
        };
        return fit_left(&format!("{label} · {note}"), width);
    }

    let c = layout.counts(backend);
    let shown = layout
        .groups
        .iter()
        .find(|(kind, _)| *kind == backend)
        .map_or(0, |(_, v)| v.len());
    let count = if expanded && shown < c.total {
        format!("{shown} of {} shown", c.total)
    } else if c.clones > 0 {
        let models = c.total - c.clones;
        format!(
            "{models} model{} + {} worker{}",
            if models == 1 { "" } else { "s" },
            c.clones,
            if c.clones == 1 { "" } else { "s" }
        )
    } else if backend == AgentLaneKind::Mock {
        String::new()
    } else {
        format!("{} model{}", c.total, if c.total == 1 { "" } else { "s" })
    };
    let mut activity = Vec::new();
    for (n, caption) in [
        (c.errors, if c.errors == 1 { "error" } else { "errors" }),
        (c.running, "running"),
        (c.waiting, "waiting"),
    ] {
        if n > 0 {
            activity.push(format!("{n} {caption}"));
        }
    }
    let has_activity = !activity.is_empty();
    if !has_activity {
        let summary = match backend {
            AgentLaneKind::Gemini => "View only",
            AgentLaneKind::Mock => "Built-in",
            _ if c.total > 1 => "All idle",
            _ => "Idle",
        };
        activity.push(summary.into());
    }
    // Keep faults visible even on collapsed providers in the smallest panes.
    let reserved = if has_activity {
        activity[0].len() + 2
    } else {
        0
    };
    if !count.is_empty() {
        let short = if expanded && shown < c.total {
            format!("{shown}/{} shown", c.total)
        } else {
            c.total.to_string()
        };
        let minimal = if expanded && shown < c.total {
            format!("{shown}/{}", c.total)
        } else {
            c.total.to_string()
        };
        for suffix in [count, short, minimal] {
            let needed = label.width() + suffix.len() + reserved;
            if needed < width {
                label.push_str(if needed + 1 == width { " " } else { "  " });
                label.push_str(&suffix);
                break;
            }
        }
    }
    let mut summary = String::new();
    for item in activity {
        if label.width() + summary.len() + item.len() + if summary.is_empty() { 2 } else { 4 }
            > width
        {
            break;
        }
        if !summary.is_empty() {
            summary.push_str("  ");
        }
        summary.push_str(&item);
    }
    // Align the last activity count with Q, keeping earlier counts compact.
    // Fall back to the full phrase if a tight row needs every cell.
    if has_activity && queue > 0 {
        if let Some((counts, caption)) = summary.rsplit_once(' ') {
            let count_end = width - status - 1;
            if label.width() + 2 + counts.len() <= count_end {
                return format!("{} {caption:>status$}", aligned(&label, counts, count_end));
            }
        }
    }
    aligned(&label, &summary, width)
}

pub(super) fn roster_lines(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    width: usize,
    setup: &[Line<'_>],
    layout: &RosterLayout,
) -> Vec<String> {
    let width = width.min(240);
    let ascii = arrow_glyph() == ARROW_FALLBACK;
    let agents = &state.agents;
    let mut out = Vec::with_capacity(roster_body_offset(state) + layout.body.len() + 1);
    out.extend(setup.iter().map(ToString::to_string));
    if agents.multiway_enabled {
        out.push(ROSTER_MULTIWAY_MOOD_LINE.into());
        out.push(ROSTER_MULTIWAY_MODE_LINE.into());
        out.push(ROSTER_MULTIWAY_BUTTONS_LINE.into());
    }
    out.push(String::new());
    out.push(heading(state, layout, width, ascii));
    out.push(work_divider(width));
    if layout.body.is_empty() {
        out.push(fit_left(" No agents available.", width));
        return out;
    }
    let mut dashboards = std::collections::HashMap::new();
    for (row, meta) in layout.body.iter().enumerate() {
        let Some(agent_idx) = meta.agent_idx else {
            out.push(match meta.node {
                RosterBodyNode::Backend { backend } => {
                    padded_row(group(state, layout, backend, width), width)
                }
                _ => fit_left("   No Gemini runner", width),
            });
            continue;
        };
        let agent = &agents.agents[agent_idx];
        let cols = agent_columns(width, agent);
        let selected = layout.selected == Some(RosterSelectableRow::Agent { agent_idx });
        let marker = if selected && agents.roster_tree_selected.is_none() {
            cursor_glyph()
        } else {
            ' '
        };
        if let RosterBodyNode::Branch { branch } = meta.node {
            let name = match branch {
                RosterTreeBranch::Size => "Size",
                RosterTreeBranch::Role => "Role",
            };
            out.push(fit_left(
                &format!("     {} {name}", tree_open_glyph()),
                width,
            ));
            continue;
        }
        if let RosterBodyNode::Leaf { branch, leaf_idx } = meta.node {
            let here = selected
                && agents.roster_tree_selected == Some(RosterTreeSelection { branch, leaf_idx });
            let (name, chosen) = match branch {
                RosterTreeBranch::Size => {
                    let label = agents
                        .codex_supported_reasoning_efforts
                        .get(&agent.id)
                        .or_else(|| agents.claude_supported_efforts.get(&agent.id))
                        .and_then(|levels| levels.get(leaf_idx))
                        .map_or("", String::as_str);
                    let choice = agents
                        .codex_selected_reasoning_effort
                        .get(&agent.id)
                        .or_else(|| agents.codex_default_reasoning_effort.get(&agent.id))
                        .or_else(|| agents.claude_selected_effort.get(&agent.id))
                        .or_else(|| agents.claude_default_effort.get(&agent.id));
                    (label, choice.is_some_and(|s| s == label))
                }
                RosterTreeBranch::Role => {
                    let role = ROSTER_ROLE_OPTIONS[leaf_idx];
                    let choice = agents
                        .swarm_role_by_agent_id
                        .get(&agent.id)
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("all");
                    (
                        if role == "all" { "All" } else { role },
                        normalize_roster_role_hint(&choice.to_ascii_lowercase())
                            == normalize_roster_role_hint(role),
                    )
                }
            };
            let mark = if here { cursor_glyph() } else { ' ' };
            let choice = if chosen { "[x]" } else { "[ ]" };
            out.push(fit_left(&format!("{mark}      {choice} {name}"), width));
            continue;
        }
        let is_clone = is_any_clone_agent_id(&agent.id);
        let mut label = if is_clone {
            let name = if is_swarm_clone_agent_id(&agent.id) {
                let role = (|| {
                    let swarm = swarm?;
                    let (mission_id, _) = swarm_clone_label_parts(&agent.id)?;
                    let dashboard = dashboards
                        .entry(mission_id)
                        .or_insert_with(|| swarm.swarm_dashboard(state, mission_id))
                        .as_ref()?;
                    swarm_assigned_roles_for_agent(dashboard, &agent.id)
                })();
                swarm_clone_display_label(&agent.id, role.as_deref())
                    .unwrap_or_else(|| "Worker".into())
            } else {
                table_role_label(&agent.role).to_string()
            };
            format!("    {} {name}", arrow_glyph())
        } else {
            let checked = agents.swarm_priority_agent_ids.contains(&agent.id);
            let prefix = match (agent.supports_swarm_priority(), ascii, checked) {
                (false, ..) => "    ",
                (_, true, true) => "[x] ",
                (_, true, false) => "[ ] ",
                (_, false, true) => " ◆  ",
                (_, false, false) => " ◇  ",
            };
            format!("{prefix}{}", table_role_label(&agent.role))
        };
        if !is_clone && label.width() + 2 <= cols[0] {
            let expanded = layout
                .body
                .get(row + 1)
                .is_some_and(|m| matches!(m.node, RosterBodyNode::Branch { .. }));
            if has_options(state, agent) {
                label.push(' ');
                label.push(if expanded {
                    tree_open_glyph()
                } else {
                    tree_closed_glyph()
                });
            }
        }
        let compact = cols[4] < 7;
        let status = match agent.status {
            AgentStatus::Running if compact => "Run",
            AgentStatus::Running => "Running",
            AgentStatus::Waiting if compact => "Wait",
            AgentStatus::Waiting => "Waiting",
            AgentStatus::Error if compact => "Err",
            AgentStatus::Error => "Error",
            AgentStatus::Idle if agent.queue_len > 0 && compact => "Wait",
            AgentStatus::Idle if agent.queue_len > 0 => "Waiting",
            AgentStatus::Idle if selected || agent.current_mission.is_some() => "Idle",
            AgentStatus::Idle => "",
        };
        let beat = if matches!(agent.status, AgentStatus::Running | AgentStatus::Waiting)
            && cols[2] != 0
        {
            format!("{}s", agent.heartbeat_age_secs)
        } else {
            String::new()
        };
        let queue = if agent.queue_len > 0 && cols[3] != 0 {
            agent.queue_len.to_string()
        } else {
            String::new()
        };
        out.push(fields(
            width,
            cols,
            marker,
            &label,
            [
                agent.current_mission.as_deref().unwrap_or(""),
                &beat,
                &queue,
                status,
            ],
        ));
    }
    out
}

pub(super) fn styled(
    state: &AppState,
    meta: RosterBodyMeta,
    line: &str,
    width: usize,
    theme: &Theme,
) -> Line<'static> {
    let selected = line.starts_with(cursor_glyph());
    let base = selected_row_style(Style::default(), selected, theme);
    let muted = base.fg(theme.muted);
    let accent = base.fg(theme.title_focused).add_modifier(Modifier::BOLD);
    let text = base.fg(theme.foreground);
    let (marker, rest) = split_at_cells(line, 1);
    let cursor = Span::styled(marker.to_owned(), accent);
    match meta.node {
        RosterBodyNode::Backend { backend } => {
            let (name, summary) =
                split_at_cells(rest, 2 + roster_backend_group_label(backend).width());
            let group = selected_row_style(
                Style::default().bg(theme.list_background()),
                selected,
                theme,
            );
            let style = group
                .fg(roster_lane_backend_accent(backend, theme))
                .add_modifier(Modifier::BOLD);
            let mut spans = vec![cursor, Span::styled(name.to_owned(), style)];
            // Groups may have failures, running and waiting work at the same time.
            // Preserve the padding in the copyable row and color each count separately.
            let mut remaining = summary;
            while !remaining.is_empty() {
                // A padded gap inside a count and its caption is not a separator.
                let body = remaining.trim_start();
                let caption = body
                    .trim_start_matches(|c: char| c.is_ascii_digit())
                    .trim_start();
                let (body, color) = match caption.split_whitespace().next() {
                    Some("error" | "errors") => (caption, theme.error),
                    Some("waiting") => (caption, theme.warning),
                    Some("running") => (caption, theme.title_focused),
                    _ => (body, theme.muted),
                };
                let n = body.find("  ").unwrap_or(body.len());
                let (chunk, tail) = remaining.split_at(remaining.len() - body.len() + n);
                spans.push(Span::styled(chunk.to_owned(), group.fg(color)));
                remaining = tail;
            }
            Line::from(spans).style(group)
        }
        RosterBodyNode::BackendNotice => Line::styled(line.to_owned(), base.fg(theme.warning)),
        RosterBodyNode::Branch { .. } => Line::styled(line.to_owned(), base.fg(theme.hl.link)),
        RosterBodyNode::Leaf { .. } => {
            let style = if line.contains("[x]") {
                accent
            } else if selected {
                text
            } else {
                muted
            };
            Line::from(vec![cursor, Span::styled(rest.to_owned(), style)])
        }
        RosterBodyNode::Agent => {
            let Some(agent) = meta.agent_idx.and_then(|i| state.agents.agents.get(i)) else {
                return Line::styled(line.to_owned(), muted);
            };
            let cols = agent_columns(width, agent);
            let (model, mut tail) = split_at_cells(rest, cols[0]);
            let (badge, label) = split_at_cells(model, 4);
            let priority = state.agents.swarm_priority_agent_ids.contains(&agent.id);
            let badge_style = if priority {
                base.fg(theme.warning)
            } else if selected {
                accent
            } else {
                muted
            };
            let label_style = if selected || priority {
                text.add_modifier(Modifier::BOLD)
            } else if agent.status == AgentStatus::Error {
                base.fg(theme.error)
            } else if is_any_clone_agent_id(&agent.id) {
                muted
            } else {
                text
            };
            let mut spans = vec![
                cursor,
                Span::styled(badge.to_owned(), badge_style),
                Span::styled(label.to_owned(), label_style),
            ];
            let styles = [
                base.fg(theme.hl.link),
                heartbeat_age_style(agent.heartbeat_age_secs, theme),
                queue_len_style(agent.queue_len, theme),
                agent_status_style(agent.status, theme),
            ];
            for (&cells, style) in cols[1..].iter().zip(styles) {
                if cells > 0 {
                    let (field, remaining) = split_at_cells(tail, cells + 1);
                    spans.push(Span::styled(
                        field.to_owned(),
                        selected_row_style(style, selected, theme),
                    ));
                    tail = remaining;
                }
            }
            if tail == " " {
                spans.push(Span::styled(" ", base));
            }
            Line::from(spans)
        }
    }
}

pub(super) fn has_options(state: &AppState, agent: &nit_core::AgentLane) -> bool {
    let agents = &state.agents;
    agents
        .codex_supported_reasoning_efforts
        .get(&agent.id)
        .or_else(|| agents.claude_supported_efforts.get(&agent.id))
        .is_some_and(|v| !v.is_empty())
        || ((agent.is_codex() || agent.is_claude())
            && ["bulk", "parallel"]
                .iter()
                .any(|s| agents.swarm_default_template.eq_ignore_ascii_case(s)))
}
