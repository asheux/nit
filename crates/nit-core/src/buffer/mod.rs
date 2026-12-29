mod brackets;
mod columns;
mod cursor_motion;
mod diff;
mod edit;
mod edit_tracking;
mod indent;
mod jumplist;
mod markdown;
mod repr;
mod scroll;
mod search;
mod selection;
mod table_layout;
mod types;
mod undo;
mod undo_log;
mod wrap;

pub use brackets::{find_matching_bracket, BracketMatch};
pub use diff::ReloadOutcome;
pub use jumplist::{JumpEntry, JumpList, JUMPLIST_CAPACITY};
pub use repr::Buffer;
pub use table_layout::{EditorRow, TableGlyph, TableKind, TableRow};
pub use types::{BufferEdit, BufferPoint, LineDiffStatus};

#[cfg(test)]
#[path = "../tests/buffer.rs"]
mod tests;

#[cfg(test)]
#[path = "../tests/vim_semantics.rs"]
mod vim_semantics;

#[cfg(test)]
#[path = "../tests/wrap.rs"]
mod wrap_tests;

#[cfg(test)]
#[path = "../tests/markdown_tables.rs"]
mod markdown_table_tests;
