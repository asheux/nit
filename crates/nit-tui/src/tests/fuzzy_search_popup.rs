use super::*;

#[test]
fn file_row_highlights_match_offsets_after_multibyte_characters() {
    let theme = Theme::default();
    let path = "工具/世界.txt";
    let item = SearchResultFile {
        rel_path: path.into(),
        abs_path: path.into(),
        score: 0,
        matched_indices: vec![path.find('世').unwrap(), path.find('t').unwrap()],
    };
    let row = render_file_row(&item, false, &theme);
    let highlighted: String = row
        .spans
        .iter()
        .filter(|s| s.style.fg == Some(theme.accent))
        .map(|s| s.content.as_ref())
        .collect();
    assert_eq!(highlighted, "世t");
}

#[test]
fn file_row_keeps_combining_marks_attached_in_the_rendered_buffer() {
    use ratatui::{buffer::Buffer, widgets::Widget};

    let theme = Theme::default();
    let path = "界q\u{301}.rs";
    let q = path.find('q').unwrap();
    let dot = path.find('.').unwrap();
    let area = Rect::new(0, 0, 24, 1);
    for indices in [vec![q], vec![q + 1], vec![q, q + 1, dot]] {
        let item = SearchResultFile {
            rel_path: path.into(),
            abs_path: path.into(),
            score: 0,
            matched_indices: indices,
        };
        let row = render_file_row(&item, false, &theme);
        let mut buffer = Buffer::empty(area);
        Paragraph::new(row).render(area, &mut buffer);

        // Two cells of padding and two for 界 precede the accented q.
        let cell = buffer.get(4, 0);
        assert_eq!(cell.symbol(), "q\u{301}");
        assert_eq!(cell.fg, theme.accent);
        assert_eq!(buffer.get(5, 0).symbol(), ".");
        assert_eq!(
            buffer.get(5, 0).fg == theme.accent,
            item.matched_indices.contains(&dot)
        );
    }
}
