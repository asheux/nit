//! A mission's bounded message history and per-agent mailboxes. Keep one
//! board per live mission alongside the single writer of `SubstrateState`.
//! Delivery is independent of signal decay. The immutable message index
//! retains unread mail even if the general signal feed is pruned.

use super::{Signal, SignalId, SignalKind, SignalTarget, SubstrateState};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Component, Path};
use std::sync::Arc;

// Keep small boards bounded. Large missions need space for a round of
// requests, replies, acknowledgements and results, and one mailbox must be
// able to accept a response from each worker. Allocate only on delivery.
const BASE_HISTORY: usize = 2048;
const BASE_INBOX: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Note,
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
            Self::Note | Self::Claim | Self::Evidence | Self::Reply | Self::Ack => SignalKind::Lead,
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

struct Entry {
    message: Arc<Message>,
    // One reference per undelivered copy of this message or a direct reply.
    // No chain of ancestors can be pinned by a single unread delivery.
    pending: usize,
}

/// A slow reader pins their unread posts and the parent of each reply.
/// The oldest unpinned post retires with its (author, request key) record.
pub struct Board {
    mission: String,
    // Use the signal counter as a compact, ordered handle. No per-recipient
    // string allocations, and no scan over unread posts to find a victim.
    next_counter: u64,
    history: BTreeMap<u64, Entry>,
    evictable: BTreeSet<u64>,
    ids: HashMap<SignalId, u64>,
    keys: HashMap<(String, String), u64>,
    inboxes: HashMap<String, VecDeque<u64>>,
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
            // Clone IDs include the provider name and mission suffix. Keep
            // the whole ID so one long name cannot disable the team's board.
            if agent.is_empty()
                || agent.starts_with('@')
                || agent.chars().any(|c| c.is_control() || c.is_whitespace())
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
            next_counter: 0,
            history: BTreeMap::new(),
            evictable: BTreeSet::new(),
            ids: HashMap::new(),
            keys: HashMap::new(),
            inboxes,
        })
    }

    pub fn get(&self, id: &str) -> Option<&Message> {
        Some(&self.history[self.ids.get(id)?].message)
    }

    pub fn history(&self) -> impl DoubleEndedIterator<Item = &Message> {
        self.history.values().map(|entry| entry.message.as_ref())
    }

    /// Drain only the selected mailbox. Downloading a message and sending a
    /// semantic acknowledgement are separate operations.
    pub fn drain(&mut self, agent: &str) -> Result<Vec<Message>, BoardError> {
        self.drain_with(agent, |message| message.as_ref().clone())
    }

    /// Drain in delivery order, sharing each post and its recipient list
    /// across readers. Held messages remain valid after history eviction.
    pub fn drain_shared(&mut self, agent: &str) -> Result<Vec<Arc<Message>>, BoardError> {
        self.drain_with(agent, Arc::clone)
    }

    /// Transfer references to a task queue without cloning the message bodies,
    /// evidence or recipient lists for every delivery.
    pub fn drain_keys(&mut self, agent: &str) -> Result<Vec<String>, BoardError> {
        self.drain_with(agent, |message| message.key.clone())
    }

    fn drain_with<T>(
        &mut self,
        agent: &str,
        read: impl Fn(&Arc<Message>) -> T,
    ) -> Result<Vec<T>, BoardError> {
        let inbox = self
            .inboxes
            .get_mut(agent)
            .ok_or(BoardError::UnknownAgent)?;
        Ok(inbox
            .drain(..)
            .map(|seq| {
                let message = &self.history[&seq].message;
                let parent = message.post.reply_to.as_ref().map(|id| self.ids[id]);
                let item = read(message);
                for index in std::iter::once(seq).chain(parent) {
                    let entry = self.history.get_mut(&index).unwrap();
                    entry.pending -= 1;
                    if entry.pending == 0 {
                        self.evictable.insert(index);
                    }
                }
                item
            })
            .collect())
    }

    fn retire(&mut self, state: &mut SubstrateState, seq: u64) {
        self.evictable.remove(&seq);
        let Entry { message, pending } = self.history.remove(&seq).unwrap();
        debug_assert_eq!(pending, 0);
        self.ids.remove(&message.id);
        // Reconciliation can replace a signal even within the same mission,
        // with the same sender and request key but a different observation.
        if state.signals.get(&message.id).is_some_and(|signal| {
            signal.kind == message.post.kind.signal()
                && signal.payload == serde_json::json!({"board": message.as_ref()})
        }) {
            state.signals.remove(&message.id);
        }
        let identity = match Arc::try_unwrap(message) {
            Ok(message) => (message.from, message.key),
            Err(shared) => (shared.from.clone(), shared.key.clone()),
        };
        self.keys.remove(&identity);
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
        if let Some(seq) = self.keys.get(&identity) {
            let original = &self.history[seq].message;
            if original.post != post {
                return Err(BoardError::KeyReused);
            }
            return Ok(Receipt {
                id: original.id.clone(),
                duplicate: true,
            });
        }
        if let Some(parent_id) = &post.reply_to {
            let parent = self.get(parent_id).ok_or(BoardError::InvalidParent)?;
            // An author can add context to their own thread. Only a
            // recipient can acknowledge receiving the parent message.
            if (post.kind == Kind::Ack || parent.from != from)
                && parent
                    .post
                    .mentions
                    .binary_search_by(|id| id.as_str().cmp(from))
                    .is_err()
            {
                return Err(BoardError::InvalidParent);
            }
            if matches!(post.kind, Kind::Ack | Kind::Reply)
                && post.mentions.binary_search(&parent.from).is_err()
            {
                return Err(BoardError::InvalidParent);
            }
        } else if matches!(post.kind, Kind::Ack | Kind::Reply) {
            return Err(BoardError::InvalidParent);
        }
        let inbox_limit = BASE_INBOX.max(self.inboxes.len());
        if post
            .mentions
            .iter()
            .any(|id| self.inboxes[id].len() >= inbox_limit)
        {
            return Err(BoardError::Full);
        }
        let parent = post.reply_to.as_ref().map(|id| self.ids[id]);
        let history_limit = BASE_HISTORY.max(self.inboxes.len().saturating_mul(4));
        let retire = if self.history.len() == history_limit {
            // Never orphan a reply as part of publishing it. At most the
            // first two evictable entries need inspection.
            Some(
                self.evictable
                    .iter()
                    .copied()
                    .find(|&seq| Some(seq) != parent)
                    .ok_or(BoardError::Full)?,
            )
        } else {
            None
        };
        // A restored counter must not reuse even an expired ID: a delayed
        // reply could otherwise attach to an unrelated new conversation.
        // Reserve before evicting so exhaustion leaves all indexes intact.
        let initial_counter = state.signal_counter;
        state.signal_counter = initial_counter.max(self.next_counter);
        let (seq, id) = loop {
            let seq = state.signal_counter;
            if seq == u64::MAX {
                state.signal_counter = initial_counter;
                return Err(BoardError::IdExhausted);
            }
            let next = state.next_signal_id(from);
            if !state.signals.contains_key(&next) {
                break (seq, next);
            }
        };
        self.next_counter = state.signal_counter;
        if let Some(seq) = retire {
            self.retire(state, seq);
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
            self.inboxes.get_mut(to).unwrap().push_back(seq);
        }
        let pending = message.post.mentions.len();
        if pending == 0 {
            self.evictable.insert(seq);
        } else if let Some(parent) = parent {
            self.history.get_mut(&parent).unwrap().pending += pending;
            self.evictable.remove(&parent);
        }
        self.keys.insert(identity, seq);
        self.ids.insert(id.clone(), seq);
        self.history.insert(
            seq,
            Entry {
                message: Arc::new(message),
                pending,
            },
        );
        Ok(Receipt {
            id,
            duplicate: false,
        })
    }
}

#[cfg(test)]
#[path = "../tests/board.rs"]
mod tests;
