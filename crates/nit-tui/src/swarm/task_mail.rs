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
    by_source: HashMap<String, SentMail>,
    // Validated task IDs are unique and the live graph is append-only.
    // Agent assignments can change, so look them up at the time of use.
    pub(super) task_ids: HashMap<String, usize>,
    pub(super) deps_validated_at_len: usize,
}

struct SentMail {
    attempt: u8,
    edges: HashMap<String, EdgeMail>,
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
    id.starts_with(char::is_alphanumeric)
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn directive(line: &str) -> Option<(&str, &'static str, &str)> {
    // Providers align addresses with spaces. One padded line must not
    // make every preceding note part of the shared answer. Keep indented
    // Markdown code literal and require the exact syntax for offers.
    let command = line.trim_start_matches(' ');
    if line.len() - command.len() >= 4 {
        return None;
    }
    let (to, body) = command.strip_prefix('@')?.split_once(' ')?;
    let (kind, text) = body.split_once(':')?;
    let kind = match kind.trim_ascii() {
        "evidence" => "evidence",
        "question" => "question",
        "risk" => "risk",
        "note" => "note",
        "offer" => {
            let exact =
                line.starts_with('@') && body.trim_end_matches(['\r', '\n']) == "offer: context";
            return Some((to, "offer", if exact { "context" } else { "" }));
        }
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
    let mut fence = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed == TASK_COMPLETE_SENTINEL {
            mail_tail(&text[..offset], start, &mut mail);
            start = offset + line.len();
        } else if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let marker = char::from(trimmed.as_bytes()[0]);
            let suffix = trimmed.trim_start_matches(marker);
            let width = trimmed.len() - suffix.len();
            if let Some((opener, min_width, previous)) = fence {
                if marker == opener && width >= min_width && suffix.is_empty() {
                    // A complete example can include its own sign-off. Undo
                    // only those tentative matches. An unclosed artifact
                    // fence must still let us strip the real trailing mail.
                    mail.truncate(previous);
                    fence = None;
                }
            } else if marker != '`' || !suffix.contains('`') {
                fence = Some((marker, width, mail.len()));
            }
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
    receives_mail(run, task) && task.id != from && task.deps.iter().any(|d| d == from)
}

fn receives_mail(run: &SwarmRun, task: &SwarmTask) -> bool {
    matches!(task.state, SwarmTaskState::Pending | SwarmTaskState::Ready)
        && address(&task.id)
        // Repairs have their own input format and accept only signed findings.
        && run.review_mail.as_ref().is_none_or(|m| !m.is_repair(&task.id))
}

fn accepts_offer(run: &SwarmRun, target: &SwarmTask) -> bool {
    target.retries == 0
        && target.output.is_none()
        && !target.failed
        && !run.handoffs.contains_key(&target.id)
        && super::scheduler::can_offer(target)
}

/// Route the entire wave in plan order with one walk of the edges. This
/// is local to a wave because repairs and follow-ups can change the graph.
pub(super) fn wave_hints(run: &SwarmRun, indices: &[usize]) -> Vec<String> {
    if indices.len() <= 1 {
        return indices.iter().map(|&i| hint(run, &run.tasks[i])).collect();
    }
    let senders: HashMap<_, _> = indices
        .iter()
        .enumerate()
        .map(|(slot, &i)| (run.tasks[i].id.as_str(), slot))
        .collect();
    let mut recipients = vec![Vec::new(); indices.len()];
    let mut local_board = true;
    for target in &run.tasks {
        local_board &= target.id != "board";
        if !receives_mail(run, target) {
            continue;
        }
        for dep in &target.deps {
            if let Some(&slot) = senders.get(dep.as_str()) {
                if *dep != target.id {
                    recipients[slot].push(target);
                }
            }
        }
    }
    indices
        .iter()
        .zip(recipients)
        .map(|(&i, targets)| render_hint(run, &run.tasks[i], targets.into_iter(), local_board))
        .collect()
}

pub(super) fn hint(run: &SwarmRun, task: &SwarmTask) -> String {
    let targets = run.tasks.iter().filter(|t| successor(run, t, &task.id));
    render_hint(
        run,
        task,
        targets,
        !run.tasks.iter().any(|t| t.id == "board"),
    )
}

fn render_hint<'a>(
    run: &SwarmRun,
    task: &SwarmTask,
    targets: impl Iterator<Item = &'a SwarmTask>,
    local_board: bool,
) -> String {
    let mut names = String::new();
    let mut volunteer = false;
    if !address(&task.id) {
        return names;
    }
    for target in targets {
        let _ = write!(names, " @{}", target.id);
        if !volunteer && target.agent_id != task.agent_id && accepts_offer(run, target) {
            volunteer = true;
        }
    }
    let leaf = names.is_empty();
    let scoped = run.mail.evidence.scoped() || !run.scope_files.is_empty();
    if leaf {
        if !scoped || !local_board {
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
    let Some(from_index) = run
        .mail
        .task_ids
        .get(from)
        .copied()
        .or_else(|| run.tasks.iter().position(|t| t.id == from))
    else {
        return;
    };
    let source = &run.tasks[from_index];
    let Some(output) = source.output.as_deref().filter(|output| {
        address(from)
            && source.state == SwarmTaskState::Done
            && !source.failed
            && output.contains('@')
            && super::runtime_events::has_final_signoff(output)
    }) else {
        run.mail.by_source.remove(from);
        return;
    };
    // A signed attempt is immutable. Publishing again would either drain
    // an empty inbox (duplicate key) or repost after board history expires.
    // Preserve its original file revisions and delivery decisions too.
    if run
        .mail
        .by_source
        .get(from)
        .is_some_and(|sent| sent.attempt == source.retries)
    {
        return;
    }
    run.mail.by_source.remove(from);
    let mut seen = HashSet::new();
    let lines: Vec<_> = mail_lines(output)
        .into_iter()
        .filter_map(|(offset, line)| {
            let (to, kind, text) = directive(line)?;
            let offset = offset + line.find('@')?;
            (!text.is_empty()
                && !text.chars().any(char::is_control)
                && seen.insert((to, kind, text)))
            .then_some((offset, to, kind, text))
        })
        .collect();
    if lines.is_empty() {
        return;
    }
    run.mail.evidence.observe(
        &run.spawn_cwd,
        from,
        lines
            .iter()
            .filter_map(|&(_, _, kind, body)| (kind == "evidence").then_some(body)),
    );
    // Each dependency check is shared by all notes on the same edge.
    run.mail.index_tasks(&run.tasks);
    let local_board = !run.mail.task_ids.contains_key("board");
    let mut targets = HashMap::new();
    for &(_, to, _, _) in &lines {
        targets.entry(to).or_insert_with(|| {
            run.mail
                .task_ids
                .get(to)
                .copied()
                .filter(|&i| successor(run, &run.tasks[i], from))
        });
    }
    let mut edges = HashMap::<String, EdgeMail>::new();
    // A single judge may relay the same set of observations to many
    // reviewers. Resolve the inbox once and share the immutable roots.
    let mut relays = None;
    for (offset, to, kind, text) in lines {
        let target = targets[to].map(|i| &run.tasks[i]);
        if target.is_none() && (!local_board || to != "board") {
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
            let inbox = relays.get_or_insert_with(|| {
                let receipts = run
                    .handoffs
                    .get(from)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                super::evidence::Relays::new(receipts)
            });
            let Some(report) = inbox.forward(text, to) else {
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
            // Resolve references immediately so every task can use its
            // own queue even when many tasks share the same worker.
            if board
                .drain_keys(&target.agent_id)
                .is_ok_and(|batch| batch.contains(&key))
            {
                let edge = edges.entry(to.to_owned()).or_default();
                edge.offered |= kind == "offer";
                edge.notes.push(note);
            }
        }
    }
    if !edges.is_empty() {
        run.mail.by_source.insert(
            from.to_owned(),
            SentMail {
                attempt: source.retries,
                edges,
            },
        );
    }
}

impl TaskMail {
    // Scheduling, delivery and prompt construction share a single index.
    // Follow-ups and repairs append tasks. Replanning resets the mailbox.
    pub(super) fn index_tasks(&mut self, tasks: &[SwarmTask]) {
        let indexed = self.task_ids.len();
        if indexed == tasks.len() {
            return;
        }
        self.task_ids.reserve(tasks.len().saturating_sub(indexed));
        for (i, task) in tasks.iter().enumerate().skip(indexed) {
            self.task_ids.insert(task.id.clone(), i);
        }
    }

    fn edge(&self, from: &str, to: &str) -> Option<&EdgeMail> {
        self.by_source.get(from)?.edges.get(to)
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
                .filter_map(|sent| sent.edges.get("board"))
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
            .flat_map(|sent| sent.edges.values())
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
