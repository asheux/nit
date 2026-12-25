//! One operator queue per interactive editor. A ticket belongs to the live
//! provider request. Dropping it withdraws the prompt, including on abort.
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc, Mutex,
    },
};

const WAITING: u8 = 0;
const DENY: u8 = 1;
const ALLOW: u8 = 2;
const MAX_PENDING: usize = 64;
const MAX_BYTES: usize = 64 * 1024;

pub const TURN_PERMISSION: &str = "Grant permissions for this turn";

pub struct ApprovalRequest {
    pub provider: &'static str,
    pub agent: String,
    pub mission: Option<String>,
    pub cwd: PathBuf,
    pub action: String,
    pub details: String,
}

#[derive(Clone)]
pub struct PendingApproval {
    pub id: u64,
    pub count: usize,
    pub request: Arc<ApprovalRequest>,
}

struct Entry {
    id: u64,
    request: Arc<ApprovalRequest>,
    decision: Arc<AtomicU8>,
}

#[derive(Default)]
struct Queue {
    next: u64,
    entries: VecDeque<Entry>,
    closed: bool,
}

#[derive(Clone, Default)]
pub struct ApprovalQueue(Arc<Mutex<Queue>>);

impl std::fmt::Debug for ApprovalQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApprovalQueue")
    }
}

#[must_use = "dropping the ticket withdraws the approval request"]
pub struct ApprovalTicket {
    queue: ApprovalQueue,
    id: u64,
    decision: Arc<AtomicU8>,
}

impl ApprovalQueue {
    /// Fail closed instead of truncating an action or letting a busy provider
    /// accumulate unlimited prompts. IDs are local, never supplied by agents.
    pub fn request(&self, request: ApprovalRequest) -> Option<ApprovalTicket> {
        if request.agent.trim().is_empty()
            || request.action.trim().is_empty()
            || request.details.trim().is_empty()
            || request.cwd.to_str()?.is_empty()
            || request.details.len() > MAX_BYTES
            || request.agent.len()
                + request.mission.as_ref().map_or(0, String::len)
                + request.action.len()
                + request.cwd.as_os_str().len()
                > 8192
        {
            return None;
        }
        let mut queue = self.0.lock().ok()?;
        if queue.closed || queue.entries.len() >= MAX_PENDING {
            return None;
        }
        let id = queue.next.checked_add(1)?;
        queue.next = id;
        let decision = Arc::new(AtomicU8::new(WAITING));
        queue.entries.push_back(Entry {
            id,
            request: Arc::new(request),
            decision: decision.clone(),
        });
        Some(ApprovalTicket {
            queue: self.clone(),
            id,
            decision,
        })
    }

    pub fn pending(&self) -> Option<PendingApproval> {
        let queue = self.0.lock().ok()?;
        let front = queue.entries.front()?;
        Some(PendingApproval {
            id: front.id,
            count: queue.entries.len(),
            request: front.request.clone(),
        })
    }

    /// Only the exact request last shown to the operator can be answered.
    pub fn resolve(&self, id: u64, allow: bool) -> bool {
        let Ok(mut queue) = self.0.lock() else {
            return false;
        };
        if queue.entries.front().map(|entry| entry.id) != Some(id) {
            return false;
        }
        if let Some(entry) = queue.entries.pop_front() {
            entry
                .decision
                .store(if allow { ALLOW } else { DENY }, Ordering::Release);
            return true;
        }
        false
    }

    pub fn close(&self) {
        let mut queue = self.0.lock().unwrap_or_else(|err| err.into_inner());
        queue.closed = true;
        for entry in queue.entries.drain(..) {
            entry.decision.store(DENY, Ordering::Release);
        }
    }
}

impl ApprovalTicket {
    pub fn decision(&self) -> Option<bool> {
        match self.decision.load(Ordering::Acquire) {
            WAITING => None,
            value => Some(value == ALLOW),
        }
    }
}

impl Drop for ApprovalTicket {
    fn drop(&mut self) {
        if self.decision().is_none() {
            if let Ok(mut queue) = self.queue.0.lock() {
                queue.entries.retain(|entry| entry.id != self.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> ApprovalRequest {
        ApprovalRequest {
            provider: "Test",
            agent: "writer".into(),
            mission: None,
            cwd: ".".into(),
            action: "Write".into(),
            details: "test.txt".into(),
        }
    }

    #[test]
    fn closing_or_replacing_a_request_never_transfers_consent() {
        let queue = ApprovalQueue::default();
        let abandoned = queue.request(request()).unwrap();
        let other = queue.request(request()).unwrap();
        let first = queue.pending().unwrap();
        assert_eq!(first.count, 2);
        assert!(!queue.resolve(first.id + 1, true));
        drop(abandoned);
        assert!(!queue.resolve(first.id, true));
        assert_eq!(other.decision(), None);
        let id = queue.pending().unwrap().id;
        assert!(queue.resolve(id, true));
        assert!(!queue.resolve(id, false));
        assert_eq!(other.decision(), Some(true));
        let cancelled = queue.request(request()).unwrap();
        queue.close();
        assert_eq!(cancelled.decision(), Some(false));
        assert!(queue.request(request()).is_none());
        assert!(queue.pending().is_none());
    }

    #[test]
    fn overload_and_incomplete_prompts_fail_closed() {
        let queue = ApprovalQueue::default();
        for details in [String::new(), " ".into(), "x".repeat(MAX_BYTES + 1)] {
            assert!(queue
                .request(ApprovalRequest {
                    details,
                    ..request()
                })
                .is_none());
        }
        let tickets: Vec<_> = (0..MAX_PENDING)
            .map(|_| queue.request(request()).unwrap())
            .collect();
        assert!(queue.request(request()).is_none());
        assert!(queue.resolve(queue.pending().unwrap().id, false));
        assert_eq!(tickets[0].decision(), Some(false));
        drop(tickets);
        assert!(queue.pending().is_none());
    }
}
