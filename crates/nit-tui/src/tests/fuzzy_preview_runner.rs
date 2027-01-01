use super::*;

#[test]
#[ignore = "manual timing for adjacent hits in the same Rust file"]
fn time_adjacent_content_previews() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("module.rs");
    std::fs::write(&path, "fn greet() { println!(\"hello\"); }\n".repeat(500)).unwrap();
    let mut runner = PreviewRunner::spawn(Theme::default(), HighlightConfig::default());
    let mut times = Vec::new();
    for hint in 100..121 {
        let start = Instant::now();
        runner.request(
            hint,
            SearchMode::Content,
            path.clone(),
            Some(hint as usize),
            "greet".into(),
            None,
        );
        // Wait for the full syntax pass as well as the search overlay.
        let model = loop {
            match runner.events.recv_timeout(Duration::from_secs(5)).unwrap() {
                PreviewEvent::Ready { generation, model }
                    if generation == hint && model.lines[model.anchor_line].spans.len() > 3 =>
                {
                    break model
                }
                PreviewEvent::Ready { .. } => (),
                PreviewEvent::Error { message, .. } => panic!("{message}"),
            }
        };
        assert_eq!(model.start_line + model.anchor_line, hint as usize);
        assert!(model.lines[model.anchor_line]
            .spans
            .iter()
            .any(|s| s.style.add_modifier.contains(Modifier::UNDERLINED)));
        if hint > 100 {
            times.push(start.elapsed());
        }
    }
    times.sort();
    eprintln!(
        "adjacent content preview median {:?}, p95 {:?}",
        times[10], times[18]
    );
    runner.shutdown();
}

fn render(text: &str, query: &str) -> Line<'static> {
    stylize_lines(&[text.into()], &[], query, &Theme::default(), &|| false)
        .unwrap()
        .remove(0)
}

#[test]
fn matching_spans_cover_all_unicode_hits_and_leave_the_pane_background_intact() {
    let line = render("αβγδβγε", "βγ");
    assert_eq!(line.to_string(), "αβγδβγε");
    assert_eq!(line.spans.len(), 5);
    for (idx, span) in line.spans.iter().enumerate() {
        let matched = idx % 2 == 1;
        assert_eq!(
            span.style.add_modifier.contains(Modifier::UNDERLINED),
            matched
        );
        assert_eq!(
            span.style.bg,
            matched.then_some(Theme::default().selection_bg)
        );
    }
}

#[test]
fn combining_mark_matches_keep_the_base_character_in_the_same_span() {
    let line = render("a e\u{301} z", "\u{301}");
    assert_eq!(line.spans[1].content, "e\u{301}");
    assert!(line.spans[1]
        .style
        .add_modifier
        .contains(Modifier::UNDERLINED));
}

#[test]
fn preview_tab_stops_use_display_columns_and_escape_controls() {
    for (text, expected) in [
        ("\tdocker", "    docker"),
        ("ab\tcd", "ab  cd"),
        ("中\tcd", "中  cd"),
        ("e\u{301}\tcd", "e\u{301}   cd"),
        ("no tabs here", "no tabs here"),
        ("\u{1b}[1m", "�[1m"),
    ] {
        assert_eq!(render(text, "d").to_string(), expected);
    }
}
