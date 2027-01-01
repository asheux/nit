use std::io::{self, Write};
use std::path::Path;

use ratatui::style::Color;

use crate::theme::Theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Style {
    Title,
    Iterm { tab: bool },
    Kitty,
    Xterm,
}

impl Style {
    pub(super) fn detect() -> Option<Self> {
        Self::from_env(|key| std::env::var(key).unwrap_or_default())
    }

    fn from_env(env: impl Fn(&str) -> String) -> Option<Self> {
        let mode = env("NIT_TERMINAL_STYLE");
        let term = env("TERM");
        if mode == "off"
            || term == "dumb"
            || term.starts_with("screen")
            || term.starts_with("tmux")
            || ["TMUX", "STY", "ZELLIJ", "WT_SESSION"]
                .iter()
                .any(|key| !env(key).is_empty())
        {
            return None;
        }
        // TERM=xterm-256color alone does not guarantee a title stack.
        let style = match env("TERM_PROGRAM").as_str() {
            "iTerm.app" => {
                let version = env("TERM_PROGRAM_VERSION");
                let mut parts = version.split('.').map(|s| s.parse::<u32>().unwrap_or(0));
                let release = (parts.next()?, parts.next().unwrap_or(0));
                Some(if release >= (3, 6) {
                    Self::Iterm {
                        tab: mode != "keep-tab",
                    }
                } else {
                    Self::Title
                })
            }
            "kitty" => Some(Self::Kitty),
            "ghostty" | "Alacritty" | "alacritty" => Some(Self::Title),
            "" if term == "xterm-kitty" => Some(Self::Kitty),
            "" if matches!(
                term.as_str(),
                "xterm-ghostty" | "alacritty" | "alacritty-direct"
            ) || env("VTE_VERSION").parse::<u32>().is_ok_and(|v| v >= 5600) =>
            {
                Some(Self::Title)
            }
            "" | "xterm" => {
                // Patch 357 added the dynamic color stack. A generic
                // xterm-256color TERM is common on unrelated hosts.
                let version = env("XTERM_VERSION");
                let patch = version
                    .strip_prefix("XTerm(")?
                    .strip_suffix(')')?
                    .parse::<u32>()
                    .ok()?;
                Some(if patch >= 357 {
                    Self::Xterm
                } else {
                    Self::Title
                })
            }
            _ => None,
        }?;
        Some(if env("NO_COLOR").is_empty() {
            style
        } else {
            Self::Title
        })
    }
}

fn title(root: &Path) -> String {
    let name: String = root
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}')
        })
        .take(48)
        .collect();
    match name.trim() {
        "" | "nit" => "nit".into(),
        name => format!("nit · {name}"),
    }
}

fn rgb(color: Color) -> Option<String> {
    match color {
        Color::Rgb(r, g, b) => Some(format!("{r:02x}{g:02x}{b:02x}")),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Saved(Option<Style>);

impl Saved {
    pub(super) fn apply(
        &mut self,
        out: &mut impl Write,
        style: Style,
        root: &Path,
        theme: &Theme,
    ) -> io::Result<()> {
        if self.0.is_some() {
            return Ok(());
        }
        // Record each push before attempting the next, so a failed write
        // never causes cleanup to pop the caller's own stack entry.
        out.write_all(b"\x1b[22;0t")?;
        self.0 = Some(Style::Title);
        write!(out, "\x1b]0;{}\x07", title(root))?;
        if let (Some(bg), Some(fg)) = (rgb(theme.background), rgb(theme.foreground)) {
            match style {
                Style::Title => {}
                Style::Iterm { tab } => {
                    let mut colors = format!("bg={bg},fg={fg}");
                    if let Some(selection) = rgb(theme.selection_bg) {
                        colors.push_str(&format!(",selbg={selection},selfg={fg}"));
                    }
                    let tab = rgb(theme.list_background()).filter(|_| tab);
                    if let Some(color) = &tab {
                        colors.push_str(&format!(",tab={color}"));
                    }
                    out.write_all(b"\x1b[#P")?;
                    self.0 = Some(Style::Iterm { tab: false });
                    write!(out, "\x1b]1337;SetColors={colors}\x07")?;
                    self.0 = Some(Style::Iterm { tab: tab.is_some() });
                }
                Style::Kitty | Style::Xterm => {
                    out.write_all(if style == Style::Kitty {
                        b"\x1b]30001\x1b\\"
                    } else {
                        b"\x1b[#P"
                    })?;
                    self.0 = Some(style);
                    write!(out, "\x1b]10;#{fg}\x07\x1b]11;#{bg}\x07")?;
                }
            }
        }
        out.flush()
    }

    pub(super) fn restore(&mut self, out: &mut impl Write) {
        let Some(style) = self.0.take() else {
            return;
        };
        match style {
            Style::Iterm { tab } => {
                // iTerm's palette stack excludes the tab override.
                if tab {
                    let _ = out.write_all(b"\x1b]1337;SetColors=tab=default\x07");
                }
                let _ = out.write_all(b"\x1b[#Q");
            }
            Style::Kitty => {
                let _ = out.write_all(b"\x1b]30101\x1b\\");
            }
            Style::Xterm => {
                let _ = out.write_all(b"\x1b[#Q");
            }
            Style::Title => {}
        }
        let _ = out.write_all(b"\x1b[23;0t");
        let _ = out.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect(vars: &[(&str, &str)]) -> Option<Style> {
        Style::from_env(|key| {
            vars.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
                .unwrap_or_default()
        })
    }

    #[test]
    fn only_direct_sessions_with_title_stacks_get_a_title() {
        for blocked in [
            ("NIT_TERMINAL_STYLE", "off"),
            ("TERM", "dumb"),
            ("TERM", "tmux-256color"),
            ("TERM", "screen-256color"),
            ("TMUX", "socket"),
            ("STY", "session"),
            ("ZELLIJ", "0"),
        ] {
            assert_eq!(detect(&[blocked, ("TERM_PROGRAM", "iTerm.app")]), None);
        }
        assert_eq!(detect(&[("TERM", "xterm-256color")]), None);
        assert_eq!(detect(&[("WT_SESSION", "id")]), None);
        assert_eq!(detect(&[("TERM_PROGRAM", "WezTerm")]), None);
        assert_eq!(detect(&[("TERM_PROGRAM", "ghostty")]), Some(Style::Title));
        assert_eq!(detect(&[("VTE_VERSION", "5600")]), Some(Style::Title));
        assert_eq!(detect(&[("TERM", "alacritty")]), Some(Style::Title));
        assert_eq!(detect(&[("TERM", "xterm-kitty")]), Some(Style::Kitty));
        assert_eq!(
            detect(&[("TERM", "xterm-kitty"), ("NO_COLOR", "1")]),
            Some(Style::Title)
        );
        assert_eq!(detect(&[("TERM", "unknown"), ("NO_COLOR", "1")]), None);
    }

    #[test]
    fn title_uses_only_a_short_safe_folder_name() {
        assert_eq!(title(Path::new("/")), "nit");
        assert_eq!(title(Path::new("somewhere/nit")), "nit");
        assert_eq!(
            title(Path::new("private/中\x1b\u{9c}\x07\n\u{202e}\u{2069}文")),
            "nit · 中文"
        );
        assert_eq!(
            title(Path::new(&"a".repeat(200))),
            format!("nit · {}", "a".repeat(48))
        );
    }

    fn session(style: Style, theme: &Theme) -> String {
        let mut saved = Saved::default();
        let mut out = Vec::new();
        for _ in 0..2 {
            saved
                .apply(&mut out, style, Path::new("project"), theme)
                .unwrap();
        }
        saved.restore(&mut out);
        saved.restore(&mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn iterm_saves_each_setting_once_and_can_leave_the_tab_alone() {
        let iterm = ("TERM_PROGRAM", "iTerm.app");
        let version = ("TERM_PROGRAM_VERSION", "3.6.10");
        let theme = Theme::default();
        assert_eq!(
            session(detect(&[iterm, version]).unwrap(), &theme),
            concat!(
                "\x1b[22;0t\x1b]0;nit · project\x07\x1b[#P",
                "\x1b]1337;SetColors=bg=0a151e,fg=deeaef,selbg=164352,selfg=deeaef,tab=17242e\x07",
                "\x1b]1337;SetColors=tab=default\x07\x1b[#Q\x1b[23;0t"
            )
        );
        let keep = detect(&[iterm, version, ("NIT_TERMINAL_STYLE", "keep-tab")]).unwrap();
        assert!(!session(keep, &theme).contains("tab="));
        let old = detect(&[iterm, ("TERM_PROGRAM_VERSION", "3.5.9")]).unwrap();
        assert_eq!(
            session(old, &theme),
            "\x1b[22;0t\x1b]0;nit · project\x07\x1b[23;0t"
        );
    }

    #[test]
    fn kitty_uses_configured_colors_and_its_own_palette_stack() {
        let theme = Theme {
            background: Color::Rgb(1, 2, 3),
            foreground: Color::Rgb(200, 201, 202),
            ..Theme::default()
        };
        assert_eq!(
            session(Style::Kitty, &theme),
            concat!(
                "\x1b[22;0t\x1b]0;nit · project\x07\x1b]30001\x1b\\",
                "\x1b]10;#c8c9ca\x07\x1b]11;#010203\x07\x1b]30101\x1b\\\x1b[23;0t"
            )
        );
    }

    #[test]
    fn xterm_needs_a_known_palette_stack_before_changing_colors() {
        let patch = |version| detect(&[("XTERM_VERSION", version)]);
        assert_eq!(patch("unknown"), None);
        assert_eq!(patch("XTerm(356)"), Some(Style::Title));
        let style = patch("XTerm(357)").unwrap();
        assert_eq!(
            session(style, &Theme::default()),
            concat!(
                "\x1b[22;0t\x1b]0;nit · project\x07\x1b[#P",
                "\x1b]10;#deeaef\x07\x1b]11;#0a151e\x07\x1b[#Q\x1b[23;0t"
            )
        );
        assert_eq!(
            detect(&[("XTERM_VERSION", "XTerm(389)"), ("WT_SESSION", "id")]),
            None
        );
    }

    #[test]
    fn failed_palette_push_only_restores_the_title() {
        let mut saved = Saved::default();
        let mut title_only = [0; b"\x1b[22;0t\x1b]0;nit\x07".len()];
        assert!(saved
            .apply(
                &mut &mut title_only[..],
                Style::Kitty,
                Path::new("nit"),
                &Theme::default()
            )
            .is_err());
        let mut cleanup = Vec::new();
        saved.restore(&mut cleanup);
        assert_eq!(cleanup, b"\x1b[23;0t");
    }
}
