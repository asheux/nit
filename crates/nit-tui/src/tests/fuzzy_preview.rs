use super::*;
use crate::app::dirty_buffer_override;
use nit_core::Buffer;

fn plain_runner() -> PreviewRunner {
    PreviewRunner::spawn(
        Theme::default(),
        HighlightConfig {
            enabled: false,
            ..HighlightConfig::default()
        },
    )
}

fn next_model(runner: &PreviewRunner, expected: u64) -> PreviewModel {
    match runner
        .events
        .recv_timeout(Duration::from_secs(5))
        .expect("preview event")
    {
        PreviewEvent::Ready { generation, model } => {
            assert_eq!(generation, expected);
            model
        }
        PreviewEvent::Error { message, .. } => panic!("unexpected preview error: {message}"),
    }
}

#[test]
fn dirty_buffer_takes_precedence_and_does_not_shadow_disk_after_save() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample.rs");
    std::fs::write(&path, "disk").unwrap();
    let mut runner = plain_runner();
    let mut buf = Buffer::from_str("sample", "", Some(path.clone()));
    assert!(dirty_buffer_override(std::slice::from_ref(&buf), &path).is_none());

    runner.request(1, SearchMode::Files, path.clone(), None, "".into(), None);
    assert_eq!(next_model(&runner, 1).lines[0].to_string(), "disk");
    for (generation, text) in [(2, "new"), (3, "er")] {
        buf.insert_str(text);
        let buffers = std::slice::from_ref(&buf);
        assert!(dirty_buffer_override(buffers, &dir.path().join("elsewhere")).is_none());
        let live = dirty_buffer_override(buffers, &path);
        runner.request(
            generation,
            SearchMode::Files,
            path.clone(),
            None,
            "".into(),
            live,
        );
        assert_eq!(
            next_model(&runner, generation).lines[0].to_string(),
            buf.content_as_string()
        );
    }
    runner.request(4, SearchMode::Files, path.clone(), None, "".into(), None);
    assert_eq!(next_model(&runner, 4).lines[0].to_string(), "disk");
    std::fs::write(&path, "new on disk").unwrap();
    runner.request(5, SearchMode::Files, path, None, "".into(), None);
    assert_eq!(next_model(&runner, 5).lines[0].to_string(), "new on disk");
    runner.shutdown();
}

#[test]
fn adjacent_matches_reuse_rows_until_query_refresh_or_new_window() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample");
    std::fs::write(&path, "alpha beta\n".repeat(500)).unwrap();
    let mut runner = plain_runner();
    let preview = |generation: u64, line, query: &str| {
        runner.request(
            generation,
            SearchMode::Content,
            path.clone(),
            Some(line),
            query.into(),
            None,
        );
        let model = next_model(&runner, generation);
        assert_eq!(model.start_line + model.anchor_line, line);
        assert!(model.truncated);
        assert_eq!(
            model.lines[model.anchor_line]
                .spans
                .iter()
                .find(|s| s.style.add_modifier.contains(Modifier::UNDERLINED))
                .unwrap()
                .content,
            query
        );
        model
    };
    let one = preview(1, 100, "alpha");
    let two = preview(2, 101, "alpha");
    assert!(Arc::ptr_eq(&one.lines, &two.lines));
    let three = preview(3, 101, "beta");
    assert!(!Arc::ptr_eq(&two.lines, &three.lines));
    runner.clear_cache();
    let four = preview(4, 101, "beta");
    assert!(!Arc::ptr_eq(&three.lines, &four.lines));
    assert!(preview(5, 499, "alpha").start_line > 101);
    runner.shutdown();
}

#[test]
fn disk_and_dirty_clip_unicode_at_a_complete_character_and_preserve_crlf_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample");
    let content = format!("{}\r\nend\r\n", "→".repeat(PREVIEW_MAX_LINE_BYTES));
    std::fs::write(&path, &content).unwrap();
    for source in [None, Some(content.as_str())] {
        let window = read_window(&path, source, 1, "", &|| false).unwrap();
        assert!(window.clipped);
        assert_eq!(
            window.lines,
            ["→".repeat(PREVIEW_MAX_LINE_BYTES / 3), "end".to_owned()]
        );
    }
}

#[test]
fn byte_budget_protects_the_actual_hit_even_after_many_long_lines() {
    let content = format!(
        "{}needle\n",
        format!("{}\n", "x".repeat(PREVIEW_MAX_LINE_BYTES)).repeat(100)
    );
    let window = read_lines(content.as_bytes(), 101, "needle", &|| false).unwrap();
    assert!(window.start_line > 1);
    assert_eq!(window.lines[101 - window.start_line], "needle");
    assert!(window.lines.iter().map(String::len).sum::<usize>() <= PREVIEW_MAX_BYTES);
}

#[test]
fn binary_preview_reports_an_error_and_the_worker_still_accepts_requests() {
    let mut runner = plain_runner();
    for content in ["\0", "an edit"] {
        runner.request(
            1,
            SearchMode::Files,
            "sample".into(),
            None,
            "".into(),
            Some(content.into()),
        );
        if content == "\0" {
            assert!(
                matches!(runner.events.recv_timeout(Duration::from_secs(5)), Ok(PreviewEvent::Error { message, .. }) if message == "Binary file")
            );
        } else {
            assert_eq!(next_model(&runner, 1).lines[0].to_string(), content);
        }
    }
    runner.shutdown();
}

#[test]
fn late_hit_on_a_long_utf8_line_stays_visible_and_the_next_line_is_intact() {
    let content = format!("{}needle\r\nlast", "界".repeat(5000));
    let window = read_lines(content.as_bytes(), 1, "needle", &|| false).unwrap();
    assert!(window.clipped);
    assert!(window.lines[0].starts_with('…'));
    assert!(window.lines[0].ends_with("needle"));
    assert_eq!(window.lines[1], "last");
}

#[test]
fn cancellation_abandons_skipped_source_and_row_styling() {
    let content = "line\n".repeat(500);
    assert!(read_lines(content.as_bytes(), 400, "", &|| true).is_err());
    assert!(stylize_lines(&[content], &[], "line", &Theme::default(), &|| true).is_none());
}

#[test]
fn deep_excerpt_preserves_unicode_context_and_the_entire_match_within_budget() {
    let prefix = "界e\u{301}".repeat(1000);
    for query in ["needle".to_owned(), "x".repeat(PREVIEW_MAX_LINE_BYTES - 11)] {
        let text = format!("{prefix}{query} end");
        let excerpt = line_excerpt(text.as_bytes(), &query).unwrap();
        assert!(excerpt.len() <= PREVIEW_MAX_LINE_BYTES);
        assert!(excerpt.contains(&query));
        assert!(excerpt.starts_with("…界") || excerpt.starts_with("…e\u{301}"));
        if query == "needle" {
            assert!(excerpt.contains(&"界e\u{301}".repeat(64)));
        }
    }
}
