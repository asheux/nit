//! Phase 2 acceptance — the search loop's stop conditions.
//!
//! Each test drives `Engine::run` over a `LabelKeyedExecutor` fixture against a
//! real `GitWorldStore` and pins one exit of the loop: an early `Solution`, an
//! exhausted `Budget`, and a drained frontier. The last test asserts the invariant
//! a gate exists to enforce — a gate-failed child is recorded in the DAG for
//! provenance but is never admitted to the frontier nor chosen as the best node.

mod common;

use nit_multiway::node::NodeStatus;
use nit_multiway::policy::{Budget, Mood, SearchPolicy};
use nit_multiway::search::StopReason;
use nit_multiway::testing::FakeValuer;

use common::{build_engine, gated, git_present, task, viable, ScratchDir};

fn budget(max_nodes: usize, max_turns: usize) -> Budget {
    Budget {
        max_nodes,
        max_turns,
        max_tokens: None,
    }
}

fn gate_failed_count(engine: &common::FakeEngine) -> usize {
    engine
        .graph
        .iter_nodes()
        .filter(|(_, node)| node.status == NodeStatus::GateFailed)
        .count()
}

#[test]
fn stops_on_solution_when_an_explicit_goal_is_reached() {
    if !git_present() {
        eprintln!("skipping: git not found on PATH");
        return;
    }
    let op = ScratchDir::new("solution_op");
    let wt = ScratchDir::new("solution_wt");
    let children: &[(&str, &[&str])] = &[("", &["win", "ok"])];
    let valuer = FakeValuer::new(viable(0.0, false))
        .with_label("win", viable(0.95, true))
        .with_label("ok", viable(0.50, false));

    let mut engine = build_engine(&op, &wt, "solution", children, valuer);
    let policy = SearchPolicy {
        mood: Mood::Explore,
        k: 2,
        budget: budget(64, 16),
    };
    let root = engine.seed(op.path()).expect("seed");
    let outcome = engine.run(root, &policy, &task()).expect("run");

    assert_eq!(outcome.stop_reason, StopReason::Solution);
    let best = engine
        .graph
        .node(&outcome.best.expect("best"))
        .expect("node")
        .value
        .expect("valued");
    assert!(best.terminal);
    // The accepted terminal is marked `Solution` in the DAG, not merely returned.
    assert!(engine
        .graph
        .iter_nodes()
        .any(|(_, node)| node.status == NodeStatus::Solution));
}

#[test]
fn stops_on_budget_exhausted_when_the_turn_cap_binds() {
    if !git_present() {
        eprintln!("skipping: git not found on PATH");
        return;
    }
    let op = ScratchDir::new("budget_op");
    let wt = ScratchDir::new("budget_wt");
    // An endless plateau: never a goal (no early `Solution`) and
    // never empty (every expansion re-admits a `step`), so only the budget stops it.
    let children: &[(&str, &[&str])] = &[("", &["step", "step"]), ("step", &["step", "step"])];
    let valuer = FakeValuer::new(viable(0.0, false)).with_label("step", viable(0.50, false));

    let mut engine = build_engine(&op, &wt, "budget", children, valuer);
    let policy = SearchPolicy {
        mood: Mood::Exploit,
        k: 2,
        budget: budget(256, 6),
    };
    let root = engine.seed(op.path()).expect("seed");
    let outcome = engine.run(root, &policy, &task()).expect("run");

    assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
    assert!(
        outcome.turns_spent >= policy.budget.max_turns,
        "the turn cap, not the node cap, must bind ({} turns)",
        outcome.turns_spent
    );
}

#[test]
fn stops_on_frontier_empty_when_the_seed_has_no_viable_child() {
    if !git_present() {
        eprintln!("skipping: git not found on PATH");
        return;
    }
    let op = ScratchDir::new("empty_op");
    let wt = ScratchDir::new("empty_wt");
    let children: &[(&str, &[&str])] = &[("", &["bad", "bad"])];
    let valuer = FakeValuer::new(viable(0.0, false)).with_label("bad", gated());

    let mut engine = build_engine(&op, &wt, "empty", children, valuer);
    let policy = SearchPolicy {
        mood: Mood::Explore,
        k: 2,
        budget: budget(64, 16),
    };
    let root = engine.seed(op.path()).expect("seed");
    let outcome = engine.run(root, &policy, &task()).expect("run");

    assert_eq!(outcome.stop_reason, StopReason::FrontierEmpty);
    assert!(outcome.best.is_none(), "no viable node was ever observed");
    assert!(engine.frontier.is_empty());
    // Both gated children are still recorded in the DAG for provenance.
    assert_eq!(gate_failed_count(&engine), 2);
}

#[test]
fn gate_failed_children_are_recorded_but_withheld_from_the_frontier() {
    if !git_present() {
        eprintln!("skipping: git not found on PATH");
        return;
    }
    let op = ScratchDir::new("withheld_op");
    let wt = ScratchDir::new("withheld_wt");
    // The seed yields one viable (`ok`) and one gated (`bad`); expanding `ok` yields
    // two more gated children, so the search drains once the lone viable line ends.
    let children: &[(&str, &[&str])] = &[("", &["ok", "bad"]), ("ok", &["bad", "bad"])];
    let valuer = FakeValuer::new(viable(0.0, false))
        .with_label("ok", viable(0.50, false))
        .with_label("bad", gated());

    let mut engine = build_engine(&op, &wt, "withheld", children, valuer);
    let policy = SearchPolicy {
        mood: Mood::Explore,
        k: 2,
        budget: budget(64, 16),
    };
    let root = engine.seed(op.path()).expect("seed");
    let outcome = engine.run(root, &policy, &task()).expect("run");

    assert_eq!(outcome.stop_reason, StopReason::FrontierEmpty);
    // The best node is the only viable one — a gated child never wins despite being
    // in the DAG.
    let best = engine
        .graph
        .node(&outcome.best.expect("a viable best node"))
        .expect("node")
        .value
        .expect("valued");
    assert!(!best.terminal);
    assert!(!best.gated);
    // Three gate-failed children recorded (one at the seed, two under `ok`), and the
    // frontier is empty — none of them was ever admitted.
    assert_eq!(gate_failed_count(&engine), 3);
    assert!(engine.frontier.is_empty());
}

#[test]
fn equal_gate_verdicts_select_the_same_id_as_the_frontier() {
    if !git_present() {
        return;
    }
    let op = ScratchDir::new("tie_op");
    let wt = ScratchDir::new("tie_wt");
    let children: &[(&str, &[&str])] = &[("", &["one", "two", "three"])];
    let tied = nit_multiway::Value::gate_verdict(false);
    let valuer = FakeValuer::new(tied)
        .with_label("one", tied)
        .with_label("two", tied)
        .with_label("three", tied);
    let mut engine = build_engine(&op, &wt, "tie", children, valuer);
    let policy = SearchPolicy {
        mood: Mood::Explore,
        k: 3,
        budget: budget(64, 3),
    };
    let root = engine.seed(op.path()).unwrap();
    let outcome = engine.run(root, &policy, &task()).unwrap();
    assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
    assert_eq!(engine.frontier.len(), 3);
    assert_eq!(outcome.best.as_ref(), engine.frontier.peek_best());
}

fn assert_lower_priority_goal_wins(mood: Mood) {
    if !git_present() {
        return;
    }
    let op = ScratchDir::new("goal_op");
    let wt = ScratchDir::new("goal_wt");
    let children: &[(&str, &[&str])] = &[("", &["work", "goal"]), ("work", &["bad", "bad"])];
    let valuer = FakeValuer::new(viable(0.0, false))
        .with_label("work", viable(0.95, false))
        .with_label("goal", viable(0.50, true))
        .with_label("bad", gated());
    let mut engine = build_engine(&op, &wt, "goal", children, valuer);
    let policy = SearchPolicy {
        mood,
        k: 2,
        budget: budget(64, 16),
    };
    let root = engine.seed(op.path()).unwrap();
    let mut observed = None;
    let outcome = engine
        .run_observed(root, &policy, &task(), &mut |_, _, snap| {
            observed = Some((snap.best.clone(), snap.best_score));
        })
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Solution);
    let winner = engine.graph.node(outcome.best.as_ref().unwrap()).unwrap();
    assert_eq!(winner.status, NodeStatus::Solution);
    assert_eq!(winner.value, Some(viable(0.50, true)));
    assert_eq!(observed, Some((outcome.best.clone(), 0.50)));
    assert_eq!(outcome.nodes_expanded, 1);
}

#[test]
fn explore_returns_the_accepted_goal_even_with_lower_priority() {
    assert_lower_priority_goal_wins(Mood::Explore);
}

#[test]
fn pruning_cannot_hide_a_lower_priority_goal() {
    assert_lower_priority_goal_wins(Mood::Exploit);
    assert_lower_priority_goal_wins(Mood::Balanced);
}

#[test]
fn a_partial_batch_respects_the_remaining_turn_and_node_budgets() {
    if !git_present() {
        return;
    }
    for (max_nodes, max_turns, expected) in [(64, 3, 3), (4, 16, 3), (1, 8, 0), (64, 0, 0)] {
        let op = ScratchDir::new("limit_op");
        let wt = ScratchDir::new("limit_wt");
        let children: &[(&str, &[&str])] =
            &[("", &["a", "b"]), ("a", &["c", "d"]), ("b", &["e", "f"])];
        let mut valuer = FakeValuer::new(viable(0.0, false));
        for label in ["a", "b", "c", "d", "e", "f"] {
            valuer = valuer.with_label(label, viable(0.5, false));
        }
        let mut engine = build_engine(&op, &wt, "limit", children, valuer);
        let policy = SearchPolicy {
            mood: Mood::Explore,
            k: 2,
            budget: budget(max_nodes, max_turns),
        };
        let root = engine.seed(op.path()).unwrap();
        let outcome = engine.run(root, &policy, &task()).unwrap();
        assert_eq!(outcome.stop_reason, StopReason::BudgetExhausted);
        assert_eq!(outcome.turns_spent, expected, "{:?}", policy.budget);
        assert_eq!(engine.graph.len(), expected + 1);
        assert_eq!(outcome.nodes_expanded, expected.div_ceil(2));
    }
}

#[test]
fn an_unmetered_token_limit_cannot_silently_start_or_resume_work() {
    use nit_multiway::search::EngineError;
    if !git_present() {
        return;
    }
    let op = ScratchDir::new("tokens_op");
    let wt = ScratchDir::new("tokens_wt");
    let children: &[(&str, &[&str])] = &[("", &["a"])];
    let mut engine = build_engine(
        &op,
        &wt,
        "tokens",
        children,
        FakeValuer::new(viable(0.5, false)).with_label("a", viable(0.5, false)),
    );
    let root = engine.seed(op.path()).unwrap();
    let mut policy = SearchPolicy {
        k: 1,
        budget: budget(8, 1),
        ..SearchPolicy::default()
    };
    policy.budget.max_tokens = Some(0);
    assert!(matches!(
        engine.run(root.clone(), &policy, &task()),
        Err(EngineError::TokenMeterUnavailable)
    ));
    assert_eq!(engine.graph.len(), 1);
    policy.budget.max_tokens = None;
    let outcome = engine.run(root.clone(), &policy, &task()).unwrap();
    assert_eq!(outcome.turns_spent, 1);
    policy.budget.max_tokens = Some(500);
    assert!(matches!(
        engine.run_merging_observed(root, &policy, &task(), &mut |_, _, _| panic!(
            "unexpected work"
        )),
        Err(EngineError::TokenMeterUnavailable)
    ));
    assert_eq!(engine.graph.len(), 2);
}
