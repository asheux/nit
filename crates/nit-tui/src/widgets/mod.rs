//! Widget layer: ratatui renderers for the main panes and popup overlays.

pub mod agent_console_view;
pub mod agent_ops_view;
pub(crate) mod approval;
pub mod artifacts_history_popup;
pub mod artifacts_popup;
pub mod assumptions_view;
pub mod bottom_bar;
pub mod change_review_view;
pub mod claims_view;
pub mod definition_popup;
pub mod editor_view;
pub mod file_tree_view;
pub mod fuzzy_search_popup;
pub mod gate_monitor_view;
pub mod help_overlay;
pub mod multiway_popup;
pub mod notes_view;
mod picker_utils;
pub mod signals_view;
pub(crate) mod station_tabs;
pub mod substrate_overlay;
pub(crate) mod tab_expand;
pub mod terminal_popup;
pub mod terminal_view;
pub mod text_selection;
mod text_utils;
pub mod top_bar;
