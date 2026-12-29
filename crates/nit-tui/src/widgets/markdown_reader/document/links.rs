//! Recognize HTTP(S) in prose before wrapping. Explicit Markdown links already
//! have a destination, and inline code, math and image captions skip this pass.
pub(super) fn web_links(text: &str) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    let mut consumed = 0;
    text.match_indices("://").filter_map(move |(colon, _)| {
        let start = ["https", "http"].into_iter().find_map(|scheme| {
            let start = colon.checked_sub(scheme.len())?;
            text.get(start..colon)?
                .eq_ignore_ascii_case(scheme)
                .then_some(start)
        })?;
        if start < consumed
            || text[..start]
                .chars()
                .next_back()
                .is_some_and(|ch| !ch.is_whitespace() && !"([<{\"'“‘".contains(ch))
        {
            return None;
        }
        let mut parens = 0usize;
        let mut brackets = 0usize;
        let mut end = colon + 3;
        for ch in text[end..].chars() {
            match ch {
                '(' => parens += 1,
                ')' if parens > 0 => parens -= 1,
                '[' => brackets += 1,
                ']' if brackets > 0 => brackets -= 1,
                ')' | ']' | '<' | '>' | '{' | '}' | '"' | '\'' | '”' | '’' | '`' => break,
                c if c.is_whitespace() || c.is_control() => break,
                _ => {}
            }
            end += ch.len_utf8();
        }
        consumed = end;
        let url = text[start..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '。', '，']);
        let end = start + url.len();
        (end > colon + 3).then_some(start..end)
    })
}
