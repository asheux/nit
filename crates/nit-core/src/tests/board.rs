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
    // Authoring the request does not make dev a recipient of it.
    assert_eq!(
        a.publish(&mut state, "dev", "self-ack", ack.clone()),
        Err(BoardError::InvalidParent)
    );
    assert!(a.drain("dev").unwrap().is_empty());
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
    for i in 0..BASE_INBOX {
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
    assert_eq!(board.drain("test").unwrap().len(), BASE_INBOX);
    assert_eq!(state.signals.len(), BASE_INBOX);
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
    for i in 1..BASE_HISTORY {
        board
            .publish(&mut state, "dev", &i.to_string(), post(Kind::Done, &[]))
            .unwrap();
    }
    // A slow reader must not stall unrelated work. Retain their unread
    // request and its retry key, then retire the oldest consumed post.
    let second = board.history().nth(1).unwrap().id.clone();
    board
        .publish(&mut state, "test", "next", post(Kind::Request, &["dev"]))
        .unwrap();
    assert!(board.get(&second).is_none());
    assert!(!state.signals.contains_key(&second));
    assert_eq!(board.drain("dev").unwrap()[0].key, "next");
    let retry = board
        .publish(&mut state, "dev", "0", post(Kind::Request, &["test"]))
        .unwrap();
    assert!(retry.duplicate);
    assert_eq!(retry.id, first.id);
    let inbox = board.drain("test").unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].id, first.id);
    board
        .publish(&mut state, "dev", "after-read", post(Kind::Done, &[]))
        .unwrap();
    assert_eq!(board.history().count(), BASE_HISTORY);
    assert_eq!(state.signals.len(), BASE_HISTORY + 1);
    assert!(state.signals.contains_key(&keep.id));
    assert!(!state.signals.contains_key(&first.id));
    assert!(board.get(&first.id).is_none());

    // After a substrate restore a pruned ID can belong to another mission.
    // Evicting the retained message must not delete the new signal.
    let next = board.history().next().unwrap().id.clone();
    state.signals.remove(&next);
    state.signal_counter = 3;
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
fn full_history_needs_every_recipient_of_one_post_to_read_before_reuse() {
    const MEMBERS: usize = 512;
    const TEAM_SIZE: usize = 16;
    let roster: Vec<_> = (0..MEMBERS).map(|n| format!("worker-{n}")).collect();
    let mut board = Board::new("mission", roster.iter().map(String::as_str)).unwrap();
    let mut state = SubstrateState::new();
    assert_eq!(MEMBERS * BASE_INBOX, BASE_HISTORY * TEAM_SIZE);
    // 512 mailboxes, 32,768 pending deliveries. Free the second team's
    // mailboxes out of order while every other team is offline.
    for (team, members) in roster.chunks(TEAM_SIZE).enumerate() {
        let to: Vec<_> = members.iter().map(String::as_str).collect();
        for seq in 0..BASE_INBOX {
            board
                .publish(
                    &mut state,
                    &roster[0],
                    &format!("{team}-{seq}"),
                    post(Kind::Request, &to),
                )
                .unwrap();
        }
    }
    let second = &roster[TEAM_SIZE..2 * TEAM_SIZE];
    let next = post(Kind::Done, &[&second[0]]);
    let oldest = board.history().nth(BASE_INBOX).unwrap().id.clone();
    let check_delivery = |team, agent: &String, messages: Vec<Message>| {
        assert_eq!(messages.len(), BASE_INBOX);
        for (seq, message) in messages.into_iter().enumerate() {
            assert_eq!(message.key, format!("{team}-{seq}"));
            assert!(message.post.mentions.contains(agent));
        }
    };
    for (i, agent) in second.iter().enumerate() {
        check_delivery(1, agent, board.drain(agent).unwrap());
        if i + 1 < second.len() {
            assert_eq!(
                board.publish(&mut state, &roster[0], "new", next.clone()),
                Err(BoardError::Full)
            );
            assert_eq!(state.signal_counter, BASE_HISTORY as u64);
            assert!(board.drain(&second[0]).unwrap().is_empty());
        }
    }
    let new = board.publish(&mut state, &roster[0], "new", next).unwrap();
    assert!(!new.duplicate);
    assert_eq!(board.drain(&second[0]).unwrap()[0].id, new.id);
    assert_eq!(board.history().count(), BASE_HISTORY);
    assert_eq!(board.history().next().unwrap().key, "0-0");
    assert_eq!(board.history().next_back().unwrap().key, "new");
    assert!(board.get(&oldest).is_none());
    for (team, members) in roster.chunks(TEAM_SIZE).enumerate() {
        if team != 1 {
            for agent in members {
                check_delivery(team, agent, board.drain(agent).unwrap());
            }
        }
    }
}

#[test]
fn reply_at_capacity_does_not_evict_its_parent_or_alias_a_new_request_after_restore() {
    let mut state = SubstrateState::new();
    let mut board = Board::new("m", ["dev", "test", "peer"]).unwrap();
    let request = post(Kind::Request, &["test"]);
    let first = board
        .publish(&mut state, "dev", "first", request.clone())
        .unwrap();
    board.drain("test").unwrap();
    for i in 1..BASE_HISTORY {
        board
            .publish(&mut state, "dev", &i.to_string(), post(Kind::Done, &[]))
            .unwrap();
    }
    let mut reply = post(Kind::Reply, &["dev", "peer"]);
    reply.reply_to = Some(first.id.clone());
    board
        .publish(&mut state, "test", "reply", reply.clone())
        .unwrap();
    // Both recipients can follow the parent, even across further evictions.
    for agent in ["dev", "peer"] {
        board
            .publish(&mut state, "test", agent, post(Kind::Done, &[]))
            .unwrap();
        let received = board.drain(agent).unwrap().pop().unwrap();
        let parent = board
            .get(received.post.reply_to.as_deref().unwrap())
            .unwrap()
            .key
            .as_str();
        assert_eq!(parent, "first");
    }
    board
        .publish(&mut state, "dev", "later", post(Kind::Done, &[]))
        .unwrap();
    assert!(board.get(&first.id).is_none());

    // Restoring a previous counter must never silently reattach a delayed
    // reply to a new request with the same author and participants.
    state.signal_counter = 0;
    let last = board.publish(&mut state, "dev", "last", request).unwrap();
    assert_ne!(last.id, first.id);
    assert_eq!(
        board.publish(&mut state, "test", "late", reply),
        Err(BoardError::InvalidParent)
    );
}

#[test]
fn eviction_preserves_a_reconciled_signal_even_for_the_same_mission_key() {
    let mut state = SubstrateState::new();
    let mut board = Board::new("m", ["dev"]).unwrap();
    for i in 0..BASE_HISTORY {
        board
            .publish(&mut state, "dev", &i.to_string(), post(Kind::Done, &[]))
            .unwrap();
    }
    let mut branch = SubstrateState::new();
    let mut other = Board::new("m", ["dev"]).unwrap();
    let mut report = post(Kind::Done, &[]);
    report.text = "New result".into();
    let replacement = other.publish(&mut branch, "dev", "0", report).unwrap();
    state = SubstrateState::reconcile(&state, &branch);
    board
        .publish(&mut state, "dev", "new", post(Kind::Done, &[]))
        .unwrap();
    assert!(board.get(&replacement.id).is_none());
    assert_eq!(
        state.signals[&replacement.id].payload["board"]["post"]["text"],
        "New result"
    );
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
    for i in 0..BASE_HISTORY {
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
    assert_eq!(state.signals.len(), BASE_HISTORY);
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

#[test]
fn draining_keys_releases_only_the_selected_recipients_references_in_order() {
    let mut state = SubstrateState::new();
    let mut board = Board::new("m", ["lead", "reader", "peer"]).unwrap();
    assert_eq!(board.drain_keys("absent"), Err(BoardError::UnknownAgent));
    let parent = board
        .publish(
            &mut state,
            "lead",
            "inspect",
            post(Kind::Request, &["reader"]),
        )
        .unwrap();
    assert_eq!(board.drain_keys("reader").unwrap(), ["inspect"]);
    for key in ["urgent", "late"] {
        let mut reply = post(Kind::Reply, &["lead", "peer"]);
        reply.reply_to = Some(parent.id.clone());
        board.publish(&mut state, "reader", key, reply).unwrap();
    }
    assert_eq!(board.drain_keys("lead").unwrap(), ["urgent", "late"]);
    assert!(board.drain("lead").unwrap().is_empty());
    assert!(board.evictable.is_empty());
    assert_eq!(board.drain("peer").unwrap().len(), 2);
    assert_eq!(board.evictable.len(), 3);
}

#[test]
fn thousands_of_workers_can_reply_before_the_lead_reads_the_first_result() {
    let workers: Vec<_> = (0..4096).map(|i| format!("worker-{i}")).collect();
    let roster = std::iter::once("lead").chain(workers.iter().map(String::as_str));
    let mut board = Board::new("large", roster).unwrap();
    let mut state = SubstrateState::new();
    for worker in &workers {
        board
            .publish(&mut state, "lead", worker, post(Kind::Request, &[worker]))
            .unwrap();
    }
    for worker in workers.iter().rev() {
        let request = board.drain(worker).unwrap().pop().unwrap();
        assert_eq!(&request.key, worker);
        let mut reply = post(Kind::Reply, &["lead"]);
        reply.reply_to = Some(request.id);
        board
            .publish(&mut state, worker, "result", reply.clone())
            .unwrap();
        assert!(
            board
                .publish(&mut state, worker, "result", reply)
                .unwrap()
                .duplicate
        );
    }
    let results = board.drain("lead").unwrap();
    assert_eq!(results.len(), workers.len());
    for (result, worker) in results.iter().zip(workers.iter().rev()) {
        assert_eq!(&result.from, worker);
        let parent = board.get(result.post.reply_to.as_deref().unwrap()).unwrap();
        assert_eq!(&parent.key, worker);
    }
    assert!(board.drain("lead").unwrap().is_empty());
}

#[test]
fn one_post_can_reach_the_whole_roster_once() {
    let workers: Vec<_> = (0..4096).map(|i| format!("worker-{i}")).collect();
    let mut targets: Vec<_> = workers.iter().map(String::as_str).collect();
    let mut board = Board::new(
        "broad",
        std::iter::once("lead").chain(targets.iter().copied()),
    )
    .unwrap();
    let mut state = SubstrateState::new();
    targets.push("@worker-0");
    let request = board
        .publish(&mut state, "lead", "ready", post(Kind::Request, &targets))
        .unwrap();
    for worker in workers.iter().rev() {
        assert_eq!(board.drain_keys(worker).unwrap(), ["ready"]);
        let mut reply = post(Kind::Reply, &["lead"]);
        reply.reply_to = Some(request.id.clone());
        board.publish(&mut state, worker, "ok", reply).unwrap();
    }
    assert_eq!(board.drain_keys("lead").unwrap().len(), workers.len());
    assert_eq!(board.evictable.len(), workers.len() + 1);
}

#[test]
fn broad_delivery_shares_one_message_with_history_and_every_reader() {
    let workers: Vec<_> = (0..4096).map(|i| format!("worker-{i}")).collect();
    let targets: Vec<_> = workers.iter().map(String::as_str).collect();
    let mut board = Board::new("shared", targets.iter().copied()).unwrap();
    let mut state = SubstrateState::new();
    let receipt = board
        .publish(
            &mut state,
            targets[0],
            "ready",
            post(Kind::Request, &targets),
        )
        .unwrap();
    let shared = board.drain_shared(targets[0]).unwrap().pop().unwrap();
    assert!(std::ptr::eq(
        shared.as_ref(),
        board.get(&receipt.id).unwrap()
    ));
    for worker in &targets[1..] {
        let messages = board.drain_shared(worker).unwrap();
        assert_eq!(messages.len(), 1);
        assert!(Arc::ptr_eq(&shared, &messages[0]));
    }
    assert_eq!(board.evictable.len(), 1);
}

#[test]
fn shared_readers_keep_the_post_without_pinning_its_key_or_history() {
    let mut board = Board::new("m", ["dev", "reader"]).unwrap();
    let mut state = SubstrateState::new();
    let post_to_reader = post(Kind::Request, &["reader"]);
    let first = board
        .publish(&mut state, "dev", "ask", post_to_reader.clone())
        .unwrap();
    let shared = board.drain_shared("reader").unwrap().pop().unwrap();
    for i in 0..BASE_HISTORY {
        board
            .publish(&mut state, "dev", &i.to_string(), post(Kind::Done, &[]))
            .unwrap();
    }
    assert_eq!(shared.id, first.id);
    assert_eq!(shared.post, post_to_reader);
    assert!(board.get(&first.id).is_none());
    assert!(!state.signals.contains_key(&first.id));
    let again = board
        .publish(&mut state, "dev", "ask", post_to_reader)
        .unwrap();
    assert!(!again.duplicate);
    assert_ne!(again.id, shared.id);
}
