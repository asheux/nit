//! In-place completion for the chat draft. Suggestions never dispatch a turn.
mod context;
mod targets;

pub(crate) fn local_reply(state: &AppState, raw: &str) -> Option<String> {
    nit_core::skills::chat_reply(raw).or_else(|| context::tools_reply(state, raw))
}

use crate::{app, swarm::SwarmRuntime};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use nit_core::{
    state::{ComposerSelection, WorkspaceAccess},
    AppState, PaneSession,
};
use std::{ops::Range, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    At,
    Inline,
    Agent,
    Task,
    Slash,
    Tools,
    Skills,
}

struct Scope<'a> {
    mission: Option<&'a str>,
    agent: Option<&'a str>,
    pane: Option<&'a PaneSession>,
    root: &'a Path,
    swarm: Option<&'a SwarmRuntime>,
    kind: Kind,
    query: &'a str,
}

#[derive(Debug, Clone)]
pub(crate) struct Choice {
    pub group: &'static str,
    pub label: String,
    pub detail: String,
    pub badge: String,
    pub insert: String,
    pub aliases: String,
    // Identifiers are matched separately from descriptive labels and titles.
    pub ids: String,
}
impl Choice {
    fn new(
        group: &'static str,
        label: impl Into<String>,
        detail: impl Into<String>,
        insert: impl Into<String>,
    ) -> Self {
        Self {
            group,
            label: label.into(),
            detail: detail.into(),
            insert: insert.into(),
            badge: String::new(),
            aliases: String::new(),
            ids: String::new(),
        }
    }
    fn badge(mut self, badge: impl Into<String>) -> Self {
        self.badge = badge.into();
        self
    }
    fn live_recipient(&self) -> bool {
        matches!(self.group, "Task" | "Agent")
            && matches!(
                self.badge.as_str(),
                "Running" | "Queued" | "Waiting" | "Pending"
            )
    }

    fn ids(mut self, ids: impl Into<String>) -> Self {
        self.ids = ids.into();
        self
    }
    fn aliases(mut self, aliases: impl Into<String>) -> Self {
        self.aliases = aliases.into();
        self
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Menu {
    pub choices: Vec<Choice>,
    pub selected: Option<usize>,
    pub kind: Kind,
    pub query: String,
}

struct Token<'a> {
    range: Range<usize>,
    kind: Kind,
    query: &'a str,
    queued: bool,
    group: Option<&'a str>,
}

// The editor counts characters. Only use byte offsets at UTF-8 boundaries.
fn token(input: &str, cursor: usize) -> Option<Token<'_>> {
    if !input.contains('@') && !input.trim_start().starts_with('/') {
        return None;
    }
    let at = app::chat_input_byte_index(input, cursor);
    let left = &input[..at];
    let word = left
        .split_whitespace()
        .next_back()
        .filter(|_| !left.ends_with(char::is_whitespace))
        .unwrap_or("");
    let start = at - word.len();
    let before = &input[..start];
    let head = before.trim();
    let queued = matches!(head.split_whitespace().next(), Some("@queue" | "@q"));
    let prefix = if queued {
        head.split_once(char::is_whitespace)
            .map_or("", |(_, s)| s.trim_start())
    } else {
        head
    };
    let (kind, from, query) = if matches!(head, "/tools" | "/skills") {
        (
            if head == "/tools" {
                Kind::Tools
            } else {
                Kind::Skills
            },
            before.trim_end().len() - head.len(),
            word,
        )
    } else if matches!(prefix, "@agent" | "@task") {
        (
            if prefix == "@agent" {
                Kind::Agent
            } else {
                Kind::Task
            },
            before.trim_end().len() - prefix.len(),
            word,
        )
    } else if let Some(query) = word.strip_prefix('@') {
        if query.contains('@') || before.matches('`').count() % 2 != 0 {
            return None;
        }
        (
            if prefix.is_empty() {
                Kind::At
            } else {
                Kind::Inline
            },
            start,
            query,
        )
    } else if head.is_empty() {
        (Kind::Slash, start, word.strip_prefix('/')?)
    } else {
        return None;
    };
    // An explicit source filter keeps a file query out of the recipient list.
    let (group, query) = match query.split_once(':') {
        Some((group, rest))
            if matches!(kind, Kind::At | Kind::Inline)
                && matches!(
                    group,
                    "agent"
                        | "task"
                        | "mode"
                        | "file"
                        | "git"
                        | "skill"
                        | "verify"
                        | "diagnostic"
                        | "artifact"
                        | "mcp"
                        | "tool"
                ) =>
        {
            (Some(if group == "tool" { "mcp" } else { group }), rest)
        }
        _ => (None, query),
    };
    if query.len() > 512 || query.contains(char::is_control) {
        return None;
    }
    let end = input[at..]
        .find(char::is_whitespace)
        .map_or(input.len(), |n| at + n);
    Some(Token {
        range: from..end,
        kind,
        query,
        queued,
        group,
    })
}

fn score(choice: &Choice, query: &str) -> Option<i64> {
    let label = choice
        .label
        .trim_start_matches(['@', '/'])
        .to_ascii_lowercase();
    // A decorated label like "review · engine" must never lose an exact
    // recipient match to a prefix such as "engine-docs".
    let ids = choice.ids.to_ascii_lowercase();
    if ids.split_whitespace().any(|id| id == query) {
        return Some(1100);
    }
    if label == query {
        return Some(1000);
    }
    if label.starts_with(query) || ids.split_whitespace().any(|id| id.starts_with(query)) {
        return Some(900);
    }
    let aliases = choice.aliases.to_ascii_lowercase();
    if aliases.split_whitespace().any(|w| w == query) || choice.group.eq_ignore_ascii_case(query) {
        return Some(800);
    }
    if label
        .split(['/', '-', '_', ' '])
        .any(|w| w.starts_with(query))
    {
        return Some(700);
    }
    if label.contains(query) {
        return Some(600);
    }
    if aliases.contains(query) || ids.contains(query) {
        return Some(500);
    }
    if !query.is_ascii() {
        return None;
    }
    std::iter::once(label.as_str())
        .chain(ids.split_whitespace())
        .filter_map(|text| {
            crate::fuzzy_search_runner::fuzzy_score_bytes(text.as_bytes(), query.as_bytes())
        })
        .map(|(s, _)| s.min(499))
        .max()
}

fn suggestions(state: &AppState, scope: &Scope<'_>, token: &Token<'_>, input: &str) -> Vec<Choice> {
    let mut rows = Vec::new();
    // In a plain sentence an address can move to the front. Never rewrite
    // an existing command or change destinations inside an addressed body.
    let inline = scope.kind == Kind::Inline;
    if scope.kind == Kind::Tools {
        context::tool_commands(&mut rows);
    } else if scope.kind == Kind::Skills {
        for s in nit_core::skills::definitions() {
            rows.push(
                Choice::new("Skill", s.name, s.title, format!("/skills {} ", s.name))
                    .badge("Local")
                    .aliases(s.summary),
            );
        }
    } else if !inline || !input.trim_start().starts_with(['@', '/']) {
        let kind = match token.group {
            Some("agent") => Kind::Agent,
            Some("task") => Kind::Task,
            _ if inline => Kind::At,
            _ => scope.kind,
        };
        targets::collect(state, &Scope { kind, ..*scope }, &mut rows);
        if inline || token.queued {
            rows.retain(|row| {
                matches!(row.group, "Task" | "Agent")
                    && (!token.queued
                        || scope.mission.is_some_and(|mid| {
                            scope.swarm.is_some_and(|s| s.is_active_mission(mid))
                        }))
            });
        }
    }
    if !matches!(token.group, Some("agent" | "task" | "mode")) {
        context::collect(state, scope, &mut rows);
    }
    if let Some(group) = token.group {
        // A shared owner needs an explicit task. Keep those disambiguating
        // rows for @agent: just as we do for @agent followed by a space.
        rows.retain(|row| {
            row.group.eq_ignore_ascii_case(group) || (group == "agent" && row.group == "Task")
        });
    }
    if scope.query.is_empty() {
        // Keep all working recipients together before offering a sample
        // of the other sources. The collector orders them by live state.
        let mut groups = std::collections::HashSet::new();
        let (mut first, rest): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| {
            let first = groups.insert(r.group);
            r.live_recipient() || first
        });
        first.extend(rest);
        return first;
    }
    let query = scope.query.to_ascii_lowercase();
    let mut matches: Vec<_> = rows
        .into_iter()
        .filter_map(|row| Some((score(&row, &query)?, row)))
        .collect();
    matches.sort_by_key(|(s, row)| (std::cmp::Reverse(*s), !row.live_recipient()));
    matches.into_iter().map(|(_, row)| row).collect()
}

pub(crate) fn menu(
    state: &AppState,
    pane: Option<&PaneSession>,
    swarm: Option<&SwarmRuntime>,
) -> Option<Menu> {
    if state.agents.artifacts_popup_open
        || matches!(
            state.workspace_access,
            WorkspaceAccess::Pending { .. } | WorkspaceAccess::ConfirmAuto { .. }
        )
    {
        return None;
    }
    let a = &state.agents;
    let (input, cursor, selection, pinned, mission, agent, root) = match pane {
        Some(p) => {
            if p.terminal_active
                || p.dir_search.is_some()
                || (p.selected_agent_id.is_none() && p.agent_id.is_empty())
            {
                return None;
            }
            (
                &p.chat_input,
                p.chat_input_cursor,
                p.chat_input_selection_anchor,
                p.swarm_draft_target.as_ref(),
                p.mission_id.as_deref(),
                if p.agent_id.is_empty() {
                    p.selected_agent_id.as_deref()
                } else {
                    Some(p.agent_id.as_str())
                },
                &p.cwd,
            )
        }
        None => {
            if state.terminal_pane_active {
                return None;
            }
            (
                &a.chat_input,
                a.chat_input_cursor,
                a.chat_input_selection_anchor,
                a.swarm_draft_target.as_ref(),
                a.selected_context_mission(),
                a.selected_agent.as_deref(),
                &state.workspace_root,
            )
        }
    };
    if selection.is_some_and(|pos| pos != cursor)
        || pinned.is_some_and(|p| !p.task_choices.is_empty())
    {
        return None;
    }
    let t = token(input, cursor)?;
    let current = &input[t.range.clone()];
    // Alt+←/→ can leave the caret immediately after a complete address.
    // An explicitly bound draft should remain ready to send.
    if t.kind == Kind::Task
        && pinned.and_then(|d| d.task_id.as_deref()) == Some(t.query)
        && !input[t.range.end..].trim().is_empty()
    {
        return None;
    }
    let previous = a.composer_selection.as_ref().filter(|s| {
        s.pane_id == pane.map(|p| p.pane_id) && s.cursor == cursor && s.token == current
    });
    if previous.is_some_and(|s| s.insert.is_none()) {
        return None;
    }
    let scope = Scope {
        kind: t.kind,
        query: t.query,
        mission: pinned.map(|d| d.mission_id.as_str()).or(mission),
        agent,
        pane,
        root,
        swarm,
    };
    let choices = suggestions(state, &scope, &t, input);
    // A fully typed slash command already has an Enter action. A path
    // like /tmp/file is ordinary prompt text.
    if (matches!(t.kind, Kind::Slash | Kind::Skills | Kind::Tools)
        && (choices.is_empty() || choices.iter().any(|row| row.insert.trim_end() == current)))
        || current == "@abort"
    {
        return None;
    }
    // A disappeared recipient must never silently redirect Enter to a
    // different worker. Leave the other choices visible and navigable.
    let selected = if let Some(insert) = previous.and_then(|s| s.insert.as_ref()) {
        choices.iter().position(|row| &row.insert == insert)
    } else {
        (!choices.is_empty()).then_some(0)
    };
    Some(Menu {
        choices,
        selected,
        kind: t.kind,
        query: t.query.to_owned(),
    })
}

pub(crate) fn handle_key(state: &mut AppState, swarm: &SwarmRuntime, key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Enter if !key.modifiers.contains(KeyModifiers::SHIFT) => {}
        KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::Esc if key.modifiers.is_empty() => {}
        _ => return false,
    }
    // A held Enter must not first accept an item and then send the turn.
    if key.code == KeyCode::Enter && key.kind == KeyEventKind::Repeat {
        return true;
    }
    let pane = state
        .multipane
        .as_ref()
        .and_then(|mp| mp.panes.get(mp.focused));
    let Some(menu) = menu(state, pane, Some(swarm)) else {
        return false;
    };
    app::clear_chat_esc_state();
    if matches!(key.code, KeyCode::Tab | KeyCode::Enter) {
        if key.kind == KeyEventKind::Press && key.modifiers.is_empty() {
            if let Some(index) = menu.selected {
                accept(state, swarm, &menu, index);
            }
        }
        return true;
    }
    let (input, cursor) = pane.map_or(
        (&state.agents.chat_input, state.agents.chat_input_cursor),
        |p| (&p.chat_input, p.chat_input_cursor),
    );
    let count = menu.choices.len();
    let insert = if key.code == KeyCode::Esc {
        None
    } else if count == 0 {
        return true;
    } else {
        let next = if key.code == KeyCode::Up {
            menu.selected.unwrap_or(0) + count - 1
        } else {
            menu.selected.map_or(0, |i| i + 1)
        };
        Some(menu.choices[next % count].insert.clone())
    };
    state.agents.composer_selection = Some(ComposerSelection {
        pane_id: pane.map(|p| p.pane_id),
        cursor,
        token: input[token(input, cursor)
            .expect("menu has an active token")
            .range]
            .to_owned(),
        insert,
    });
    true
}

pub(crate) fn accept(state: &mut AppState, swarm: &SwarmRuntime, menu: &Menu, index: usize) {
    let Some(choice) = menu.choices.get(index) else {
        return;
    };
    let edit = |state: &mut AppState| {
        let a = &mut state.agents;
        let input = &mut a.chat_input;
        let Some(t) = token(input, a.chat_input_cursor) else {
            return;
        };
        let mut start = t.range.start;
        let mut end = t.range.end;
        // Completion can happen in the middle of a sentence or just before
        // a source location. Only protect text to the right of the caret,
        // since actual filenames may include the same punctuation.
        let at = app::chat_input_byte_index(input, a.chat_input_cursor);
        let suffix = &input[at..end];
        let prose = |c: char| {
            matches!(
                c,
                ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '，' | '。'
            )
        };
        if matches!(t.kind, Kind::At | Kind::Inline) {
            let tail = suffix.trim_end_matches(prose);
            let location = choice.group == "File"
                && tail.strip_prefix(':').is_some_and(|numbers| {
                    numbers
                        .split(':')
                        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                });
            end = if location { at } else { at + tail.len() };
        }
        let adjacent = end < t.range.end;
        let route = t.kind == Kind::Inline && matches!(choice.group, "Task" | "Agent");
        let mut insert = choice.insert.as_str();
        if route
            || adjacent
            || menu.kind == Kind::Slash
            || input[end..].starts_with(char::is_whitespace)
        {
            insert = insert.trim_end();
        }
        let mut pos = start + insert.len();
        if route {
            if input[..start].ends_with(' ') && (adjacent || input[end..].starts_with(' ')) {
                start -= 1;
            }
            input.replace_range(start..end, "");
            input.insert_str(0, &choice.insert);
            pos = start + choice.insert.len();
        } else {
            input.replace_range(start..end, insert);
        }
        if input[pos..].starts_with(' ') {
            pos += 1;
        }
        a.chat_input_cursor = input[..pos].chars().count();
        a.chat_input_selection_anchor = None;
        a.chat_input_scroll = usize::MAX;
        a.composer_selection = None;
        app::pin_composing_mission(state, swarm);
    };
    if let Some(mp) = &state.multipane {
        crate::multipane::dispatch::with_pane_aliased(state, mp.focused, edit);
    } else {
        edit(state);
    }
}

#[cfg(test)]
mod tests;
