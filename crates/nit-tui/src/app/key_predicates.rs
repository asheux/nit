use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use nit_core::{AppState, PaneId};

use super::input_state::FocusDir;

pub(super) fn map_focus_hotkey(key: &KeyEvent) -> Option<PaneId> {
    match key {
        KeyEvent {
            code: KeyCode::Char('1'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => Some(PaneId::Editor),
        KeyEvent {
            code: KeyCode::Char('2'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => Some(PaneId::JobOutput),
        KeyEvent {
            code: KeyCode::Char('3'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => Some(PaneId::Notes),
        _ => None,
    }
}

pub(super) fn is_global_run_key(key: &KeyEvent) -> bool {
    matches!(
        key,
        KeyEvent {
            code: KeyCode::Enter | KeyCode::Char('\n') | KeyCode::Char('\r'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL)
    )
}

pub(crate) fn is_global_quit_key(key: &KeyEvent) -> bool {
    matches!(
        key,
        KeyEvent {
            code: KeyCode::Char('q'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL)
    )
}

pub(super) fn is_command_prompt_open_key(key: &KeyEvent) -> bool {
    match key {
        KeyEvent {
            code: KeyCode::Char(':'),
            ..
        } => true,
        KeyEvent {
            code: KeyCode::Char(';'),
            modifiers,
            ..
        } => modifiers.contains(KeyModifiers::SHIFT),
        _ => false,
    }
}

pub(super) fn is_help_toggle_key(key: &KeyEvent) -> bool {
    matches!(
        key,
        KeyEvent {
            code: KeyCode::F(1),
            ..
        }
    ) || matches!(
        key,
        KeyEvent {
            code: KeyCode::Char('?'),
            modifiers,
            ..
        } if modifiers.is_empty() || *modifiers == KeyModifiers::SHIFT
    )
}

pub(super) fn is_petri_show_key(key: &KeyEvent, state: &AppState) -> bool {
    if !state.visualizer.petri_hidden || !state.visualizer.running {
        return false;
    }
    match key {
        KeyEvent {
            code: KeyCode::Char('^') | KeyCode::Char('6'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => true,
        KeyEvent {
            code: KeyCode::Char('\u{1e}'),
            modifiers,
            ..
        } if modifiers.is_empty() || modifiers.contains(KeyModifiers::CONTROL) => true,
        _ => false,
    }
}

pub(super) fn is_job_pause_key(key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Char(' ') => key.modifiers.contains(KeyModifiers::CONTROL),
        KeyCode::Char('\u{0}') => key.modifiers.is_empty(),
        KeyCode::Null | KeyCode::F(6) => true,
        _ => false,
    }
}

pub(super) fn ctrl_nav_dir(key: &KeyEvent) -> Option<FocusDir> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if !ctrl || key.modifiers.contains(KeyModifiers::SHIFT) {
        return None;
    }
    match key.code {
        KeyCode::Char('h') if ctrl => Some(FocusDir::Left),
        KeyCode::Char('j') if ctrl => Some(FocusDir::Down),
        KeyCode::Char('k') if ctrl => Some(FocusDir::Up),
        KeyCode::Char('l') if ctrl => Some(FocusDir::Right),
        KeyCode::Backspace if ctrl => Some(FocusDir::Left),
        KeyCode::Enter if ctrl => Some(FocusDir::Down),
        KeyCode::Char('\u{8}') => Some(FocusDir::Left),
        KeyCode::Char('\n') => Some(FocusDir::Down),
        KeyCode::Char('\u{0b}') => Some(FocusDir::Up),
        KeyCode::Char('\u{0c}') => Some(FocusDir::Right),
        _ => None,
    }
}
