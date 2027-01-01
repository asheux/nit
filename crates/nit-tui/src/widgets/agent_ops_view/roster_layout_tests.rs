use super::*;

fn lane(id: &str, status: AgentStatus) -> nit_core::AgentLane {
    nit_core::AgentLane {
        id: id.to_owned(),
        role: id.to_owned(),
        kind: AgentLaneKind::Codex,
        lane: "codex".to_owned(),
        status,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        last_message: String::new(),
        shadow: false,
    }
}

#[test]
fn roster_fills_the_body_below_the_models_and_keeps_selection_distinct() {
    use ratatui::{backend::TestBackend, Terminal};

    let mut state = super::tests::roster_state(false);
    state.agents.agents = vec![
        lane("alpha", AgentStatus::Idle),
        lane("beta", AgentStatus::Idle),
    ];
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(AgentLaneKind::Codex);
    state.agents.roster_selected_backend = None;
    state.agents.roster_selected = 0;
    let theme = Theme {
        list_background: Color::Rgb(21, 31, 40),
        ..Theme::default()
    };
    let area = Rect::new(0, 0, 73, 32);
    let mut term = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
    term.draw(|f| render(f, area, &mut state, &SwarmRuntime::default(), &theme))
        .unwrap();
    let screen = term.backend().buffer();
    let panels = areas(area);
    let body = panels.body;
    let selected = body.y + roster_body_offset(&state) as u16 + 1;
    for y in [body.y, selected + 1, body.bottom() - 1] {
        for x in body.left()..body.right() {
            assert_eq!(
                screen.get(x, y).bg,
                theme.list_background(),
                "cell {x}, {y}"
            );
        }
    }
    assert_eq!(screen.get(body.x + 5, selected).bg, theme.selection_bg);
    assert_eq!(
        screen.get(body.right() - 1, selected).bg,
        theme.selection_bg
    );
    assert_eq!(screen.get(body.x, panels.footer.y).bg, theme.background);

    let header_rule = body.y + roster_header_offsets(&state).table_separator as u16;
    let last_model = selected + 1;
    for x in body.left()..body.right() {
        assert_eq!(screen.get(x, last_model + 1), screen.get(x, header_rule));
    }

    // A tight viewport must show the last model without scrolling for a rule.
    let tight = Rect {
        height: last_model + 3,
        ..area
    };
    term.draw(|f| render(f, tight, &mut state, &SwarmRuntime::default(), &theme))
        .unwrap();
    assert_eq!(
        state.agents.ops_scroll_limit,
        Some((AgentOpsTab::Roster, 0))
    );
    assert_eq!(
        term.backend().buffer().get(body.x + 5, last_model).symbol(),
        "b"
    );

    state.agents.roster_expanded_backend_kinds.clear();
    term.draw(|f| render(f, tight, &mut state, &SwarmRuntime::default(), &theme))
        .unwrap();
    let screen = term.backend().buffer();
    for x in body.left()..body.right() {
        assert_eq!(screen.get(x, selected), screen.get(x, header_rule));
    }
}

#[test]
fn roster_promotes_busy_and_failed_families_and_pins_the_selected_workers_parent() {
    let mut state = super::tests::roster_state(false);
    let agents = &mut state.agents;
    agents
        .roster_expanded_backend_kinds
        .insert(AgentLaneKind::Codex);
    agents.agents = (0..30)
        .map(|i| lane(&format!("model-{i}"), AgentStatus::Idle))
        .collect();
    agents.agents.extend([
        lane("model-26#chat-clone-2", AgentStatus::Idle),
        lane("model-27#swarm-mis-001-clone-03", AgentStatus::Error),
        lane("model-28#swarm-mis-001-clone-04", AgentStatus::Running),
        lane("model-29#chat-clone-3", AgentStatus::Waiting),
    ]);
    agents.agents[0].shadow = true;
    agents.roster_selected = 30;
    let layout = RosterLayout::new(&state);
    let counts = layout.counts(AgentLaneKind::Codex);
    assert_eq!((counts.total, counts.clones, counts.idle), (33, 4, 30));
    assert_eq!((counts.running, counts.waiting, counts.errors), (1, 1, 1));
    let rows = &layout.groups[0].1;
    assert_eq!(rows.len(), ROSTER_VISIBLE_AGENTS_PER_BACKEND);
    assert_eq!(&rows[..6], &[28, 32, 29, 33, 27, 31]);
    assert!(rows.windows(2).any(|pair| pair == [26, 30]));
    assert!(!rows.contains(&0));
    assert_eq!(
        layout.selected,
        Some(RosterSelectableRow::Agent { agent_idx: 30 })
    );
    assert_eq!(layout.body.len(), rows.len() + 1);
    for (row, &agent_idx) in rows.iter().enumerate() {
        assert_eq!(layout.body[row + 1].agent_idx, Some(agent_idx));
        assert_eq!(layout.body[row + 1].node, RosterBodyNode::Agent);
    }
}

#[test]
fn roster_keeps_a_failed_model_visible_under_a_large_worker_group() {
    let mut state = super::tests::roster_state(false);
    state.agents.agents.push(lane("base", AgentStatus::Running));
    for idx in 0..2_000 {
        state.agents.agents.push(lane(
            &format!("base#swarm-mis-001-clone-{idx}"),
            AgentStatus::Idle,
        ));
    }
    state.agents.agents.push(lane("failed", AgentStatus::Error));
    let layout = RosterLayout::new(&state);
    let counts = layout.counts(AgentLaneKind::Codex);
    assert_eq!(
        (counts.total, counts.clones, counts.errors),
        (2_002, 2_000, 1)
    );
    assert_eq!(layout.groups[0].1.len(), ROSTER_VISIBLE_AGENTS_PER_BACKEND);
    assert!(layout.groups[0].1.contains(&2_001));
    assert_eq!(
        layout.body.len(),
        1,
        "collapsed groups have one clickable row"
    );
}

#[test]
fn roster_layout_keeps_effort_and_role_hits_aligned_across_expansions() {
    let mut state = super::tests::roster_state(false);
    state.agents.agents.push(lane("base", AgentStatus::Idle));
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(AgentLaneKind::Codex);
    state
        .agents
        .codex_supported_reasoning_efforts
        .insert("base".into(), vec!["low".into(), "high".into()]);
    state.agents.swarm_default_template = "parallel".into();
    let doc = document(&state, None, 72, &Theme::default());
    let layout = doc.roster.as_ref().unwrap();
    let first = roster_body_offset(&state);
    let size = RosterTreeBranch::Size;
    let role = RosterTreeBranch::Role;
    assert_eq!(layout.body[2].node, RosterBodyNode::Branch { branch: size });
    assert_eq!(
        layout.body[4].node,
        RosterBodyNode::Leaf {
            branch: size,
            leaf_idx: 1
        }
    );
    assert!(doc.rows[first + 4].contains("high"));
    assert_eq!(layout.body[5].node, RosterBodyNode::Branch { branch: role });
    assert_eq!(layout.body.len(), 6 + ROSTER_ROLE_OPTIONS.len());
    for (line, &meta) in layout.body.iter().enumerate() {
        assert_eq!(roster_meta_for_body_line(&state, line), Some(meta));
    }
    state
        .agents
        .roster_tree_collapsed_agent_ids
        .insert("base".into());
    assert_eq!(RosterLayout::new(&state).body.len(), 2);
}

fn checked_roster_table(state: &AppState, width: usize) -> Vec<String> {
    let theme = Theme::default();
    let rows = current_lines_for_width(state, width);
    let heading = roster_body_offset(state) - 2;
    for (index, row) in rows.iter().enumerate().skip(heading) {
        let painted = roster_styled_line(state, index, row, width, &theme);
        assert!(row.width() <= width, "width {width}, row {index}: {row:?}");
        assert_eq!(painted.to_string(), *row, "width {width}, row {index}");
    }
    rows
}

#[test]
fn roster_backend_count_uses_the_queue_edge_and_keeps_its_status_color() {
    let mut state = super::tests::roster_state(false);
    let theme = Theme::default();
    let first = roster_body_offset(&state);
    for (status, count, caption, color) in [
        (AgentStatus::Running, 1, "running", theme.title_focused),
        (AgentStatus::Waiting, 12, "waiting", theme.warning),
        (AgentStatus::Error, 1, "error", theme.error),
        (AgentStatus::Error, 2, "errors", theme.error),
    ] {
        state.agents.agents = (0..count)
            .map(|i| lane(&format!("agent-{i}"), status))
            .collect();
        let number = count.to_string();
        for width in [47, 58, 59, 65, 66, 71, 96] {
            let rows = checked_roster_table(&state, width);
            let header = &rows[first - 2];
            let group = &rows[first];
            let before_status = group.trim_end().strip_suffix(caption).unwrap().trim_end();
            assert!(before_status.ends_with(&number));
            assert_eq!(
                before_status.width(),
                header.find('Q').unwrap() + 1,
                "{group}"
            );
            let styled = roster_styled_line(&state, first, group, width, &theme);
            let pair = styled
                .spans
                .iter()
                .find(|s| s.content.contains(caption))
                .unwrap();
            assert_eq!(
                pair.content.split_whitespace().next(),
                Some(number.as_str())
            );
            assert_eq!(pair.style.fg, Some(color));
        }
    }
}

#[test]
fn roster_table_keeps_live_columns_and_copied_rows_aligned_at_every_width() {
    fn end(row: &str, value: &str) -> usize {
        let (before, _) = row
            .rsplit_once(value)
            .unwrap_or_else(|| panic!("{value:?} missing in {row:?}"));
        before.width() + value.width()
    }

    let mut state = super::tests::roster_state(false);
    let mut running = lane("main", AgentStatus::Running);
    running.role = "研究モデル with a long title".into();
    running.heartbeat_age_secs = 7;
    running.queue_len = 23;
    running.current_mission = Some("mis-021".into());
    let mut failed = lane("review", AgentStatus::Error);
    failed.heartbeat_age_secs = 42;
    state.agents.agents = vec![running, lane("free", AgentStatus::Idle), failed];
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(AgentLaneKind::Codex);
    let first = roster_body_offset(&state);
    for width in 16..=96 {
        let rows = checked_roster_table(&state, width);
        let [backend, live, error, idle] = &rows[first..] else {
            panic!("expected a single backend and three model rows");
        };
        let heading = &rows[first - 2];
        assert_eq!(heading.find("Model"), Some(5), "width {width}");
        assert_eq!(heading.split_whitespace().any(|s| s == "HB"), width >= 47);
        assert_eq!(heading.split_whitespace().any(|s| s == "Q"), width >= 47);
        if width >= 47 {
            // Compare terminal cells, including the wide characters in the model.
            for (title, value) in [
                ("Mission", "mis-021"),
                ("HB", "7s"),
                ("Q", "23"),
                ("Status", "Running"),
            ] {
                assert_eq!(
                    end(heading, title),
                    end(live, value),
                    "width {width}: {title}"
                );
            }
            let edge = end(&rows[0], "Activity");
            assert_eq!(end(heading, "Status"), edge);
            assert_eq!(end(backend, "running"), edge);
            assert_eq!(end(backend, "1"), end(heading, "Q"), "width {width}");
            assert_eq!(end(error, "Error"), edge);
        }
        assert_eq!(live.contains("mis-021"), width >= 40, "width {width}");
        assert_eq!(live.contains("7s"), width >= 47, "width {width}");
        assert_eq!(
            live.split_whitespace().any(|s| s == "23"),
            width >= 47,
            "width {width}"
        );
        assert!(!error.contains("42s"));
        assert!(!idle.contains("Idle"));
        if width >= 20 {
            assert!(backend.contains("1 error"), "width {width}: {backend}");
            let (run, err) = if width < 31 {
                ("Run", "Err")
            } else {
                ("Running", "Error")
            };
            assert!(live.trim_end().ends_with(run), "width {width}: {live}");
            assert!(error.trim_end().ends_with(err), "width {width}: {error}");
        }
    }
    state.agents.roster_expanded_backend_kinds.clear();
    let rows = checked_roster_table(&state, 26);
    assert_eq!(rows.len(), first + 1);
    assert!(rows[first].contains("1 error"));
}

#[test]
fn roster_table_keeps_idle_rows_quiet_and_updates_priority_without_shifting_models() {
    let mut state = super::tests::roster_state(false);
    state.agents.agents = vec![
        lane("alpha", AgentStatus::Idle),
        lane("beta", AgentStatus::Idle),
    ];
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(AgentLaneKind::Codex);
    let first = roster_body_offset(&state);
    let initial = checked_roster_table(&state, 72);
    let heading = &initial[first - 2];
    assert!(heading.contains("Models & roles") && heading.contains("Priority"));
    assert!(initial[first].contains("All idle"));
    let model = &initial[first + 1];
    assert!(model.contains('◇') || model.contains("[ ]"));
    assert!(initial[first + 2].trim_end().ends_with("beta"));
    assert!(initial[first + 1..]
        .iter()
        .all(|row| !row.contains("0s") && !row.contains("--")));

    state.agents.swarm_priority_agent_ids.insert("alpha".into());
    let chosen = checked_roster_table(&state, 72);
    assert!(chosen[first - 2].contains("1 priority"));
    let picked = &chosen[first + 1];
    assert!(picked.contains('◆') || picked.contains("[x]"));
    assert_eq!(
        model.split_once("alpha").unwrap().0.width(),
        picked.split_once("alpha").unwrap().0.width()
    );
    assert_eq!(initial[first + 2], chosen[first + 2]);
    state.agents.swarm_priority_agent_ids.clear();
    assert_eq!(initial, checked_roster_table(&state, 72));
}
