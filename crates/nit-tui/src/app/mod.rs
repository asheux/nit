#![allow(unused_imports)]

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::{self, Stdout};
use std::path::{Path, PathBuf};
use std::sync::{
    mpsc::{self, Receiver, Sender},
    Arc, Mutex, Weak,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::swarm::{
    chat_clone_base_id, normalize_role_label, GateReport, GateReportGate, SwarmArtifactFocus,
    SwarmRuntime,
};
use crate::{
    claude_runner::{ClaudeRunner, ClaudeRunnerConfig},
    codex_runner::{CodexCommand, CodexRunner, CodexRunnerConfig, CodexRuntimeMode},
    file_tree,
    file_tree_runner::{FileTreeCommand, FileTreeEvent, FileTreeRunner},
    file_watcher::FileWatcher,
    fuzzy_preview_runner::{PreviewEvent, PreviewModel, PreviewRunner},
    fuzzy_search_runner::{
        ContentEvent, ContentSearchRunner, FileIndexRunner, FuzzyCommand, FuzzyEvent,
        FuzzyMatcherRunner, IndexEvent,
    },
    layout,
    syntax::SyntaxRuntime,
    system_stats::SystemStats,
    theme::Theme,
    vitals::{AgentVitalsState, DiagSeverity, LabVitalsSnapshot, VitalsState},
    widgets::{
        agent_console_view, agent_ops_view, artifacts_history_popup, artifacts_popup, bottom_bar,
        editor_view, file_tree_view, fuzzy_search_popup, gate_monitor_view, help_overlay,
        substrate_overlay, top_bar,
    },
};
use arboard::Clipboard;
use crossterm::{
    cursor::{SetCursorStyle, Show},
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags, MouseEvent,
        MouseEventKind, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ctrlc::Error as CtrlcError;
use nit_core::{
    actions::Action, apply_action, io as core_io, AgentAlert, AgentAlertSeverity, AgentBusEvent,
    AgentChannel, AgentDiagnosticEvent, AgentMessage, AgentOpsTab, AgentStatus, AppState,
    McpConnectionState, MissionPhase, MissionRecord, Mode, PaneId, PatchProposal, PatchStatus,
    Prompt, SavedRunHistoryFilter, SearchMode, UiSelection, UiSelectionPane, YankKind,
    CONSOLE_SCROLL_BOTTOM,
};
use ratatui::{
    backend::CrosstermBackend,
    layout::Rect,
    style::Style,
    widgets::{Block, BorderType, Borders, Clear, Paragraph},
    Terminal,
};

mod artifacts_popup_handler;
mod chat_input;
pub(crate) mod live_followup;
mod swarm_chat;
pub(crate) use swarm_chat::drafts::restore_on_start as restore_followup_drafts;
pub(crate) use swarm_chat::{
    choose_followup_task, cycle_followup_target, followup_mission, pin_composing_mission,
    prepare_swarm_followup_draft,
};
mod compile_gate;
mod dispatch;
pub(crate) mod event_drain;

mod agent_station;
mod change_followup;
mod chat_cursor;
mod chords;
mod draw;
pub(crate) mod event_coalesce;
mod file_tree_fuzzy;
mod frame_output;
mod fuzzy_runtime;
mod input_state;
mod key_dispatch;
mod key_predicates;
mod layout_rects;
mod markdown;
mod mouse;
mod mouse_mappers;
pub(crate) mod popup_keys;
mod provenance;
mod runner;
mod scroll;
mod source_review;
mod startup_proof;
mod startup_source;
pub(crate) mod ui_events;
pub use startup_source::{scan_saved_sources, SavedScan};
mod terminal;
mod ui_selection;
mod vitals_log;

pub(crate) use frame_output::FrameResult;
pub use frame_output::FrameTerminal;
pub(crate) use runner::frame_interval;
pub use runner::{run, run_with_proof};

pub(crate) use artifacts_popup_handler::*;
pub(crate) use chat_input::*;
pub(crate) use dispatch::*;

pub(crate) use agent_station::*;
pub(crate) use chat_cursor::*;
pub(crate) use chords::*;
pub(crate) use draw::*;
pub(crate) use file_tree_fuzzy::*;
pub(crate) use fuzzy_runtime::*;
pub(crate) use input_state::*;
pub(crate) use key_dispatch::*;
pub(crate) use key_predicates::*;
pub(crate) use layout_rects::*;
pub(crate) use mouse::*;
pub(crate) use mouse_mappers::*;
pub(crate) use popup_keys::*;
pub(crate) use provenance::*;
pub(crate) use runner::*;
pub(crate) use scroll::*;
pub(crate) use source_review::*;
pub(crate) use terminal::*;
pub(crate) use ui_selection::*;
pub(crate) use vitals_log::*;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
