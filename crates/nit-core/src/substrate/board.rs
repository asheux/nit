//! A mission's bounded message history and per-agent mailboxes. Keep one
//! board per live mission alongside the single writer of `SubstrateState`.
//! Delivery is independent of signal decay. The immutable message index
//! retains unread mail even if the general signal feed is pruned.

use super::{Signal, SignalId, SignalKind, SignalTarget, SubstrateState};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path};

pub const MAX_HISTORY: usize = 2048;
pub const MAX_INBOX: usize = 64;
pub const MAX_MEMBERS: usize = 512;
pub const MAX_MENTIONS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Claim,
    Conflict,
    Request,
    Evidence,
    Reply,
    Ack,
    Stale,
    Done,
}

impl Kind {
    fn signal(self) -> SignalKind {
        match self {
            Self::Conflict => SignalKind::ClaimViolation,
            Self::Request => SignalKind::HelpNeeded,
            Self::Stale => SignalKind::Warning,
            Self::Done => SignalKind::DoneMarker,
            Self::Claim | Self::Evidence | Self::Reply | Self::Ack => SignalKind::Lead,
        }
    }
}

/// Reference to an observation. The board never opens paths or executes records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    pub path: String,
    pub revision: String,
    pub record: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Post {
    pub kind: Kind,
    pub text: String,
    /// Explicit recipients, with or without a leading @. Quoted prose
    /// containing an @ is never treated as a routing instruction.
    pub mentions: Vec<String>,
    pub reply_to: Option<SignalId>,
    pub evidence: Option<Evidence>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: SignalId,
    pub tick: u64,
    pub from: String,
    pub mission: String,
    pub key: String,
    pub post: Post,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub id: SignalId,
    pub duplicate: bool,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum BoardError {
    #[error("invalid mission, roster or post")]
    Invalid,
    #[error("sender or recipient is outside this mission")]
    UnknownAgent,
    #[error("missing, expired or inaccessible parent post")]
    InvalidParent,
    #[error("this sender already used the key for a different post")]
    KeyReused,
    #[error("unread mail must be consumed before posting")]
    Full,
    #[error("substrate signal IDs exhausted")]
    IdExhausted,
}

/// The deduplication window is the retained history, keyed by author and
/// caller-supplied request key. Reading a post does not remove its history.
pub struct Board {
    mission: String,
    history: VecDeque<SignalId>,
    messages: HashMap<SignalId, Message>,
    keys: HashMap<(String, String), SignalId>,
    inboxes: HashMap<String, VecDeque<SignalId>>,
}

fn field(value: &str, limit: usize) -> bool {
    !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
}

impl Board {
    pub fn new<'a>(
        mission: &str,
        agents: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, BoardError> {
        let mut inboxes = HashMap::new();
        for agent in agents {
            if !field(agent, 128)
                || agent.starts_with('@')
                || agent.chars().any(char::is_whitespace)
                || inboxes.len() == MAX_MEMBERS
                || inboxes.insert(agent.to_owned(), VecDeque::new()).is_some()
            {
                return Err(BoardError::Invalid);
            }
        }
        if inboxes.is_empty() || !field(mission, 128) {
            return Err(BoardError::Invalid);
        }
        Ok(Self {
            mission: mission.to_owned(),
            history: VecDeque::new(),
            messages: HashMap::new(),
            keys: HashMap::new(),
            inboxes,
        })
    }

    pub fn get(&self, id: &str) -> Option<&Message> {
        self.messages.get(id)
    }

    pub fn history(&self) -> impl DoubleEndedIterator<Item = &Message> {
        self.history.iter().map(|id| &self.messages[id])
    }

    /// Drain only the selected mailbox. Downloading a message and sending a
    /// semantic acknowledgement are separate operations.
    pub fn drain(&mut self, agent: &str) -> Result<Vec<Message>, BoardError> {
        let inbox = self
            .inboxes
            .get_mut(agent)
            .ok_or(BoardError::UnknownAgent)?;
        Ok(inbox
            .drain(..)
            .map(|id| self.messages[&id].clone())
            .collect())
    }

    /// A retry of an accepted post returns its original signal id without
    /// touching mailboxes. Fanout is atomic, including on backpressure.
    pub fn publish(
        &mut self,
        state: &mut SubstrateState,
        from: &str,
        key: &str,
        mut post: Post,
    ) -> Result<Receipt, BoardError> {
        if !self.inboxes.contains_key(from) {
            return Err(BoardError::UnknownAgent);
        }
        if !field(key, 128)
            || post.text.trim().is_empty()
            || post.text.len() > 4096
            || post.mentions.len() > MAX_MENTIONS
            || (post.kind == Kind::Evidence && post.evidence.is_none())
        {
            return Err(BoardError::Invalid);
        }
        if let Some(e) = &post.evidence {
            if !field(&e.revision, 128)
                || !field(&e.path, 1024)
                || !Path::new(&e.path)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
                || e.record.trim().is_empty()
                || e.record.len() > 2048
            {
                return Err(BoardError::Invalid);
            }
        }
        for id in &mut post.mentions {
            if id.starts_with('@') {
                id.remove(0);
            }
            if !self.inboxes.contains_key(id) {
                return Err(BoardError::UnknownAgent);
            }
        }
        post.mentions.sort_unstable();
        post.mentions.dedup();
        let identity = (from.to_owned(), key.to_owned());
        if let Some(id) = self.keys.get(&identity) {
            if self.messages[id].post != post {
                return Err(BoardError::KeyReused);
            }
            return Ok(Receipt {
                id: id.clone(),
                duplicate: true,
            });
        }
        if let Some(parent_id) = &post.reply_to {
            let parent = self.get(parent_id).ok_or(BoardError::InvalidParent)?;
            if parent.from != from && !parent.post.mentions.iter().any(|m| m == from) {
                return Err(BoardError::InvalidParent);
            }
            if matches!(post.kind, Kind::Ack | Kind::Reply) && !post.mentions.contains(&parent.from)
            {
                return Err(BoardError::InvalidParent);
            }
        } else if matches!(post.kind, Kind::Ack | Kind::Reply) {
            return Err(BoardError::InvalidParent);
        }
        if post
            .mentions
            .iter()
            .any(|id| self.inboxes[id].len() >= MAX_INBOX)
        {
            return Err(BoardError::Full);
        }
        if self.history.len() == MAX_HISTORY {
            let id = &self.history[0];
            let old = &self.messages[id];
            if old
                .post
                .mentions
                .iter()
                .any(|to| self.inboxes[to].front() == Some(id))
            {
                return Err(BoardError::Full);
            }
        }
        // A restored substrate may have a stale counter, and a pruned
        // signal may still have unread mail. Reserve before evicting so an
        // exhausted counter leaves history, retries and the feed untouched.
        let initial_counter = state.signal_counter;
        let id = loop {
            if state.signal_counter == u64::MAX {
                state.signal_counter = initial_counter;
                return Err(BoardError::IdExhausted);
            }
            let next = state.next_signal_id(from);
            if !state.signals.contains_key(&next) && !self.messages.contains_key(&next) {
                break next;
            }
        };
        if self.history.len() == MAX_HISTORY {
            let expired = self.history.pop_front().unwrap();
            let old = self.messages.remove(&expired).unwrap();
            // If the feed was restored or reconciled, the ID may now
            // identify another mission's signal.
            if state.signals.get(&expired).is_some_and(|signal| {
                let entry = &signal.payload["board"];
                entry["mission"] == self.mission && entry["key"] == old.key
            }) {
                state.signals.remove(&expired);
            }
            self.keys.remove(&(old.from, old.key));
        }
        let message = Message {
            id: id.clone(),
            tick: state.current_generation(),
            from: from.to_owned(),
            mission: self.mission.clone(),
            key: key.to_owned(),
            post,
        };
        let target = match message.post.mentions.as_slice() {
            [agent_id] => SignalTarget::Agent {
                agent_id: agent_id.clone(),
            },
            _ => SignalTarget::Global,
        };
        state.emit_signal(Signal {
            id: id.clone(),
            kind: message.post.kind.signal(),
            target,
            posted_by: from.to_owned(),
            posted_at_gen: message.tick,
            initial_strength: SubstrateState::DEFAULT_INITIAL_STRENGTH,
            payload: serde_json::json!({"board": message}),
        });
        for to in &message.post.mentions {
            self.inboxes.get_mut(to).unwrap().push_back(id.clone());
        }
        self.history.push_back(id.clone());
        self.keys.insert(identity, id.clone());
        self.messages.insert(id.clone(), message);
        Ok(Receipt {
            id,
            duplicate: false,
        })
    }
}

#[cfg(test)]
#[path = "../tests/board.rs"]
mod tests;
