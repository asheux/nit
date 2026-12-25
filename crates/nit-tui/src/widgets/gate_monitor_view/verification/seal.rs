//! The verdict controls the center mark. Only issued certificates supply
//! the outer pattern, which is a visual cue for distinguishing records.
use std::cell::RefCell;
use std::f32::consts::TAU;

use ratatui::{layout::Rect, style::Color, Frame};

use crate::theme::Theme;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    height: u16,
    symbol: char,
    digest: Option<[u8; 64]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Ink {
    Faint,
    Muted,
    Strong,
}

struct Seal {
    key: Key,
    cells: Vec<(u16, u16, char, Ink)>,
}

pub(super) fn render(
    frame: &mut Frame,
    area: Rect,
    digest: Option<&str>,
    symbol: char,
    color: Color,
    theme: &Theme,
) {
    let area = area.intersection(frame.size());
    if area.is_empty() {
        return;
    }
    let height = area.height.min(area.width.saturating_sub(1) / 2).min(15);
    let cx = area.x + area.width / 2;
    let buffer = frame.buffer_mut();
    if height < 4 {
        buffer
            .get_mut(cx, area.y + area.height / 2)
            .set_char(symbol)
            .set_fg(color);
        return;
    }
    let key = Key {
        height,
        symbol,
        digest: digest.and_then(|s| s.as_bytes().try_into().ok()),
    };
    // Keep only one raster. Repainting or changing themes needs no geometry.
    thread_local! {
        static LAST: RefCell<Option<Seal>> = const { RefCell::new(None) };
    }
    LAST.with_borrow_mut(|last| {
        if last.as_ref().is_none_or(|seal| seal.key != key) {
            *last = Some(Seal::new(key));
        }
        let top = area.y + (area.height - height) / 2;
        for &(x, y, ch, ink) in &last.as_ref().unwrap().cells {
            let fg = match ink {
                Ink::Faint => theme.border,
                Ink::Muted => theme.border_focused,
                Ink::Strong => color,
            };
            buffer
                .get_mut(cx - height + x, top + y)
                .set_char(ch)
                .set_fg(fg);
        }
    });
}

impl Seal {
    fn new(key: Key) -> Self {
        let sectors = match key.height {
            4..=5 => 8,
            6..=9 => 16,
            _ => 32,
        };
        // Fold every nibble into the available arc slots at each size.
        let pattern = key.digest.and_then(|hex| {
            let mut slots = vec![0u8; sectors];
            for (i, byte) in hex.into_iter().enumerate() {
                let slot = &mut slots[i % sectors];
                *slot = slot
                    .rotate_left(4)
                    .wrapping_add(char::from(byte).to_digit(16)? as u8);
            }
            Some(slots)
        });
        // Each 1:2 terminal cell contains a 2 × 4 grid of square dots.
        const DOTS: [u8; 8] = [1, 2, 4, 64, 8, 16, 32, 128];
        let radius = f32::from(key.height * 2);
        let mut cells = Vec::new();
        for row in 0..key.height {
            for col in 0..=key.height * 2 {
                let mut mask = 0;
                let mut ink = Ink::Faint;
                for (i, bit) in DOTS.into_iter().enumerate() {
                    let x = (f32::from(2 * col) + (i / 4) as f32 - 0.5) / radius - 1.0;
                    let y = (f32::from(4 * row) + (i % 4) as f32 + 0.5) / radius - 1.0;
                    if let Some(tone) = dot(x, y, radius, key.symbol, pattern.as_deref()) {
                        mask |= bit;
                        ink = ink.max(tone);
                    }
                }
                if mask != 0 {
                    let ch = char::from_u32(0x2800 + u32::from(mask)).unwrap();
                    cells.push((col, row, ch, ink));
                }
            }
        }
        Self { key, cells }
    }
}

// Coordinates and stroke widths are fractions of the outside radius.
fn dot(x: f32, y: f32, radius: f32, symbol: char, pattern: Option<&[u8]>) -> Option<Ink> {
    let r = x.hypot(y);
    if r > 1.0 {
        return None;
    }
    let stroke = (0.57 / radius).max(0.038);
    if r < 0.52 {
        let weight = (0.78 / radius).max(0.084);
        let line = |ax: f32, ay: f32, bx: f32, by: f32| {
            let (u, v) = (bx - ax, by - ay);
            let t = (((x - ax) * u + (y - ay) * v) / (u * u + v * v)).clamp(0.0, 1.0);
            (x - ax - t * u).hypot(y - ay - t * v) < weight
        };
        let mark = match symbol {
            '✓' => line(-0.35, -0.015, -0.10, 0.24) || line(-0.10, 0.24, 0.35, -0.25),
            '×' => line(-0.28, -0.28, 0.28, 0.28) || line(0.28, -0.28, -0.28, 0.28),
            '?' => {
                ((x.hypot(y + 0.17) - 0.19).abs() < stroke * 1.4 && (y < -0.17 || x > 0.0))
                    || line(0.0, 0.0, 0.0, 0.09)
                    || x.hypot(y - 0.34) < weight
            }
            '◌' => (r - 0.31).abs() < stroke && (x.atan2(-y) / TAU * 8.0).rem_euclid(1.0) < 0.65,
            _ => (x.abs() + y.abs() - 0.34).abs() < stroke * 1.4,
        };
        return mark.then_some(Ink::Strong);
    }
    let turn = (x.atan2(-y) / TAU).rem_euclid(1.0);
    if (r - 0.635).abs() < stroke {
        return if pattern.is_some() {
            Some(Ink::Strong)
        } else {
            ((turn * 8.0).fract() < 0.86).then_some(Ink::Muted)
        };
    }
    let Some(slots) = pattern else {
        let ticks = if radius < 16.0 { 8.0 } else { 16.0 };
        return (r > 1.0 - 1.1 / radius && (turn * ticks).fract() < 0.24).then_some(Ink::Faint);
    };
    let phase = turn * slots.len() as f32;
    let value = slots[phase as usize % slots.len()];
    let offset = (phase.fract() - 0.5).abs();
    let thickness = (1.15 / radius).max(0.045 + f32::from(value & 3) * 0.014);
    let span = 0.23 + f32::from((value >> 2) & 7) * 0.032;
    if r > 1.0 - thickness && offset < span {
        return Some(if value & 128 != 0 {
            Ink::Strong
        } else {
            Ink::Muted
        });
    }
    // Leave a clean gutter between the two main rings in narrow views.
    (radius >= 16.0
        && (r - 0.805).abs() < (0.52 / radius).max(0.02)
        && value & 32 != 0
        && offset < 0.43)
        .then_some(if value & 64 != 0 {
            Ink::Muted
        } else {
            Ink::Faint
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    #[test]
    fn identity_and_verdict_are_independent() {
        let key = Key {
            height: 15,
            symbol: '✓',
            digest: Some([b'0'; 64]),
        };
        let original = Seal::new(key).cells;
        let other = Seal::new(Key {
            digest: Some([b'f'; 64]),
            ..key
        })
        .cells;
        let failed = Seal::new(Key {
            symbol: '×', ..key
        })
        .cells;
        let center = |cells: &[(u16, u16, char, Ink)]| {
            cells
                .iter()
                .copied()
                .filter(|(x, y, _, _)| x.abs_diff(15) < 7 && y.abs_diff(7) < 4)
                .collect::<Vec<_>>()
        };
        assert_eq!(original, Seal::new(key).cells);
        assert_ne!(original, other);
        assert_eq!(center(&original), center(&other));
        assert_ne!(center(&original), center(&failed));
    }

    #[test]
    fn draws_inside_the_requested_area_and_recolors_cached_cells() {
        let mut term = Terminal::new(TestBackend::new(35, 19)).unwrap();
        let theme = Theme::default();
        let id = "ab".repeat(32);
        for height in 1..=15 {
            let area = Rect::new(2, 2, 2 * height + 1, height);
            for symbol in ['✓', '×', '?', '◇', '◌'] {
                let digest = matches!(symbol, '✓' | '×' | '?').then_some(id.as_str());
                for color in [Color::Green, Color::Cyan] {
                    term.draw(|frame| render(frame, area, digest, symbol, color, &theme))
                        .unwrap();
                    let buf = term.backend().buffer();
                    let mut has_mark = false;
                    for y in 0..19 {
                        for x in 0..35 {
                            let cell = buf.get(x, y);
                            if cell.symbol() != " " {
                                assert!((area.left()..area.right()).contains(&x));
                                assert!((area.top()..area.bottom()).contains(&y));
                                has_mark |= cell.fg == color;
                            }
                        }
                    }
                    assert!(has_mark, "missing {symbol} at height {height}");
                }
            }
        }
    }
}
