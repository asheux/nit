use super::*;

fn post(kind: Kind, to: &[&str]) -> Post {
    Post {
        kind,
        text: "Quoted @other in the log".into(),
        mentions: to.iter().map(|s| s.to_string()).collect(),
        reply_to: None,
        evidence: None,
    }
}

#[test]
fn retried_fanout_is_atomic_and_not_derived_from_prose() {
    let mut state = SubstrateState::new();
    let mut board = Board::new("a", ["dev", "test", "review", "other"]).unwrap();
    let mut draft = post(Kind::Request, &["@test", "test", "review"]);
    let first = board
        .publish(&mut state, "dev", "1", draft.clone())
        .unwrap();
    assert!(!first.duplicate);
    let message = board.drain("test").unwrap().pop().unwrap();
    assert_eq!(message.post.mentions, ["review", "test"]);
    let signal = &state.signals[&first.id];
    assert_eq!(signal.kind, SignalKind::HelpNeeded);
    assert_eq!(
        serde_json::from_value::<Message>(signal.payload["board"].clone()).unwrap(),
        message
    );
    state.advance_generation();
    draft.mentions.reverse();
    let retry = board
        .publish(&mut state, "dev", "1", draft.clone())
        .unwrap();
    assert_eq!(first.id, retry.id);
    assert!(retry.duplicate);
    assert!(board.drain("test").unwrap().is_empty());
    assert!(board.drain("other").unwrap().is_empty());
    assert_eq!(board.drain("review").unwrap(), [message]);
    draft.text.push('!');
    assert_eq!(
        board.publish(&mut state, "dev", "1", draft),
        Err(BoardError::KeyReused)
    );
    assert_eq!(state.signal_counter, 1);
}

#[test]
fn reply_and_ack_must_address_the_author_in_the_same_mission() {
    let mut state = SubstrateState::new();
    let roster = ["dev", "test", "other"];
    let mut a = Board::new("a", roster).unwrap();
    let mut b = Board::new("b", roster).unwrap();
    let parent = a
        .publish(&mut state, "dev", "1", post(Kind::Request, &["test"]))
        .unwrap();
    let mut ack = post(Kind::Ack, &["dev"]);
    ack.reply_to = Some(parent.id);
    assert_eq!(
        b.publish(&mut state, "test", "1", ack.clone()),
        Err(BoardError::InvalidParent)
    );
    assert_eq!(
        a.publish(&mut state, "other", "1", ack.clone()),
        Err(BoardError::InvalidParent)
    );
    let response = a.publish(&mut state, "test", "1", ack).unwrap();
    let mut reply = post(Kind::Reply, &["other"]);
    reply.reply_to = Some(response.id);
    assert_eq!(
        a.publish(&mut state, "dev", "2", reply.clone()),
        Err(BoardError::InvalidParent)
    );
    reply.mentions = vec!["test".into()];
    a.publish(&mut state, "dev", "2", reply).unwrap();
    assert_eq!(a.history().count(), 3);
    assert_eq!(b.history().count(), 0);
    assert!(b.drain("dev").unwrap().is_empty());
}

#[test]
fn evidence_requires_a_relative_path_revision_and_record() {
    let mut state = SubstrateState::new();
    let mut board = Board::new("a", ["dev", "test"]).unwrap();
    let mut draft = post(Kind::Evidence, &["test"]);
    assert_eq!(
        board.publish(&mut state, "dev", "1", draft.clone()),
        Err(BoardError::Invalid)
    );
    draft.evidence = Some(Evidence {
        path: "../outside".into(),
        revision: "r1".into(),
        record: "frame 20".into(),
    });
    assert_eq!(
        board.publish(&mut state, "dev", "1", draft.clone()),
        Err(BoardError::Invalid)
    );
    draft.evidence.as_mut().unwrap().path = "src/game.rs".into();
    board.publish(&mut state, "dev", "1", draft).unwrap();
    assert_eq!(
        board.drain("test").unwrap()[0]
            .post
            .evidence
            .as_ref()
            .unwrap()
            .record,
        "frame 20"
    );
}

#[test]
fn full_inbox_or_bad_recipient_does_not_partially_deliver() {
    let mut state = SubstrateState::new();
    let mut board = Board::new("a", ["dev", "test", "other"]).unwrap();
    for i in 0..MAX_INBOX {
        board
            .publish(
                &mut state,
                "dev",
                &i.to_string(),
                post(Kind::Request, &["test"]),
            )
            .unwrap();
    }
    for (to, err) in [
        ("test", BoardError::Full),
        ("absent", BoardError::UnknownAgent),
    ] {
        assert_eq!(
            board.publish(
                &mut state,
                "dev",
                "next",
                post(Kind::Request, &["other", to])
            ),
            Err(err)
        );
    }
    assert!(board.drain("other").unwrap().is_empty());
    assert_eq!(board.drain("test").unwrap().len(), MAX_INBOX);
    assert_eq!(state.signals.len(), MAX_INBOX);
}

#[test]
fn history_eviction_respects_unread_mail_and_does_not_prune_other_missions() {
    let mut state = SubstrateState::new();
    let mut board = Board::new("a", ["dev", "test"]).unwrap();
    let mut other = Board::new("b", ["dev", "test"]).unwrap();
    let keep = other
        .publish(&mut state, "dev", "1", post(Kind::Done, &[]))
        .unwrap();
    let first = board
        .publish(&mut state, "dev", "0", post(Kind::Request, &["test"]))
        .unwrap();
    for i in 1..MAX_HISTORY {
        board
            .publish(&mut state, "dev", &i.to_string(), post(Kind::Done, &[]))
            .unwrap();
    }
    assert_eq!(
        board.publish(&mut state, "dev", "next", post(Kind::Done, &[])),
        Err(BoardError::Full)
    );
    assert_eq!(board.drain("test").unwrap()[0].id, first.id);
    board
        .publish(&mut state, "dev", "next", post(Kind::Done, &[]))
        .unwrap();
    assert_eq!(board.history().count(), MAX_HISTORY);
    assert_eq!(state.signals.len(), MAX_HISTORY + 1);
    assert!(state.signals.contains_key(&keep.id));
    assert!(!state.signals.contains_key(&first.id));
    assert!(board.get(&first.id).is_none());

    // After a substrate restore a pruned ID can belong to another mission.
    // Evicting the retained message must not delete the new signal.
    let next = board.history().next().unwrap().id.clone();
    state.signals.remove(&next);
    state.signal_counter = 2;
    let replacement = other
        .publish(&mut state, "dev", "2", post(Kind::Done, &[]))
        .unwrap();
    assert_eq!(replacement.id, next);
    board
        .publish(&mut state, "dev", "last", post(Kind::Done, &[]))
        .unwrap();
    assert!(board.get(&next).is_none());
    assert_eq!(state.signals[&next].payload["board"]["mission"], "b");
}

#[test]
fn restored_counter_cannot_redirect_unread_mail_or_overwrite_another_mission() {
    let codex = "gpt-6.3-astra#swarm-mis-001-clone-01";
    let claude = "claude-sonnet-5-6";
    let roster = [codex, claude, "judge"];
    let mut state = SubstrateState::new();
    let mut a = Board::new("a", roster).unwrap();
    let mut b = Board::new("b", roster).unwrap();
    let other = b
        .publish(&mut state, codex, "task", post(Kind::Request, &["judge"]))
        .unwrap();
    let first = a
        .publish(&mut state, codex, "task", post(Kind::Request, &[claude]))
        .unwrap();
    // An older substrate snapshot can omit the counter. A pruned signal
    // still has an unread mailbox entry even if it is absent from the feed.
    state.signal_counter = 0;
    state.signals.remove(&first.id);
    let next = a
        .publish(&mut state, codex, "next", post(Kind::Done, &["judge"]))
        .unwrap();
    assert_ne!(next.id, first.id);
    assert_ne!(next.id, other.id);
    assert_eq!(state.signals[&other.id].payload["board"]["mission"], "b");
    assert_eq!(a.drain(claude).unwrap()[0].id, first.id);
    assert_eq!(a.drain("judge").unwrap()[0].id, next.id);
    let mut reply = post(Kind::Reply, &[codex]);
    reply.reply_to = Some(first.id);
    a.publish(&mut state, claude, "reply", reply).unwrap();
    assert_eq!(a.drain(codex).unwrap()[0].from, claude);
}

#[test]
fn exhausted_ids_leave_existing_history_and_retries_intact() {
    let mut state = SubstrateState::new();
    let mut board = Board::new("a", ["dev", "review"]).unwrap();
    for i in 0..MAX_HISTORY {
        board
            .publish(&mut state, "dev", &i.to_string(), post(Kind::Done, &[]))
            .unwrap();
    }
    let oldest = board.history().next().unwrap().id.clone();
    state.signal_counter = u64::MAX;
    assert_eq!(
        board.publish(&mut state, "dev", "new", post(Kind::Request, &["review"])),
        Err(BoardError::IdExhausted)
    );
    assert!(board.drain("review").unwrap().is_empty());
    assert_eq!(state.signals.len(), MAX_HISTORY);
    assert!(state.signals.contains_key(&oldest));
    assert!(
        board
            .publish(&mut state, "dev", "0", post(Kind::Done, &[]))
            .unwrap()
            .duplicate
    );
}

#[test]
fn mixed_roster_delivers_every_handoff_after_signal_decay() {
    let planner = "gpt-6.3-astra";
    let writer = "claude-sonnet-5-6";
    let clones: Vec<_> = (1..=46)
        .map(|n| format!("{planner}#swarm-mis-001-clone-{n:02}"))
        .collect();
    let roster = [planner, writer]
        .into_iter()
        .chain(clones.iter().map(String::as_str));
    let mut board = Board::new("mis-001", roster).unwrap();
    let mut state = SubstrateState::new();
    // A burst spanning multiple dispatch batches. Keys are scoped to
    // senders, including clones running on the same backend.
    for clone in &clones {
        let handoff = post(Kind::Request, &[writer]);
        board
            .publish(&mut state, clone, "handoff", handoff.clone())
            .unwrap();
        let retry = board
            .publish(&mut state, clone, "handoff", handoff)
            .unwrap();
        assert!(retry.duplicate);
        state.advance_generation();
    }
    for _ in 0..8 {
        state.advance_generation();
    }
    assert_eq!(
        state.prune_signals_below(SubstrateState::DEFAULT_PRUNE_THRESHOLD),
        clones.len()
    );
    let inbox = board.drain(writer).unwrap();
    assert_eq!(inbox.len(), clones.len());
    for (msg, clone) in inbox.iter().zip(&clones) {
        assert_eq!(&msg.from, clone);
        let mut ack = post(Kind::Ack, &[clone]);
        ack.reply_to = Some(msg.id.clone());
        board.publish(&mut state, writer, &msg.id, ack).unwrap();
    }
    for clone in &clones {
        let messages = board.drain(clone).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].from, writer);
    }
    assert!(board.drain(planner).unwrap().is_empty());
    assert!(board.drain(writer).unwrap().is_empty());
}
