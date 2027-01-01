//! Recognize HTTP(S) in prose before wrapping. Explicit Markdown links already
//! have a destination, and inline code, math and image captions skip this pass.

// These delimiters often touch the address on both sides, without spaces.
const PROSE_DELIMITERS: &str = "，、。；：！？（）【】「」『』《》«»“”‘’";

fn starts_web_address(text: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| {
        text.get(..scheme.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
    })
}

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
            || text[..start].chars().next_back().is_some_and(|ch| {
                !ch.is_whitespace() && !"([<{\"',;".contains(ch) && !PROSE_DELIMITERS.contains(ch)
            })
        {
            return None;
        }
        let mut parens = 0usize;
        let mut brackets = 0usize;
        let mut in_path = false;
        let mut end = colon + 3;
        for ch in text[end..].chars() {
            match ch {
                '/' | '?' | '#' => in_path = true,
                '(' => parens += 1,
                ')' if parens > 0 => parens -= 1,
                '[' => brackets += 1,
                ']' if brackets > 0 => brackets -= 1,
                // Keep apostrophes inside path words such as O'Reilly.
                '\'' | '’'
                    if in_path
                        && text[..end].ends_with(char::is_alphanumeric)
                        && text[end + ch.len_utf8()..].starts_with(char::is_alphanumeric) => {}
                // A comma or semicolon can also be part of the URL.
                ',' | ';' if starts_web_address(&text[end + 1..]) => break,
                ')' | ']' | '<' | '>' | '{' | '}' | '"' | '\'' | '`' => break,
                c if c.is_whitespace() || c.is_control() || PROSE_DELIMITERS.contains(c) => break,
                _ => {}
            }
            end += ch.len_utf8();
        }
        consumed = end;
        let url = text[start..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
        let end = start + url.len();
        (end > colon + 3).then_some(start..end)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(text: &str) -> Vec<&str> {
        web_links(text).map(|range| &text[range]).collect()
    }

    #[test]
    fn bare_urls_separate_neighbors_and_keep_queries_and_embedded_addresses() {
        let text =
            "https://one.test/a,b,HTTPS://two.test;x=1;http://three.test/?to=https://four.test/y.";
        assert_eq!(
            urls(text),
            [
                "https://one.test/a,b",
                "HTTPS://two.test;x=1",
                "http://three.test/?to=https://four.test/y"
            ]
        );
        assert!(urls("abchttps://one.test  https://  http://.").is_empty());
    }

    #[test]
    fn bare_urls_keep_internal_apostrophes_but_not_closing_quotes() {
        let text = "'https://one.test/O'Reilly' and ‘https://two.test/l’été’.";
        assert_eq!(
            urls(text),
            ["https://one.test/O'Reilly", "https://two.test/l’été"]
        );
    }

    #[test]
    fn multilingual_punctuation_stays_visible_outside_wrapped_link_hits() {
        use super::super::{link_at, render};
        use crate::theme::Theme;

        let text = "参见（https://例子.测试/文档），另见：https://two.test/a_(b)。结束";
        let rows = render(text, 12, &Theme::default());
        let mut displayed = String::new();
        let mut linked = String::new();
        for row in &rows {
            for (x, glyph) in row.glyphs() {
                displayed.push_str(glyph);
                if let Some(url) = link_at(row, x) {
                    assert!(matches!(
                        url,
                        "https://例子.测试/文档" | "https://two.test/a_(b)"
                    ));
                    linked.push_str(glyph);
                }
            }
        }
        assert_eq!(displayed, text);
        assert_eq!(linked, "https://例子.测试/文档https://two.test/a_(b)");
    }
}
