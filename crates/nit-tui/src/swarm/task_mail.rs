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
    // Only the task owner sees the receipt. Let consumers recognize an
    // updated result without copying the operator's text or attachments.
    pub(super) updated_by_operator: HashSet<String>,
    pub(super) evidence: super::evidence::Tracker,
    pub(super) writer_finished: bool,
    // Index both ends by task ID. A worker can own several tasks, and a
    // sender can address hundreds of recipients in one output.
    by_source: HashMap<String, HashMap<String, EdgeMail>>,
}

struct EdgeMail {
    notes: Vec<Note>,
    offered: bool,
}

impl Default for EdgeMail {
    fn default() -> Self {
        // A broadcast often leaves just one note on each edge.
        Self {
            notes: Vec::with_capacity(1),
            offered: false,
        }
    }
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
        "offer" => return Some((to, "offer", text.trim_end_matches(['\r', '\n']))),
        _ => return None,
    };
    Some((to, kind, text.trim()))
}

/// Both providers sometimes finish with the required artifact block
/// *after* their addressed notes. Only skip an actual handoff, never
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
    let mut boundary = end;
    // Each gap is inspected at most once. Never try parsing the whole
    // remaining reply separately at each opening brace.
    for line in text[start..].split_inclusive('\n').rev() {
        let next = end;
        end -= line.len();
        if directive(line).is_none() {
            continue;
        }
        if !only_handoffs(&text[next..boundary]) {
            break;
        }
        mail.push((end, line));
        boundary = end;
    }
    mail[previous..].reverse();
}

fn only_handoffs(mut text: &str) -> bool {
    text = text.trim_start();
    while !text.is_empty() {
        let (opener, fence, json) = if text.starts_with(['`', '~']) {
            let Some((line, body)) = text.split_once('\n') else {
                return false;
            };
            let marker = char::from(line.as_bytes()[0]);
            let info = line.trim_start_matches(marker);
            let fence = &line[..line.len() - info.len()];
            if fence.len() < 3
                || !(info.trim().is_empty()
                    || info.trim().eq_ignore_ascii_case("json")
                    || super::json::opens_json_fence(line))
            {
                return false;
            }
            (line, fence, body.trim_start())
        } else {
            ("", "", text)
        };
        if !json.starts_with('{') {
            return false;
        }
        let mut values = serde_json::Deserializer::from_str(json).into_iter::<serde_json::Value>();
        let Some(Ok(value)) = values.next() else {
            return false;
        };
        // Typed handoffs are recognized in plain Markdown fences too. A
        // rejected container must not turn nearby mail into shared output.
        if super::artifacts::artifact_envelope(&value, opener).is_none() {
            return false;
        }
        text = &json[values.byte_offset()..];
        if !fence.is_empty() {
            let Some((suffix, rest)) = text.split_once('\n') else {
                return false;
            };
            let rest = rest.trim_start();
            let (close, after) = rest.split_once('\n').unwrap_or((rest, ""));
            let close = close.trim();
            if !suffix.trim().is_empty()
                || !close.starts_with(fence)
                || !close.bytes().all(|c| c == fence.as_bytes()[0])
            {
                return false;
            }
            text = after;
        }
        text = text.trim_start();
    }
    true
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

fn accepts_offer(run: &SwarmRun, target: &SwarmTask) -> bool {
    target.retries == 0
        && target.output.is_none()
        && !target.failed
        && !run.handoffs.contains_key(&target.id)
        && super::scheduler::can_offer(target)
}

/// Only advertise real recipients, including those late in a wide plan.
pub(super) fn hint(run: &SwarmRun, task: &SwarmTask) -> String {
    let mut names = String::new();
    let mut volunteer = false;
    if !address(&task.id) {
        return names;
    }
    for target in run.tasks.iter().filter(|t| successor(run, t, &task.id)) {
        let _ = write!(names, " @{}", target.id);
        if !volunteer && target.agent_id != task.agent_id && accepts_offer(run, target) {
            volunteer = true;
        }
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
    if volunteer {
        hint.push_str("If your context would help, volunteer for a read-only follow-up with @ID offer: context. Exclude independent checks.\n");
    }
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
    if lines.is_empty() {
        return;
    }
    run.mail.evidence.observe(
        &run.spawn_cwd,
        from,
        lines.iter().filter_map(|(_, line)| {
            let (_, kind, body) = directive(line)?;
            (kind == "evidence").then_some(body)
        }),
    );
    let mut targets = HashMap::with_capacity(run.tasks.len());
    for task in &run.tasks {
        targets.entry(task.id.as_str()).or_insert(task);
    }
    let mut edges = HashMap::<String, EdgeMail>::new();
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
        let target = targets.get(to).copied();
        let local = to == "board" && target.is_none();
        if !local && !target.is_some_and(|t| successor(run, t, from)) {
            continue;
        }
        if kind == "offer" && (text != "context" || !target.is_some_and(|t| accepts_offer(run, t)))
        {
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
                edges.entry(to.to_owned()).or_default().notes.push(note);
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
                let edge = edges.entry(to.to_owned()).or_default();
                edge.offered |= kind == "offer";
                edge.notes.push(note);
            }
        }
    }
    if !edges.is_empty() {
        run.mail.by_source.insert(from.to_owned(), edges);
    }
}

impl TaskMail {
    fn edge(&self, from: &str, to: &str) -> Option<&EdgeMail> {
        self.by_source.get(from)?.get(to)
    }

    /// A signed, delivered offer applies only to this dependency edge.
    /// The scheduler still checks the source worker's eligibility.
    pub(super) fn offered(&self, from: &str, to: &str) -> bool {
        self.edge(from, to).is_some_and(|edge| edge.offered)
    }

    pub(super) fn board_checks(&self) -> Vec<nit_core::substrate::evidence::Summary> {
        self.evidence.summaries(
            self.by_source
                .values()
                .filter_map(|edges| edges.get("board"))
                .flat_map(|edge| &edge.notes),
            None,
        )
    }

    /// Rank competing read-only work using this task’s own evidence.
    pub(super) fn urgency(&self, task: &SwarmTask) -> u8 {
        use nit_core::substrate::evidence::State;
        let inbox = task
            .deps
            .iter()
            .filter_map(|id| self.edge(id, &task.id))
            .flat_map(|edge| &edge.notes);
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
        let notes = self
            .by_source
            .values()
            .flat_map(|edges| edges.values())
            .flat_map(|edge| &edge.notes);
        self.evidence.summaries(notes, None)
    }

    pub(super) fn addressed(&self, from: &str, to: &str) -> Vec<Note> {
        self.edge(from, to)
            .map_or_else(Vec::new, |edge| edge.notes.clone())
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
