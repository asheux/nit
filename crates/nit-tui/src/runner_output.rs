//! Shared CLI streams and workspace paths for provider events.
use crossbeam_channel::Sender;
use nit_core::AgentBusEvent;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A CLI that never reads a full pipe must not block our cancellation loop.
/// The unnamed file supplies the same newline and EOF as the old pipe.
pub(crate) fn prompt_input(prompt: &str) -> std::io::Result<std::fs::File> {
    let mut file = tempfile::tempfile()?;
    // Anonymous Linux files may inherit group/other read bits from the
    // process umask. Set the mode on the descriptor before writing a prompt.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(prompt.as_bytes())?;
    file.write_all(b"\n")?;
    file.rewind()?;
    Ok(file)
}

pub(crate) fn private_output_stream() -> std::io::Result<(std::fs::File, std::fs::File)> {
    let file = tempfile::NamedTempFile::new()?;
    Ok((file.reopen()?, file.reopen()?))
}

/// A moved or deleted file may no longer exist. Resolve the nearest existing
/// ancestor so a symlink cannot attribute another workspace's file to this one.
pub(crate) fn workspace_change(cwd: &Path, raw: &str) -> Option<PathBuf> {
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return None;
    }
    let path = cwd.join(raw);
    if path
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return None;
    }
    let root = cwd.canonicalize().ok()?;
    let ancestor = path.ancestors().find(|p| p.symlink_metadata().is_ok())?;
    let mut resolved = ancestor.canonicalize().ok()?;
    let suffix = path.strip_prefix(ancestor).ok()?;
    if !suffix.as_os_str().is_empty() {
        resolved.push(suffix);
    }
    (resolved != root && resolved.starts_with(&root)).then_some(resolved)
}

pub(crate) fn direct_chat(model: &str, mission: Option<&str>) -> bool {
    mission.is_none_or(crate::multipane::agent_id::is_pane_chat_mission_id)
        && !model.contains("#swarm-")
        && crate::shadow::parse_shadow_lane_id(model).is_none()
        && crate::intake::parse_intake_lane_id(model).is_none()
}

/// Publish the first visible fragment immediately, then coalesce into
/// at most one snapshot per display interval. This buffer is never used for
/// history, tool input, handoffs or the authoritative turn result.
const UPDATE_INTERVAL: Duration = Duration::from_millis(33);

#[derive(Default)]
pub(crate) struct LiveText {
    text: String,
    truncated: bool,
    dirty: bool,
    sent_at: Option<Instant>,
}

impl LiveText {
    pub(crate) fn matches(&self, text: &str) -> bool {
        !self.text.is_empty() && self.text.trim() == text.trim()
    }

    pub(crate) fn push(&mut self, text: Option<&str>) {
        let Some(text) = text.filter(|s| !s.is_empty() && !self.truncated) else {
            return;
        };
        self.text.push_str(text);
        if let std::borrow::Cow::Owned(short) = nit_core::agent_bus::bounded_progress(&self.text) {
            self.text = short;
            self.truncated = true;
        }
        self.dirty = true;
    }
    pub(crate) fn publish(
        &mut self,
        events: &Sender<AgentBusEvent>,
        model: &str,
        mission: &Option<String>,
        flush: bool,
    ) {
        if !self.dirty || (!flush && self.sent_at.is_some_and(|t| t.elapsed() < UPDATE_INTERVAL)) {
            return;
        }
        self.dirty = false;
        if self.text.trim().is_empty() {
            return;
        }
        self.sent_at = Some(Instant::now());
        let _ = events.send(AgentBusEvent::TurnProgress {
            agent_id: model.into(),
            mission_id: mission.clone(),
            message: self.text.clone(),
        });
    }
}
