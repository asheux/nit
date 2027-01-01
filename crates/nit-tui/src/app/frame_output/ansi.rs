//! Encode Ratatui's cell diff directly into the frame buffer. In particular,
//! changing text color must not resend the background of the entire pane.
use std::io::{self, Write};

use crossterm::{
    cursor::{MoveRight, MoveTo},
    style::{Attribute, Colored, SetAttribute, SetBackgroundColor, SetForegroundColor},
    QueueableCommand,
};
use ratatui::{
    buffer::Cell,
    style::{Color, Modifier},
};

/// Erase Character (ECH) must fill with the active background. Multiplexers
/// and unknown terminals may erase with the default color instead.
pub(super) fn can_erase() -> bool {
    let term = std::env::var("TERM").unwrap_or_default();
    if ["TMUX", "STY", "ZELLIJ"]
        .iter()
        .any(|key| std::env::var_os(key).is_some())
        || term.starts_with("screen")
        || term.starts_with("tmux")
        || term == "dumb"
    {
        return false;
    }
    std::env::var_os("WT_SESSION").is_some()
        || matches!(
            term.as_str(),
            "xterm"
                | "xterm-256color"
                | "xterm-kitty"
                | "xterm-ghostty"
                | "alacritty"
                | "alacritty-direct"
        )
}

pub(super) fn draw<'a>(
    out: &mut Vec<u8>,
    cells: impl Iterator<Item = (u16, u16, &'a Cell)>,
    erase: bool,
) -> io::Result<()> {
    // With NO_COLOR, Crossterm's color commands produce CSI m, which
    // resets underline, inverse and intensity as well as the colors.
    let colors = !Colored::ansi_color_disabled_memoized();
    let (mut fg, mut bg) = (Color::Reset, Color::Reset);
    let mut modifiers = Modifier::empty();
    let mut next = None;
    let mut spaces = 0;
    for (x, y, cell) in cells {
        // Ratatui skips wide continuations. Force an explicit position
        // after a gap, including the second column of a wide symbol.
        let adjacent = next == Some((x, y));
        next = Some((x + 1, y));
        let plain_space = cell.modifier.is_empty() && cell.symbol() == " ";
        if spaces != 0 {
            if adjacent && plain_space && (!colors || cell.bg == bg) {
                spaces += 1;
                continue;
            }
            write_spaces(out, spaces, erase, adjacent)?;
            spaces = 0;
        }
        if !adjacent {
            out.queue(MoveTo(x, y))?;
        }

        if modifiers != cell.modifier {
            set_modifiers(out, modifiers, cell.modifier)?;
            modifiers = cell.modifier;
        }
        if colors && cell.bg != bg {
            out.queue(SetBackgroundColor(cell.bg.into()))?;
            bg = cell.bg;
        }
        if plain_space {
            // No foreground is visible until a glyph or decoration appears.
            spaces += 1;
            continue;
        }
        if colors && cell.fg != fg {
            out.queue(SetForegroundColor(cell.fg.into()))?;
            fg = cell.fg;
        }
        out.extend_from_slice(cell.symbol().as_bytes());
    }
    if next.is_some() {
        // Ratatui positions or hides the cursor after the last cell.
        write_spaces(out, spaces, erase, false)?;
        out.queue(SetAttribute(Attribute::Reset))?;
    }
    Ok(())
}

fn write_spaces(out: &mut Vec<u8>, count: u16, erase: bool, advance: bool) -> io::Result<()> {
    // ECH leaves the cursor in place. For short runs literal spaces cost
    // fewer bytes than an erase and a cursor movement.
    if erase && count > 12 {
        write!(out, "\x1b[{count}X")?;
        if advance {
            out.queue(MoveRight(count))?;
        }
    } else {
        out.resize(out.len() + usize::from(count), b' ');
    }
    Ok(())
}

fn set_modifiers(out: &mut Vec<u8>, mut from: Modifier, to: Modifier) -> io::Result<()> {
    // Preserve both RGB colors when leaving a link or highlighted run.
    // SGR 22 and 25 each clear two attributes, so reapply the surviving one.
    let removed = from - to;
    if !removed.is_empty() {
        for (group, off) in [
            (Modifier::BOLD | Modifier::DIM, Attribute::NormalIntensity),
            (Modifier::ITALIC, Attribute::NoItalic),
            (Modifier::UNDERLINED, Attribute::NoUnderline),
            (
                Modifier::SLOW_BLINK | Modifier::RAPID_BLINK,
                Attribute::NoBlink,
            ),
            (Modifier::REVERSED, Attribute::NoReverse),
            (Modifier::HIDDEN, Attribute::NoHidden),
            (Modifier::CROSSED_OUT, Attribute::NotCrossedOut),
        ] {
            if removed.intersects(group) {
                out.queue(SetAttribute(off))?;
                from.remove(group);
            }
        }
    }
    let added = to - from;
    if added.is_empty() {
        return Ok(());
    }
    for (modifier, attribute) in [
        (Modifier::BOLD, Attribute::Bold),
        (Modifier::DIM, Attribute::Dim),
        (Modifier::ITALIC, Attribute::Italic),
        (Modifier::UNDERLINED, Attribute::Underlined),
        (Modifier::SLOW_BLINK, Attribute::SlowBlink),
        (Modifier::RAPID_BLINK, Attribute::RapidBlink),
        (Modifier::REVERSED, Attribute::Reverse),
        (Modifier::HIDDEN, Attribute::Hidden),
        (Modifier::CROSSED_OUT, Attribute::CrossedOut),
    ] {
        if added.contains(modifier) {
            out.queue(SetAttribute(attribute))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{
        backend::{Backend, CrosstermBackend},
        buffer::Buffer,
        layout::Rect,
        style::Style,
    };

    #[test]
    fn compact_and_literal_diffs_match_crossterm_on_an_existing_screen() {
        if !super::super::ansi_output() {
            return;
        }
        let area = Rect::new(0, 0, 80, 3);
        let mut old = Buffer::empty(area);
        for y in 0..area.height {
            old.set_string(0, y, "x".repeat(80), Style::default());
        }
        let mut new = old.clone();
        let style = Style::default()
            .bg(Color::Rgb(20, 35, 46))
            .fg(Color::Rgb(185, 220, 240));
        new.set_string(0, 0, "界", style);
        new.set_string(2, 0, " ".repeat(24), style);
        new.set_string(26, 0, "e\u{301}!", style);
        // Leave an unchanged suffix after one erase and a different
        // background after the next. Erasing to end of line loses data.
        new.set_string(29, 0, " ".repeat(18), style);
        new.set_string(55, 0, " ".repeat(18), style);
        new.set_string(73, 0, "    ", style.bg(Color::Blue));
        new.set_string(
            0,
            1,
            " ".repeat(16),
            style.add_modifier(Modifier::UNDERLINED),
        );
        new.set_string(
            16,
            1,
            " ".repeat(16),
            style.add_modifier(Modifier::REVERSED),
        );
        new.set_string(32, 1, "bold", style.add_modifier(Modifier::BOLD));
        new.set_string(36, 1, "dim", style.add_modifier(Modifier::DIM));
        new.set_string(39, 1, "plain", style);
        new.set_string(44, 1, "italic", style.add_modifier(Modifier::ITALIC));
        new.set_string(50, 1, "reset", Style::default());
        new.set_string(5, 2, " ".repeat(75), style);

        let mut reference_buffer = new.clone();
        if Colored::ansi_color_disabled_memoized() {
            for cell in &mut reference_buffer.content {
                cell.fg = Color::Reset;
                cell.bg = Color::Reset;
            }
        }
        let mut reference = Vec::new();
        CrosstermBackend::new(&mut reference)
            .draw(old.diff(&reference_buffer).into_iter())
            .unwrap();
        let parse = |bytes: &[u8]| {
            let mut parser = vt100::Parser::new(area.height, area.width, 0);
            parser.process("x".repeat(240).as_bytes());
            parser.process(bytes);
            parser
        };
        let expected = parse(&reference);
        let diff = old.diff(&new);
        for erase in [false, true] {
            let mut out = Vec::new();
            draw(&mut out, diff.iter().copied(), erase).unwrap();
            assert_eq!(out.windows(5).any(|x| x == b"\x1b[24X"), erase);
            if erase {
                assert!(out.len() < reference.len());
            }
            let actual = parse(&out);
            for row in 0..area.height {
                for col in 0..area.width {
                    let a = actual.screen().cell(row, col).unwrap();
                    let b = expected.screen().cell(row, col).unwrap();
                    assert_eq!(a.bgcolor(), b.bgcolor(), "background at {row},{col}");
                    assert_eq!(
                        a.contents().trim_end(),
                        b.contents().trim_end(),
                        "text at {row},{col}"
                    );
                    assert_eq!(a.is_wide_continuation(), b.is_wide_continuation());
                    assert_eq!(a.bold(), b.bold());
                    assert_eq!(a.dim(), b.dim());
                    assert_eq!(a.italic(), b.italic());
                    assert_eq!(
                        a.inverse(),
                        b.inverse(),
                        "inverse at {row},{col} erase={erase}"
                    );
                    assert_eq!(a.underline(), b.underline());
                    if !b.contents().trim_end().is_empty() || b.inverse() || b.underline() {
                        assert_eq!(a.fgcolor(), b.fgcolor(), "foreground at {row},{col}");
                    }
                }
            }
        }
    }
}
