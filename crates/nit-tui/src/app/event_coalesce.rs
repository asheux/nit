//! Heartbeat-only batch coalescer, complementary to the runner's
//! frame-rate cap. Collapsing earlier `TurnHeartbeat` events cannot
//! regress observable state because the bus handler just refreshes
//! `last_heartbeat_at`, so only the most recent heartbeat matters for
//! the liveness reaper. Every other variant is preserved verbatim.

use std::collections::HashMap;

use nit_core::AgentBusEvent;

/// Drop superseded `TurnHeartbeat` events from a per-tick batch in
/// place, keeping the latest heartbeat per agent and mission at its original
/// position so it cannot jump past a lifecycle anchor that arrived
/// after the earliest one. Returns the number of dropped events.
pub(crate) fn coalesce_heartbeats(events: &mut Vec<AgentBusEvent>) -> usize {
    if events.len() < 2 {
        return 0;
    }
    // The bus ignores heartbeats from an earlier mission on the same
    // worker. Such a heartbeat cannot replace a current one in this batch.
    let mut last = HashMap::new();
    let mut superseded = Vec::new();
    for (idx, event) in events.iter().enumerate() {
        if let AgentBusEvent::TurnHeartbeat {
            agent_id,
            mission_id,
        } = event
        {
            let key = (agent_id.as_str(), mission_id.as_deref());
            if let Some(previous) = last.insert(key, idx) {
                if superseded.is_empty() {
                    superseded.resize(events.len(), false);
                }
                superseded[previous] = true;
            }
        }
    }
    if superseded.is_empty() {
        return 0;
    }
    let before = events.len();
    let mut drop_flags = superseded.into_iter();
    events.retain(|_| !drop_flags.next().unwrap_or(false));
    before - events.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_heartbeat_cannot_suppress_the_active_mission_or_direct_chat() {
        let beat = |mid: Option<&str>| AgentBusEvent::TurnHeartbeat {
            agent_id: "shared".into(),
            mission_id: mid.map(str::to_owned),
        };
        let mut batch = vec![
            beat(Some("current")),
            AgentBusEvent::TurnLog {
                agent_id: "shared".into(),
                message: "activity".into(),
            },
            beat(None),
            beat(Some("current")),
            beat(Some("old")),
        ];
        assert_eq!(coalesce_heartbeats(&mut batch), 1);
        assert!(matches!(&batch[0], AgentBusEvent::TurnLog { .. }));
        let ids: Vec<_> = batch
            .iter()
            .filter_map(|event| match event {
                AgentBusEvent::TurnHeartbeat { mission_id, .. } => Some(mission_id.as_deref()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, [None, Some("current"), Some("old")]);
    }
}
