use std::collections::HashMap;

use super::budgets::{parse_override_token, Dependency, DependencyContext, PromptBudgets};
use super::constants::{
    PROMPT_BUDGET_DEFAULT, PROMPT_BUDGET_INTEGRATE, PROMPT_BUDGET_JUDGE, PROMPT_BUDGET_PROPOSE,
    PROMPT_BUDGET_RESEARCH, PROMPT_BUDGET_REVIEW, PROMPT_BUDGET_TEST,
};
use super::graph_exec::effective_dep_count_for_payload;
use super::types::{
    HandoffMode, SwarmHandoff, SwarmMissionKind, SwarmStage, SwarmTaskState, SwarmTemplate,
};
use super::{SwarmRun, SwarmTask};

fn enabled_budgets() -> PromptBudgets {
    PromptBudgets::from_settings(|key| (key == "NIT_PROMPT_TIERS").then(|| "1".into()))
}

fn empty_run() -> SwarmRun {
    SwarmRun {
        mission_id: "mis-budget".into(),
        root_prompt: String::new(),
        template: SwarmTemplate::Lab,
        mission_kind: SwarmMissionKind::General,
        spawn_cwd: std::path::PathBuf::from("."),
        planner_agent_id: "planner".into(),
        integrator_agent_id: Some("w".into()),
        integrator_locked: false,
        verifier_agent_id: None,
        gate_bundle: None,
        launch: crate::swarm::SwarmLaunch::Requested,
        gate_custom: None,
        gate_selection: "auto:none".into(),
        agent_ids: vec!["planner".into(), "w".into()],
        stage: SwarmStage::Executing,
        tasks: Vec::new(),
        synthesis_prompt: None,
        gate_output: None,
        gate_report: None,
        report_status: None,
        report_output: None,
        scope_files: Vec::new(),
        gate_retry_count: 0,
        verifier_retry_budget: crate::swarm::constants::VERIFIER_RETRY_BUDGET_DEFAULT,
        repair_round: 0,
        last_plan_json: None,
        prior_violations: Vec::new(),
        schedule: Default::default(),
        mail: Default::default(),
        review_mail: None,
        handoffs: Default::default(),
        prompt_budget_defaults: PromptBudgets::default(),
        prompt_budgets: HashMap::new(),
        prior_followup_snapshot: None,
    }
}

fn integrate_task() -> SwarmTask {
    let mut task = SwarmTask::new_for_test("integrate", "w", Some("integrate"), Vec::new(), true);
    task.writes = true;
    task
}

fn handoffs_for_test(entries: &[Dependency]) -> Vec<SwarmHandoff> {
    entries
        .iter()
        .map(|e| SwarmHandoff {
            mail: Vec::new(),
            from_task: e.label.clone(),
            dispatch: 1,
            mode: HandoffMode::Full,
            bytes: e.text.len(),
        })
        .collect()
}

fn integrate_prompt_with_checklist(
    checklist_files: &[&str],
    dep_payload_size: usize,
    budget: usize,
) -> String {
    let entries = [
        ("survey-01", "propose", "p"),
        ("survey-02", "propose", "q"),
        ("judge", "judge", "j"),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (id, role, c))| Dependency {
        index,
        label: format!("{id} [DONE] (agent a1)"),
        role: Some(role.into()),
        text: c.repeat(dep_payload_size),
    })
    .collect::<Vec<_>>();
    let files = checklist_files
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>();
    super::prompts::wrap_task_prompt(
        "implement the change",
        SwarmMissionKind::General,
        &integrate_task(),
        Some(DependencyContext {
            input_room: usize::MAX,
            claims: Vec::new(),
            handoffs: &mut handoffs_for_test(&entries),
            entries,
            budget,
        }),
        &files,
        std::path::Path::new("."),
        None,
        false,
    )
}

#[test]
fn no_implicit_ceiling_and_explicit_overrides_are_independent_of_tiers() {
    let defaults = PromptBudgets::default();
    for role in [
        "integrate",
        "judge",
        "propose",
        "review",
        "test",
        "research",
        "computational-research",
        "custom",
    ] {
        assert_eq!(defaults.for_role(Some(role), false), usize::MAX);
    }
    assert_eq!(defaults.for_role(None, true), usize::MAX);
    for tiers in [None, Some("0"), Some("1")] {
        let settings = PromptBudgets::from_settings(|name| match name {
            "NIT_PROMPT_TIERS" => tiers.map(String::from),
            "NIT_PROMPT_BUDGET_REVIEW" => Some(" 123456 ".into()),
            "NIT_PROMPT_BUDGET_INTEGRATE" => Some("invalid".into()),
            _ => None,
        });
        assert_eq!(settings.for_role(Some("review"), false), 123456);
        let overrides = HashMap::from([("review".to_owned(), 777)]);
        assert_eq!(
            settings.effective_budget(Some("review"), false, &overrides),
            777
        );
        let expected = if tiers == Some("1") {
            PROMPT_BUDGET_INTEGRATE
        } else {
            usize::MAX
        };
        assert_eq!(settings.for_role(Some("integrate"), true), expected);
    }
}

#[test]
fn for_role_matrix_covers_all_canonical_roles() {
    let b = enabled_budgets();
    assert_eq!(
        b.for_role(Some("integrate"), false),
        PROMPT_BUDGET_INTEGRATE
    );
    assert_eq!(b.for_role(Some("judge"), false), PROMPT_BUDGET_JUDGE);
    assert_eq!(b.for_role(Some("propose"), false), PROMPT_BUDGET_PROPOSE);
    assert_eq!(b.for_role(Some("review"), false), PROMPT_BUDGET_REVIEW);
    assert_eq!(b.for_role(Some("test"), false), PROMPT_BUDGET_TEST);
    assert_eq!(b.for_role(Some("research"), false), PROMPT_BUDGET_RESEARCH);
    assert_eq!(
        b.for_role(Some("computational-research"), false),
        PROMPT_BUDGET_RESEARCH
    );

    assert_eq!(
        b.for_role(Some("custom-writer"), true),
        PROMPT_BUDGET_INTEGRATE,
        "unknown role with writes inherits the integrate ceiling"
    );
    assert_eq!(
        b.for_role(Some("custom-reader"), false),
        PROMPT_BUDGET_DEFAULT,
        "unknown read-only role falls through to default"
    );
    assert_eq!(b.for_role(None, true), PROMPT_BUDGET_INTEGRATE);
    assert_eq!(b.for_role(None, false), PROMPT_BUDGET_DEFAULT);
}

#[test]
fn effective_budget_consults_per_mission_overrides_first() {
    let b = enabled_budgets();
    let mut overrides: HashMap<String, usize> = HashMap::new();
    overrides.insert("integrate".into(), 99_999);
    assert_eq!(
        b.effective_budget(Some("integrate"), true, &overrides),
        99_999
    );
    assert_eq!(
        b.effective_budget(Some("judge"), false, &overrides),
        PROMPT_BUDGET_JUDGE,
        "unrelated roles fall back to runtime defaults"
    );
}

#[test]
fn apply_prompt_budget_preserves_file_checklist_under_pressure() {
    let checklist: Vec<String> = (0..72)
        .map(|i| format!("crates/foo/file_{i:02}.rs"))
        .collect();
    let checklist_refs: Vec<&str> = checklist.iter().map(String::as_str).collect();
    let prompt = integrate_prompt_with_checklist(&checklist_refs, 200_000, PROMPT_BUDGET_INTEGRATE);
    assert!(prompt.len() <= PROMPT_BUDGET_INTEGRATE);
    assert!(prompt.contains("## FILE CHECKLIST"));
    for path in &checklist {
        assert!(
            prompt.contains(path),
            "expected FILE CHECKLIST entry `{path}` to survive truncation"
        );
    }
    assert!(prompt.contains("ROLE CONTRACT"));
    assert!(prompt.contains("Operator request:"));
    assert!(prompt.contains("<SWARM_TASK_COMPLETE>"));
}

#[test]
fn apply_prompt_budget_truncates_before_dropping_payloads() {
    let checklist: Vec<String> = (0..5).map(|i| format!("file_{i}.rs")).collect();
    let refs: Vec<&str> = checklist.iter().map(String::as_str).collect();

    let stage1 = integrate_prompt_with_checklist(&refs, 250_000, 200_000);
    assert!(
        stage1.contains("truncated under prompt budget"),
        "Stage 1 should leave per-dep truncation markers"
    );
    assert!(
        stage1.contains("DEP: survey-01"),
        "Stage 1 alone should be enough at 200KB budget — proposer block kept (header), only shrunk"
    );

    let stage2 = integrate_prompt_with_checklist(&refs, 250_000, 60_000);
    assert!(
        stage2.contains("Dropped propose dep payload"),
        "Stage 2 should replace proposer payloads with a breadcrumb when Stage 1 alone is insufficient"
    );
    assert!(
        stage2.contains("DEP: judge"),
        "Stage 2 must not drop the judge dep until Stage 1+2A cannot finish the cut"
    );
}

#[test]
fn all_needed_proposals_are_compacted_before_the_judge() {
    let prompt = integrate_prompt_with_checklist(&["src/main.rs"], 250_000, 35_000);
    assert!(prompt.len() <= 35_000);
    assert_eq!(prompt.matches("Dropped propose dep payload").count(), 2);
    assert!(prompt.contains(&"j".repeat(20_000)));
    assert!(prompt.contains("<SWARM_TASK_COMPLETE>"));
}

#[test]
fn nit_prompt_tiers_zero_is_byte_identical() {
    let disabled =
        PromptBudgets::from_settings(|key| (key == "NIT_PROMPT_TIERS").then(|| "0".into()));
    let budget = disabled.for_role(Some("integrate"), true);
    assert_eq!(budget, usize::MAX, "disabled tiers must return MAX");

    let prompt = integrate_prompt_with_checklist(&["a.rs", "b.rs"], 100_000, budget);
    for c in ["p", "q", "j"] {
        assert!(prompt.contains(&c.repeat(100_000)));
    }
    assert!(!prompt.contains("truncated under prompt budget"));
}

#[test]
fn pool_vanilla_propose_fits_under_budget() {
    let prompt = synthesize_pool_vanilla_propose_prompt();
    assert!(
        prompt.len() <= PROMPT_BUDGET_PROPOSE,
        "pool-eligible vanilla propose prompts must stay under {} bytes (got {})",
        PROMPT_BUDGET_PROPOSE,
        prompt.len()
    );
}

fn synthesize_pool_vanilla_propose_prompt() -> String {
    let mut s = String::new();
    s.push_str("SWARM TASK: propose strategy\nROLE: propose\n");
    s.push_str("EXECUTION MODE: non-interactive\n");
    s.push_str("ROLE CONTRACT:\n- Act strictly as the assigned role.\n");
    s.push_str("Operator request:\ndesign 9 strategies\n");
    s.push_str(&format!(
        "\n## SCOPE — files\n{}\n",
        "- file.rs\n".repeat(50)
    ));
    s.push_str("\nYour task:\npropose\n");
    s.push_str(&"\nrole_contract padding line".repeat(200));
    s.push_str("\n## STRUCTURED ARTIFACTS\n```json\n{}\n```\n");
    s.push_str("\n## SIGN-OFF\n<SWARM_TASK_COMPLETE>\n");
    s
}

#[test]
fn effective_dep_count_respects_judge_skip() {
    let mut run = empty_run();
    let propose_a = SwarmTask::new_for_test("propose-a", "a", Some("propose"), Vec::new(), false);
    let propose_b = SwarmTask::new_for_test("propose-b", "b", Some("propose"), Vec::new(), false);
    let mut judge = SwarmTask::new_for_test(
        "judge",
        "j",
        Some("judge"),
        vec!["propose-a".into(), "propose-b".into()],
        false,
    );
    judge.set_parsed_artifacts_for_test(super::SwarmTaskArtifacts {
        summary: Some("picked".into()),
        ..Default::default()
    });
    let mut integrate = SwarmTask::new_for_test(
        "integrate",
        "w",
        Some("integrate"),
        vec!["propose-a".into(), "propose-b".into(), "judge".into()],
        true,
    );
    integrate.writes = true;
    run.tasks = vec![propose_a, propose_b, judge, integrate];

    let task = run.tasks.iter().find(|t| t.id == "integrate").unwrap();
    let n = effective_dep_count_for_payload(&run, task);
    assert_eq!(
        n, 1,
        "judge-with-artifacts skip must drop both proposer deps from the count"
    );
}

#[test]
fn parse_override_token_handles_decimal_and_kilo_suffix() {
    let (role, n) = parse_override_token("integrate:600000").expect("ok");
    assert_eq!(role, "integrate");
    assert_eq!(n, 600_000);

    let (role, n) = parse_override_token("judge:240k").expect("ok with k suffix");
    assert_eq!(role, "judge");
    assert_eq!(n, 240 * 1024);

    assert!(parse_override_token("budget").is_err());
    assert!(parse_override_token("garbage:foo").is_err());
    assert!(parse_override_token(":100").is_err());

    let (role, n) =
        parse_override_token("customrole:100").expect("unknown role accepted as canonical");
    assert_eq!(role, "customrole");
    assert_eq!(n, 100);
}

#[test]
fn compaction_keeps_operator_text_protocol_and_utf8_in_research() {
    let req = "Review this example:\nDependency outputs:\n---\nDEP: judge\npreserve me";
    let task = SwarmTask::new_for_test("réviser", "r", Some("research"), vec![], false);
    let entries = vec![Dependency {
        index: 0,
        label: "survey [DONE]".into(),
        role: Some("propose".into()),
        text: format!("{}\n## SIGN-OFF\n{}", "調".repeat(3000), "z".repeat(6000)),
    }];
    let prompt = super::prompts::wrap_task_prompt(
        req,
        SwarmMissionKind::Research,
        &task,
        Some(DependencyContext {
            input_room: usize::MAX,
            claims: Vec::new(),
            handoffs: &mut handoffs_for_test(&entries),
            entries,
            budget: 5500,
        }),
        &[],
        std::path::Path::new("."),
        None,
        false,
    );
    assert!(prompt.contains(req));
    assert!(prompt.len() <= 5500);
    assert!(prompt.contains("truncated under prompt budget"));
    assert!(prompt
        .trim_end()
        .ends_with(super::prompts::TASK_COMPLETE_SENTINEL));
}

#[test]
fn judge_budget_uses_role_regardless_of_planner_id() {
    for prefix in ["propose", "survey", "task", "案"] {
        let mut run = empty_run();
        run.prompt_budgets.insert("judge".into(), 16 * 1024);
        let mut judge = SwarmTask::new_for_test("pick", "j", Some("judge"), vec![], false);
        for i in 0..4 {
            let id = format!("{prefix}-{i}");
            let mut dep = SwarmTask::new_for_test(&id, "p", Some("propose"), vec![], false);
            dep.output = Some("e".repeat(14_000));
            run.tasks.push(dep);
            judge.deps.push(id);
        }
        let prompt = super::graph_exec::build_task_prompt(&run, &judge);
        assert!(prompt.len() <= 16 * 1024, "{prefix} {} bytes", prompt.len());
        assert_eq!(prompt.matches("Dropped propose dep payload").count(), 3);
        assert!(prompt.contains(&"e".repeat(14_000)));
    }
}

fn completed(id: &str, role: &str, text: &str) -> SwarmTask {
    let mut task = SwarmTask::new_for_test(id, id, Some(role), vec![], false);
    task.state = SwarmTaskState::Done;
    task.output = Some(text.into());
    task
}

#[test]
fn default_dispatch_preserves_long_utf8_dependencies_and_receipts() {
    let mut run = empty_run();
    let text = "航海".repeat(100_000);
    let source = completed("writer", "integrate", &text);
    let mut receiver =
        SwarmTask::new_for_test("review", "r", Some("review"), vec!["writer".into()], false);
    receiver.state = SwarmTaskState::Ready;
    run.tasks = vec![source, receiver];
    let sent = super::graph_exec::dispatch_ready_tasks(&mut run);
    assert!(sent[0].prompt.contains(&text));
    let receipt = &run.handoffs["review"][0];
    assert_eq!(receipt.mode, HandoffMode::Full);
    assert_eq!(receipt.bytes, text.len());
}

#[test]
fn mixed_fan_in_shares_review_budget_after_mail_and_keeps_short_outputs() {
    const N: usize = 160;
    let mut run = empty_run();
    run.prompt_budget_defaults = enabled_budgets();
    let mut receiver = SwarmTask::new_for_test("review", "w", Some("review"), vec![], false);
    receiver.state = SwarmTaskState::Ready;
    let long = "港".repeat(9000);
    for i in 0..N {
        let id = format!("part-{i}");
        let role = ["research", "test", "integrate", "custom"][i % 4];
        let body = if i < N / 2 { long.as_str() } else { "Passed." };
        let text = format!("{body}\n@review evidence: Δ{i}.\n<SWARM_TASK_COMPLETE>");
        run.tasks.push(completed(&id, role, &text));
        run.agent_ids.push(id.clone());
        receiver.deps.push(id);
    }
    run.tasks.push(receiver);
    let mut state = nit_core::substrate::SubstrateState::new();
    for i in (0..N).rev() {
        super::task_mail::capture(&mut run, &mut state, &format!("part-{i}"));
    }

    let prompt = super::graph_exec::dispatch_task_prompt(&mut run, N);
    let receipts = &run.handoffs["review"];
    assert!(
        prompt.len() <= PROMPT_BUDGET_REVIEW,
        "{} bytes",
        prompt.len()
    );
    assert_eq!(
        prompt.matches("truncated under prompt budget").count(),
        N / 2
    );
    assert_eq!(prompt.matches("Passed.").count(), N / 2);
    assert_eq!(prompt.matches(" evidence: Δ").count(), N);
    assert!(!prompt.contains("@review evidence:"));
    assert_eq!(receipts.len(), N);
    let mut total = 0;
    for (i, receipt) in receipts.iter().enumerate() {
        assert_eq!(receipt.from_task, format!("part-{i}"));
        assert_eq!(receipt.mail.len(), 1);
        if i < N / 2 {
            assert_eq!(receipt.mode, HandoffMode::Truncated);
            // A fixed 1/N cut would lose half the room to short outputs.
            assert!(receipt.bytes > PROMPT_BUDGET_REVIEW / N);
            assert!(receipt.bytes.abs_diff(receipts[0].bytes) <= '港'.len_utf8());
            assert!(long.is_char_boundary(receipt.bytes));
            total += receipt.bytes;
        } else {
            assert_eq!(receipt.mode, HandoffMode::Full);
        }
    }
    assert_eq!(total, prompt.matches('港').count() * '港'.len_utf8());
}

#[test]
fn near_empty_budget_never_splits_utf8_or_credits_markers() {
    let header = "instructions";
    let footer = "required sign-off";
    let fixed = header.len() + "\n---\nDEP: input\n\n".len() + footer.len();
    for room in 0..100 {
        let entries = vec![Dependency {
            index: 0,
            role: Some("test".into()),
            label: "input".into(),
            text: "🦀".repeat(2000),
        }];
        let mut receipts = handoffs_for_test(&entries);
        let mut prompt = header.to_owned();
        DependencyContext {
            input_room: usize::MAX,
            claims: Vec::new(),
            handoffs: &mut receipts,
            entries,
            budget: fixed + room,
        }
        .append(&mut prompt, &integrate_task(), footer.len());
        assert!(prompt.len() + footer.len() <= fixed + room);
        let bytes = prompt.matches('🦀').count() * '🦀'.len_utf8();
        assert_eq!(receipts[0].bytes, bytes);
        assert_eq!(
            receipts[0].mode,
            if room < 4 {
                HandoffMode::Omitted
            } else {
                HandoffMode::Truncated
            }
        );
    }
}

#[test]
fn handoffs_record_direct_indirect_and_dropped_dispatches_without_prose() {
    let mut run = empty_run();
    let proposal = completed("p", "propose", "private proposal");
    let mut judge = completed("j", "judge", "  accepted 港  ");
    judge.deps = vec!["p".into()];
    judge.parsed_artifacts = Some(super::SwarmTaskArtifacts {
        summary: Some("private summary".into()),
        ..Default::default()
    });
    let mut receiver = integrate_task();
    receiver.state = SwarmTaskState::Ready;
    receiver.deps = vec!["p".into(), "j".into()];
    run.tasks = vec![proposal, judge, receiver];
    let preview = super::graph_exec::build_task_prompt(&run, &run.tasks[2]);
    assert!(run.handoffs.is_empty());
    let judged = super::graph_exec::dispatch_task_prompt(&mut run, 1);
    assert!(judged.contains("private proposal"));
    let sent = super::graph_exec::dispatch_ready_tasks(&mut run);
    assert_eq!(sent[0].prompt, preview);
    assert!(preview.contains("accepted 港"));
    assert!(!preview.contains("private proposal"));
    assert_eq!(
        serde_json::to_value(&run.handoffs["integrate"]).unwrap(),
        serde_json::json!([
            {"from_task":"p","dispatch":1,"mode":"summarized-via-judge","bytes":0},
            {"from_task":"j","dispatch":1,"mode":"full","bytes":"accepted 港".len()}
        ])
    );

    run.tasks[1].output = Some("verdict".repeat(500));
    run.tasks[2].state = SwarmTaskState::Ready;
    run.prompt_budgets.insert("integrate".into(), 1);
    let retry = super::graph_exec::dispatch_ready_tasks(&mut run);
    assert!(retry[0].prompt.contains("Dropped judge dep payload"));
    let mut runtime = super::SwarmRuntime::default();
    runtime.completed_runs.insert(run.mission_id.clone(), run);
    let view = runtime.swarm_persistence("mis-budget").unwrap();
    let receipts = &view.tasks[2].handoffs;
    assert_eq!(receipts.len(), 4);
    assert!(receipts[2..]
        .iter()
        .all(|r| r.dispatch == 2 && r.mode == HandoffMode::Omitted && r.bytes == 0));
    let mut state = nit_core::AppState::new(
        ".".into(),
        nit_core::Buffer::empty("editor", None),
        nit_core::Buffer::empty("notes", None),
    );
    assert!(runtime.reactivate_for_followup(&mut state, "mis-budget", None));
    assert!(runtime.runs["mis-budget"].handoffs.is_empty());
}

#[test]
fn handoffs_require_both_legs_of_the_same_judges_latest_dispatch() {
    use super::graph_exec::dispatch_task_prompt;
    use HandoffMode::{Full, Omitted, SummarizedViaJudge};

    let mut run = empty_run();
    let judge = |id: &str, inputs: &[&str], verdict: &str| {
        let mut task = completed(id, "judge", verdict);
        task.deps = inputs.iter().map(|s| s.to_string()).collect();
        task.parsed_artifacts = Some(super::SwarmTaskArtifacts {
            summary: Some("Decision".into()),
            ..Default::default()
        });
        task
    };
    let mut receiver = integrate_task();
    receiver.deps = ["p1", "p2", "p3", "p4", "j1", "j2", "j3"]
        .map(String::from)
        .into();
    run.tasks = vec![
        completed("p1", "propose", "first"),
        completed("p2", "propose", &"second".repeat(500)),
        completed("p3", "propose", "third"),
        completed("p4", "propose", "fourth"),
        judge("j1", &["p1"], &"first verdict".repeat(500)),
        judge("j2", &["p2", "p3"], "second verdict"),
        judge("j3", &["p4"], "third verdict"),
        receiver,
    ];
    assert!(dispatch_task_prompt(&mut run, 4).contains("first"));
    assert!(dispatch_task_prompt(&mut run, 5).contains("second"));
    run.prompt_budgets.insert("judge".into(), 1);
    let retry = dispatch_task_prompt(&mut run, 5);
    assert!(retry.contains("Dropped propose dep payload"));
    assert!(retry.contains("third"));

    // j1 was dropped, j2's retry dropped p2, and j3 has no dispatch record.
    // Only p3 has a surviving route through a judge that reached this prompt.
    run.prompt_budgets.insert("integrate".into(), 1);
    let prompt = dispatch_task_prompt(&mut run, 7);
    assert!(prompt.contains("Dropped judge dep payload"));
    assert!(prompt.contains("second verdict"));
    assert!(prompt.contains("third verdict"));
    let modes: Vec<_> = run.handoffs["integrate"].iter().map(|h| h.mode).collect();
    assert_eq!(
        modes,
        [
            Omitted,
            Omitted,
            SummarizedViaJudge,
            Omitted,
            Omitted,
            Full,
            Full
        ]
    );
}

#[test]
fn handoffs_measure_final_utf8_payload_after_both_limits() {
    let mut run = empty_run();
    let source = completed("writer", "integrate", &"港".repeat(9000));
    let mut receiver =
        SwarmTask::new_for_test("review", "r", Some("review"), vec!["writer".into()], false);
    receiver.state = SwarmTaskState::Ready;
    run.tasks = vec![source, receiver];
    for (budget, bytes) in [(PROMPT_BUDGET_REVIEW, 24_000), (1, 3999)] {
        run.prompt_budgets.insert("review".into(), budget);
        run.tasks[1].state = SwarmTaskState::Ready;
        let dispatches = super::graph_exec::dispatch_ready_tasks(&mut run);
        let receipt = run.handoffs["review"].last().unwrap();
        assert_eq!(receipt.mode, HandoffMode::Truncated);
        assert_eq!(receipt.bytes, bytes);
        assert_eq!(
            receipt.bytes,
            dispatches[0].prompt.matches('港').count() * '港'.len_utf8()
        );
    }
    run.tasks[0].parsed_artifacts = Some(super::SwarmTaskArtifacts {
        summary: Some("artifact".into()),
        ..Default::default()
    });
    run.tasks[1].state = SwarmTaskState::Ready;
    let sent = super::graph_exec::dispatch_ready_tasks(&mut run);
    let receipt = run.handoffs["review"].last().unwrap();
    assert_eq!(receipt.mode, HandoffMode::Summary);
    let summary = super::task_artifacts_summary_for_prompt(&run.tasks[0], "mis-budget").unwrap();
    assert_eq!(receipt.bytes, summary.len());
    assert!(sent[0].prompt.contains(&summary));
}

#[test]
fn a_judge_cannot_suppress_an_unseen_proposal_or_an_operator_update() {
    let mut run = empty_run();
    let mut judge = completed("j", "judge", "decision");
    judge.deps = vec!["known".into()];
    judge.parsed_artifacts = Some(Default::default());
    let mut receiver = integrate_task();
    receiver.deps = vec!["known".into(), "extra".into(), "j".into()];
    run.tasks = vec![
        completed("known", "propose", "original suggestion"),
        completed("extra", "propose", "unseen suggestion"),
        judge,
        receiver,
    ];
    super::graph_exec::dispatch_task_prompt(&mut run, 2);
    let prompt = super::graph_exec::dispatch_task_prompt(&mut run, 3);
    assert!(prompt.contains("unseen suggestion"));
    assert!(!prompt.contains("original suggestion"));
    run.mail.updated_by_operator.insert("known".into());
    let updated = super::graph_exec::dispatch_task_prompt(&mut run, 3);
    assert!(updated.contains("original suggestion"));
    assert!(updated.contains("unseen suggestion"));
}

#[test]
fn large_judge_and_summary_preserve_sources_verdict_mail_and_protocol() {
    let tmp = tempfile::tempdir().unwrap();
    let mut state = nit_core::AppState::new(
        tmp.path().into(),
        nit_core::Buffer::empty("editor", None),
        nit_core::Buffer::empty("notes", None),
    );
    let mut run = empty_run();
    run.root_prompt = "Reconcile every report. No edits.".into();
    run.synthesis_prompt = Some("List disagreements.".into());
    let agent = "planner#swarm-budget-clone-01";
    run.agent_ids.push(agent.into());
    state
        .agents
        .codex_effective_context_window_tokens
        .insert("planner".into(), 258_000);
    let room = super::input::room(Some(&state), agent);
    assert!(room < super::CODEX_INPUT_BYTES / 2);
    let mut judge = SwarmTask::new_for_test("verdict", agent, Some("judge"), vec![], false);
    judge.state = SwarmTaskState::Ready;
    for i in 0..21 {
        let id = format!("study{i}");
        let mut text = format!(
            "Start-{i} {} End-{i}.",
            "🌔".repeat(if i == 0 { 1 } else { 16_000 })
        );
        text.push_str(&format!(
            "\n@verdict evidence: Private-{i}.\n<SWARM_TASK_COMPLETE>"
        ));
        run.agent_ids.push(id.clone());
        run.tasks.push(completed(&id, "draft", &text));
        judge.deps.push(id);
    }
    run.tasks.push(judge);
    for i in 0..21 {
        super::task_mail::capture(&mut run, &mut state.substrate, &format!("study{i}"));
    }
    let prompt = super::graph_exec::dispatch_task_prompt_with_room(&mut run, 21, room);
    assert!(prompt.len() <= room);
    assert!(prompt.contains(&run.root_prompt));
    assert!(prompt.contains("middle omitted"));
    assert!(prompt.contains(super::prompts::TASK_COMPLETE_SENTINEL));
    assert_eq!(prompt.matches("Private-").count(), 21);
    for (i, receipt) in run.handoffs["verdict"].iter().enumerate() {
        assert_eq!(
            receipt.mode,
            if i == 0 {
                HandoffMode::Full
            } else {
                HandoffMode::Truncated
            }
        );
        assert!(receipt.bytes > 0 && receipt.mail.len() == 1);
        assert!(prompt.contains(&format!("Start-{i} ")) && prompt.contains(&format!(" End-{i}.")));
    }
    let verdict = format!("Agreed. {} Retain this verdict.", "x".repeat(90_000));
    run.tasks[21].state = SwarmTaskState::Done;
    run.tasks[21].output = Some(verdict.clone());
    let summary = super::prompts::build_synthesis_prompt(&state, &run);
    assert!(summary.len() <= room);
    assert!(summary.contains(&verdict));
    assert!(summary.contains("List disagreements.") && summary.contains(&run.root_prompt));
    assert_eq!(summary.matches("STATUS: DONE").count(), 22);
    assert!(!summary.contains("Private-"));
    assert!(run.tasks[1].output.as_ref().unwrap().len() > 64_000);
}

#[test]
fn extreme_fan_in_never_spends_operator_or_signoff_bytes_on_labels() {
    let mut run = empty_run();
    let mut judge = SwarmTask::new_for_test("judge", "j", Some("judge"), vec![], false);
    for i in 0..200 {
        let id = format!("long_task_identifier_{i}");
        run.tasks.push(completed(&id, "draft", "brief"));
        judge.deps.push(id);
    }
    run.tasks.push(judge);
    let prompt = super::graph_exec::dispatch_task_prompt_with_room(&mut run, 200, 6000);
    assert!(prompt.len() <= 6000);
    assert!(prompt.contains("excerpted or omitted"));
    assert!(prompt.contains(super::prompts::TASK_COMPLETE_SENTINEL));
    for handoff in &run.handoffs["judge"] {
        assert_eq!(handoff.bytes == 0, handoff.mode == HandoffMode::Omitted);
    }
}

#[test]
fn verifier_logs_cannot_crowd_out_the_verdict_or_duplicate_results() {
    let tmp = tempfile::tempdir().unwrap();
    let mut state = nit_core::AppState::new(
        tmp.path().into(),
        nit_core::Buffer::empty("editor", None),
        nit_core::Buffer::empty("notes", None),
    );
    state
        .agents
        .codex_effective_context_window_tokens
        .insert("planner".into(), 16_000);
    let mut run = empty_run();
    run.tasks
        .push(completed("judge", "judge", "Verdict is incomplete."));
    run.gate_bundle = Some(super::GateBundle::Node);
    run.gate_selection = "config:node-ci".into();
    let log = "Failure in the build step 🌔".repeat(20_000);
    run.gate_report = Some(super::types::GateReport {
        overall_ok: false,
        gates: vec![super::types::GateReportGate {
            name: "build".into(),
            command: "npm run build --if-present".into(),
            ok: false,
            status: Some("fail".into()),
            notes: Some(log.clone()),
        }],
    });
    run.gate_output = Some(log);
    let summary = super::prompts::build_synthesis_prompt(&state, &run);
    assert!(summary.contains("Verdict is incomplete."));
    assert!(summary.contains("build: FAIL"));
    assert_eq!(summary.matches("npm run build --if-present").count(), 1);
    assert!(summary.contains("truncated"));
    assert!(summary.len() <= super::input::room(Some(&state), "planner"));
}
