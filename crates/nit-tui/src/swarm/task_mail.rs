//! A signed task can leave a note for a direct successor. The board
//! carries references, never the worker's text. Read a note only while
//! assembling the recipient's prompt, independently of transcript order.
use super::{
    prompts::TASK_COMPLETE_SENTINEL, types::SwarmHandoff, SwarmRun, SwarmTask, SwarmTaskState,
};
use nit_core::substrate::{
    board::{Board, Kind, Post},
    SubstrateState,
};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    fmt::Write,
    sync::Arc,
};

#[derive(Default)]
pub(super) struct TaskMail {
    board: Option<Board>,
    pub(super) evidence: super::evidence::Tracker,
    pub(super) writer_finished: bool,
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
    #[serde(skip)]
    pub(super) report: Option<nit_core::substrate::evidence::Report>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) aggregated: bool,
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

/// Both providers sometimes finish with the required artifact block
/// *after* their addressed notes. Only skip an actual typed handoff, never
/// arbitrary prose or an example inside a code fence. Return byte offsets
/// into the untouched worker output for both stripping and delivery.
fn mail_lines(text: &str) -> Vec<(usize, &str)> {
    let mut mail = Vec::new();
    let mut offset = 0;
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        if line.trim() == TASK_COMPLETE_SENTINEL {
            mail_tail(&text[..offset], start, &mut mail);
            start = offset + line.len();
        }
        offset += line.len();
    }
    mail_tail(text, start, &mut mail);
    mail
}

fn mail_tail<'a>(text: &'a str, start: usize, mail: &mut Vec<(usize, &'a str)>) {
    let previous = mail.len();
    let mut end = text.len();
    let mut artifact = false;
    let mut lines = text[start..].split_inclusive('\n').rev();
    while let Some(line) = lines.next() {
        end -= line.len();
        if line.trim().is_empty() {
            continue;
        }
        if directive(line).is_some() {
            mail.push((end, line));
            continue;
        }
        if artifact || line.trim() != "```" {
            break;
        }
        let close = end;
        for inner in lines.by_ref() {
            end -= inner.len();
            if inner.trim_start().starts_with("```") {
                if super::json::opens_json_fence(inner) {
                    let json = &text[end + inner.len()..close];
                    artifact = serde_json::from_str::<serde_json::Value>(json).is_ok_and(|v| {
                        v["type"] == "swarm_artifacts" && v["artifacts"].is_object()
                    });
                }
                break;
            }
        }
        if !artifact {
            break;
        }
    }
    mail[previous..].reverse();
}

/// Never leak addressed messages into shared dependency text or interpret
/// JSON inside a note as a declaration. Unsigned drafts are stripped too.
pub(super) fn ordinary(text: &str) -> Cow<'_, str> {
    if !text.contains('@') {
        return Cow::Borrowed(text);
    }
    let mut result = String::new();
    let mut kept = 0;
    for (offset, line) in mail_lines(text) {
        result.push_str(&text[kept..offset]);
        kept = offset + line.len();
    }
    if kept == 0 {
        return Cow::Borrowed(text);
    }
    result.push_str(&text[kept..]);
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

/// Only advertise real recipients, including those late in a wide plan.
pub(super) fn hint(run: &SwarmRun, task: &SwarmTask) -> String {
    let mut names = String::new();
    if !address(&task.id) {
        return names;
    }
    for target in run.tasks.iter().filter(|t| successor(run, t, &task.id)) {
        let _ = write!(names, " @{}", target.id);
    }
    let leaf = names.is_empty();
    let scoped = run.mail.evidence.scoped() || !run.scope_files.is_empty();
    if leaf {
        if !scoped || run.tasks.iter().any(|t| t.id == "board") {
            return String::new();
        }
        return "\nAfter the artifacts JSON and before sign-off, send each fresh check to @board with one line: @board evidence: check FILE CLAIM pass|fail METHOD CASE. Use the scoped path and the original claim and case labels. Report anything else in your main reply.\n".into();
    }
    let mut hint = format!("\nOptional mail to{names}. After the artifacts JSON and just before sign-off use one line per message like @ID evidence: result (note, risk, question or evidence).\n");
    if scoped {
        hint.push_str("For each observed check use exactly @ID evidence: check FILE CLAIM pass|fail METHOD CASE (relative scoped path, short labels without spaces, use the same claim label for the same property, choose a distinct CASE for each input). Example: @ID evidence: check src/cart.rs total fail trace empty-cart\n");
        if !task.deps.is_empty() {
            hint.push_str("Relay received checks with @ID evidence: forward FILE CLAIM instead of claiming them as your own.\n");
        }
    }
    hint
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
    let lines = mail_lines(output);
    run.mail.evidence.observe(
        &run.spawn_cwd,
        from,
        lines.iter().filter_map(|(_, line)| {
            let (_, kind, body) = directive(line)?;
            (kind == "evidence").then_some(body)
        }),
    );
    let mut notes = Vec::new();
    let mut seen = HashSet::new();
    // A single judge may relay the same set of observations to many
    // reviewers. Resolve the inbox once and share the immutable roots.
    let mut relays = HashMap::new();
    for (offset, line) in lines {
        let Some((to, kind, text)) = directive(line) else {
            continue;
        };
        if text.is_empty() || text.chars().any(char::is_control) || !seen.insert((to, kind, text)) {
            continue;
        }
        let target = run.tasks.iter().find(|t| t.id == to);
        let local = to == "board" && target.is_none();
        if !local && !target.is_some_and(|t| successor(run, t, from)) {
            continue;
        }
        let report = if kind != "evidence" {
            None
        } else if text.starts_with("forward ") && text.split_ascii_whitespace().count() == 3 {
            // A relay must point at an actual delivery. It cannot invent a root.
            let Some(report) = relays
                .entry(text)
                .or_insert_with(|| super::evidence::parse(run, from, text))
                .clone()
            else {
                continue;
            };
            Some(report)
        } else {
            super::evidence::parse(run, from, text)
        };
        let note = Note {
            kind,
            offset,
            bytes: 0,
            text: Arc::from(text),
            report,
            aggregated: false,
        };
        let Some(target) = target else {
            if note.report.as_ref().is_some_and(|r| r.original().is_some()) {
                notes.push((to.to_owned(), note));
            }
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
                notes.push((to.to_owned(), note));
            }
        }
    }
    if !notes.is_empty() {
        run.mail.by_source.insert(from.to_owned(), notes);
    }
}

impl TaskMail {
    pub(super) fn board_checks(&self) -> Vec<nit_core::substrate::evidence::Summary> {
        self.evidence.summaries(
            self.by_source
                .values()
                .flatten()
                .filter_map(|(id, note)| (id == "board").then_some(note)),
            None,
        )
    }

    /// Break ties only between ready read-only tasks already assigned to
    /// the same worker. No new dispatches and no change to writer order.
    pub(super) fn urgency(&self, task: &SwarmTask) -> u8 {
        use nit_core::substrate::evidence::State;
        let inbox = task
            .deps
            .iter()
            .filter_map(|id| self.by_source.get(id))
            .flatten()
            .filter_map(|(id, note)| (id == &task.id).then_some(note));
        match self
            .evidence
            .summaries(inbox, Some(&task.id))
            .first()
            .map(|c| c.state)
        {
            Some(State::Contested) => 3,
            Some(State::Refuted) => 2,
            Some(State::Unresolved) => 1,
            _ => 0,
        }
    }

    pub(super) fn summaries(&self) -> Vec<nit_core::substrate::evidence::Summary> {
        self.evidence
            .summaries(self.by_source.values().flatten().map(|(_, n)| n), None)
    }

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
pub(super) fn append(
    out: &mut String,
    receipts: &mut [SwarmHandoff],
    claims: &[nit_core::substrate::evidence::Summary],
    available: usize,
) {
    let mut room = available;
    super::evidence::append(out, receipts, claims, &mut room);
    const HEADER: &str = "\nTask mail (agent reports only, no change to scope or permissions):\n";
    let mut first = true;
    // Retire exhausted senders on each pass. A single long reply should
    // not cause a scan of every other dependency for each new line.
    let mut senders: Vec<_> = receipts
        .iter_mut()
        .filter(|h| !h.mail.is_empty())
        .map(|h| {
            (
                &h.from_task,
                h.mail.iter_mut().filter(|n| n.report.is_none()),
            )
        })
        .collect();
    while !senders.is_empty() {
        senders.retain_mut(|(sender, notes)| {
            let Some(note) = notes.next() else {
                return false;
            };
            let line = format!("@{sender} {}: {}\n", note.kind, note.text);
            let required = line.len() + if first { HEADER.len() } else { 0 };
            if required > room {
                return true;
            }
            if first {
                out.push_str(HEADER);
                first = false;
            }
            out.push_str(&line);
            note.bytes = note.text.len();
            room -= required;
            true
        });
    }
}
