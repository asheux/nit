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
