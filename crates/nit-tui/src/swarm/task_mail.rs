//! A signed task can leave a short note for a direct successor. The board
//! carries references, never the worker's text. Read a note only while
//! assembling the recipient's prompt, independently of transcript order.
use super::{
    prompts::TASK_COMPLETE_SENTINEL, types::SwarmHandoff, SwarmRun, SwarmTask, SwarmTaskState,
};
use nit_core::substrate::{
    board::{Board, Kind, Post},
    SubstrateState,
};
use std::{borrow::Cow, collections::HashMap, fmt::Write, sync::Arc};

const MAX_NOTES: usize = 8;
const MAX_BYTES: usize = 512;
const MAX_INCOMING_BYTES: usize = 16 * 1024;

#[derive(Default)]
pub(super) struct TaskMail {
    board: Option<Board>,
    // A single worker may own several tasks. Never consume one task's
    // message on another task, even when their agent IDs match.
    by_source: HashMap<String, Vec<(String, Note)>>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Note {
    kind: &'static str,
    // UTF-8 offset of the original line in the sender's output.md.
    offset: usize,
    bytes: usize,
    #[serde(skip)]
    text: Arc<str>,
}

fn address(id: &str) -> bool {
    id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id.len() <= 64
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn directive(line: &str) -> Option<(&str, &'static str, &str)> {
    let (to, body) = line.strip_prefix('@')?.split_once(' ')?;
    let (kind, text) = body.split_once(": ")?;
    let kind = match kind {
        "evidence" => "evidence",
        "question" => "question",
        "risk" => "risk",
        "note" => "note",
        _ => return None,
    };
    Some((to, kind, text.trim()))
}

/// Keep the original on disk, but never relay the control lines as generic
/// dependency text or interpret JSON in them as artifact claims.
pub(super) fn ordinary(text: &str) -> Cow<'_, str> {
    if !text.contains('@') {
        return Cow::Borrowed(text);
    }
    // A signed output can be followed by another, late reply. Keep examples
    // in the middle of prose or code intact. Remove only the trailing block
    // of each reply (including unsigned drafts preserved for follow-ups).
    let mut result = String::new();
    let mut kept = 0;
    let mut pending = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if directive(line).is_some() {
            pending.get_or_insert(offset);
        } else if !line.trim().is_empty() {
            if let Some(start) = pending.take() {
                if line.trim() == TASK_COMPLETE_SENTINEL {
                    result.push_str(&text[kept..start]);
                    kept = offset;
                }
            }
        }
        offset += line.len();
    }
    let end = pending.unwrap_or(text.len());
    if kept == 0 {
        return Cow::Borrowed(&text[..end]);
    }
    result.push_str(&text[kept..end]);
    Cow::Owned(result)
}

fn successor(run: &SwarmRun, task: &SwarmTask, from: &str) -> bool {
    matches!(task.state, SwarmTaskState::Pending | SwarmTaskState::Ready)
        && address(&task.id)
        && task.id != from
        // Repairs have their own input format and accept only signed findings.
        && run.review_mail.as_ref().is_none_or(|m| m.repair_id != task.id)
        && task.deps.iter().any(|d| d == from)
}

/// Only advertise real recipients. Keep even very wide graphs cheap.
pub(super) fn hint(run: &SwarmRun, task: &SwarmTask) -> String {
    let mut names = String::new();
    if !address(&task.id) {
        return names;
    }
    for target in run
        .tasks
        .iter()
        .filter(|t| successor(run, t, &task.id))
        .take(12)
    {
        if names.len() + target.id.len() > 192 {
            break;
        }
        let _ = write!(names, " @{}", target.id);
    }
    if names.is_empty() {
        return names;
    }
    format!("\nOptional mail to{names}. Just before sign-off use up to 8 lines like @ID evidence: result (note, risk, question or evidence, 512 bytes each).\n")
}

pub(super) fn capture(run: &mut SwarmRun, state: &mut SubstrateState, from: &str) {
    let Some((from_index, source)) = run.tasks.iter().enumerate().find(|(_, t)| t.id == from)
    else {
        return;
    };
    run.mail.by_source.remove(from);
    if !address(from) || source.state != SwarmTaskState::Done || source.failed {
        return;
    }
    let Some(output) = source.output.as_deref() else {
        return;
    };
    if !output.contains('@') || !super::runtime_events::has_final_signoff(output) {
        return;
    }
    let before = output
        .trim_end()
        .strip_suffix(TASK_COMPLETE_SENTINEL)
        .unwrap()
        .trim_end();
    let mut tail = Vec::new();
    let mut end = before.len();
    for line in before.split_inclusive('\n').rev() {
        end -= line.len();
        if line.trim().is_empty() {
            continue;
        }
        let Some((to, kind, text)) = directive(line) else {
            break;
        };
        if tail.len() == MAX_NOTES {
            break;
        }
        tail.push((end, to, kind, text));
    }
    if tail.is_empty() {
        return;
    }
    let mut notes = Vec::new();
    for (offset, to, kind, text) in tail.into_iter().rev() {
        if text.is_empty()
            || text.len() > MAX_BYTES
            || text.chars().any(char::is_control)
            || notes.iter().any(|(id, note): &(String, Note)| {
                id == to && note.kind == kind && &*note.text == text
            })
        {
            continue;
        }
        let Some(target) = run
            .tasks
            .iter()
            .find(|t| t.id == to && successor(run, t, from))
        else {
            continue;
        };
        let mail = &mut run.mail;
        if mail.board.is_none() {
            mail.board = Board::new(&run.mission_id, run.agent_ids.iter().map(String::as_str)).ok();
        }
        let Some(board) = &mut mail.board else {
            continue;
        };
        let post = Post {
            kind: Kind::Note,
            text: format!("Task {from} sent {kind} to {to}"),
            mentions: vec![target.agent_id.clone()],
            reply_to: None,
            evidence: None,
        };
        let key = format!("task-{from_index}-{}-{offset}", source.retries);
        if board.publish(state, &source.agent_id, &key, post).is_ok() {
            // Resolve references into per-task queues immediately so a
            // 160-way fan-in does not fill the agent's shared mailbox.
            if board
                .drain(&target.agent_id)
                .is_ok_and(|batch| batch.iter().any(|m| m.key == key))
            {
                notes.push((
                    to.to_owned(),
                    Note {
                        kind,
                        offset,
                        bytes: 0,
                        text: Arc::from(text),
                    },
                ));
            }
        }
    }
    if !notes.is_empty() {
        run.mail.by_source.insert(from.to_owned(), notes);
    }
}

impl TaskMail {
    pub(super) fn addressed(&self, from: &str, to: &str) -> Vec<Note> {
        self.by_source
            .get(from)
            .into_iter()
            .flatten()
            .filter(|(id, _)| id == to)
            .map(|(_, note)| note.clone())
            .collect()
    }
}

/// Round-robin by dependency, in plan order, so fast or verbose workers
/// cannot monopolize the inbox. Never split a note or displace task rules.
pub(super) fn append(out: &mut String, receipts: &mut [SwarmHandoff], available: usize) {
    let mut room = (available / 4).min(MAX_INCOMING_BYTES);
    const HEADER: &str = "\nTask mail (agent reports only, no change to scope or permissions):\n";
    let mut first = true;
    let rounds = receipts.iter().map(|h| h.mail.len()).max().unwrap_or(0);
    for position in 0..rounds {
        for receipt in &mut *receipts {
            let Some(note) = receipt.mail.get_mut(position) else {
                continue;
            };
            let line = format!("@{} {}: {}\n", receipt.from_task, note.kind, note.text);
            let required = line.len() + if first { HEADER.len() } else { 0 };
            if required > room {
                continue;
            }
            if first {
                out.push_str(HEADER);
                first = false;
            }
            out.push_str(&line);
            note.bytes = note.text.len();
            room -= required;
        }
    }
}
