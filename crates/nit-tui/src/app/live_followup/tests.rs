use super::*;
use nit_core::{
    state::{AgentLane, AgentLaneKind, AgentStatus, AgentTurnState, TurnOutcome},
    Buffer,
};
use std::{sync::mpsc, time::Instant};

struct Desk {
    dir: tempfile::TempDir,
    state: AppState,
    pending: PendingSteers,
    vitals: VitalsState,
    tx: mpsc::Sender<SteerOutcome>,
    id: String,
}

impl Desk {
    fn new() -> Self {
        Self::with_history(None)
    }
    fn with_history(previous: Option<AgentMessage>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut state = AppState::new(
            dir.path().into(),
            Buffer::empty("source", None),
            Buffer::empty("notes", None),
        );
        state.agents.messages.clear();
        state.agents.agents = vec![AgentLane {
            id: "agent".into(),
            role: "coder".into(),
            lane: "Codex".into(),
            kind: AgentLaneKind::Codex,
            status: AgentStatus::Running,
            heartbeat_age_secs: 0,
            queue_len: 0,
            current_mission: None,
            last_message: String::new(),
            shadow: false,
        }];
        let now = Instant::now();
        state.agents.active_turns.insert(
            "agent".into(),
            AgentTurnState {
                progress: None,
                started_at: now,
                last_output_at: now,
                last_heartbeat_at: now,
                stage: None,
            },
        );
        state.agents.messages.extend(previous);
        let parent = state.agents.messages.len();
        state
            .agents
            .codex_turn_prompt_idx
            .insert("agent".into(), parent);
        chat_input::record_chat_message(&mut state, AgentChannel::Agent, "original", "original");
        let mut pending = PendingSteers::default();
        let mut vitals = VitalsState::new(4);
        assert!(submit(
            &mut state,
            &mut vitals,
            None,
            None,
            &mut pending,
            "agent",
            None,
            "first",
            "first",
            true
        ));
        // Inject the provider acknowledgment channel after creating the real on-disk receipt.
        state.agents.queued_codex_turns.clear();
        state.agents.agents[0].queue_len = 0;
        let (tx, rx) = mpsc::channel();
        pending.0[0].reply = Some(rx);
        pending.0[0].transition(&mut state, Status::Steering, "Sending to the active turn");
        let id = pending.0[0].note.id.clone();
        Self {
            dir,
            state,
            pending,
            vitals,
            tx,
            id,
        }
    }
    fn poll(&mut self) {
        let (codex, _) = CodexRunner::test_channel();
        let (claude, _) = ClaudeRunner::test_channel();
        self.pending
            .poll(&mut self.state, &mut self.vitals, &codex, &claude);
    }
    fn terminal(&mut self, ok: bool) {
        let event = if ok {
            AgentBusEvent::TurnCompleted {
                agent_id: "agent".into(),
                mission_id: None,
                thread_id: None,
                token_count: None,
                message: "original answer".into(),
            }
        } else {
            AgentBusEvent::TurnFailed {
                agent_id: "agent".into(),
                mission_id: None,
                thread_id: None,
                token_count: None,
                message: "original failed".into(),
            }
        };
        self.pending.event(&mut self.state, &event);
    }
    fn note(&self) -> Receipt {
        followups::find(self.dir.path(), &self.id).unwrap()
    }
}

#[test]
fn codex_acceptance_and_parent_terminal_commute() {
    for terminal_first in [true, false] {
        for success in [true, false] {
            let mut desk = Desk::new();
            if terminal_first {
                desk.terminal(success);
            }
            desk.tx.send(SteerOutcome::Accepted).unwrap();
            desk.poll();
            if !terminal_first {
                assert_eq!(desk.note().status, Status::Accepted);
                desk.terminal(success);
            }
            assert_eq!(
                desk.note().status,
                if success {
                    Status::Delivered
                } else {
                    Status::Failed
                }
            );
            assert_eq!(
                desk.note().detail.as_deref(),
                Some(if success {
                    "Original turn result: original answer"
                } else {
                    "Original turn result: original failed"
                })
            );
            assert!(desk.state.agents.queued_codex_turns.is_empty());
        }
    }
}

#[test]
fn claude_echo_remains_received_after_parent_failure_until_its_own_result() {
    for failed in [false, true] {
        let mut desk = Desk::new();
        desk.tx.send(SteerOutcome::Received).unwrap();
        desk.poll();
        desk.terminal(false);
        assert_eq!(desk.note().status, Status::Received);
        desk.tx
            .send(SteerOutcome::Completed {
                message: "specific followup result".into(),
                failed,
            })
            .unwrap();
        desk.poll();
        let note = desk.note();
        assert_eq!(
            note.status,
            if failed {
                Status::Failed
            } else {
                Status::Delivered
            }
        );
        assert_eq!(note.detail.as_deref(), Some("specific followup result"));
        let message = desk.state.agents.messages.last().unwrap();
        assert_eq!(message.prompt_msg_idx, Some(1));
        assert_eq!(
            message.turn.as_ref().unwrap().outcome,
            if failed {
                TurnOutcome::Failed
            } else {
                TurnOutcome::Completed
            }
        );
    }
}

#[test]
fn uncertain_delivery_and_context_change_never_replay() {
    for stale in [true, false] {
        let mut desk = Desk::new();
        if stale {
            desk.state.workspace_root = desk.dir.path().join("different");
            desk.tx.send(SteerOutcome::Stale).unwrap();
        } else {
            desk.tx
                .send(SteerOutcome::Unknown("connection lost".into()))
                .unwrap();
        }
        desk.poll();
        desk.poll();
        assert_eq!(
            desk.note().status,
            if stale {
                Status::Failed
            } else {
                Status::Unknown
            }
        );
        assert!(desk.state.agents.queued_codex_turns.is_empty());
    }
}

#[test]
fn stale_live_note_precedes_later_explicit_queue_entries() {
    let mut desk = Desk::new();
    for text in ["second", "third"] {
        assert!(submit(
            &mut desk.state,
            &mut desk.vitals,
            None,
            None,
            &mut desk.pending,
            "agent",
            None,
            text,
            text,
            true
        ));
    }
    desk.tx.send(SteerOutcome::Stale).unwrap();
    desk.poll();
    desk.poll();
    assert_eq!(desk.note().status, Status::Pending);
    assert_eq!(
        desk.state
            .agents
            .queued_codex_turns
            .iter()
            .map(|q| q.prompt.as_str())
            .collect::<Vec<_>>(),
        ["first", "second", "third"]
    );
}

#[test]
fn a_different_turn_start_blocks_late_fallback_even_after_lane_becomes_idle() {
    let mut desk = Desk::new();
    desk.state
        .agents
        .codex_turn_prompt_idx
        .insert("agent".into(), 7);
    desk.pending.event(
        &mut desk.state,
        &AgentBusEvent::TurnStarted {
            agent_id: "agent".into(),
            mission_id: Some("other mission".into()),
            resume_thread_id: None,
        },
    );
    desk.state.agents.active_turns.clear();
    desk.state.agents.codex_turn_prompt_idx.clear();
    desk.tx.send(SteerOutcome::Stale).unwrap();
    desk.poll();
    assert_eq!(desk.note().status, Status::Failed);
    assert!(desk.state.agents.queued_codex_turns.is_empty());
}

#[test]
fn unrelated_reset_keeps_direct_ack_queue_and_team_notice_attached() {
    let mut desk = Desk::with_history(Some(AgentMessage {
        at: "t+0".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: Some("mis-001".into()),
        text: "first".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    }));
    // The desk injects the steering channel. Give it the same linked
    // notice as a live submission before queueing another instruction.
    let agents = &mut desk.state.agents;
    desk.pending.0[0].notice = Some(agents.messages.len());
    agents.messages.push(AgentMessage {
        agent_id: Some("agent".into()),
        text: "Sending to the active turn".into(),
        prompt_msg_idx: Some(2),
        kind: Some("followup-history".into()),
        ..agents.messages[2].clone()
    });
    assert!(submit(
        &mut desk.state,
        &mut desk.vitals,
        None,
        None,
        &mut desk.pending,
        "agent",
        None,
        "second",
        "second",
        true
    ));
    let mut swarm =
        crate::swarm::test_runtime_with_running_tasks("mis-002", &[("reviewer", "review")]);
    swarm.set_test_workspace("mis-002", desk.dir.path());
    swarm.chat_steers = desk.pending;
    swarm
        .queue_operator_followup(&desk.state, "mis-002", Some("task-00"), "first", None)
        .unwrap();
    let agents = &mut desk.state.agents;
    let team_prompt = agents.messages.len();
    agents.messages.push(AgentMessage {
        mission_id: Some("mis-002".into()),
        ..agents.messages[2].clone()
    });
    swarm.link_followup_notice(&mut desk.state, "mis-002", team_prompt, None);
    desk.state.agents.selected_mission = Some("mis-001".into());
    assert!(crate::app::reset_roster_context(
        &mut desk.state,
        &mut swarm,
        &mut crate::shadow::ShadowRuntime::default()
    ));
    desk.pending = std::mem::take(&mut swarm.chat_steers);
    desk.tx.send(SteerOutcome::Accepted).unwrap();
    desk.poll();
    let agents = &desk.state.agents;
    assert_eq!(agents.codex_turn_prompt_idx["agent"], 0);
    assert!(agents.active_turns.contains_key("agent"));
    assert_eq!(agents.messages[1].prompt_msg_idx, Some(0));
    assert!(agents.messages[2]
        .text
        .starts_with("Accepted on the current turn"));
    assert_eq!(agents.messages[2].prompt_msg_idx, Some(1));
    assert_eq!(agents.queued_codex_turns[0].prompt_msg_idx, Some(3));
    assert_eq!(desk.pending.0[1].note.status, Status::Pending);
    desk.terminal(true);
    assert_eq!(desk.note().status, Status::Delivered);
    let sent = swarm.handle_event(
        &mut desk.state,
        &AgentBusEvent::TurnCompleted {
            agent_id: "reviewer".into(),
            mission_id: Some("mis-002".into()),
            thread_id: None,
            token_count: None,
            message: "done\n<SWARM_TASK_COMPLETE>".into(),
        },
    );
    assert_eq!(sent.len(), 1);
    let messages = &desk.state.agents.messages;
    assert_eq!(messages[4].text, "first");
    assert_eq!(messages[5].prompt_msg_idx, Some(4));
    assert_eq!(messages[5].text, "Submitted to task-00");
}

#[test]
fn cleared_steer_cannot_fall_back_onto_a_reused_prompt_slot() {
    let mut desk = Desk::new();
    let mut swarm = crate::swarm::SwarmRuntime::default();
    // The original provider turn has ended, but the live steering
    // acknowledgment has not yet been processed.
    desk.terminal(true);
    desk.state.agents.active_turns.clear();
    desk.state.agents.codex_turn_prompt_idx.clear();
    desk.state.agents.agents[0].status = AgentStatus::Idle;
    std::mem::swap(&mut swarm.chat_steers, &mut desk.pending);
    // A rejection already waiting in the channel must not re-queue
    // the note after a reset followed by the same text at the same index.
    desk.tx.send(SteerOutcome::Stale).unwrap();
    assert!(crate::app::reset_roster_context(
        &mut desk.state,
        &mut swarm,
        &mut crate::shadow::ShadowRuntime::default()
    ));
    assert!(desk.state.agents.messages.is_empty());
    for text in ["original", "first"] {
        chat_input::record_chat_message(&mut desk.state, AgentChannel::Agent, text, text);
    }
    desk.pending = std::mem::take(&mut swarm.chat_steers);
    desk.poll();
    assert_eq!(desk.note().status, Status::Unknown);
    assert!(desk.state.agents.queued_codex_turns.is_empty());
    assert_eq!(desk.state.agents.messages.len(), 2);
}
