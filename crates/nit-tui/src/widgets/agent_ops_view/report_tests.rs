use super::*;
use nit_core::Buffer;
use unicode_width::UnicodeWidthStr;

fn state() -> AppState {
    AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    )
}

fn cards() -> Vec<ArtifactCard> {
    [
        "PROMPT", "TASK", "REPLY", "PROMPT", "REPLY", "PATCH", "VERIFY", "REPORT",
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, kind)| ArtifactCard {
        kind,
        at: "10:12".into(),
        owner: "解析器".into(),
        preview: format!("First 日本語 row #{idx} with longer text"),
        reference: ArtifactRef::Message { idx },
    })
    .collect()
}

#[test]
fn folding_prompt_skips_only_its_replies_and_preserves_click_targets() {
    let mut state = state();
    state.agents.artifacts_collapsed_prompts.extend([0, 3]);
    let mut rows = Vec::new();
    append_artifact_rows(&mut rows, &state, cards(), 64);
    assert!(rows[1].contains("2 hidden"));
    assert!(rows[2].contains("1 hidden"));
    assert_eq!(artifacts_card_count(&rows), 5);
    assert_eq!(artifacts_card_line_for_index(&rows, 3), Some(2));
    assert_eq!(artifacts_card_line_for_index(&rows, 1), None);
    assert!(artifact_disclosure_hit(&rows[1], 3));
    assert!(!artifact_disclosure_hit(&rows[1], 5));
    assert!(!artifact_disclosure_hit(&rows[3], 3));
    assert_eq!(artifact_row(" 12  files scanned"), None);
    assert_eq!(artifacts_card_index_for_line(&rows, 0), None);
    assert_eq!(artifacts_card_index_for_line(&rows, 2), Some(3));
    for (start, delta, expected, line) in [
        (0, 1, 3, 4),
        (5, -1, 3, 4),
        (3, 1, 5, 5),
        (5, 1, 6, 6),
        (6, 1, 7, 7),
    ] {
        state.agents.artifacts_selected = start;
        assert_eq!(
            artifact_selection_step(&state, &cards(), delta),
            Some((expected, line))
        );
        // The view adds its two-line title above this table.
        assert_eq!(
            artifacts_card_index_for_line(&rows, line - 2),
            Some(expected)
        );
    }
}

#[test]
fn artifact_columns_fit_terminal_cells_and_preserve_copied_text() {
    let state = state();
    let theme = Theme::default();
    for width in 18..=96 {
        let mut rows = Vec::new();
        append_artifact_rows(&mut rows, &state, cards(), width);
        rows.push(" Agent: 熊 | Run: a|b:c".into());
        for (idx, row) in rows.iter().enumerate() {
            let line = artifacts_styled_line(&state, idx + 2, row, width, &theme);
            assert_eq!(line.to_string(), *row);
            if idx < rows.len() - 1 {
                assert_eq!(row.width(), width, "{row}");
            }
        }
    }
}

#[test]
fn bounded_preview_matches_multiline_join_through_unicode_and_separators() {
    let source = "  a \n\n 桃 \n 界   ";
    let expected = "a / 桃 / 界";
    assert_eq!(summarize_text_preview(source, 0), "");
    for width in 1..=12 {
        let mut prefix = expected.chars().take(width).collect::<String>();
        if prefix != expected {
            prefix.push_str("...");
        }
        assert_eq!(summarize_text_preview(source, width), prefix);
    }
}
