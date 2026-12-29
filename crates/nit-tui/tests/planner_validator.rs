use std::collections::HashMap;

use nit_tui::swarm::validator::{validate_plan, Severity, ValidationContext, Violation};
use nit_tui::swarm::{SwarmMissionKind, SwarmTask, SwarmTemplate};

fn task(id: &str, agent: &str, role: &str, deps: &[&str]) -> SwarmTask {
    let role_opt = if role.is_empty() { None } else { Some(role) };
    let dep_strings: Vec<String> = deps.iter().map(|s| (*s).to_string()).collect();
    let writes = role == "integrate";
    SwarmTask::new_for_test(id, agent, role_opt, dep_strings, writes)
}

fn agents(slugs: &[&str]) -> Vec<String> {
    slugs.iter().map(|s| (*s).to_string()).collect()
}

fn has_violation_id(violations: &[Violation], substring: &str) -> bool {
    violations.iter().any(|v| v.id.contains(substring))
}

#[test]
fn role_hint_violation_is_caught() {
    // The roster pinned `agent-judge` to the `judge` role, but the planner
    // assigned that agent a propose task and emitted no judge task at all.
    // The validator must surface a `role_hint_honored` violation naming the
    // agent so the repair prompt knows what to fix.
    let mut hints: HashMap<String, String> = HashMap::new();
    hints.insert("agent-judge".to_string(), "judge".to_string());
    let tasks = vec![
        task("propose-01", "agent-prop", "propose", &[]),
        task("propose-02", "agent-judge", "propose", &[]),
        task(
            "integrate",
            "agent-int",
            "integrate",
            &["propose-01", "propose-02"],
        ),
    ];
    let available = agents(&["agent-prop", "agent-judge", "agent-int"]);
    let ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: Some("agent-int"),
        role_hints: &hints,
        template: SwarmTemplate::Lab,
        mission_kind: SwarmMissionKind::General,
        root_prompt: "rewrite the swarm planner",
        intent: nit_tui::swarm::intent::OperatorIntent::default(),
    };
    let violations = validate_plan(&ctx);
    let role_hits: Vec<&Violation> = violations
        .iter()
        .filter(|v| v.id.contains("role_hint_honored"))
        .collect();
    assert!(
        role_hits
            .iter()
            .any(|v| v.agent_id.as_deref() == Some("agent-judge")),
        "expected role_hint_honored violation naming agent-judge; got {violations:?}"
    );
    assert!(role_hits
        .iter()
        .all(|v| matches!(v.severity, Severity::MustFix)));
}

#[test]
fn role_hints_constrain_every_assignment_without_creating_work() {
    let available = agents(&["checker", "flex", "writer", "spare"]);
    let hints = HashMap::from([
        ("checker".into(), " CHECK ".into()),
        ("flex".into(), "all".into()),
        ("spare".into(), "research".into()),
    ]);
    for (template, request) in [
        (SwarmTemplate::Bulk, "No edits. Draft an agenda."),
        (SwarmTemplate::Lab, "Write the agenda to agenda.md"),
        (SwarmTemplate::Parallel, "Compare possible agendas."),
    ] {
        for author in ["checker", "flex"] {
            let mut tasks = vec![
                task("check", "checker", "check", &["outline", "agenda"]),
                task("outline", author, "analyze", &[]),
                task("agenda", author, "draft", &["outline"]),
            ];
            if template == SwarmTemplate::Lab {
                tasks.push(task("save", "writer", "integrate", &["check"]));
            }
            let ctx = ValidationContext {
                tasks: &tasks,
                available_agents: &available,
                integrator_agent_id: Some("writer"),
                role_hints: &hints,
                template,
                mission_kind: SwarmMissionKind::General,
                root_prompt: request,
                intent: Default::default(),
            };
            let violations = validate_plan(&ctx);
            if author == "flex" {
                assert!(no_must_fix(&violations), "{template:?}: {violations:?}");
                continue;
            }
            assert_eq!(violations.len(), 1, "{template:?}: {violations:?}");
            let conflict = &violations[0];
            assert_eq!(conflict.id, "INV-14 role_hint_honored");
            assert_eq!(conflict.severity, Severity::MustFix);
            assert_eq!(conflict.agent_id.as_deref(), Some("checker"));
            assert_eq!(conflict.task_id.as_deref(), Some("outline"));
            assert!(conflict.human.contains("agenda"));
            assert!(conflict.hint.contains("role=check"));
        }
    }
}

#[test]
fn reply_only_role_checks_respect_mission_restrictions_and_aliases() {
    let available = agents(&["writer", "modeler"]);
    let hints = HashMap::from([
        ("writer".into(), "integrate".into()),
        ("modeler".into(), "computational research".into()),
    ]);
    let tasks = [
        task("draft", "writer", "draft", &[]),
        task("compare", "modeler", "analyze", &["draft"]),
    ];
    let mut ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: None,
        role_hints: &hints,
        template: SwarmTemplate::Bulk,
        mission_kind: SwarmMissionKind::General,
        root_prompt: "No edits. Compare the models.",
        intent: Default::default(),
    };
    assert!(validate_plan(&ctx).is_empty());
    ctx.mission_kind = SwarmMissionKind::ComputationalResearch;
    let violations = validate_plan(&ctx);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].agent_id.as_deref(), Some("modeler"));
    assert!(violations[0].hint.contains("role=computational-research"));
}

#[test]
fn missing_integrate_on_code_change_request_is_caught() {
    // Operator request is a code-change ("implement ..."), mission kind is
    // General, and the plan has propose + judge but NO integrate task. The
    // validator must surface `integrate_present_for_code_change`.
    let tasks = vec![
        task("propose-01", "agent-a", "propose", &[]),
        task("propose-02", "agent-b", "propose", &[]),
        task("judge", "agent-j", "judge", &["propose-01", "propose-02"]),
    ];
    let available = agents(&["agent-a", "agent-b", "agent-j", "agent-int"]);
    let hints: HashMap<String, String> = HashMap::new();
    let ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: Some("agent-int"),
        role_hints: &hints,
        template: SwarmTemplate::Bulk,
        mission_kind: SwarmMissionKind::General,
        root_prompt: "implement the new planner architecture end-to-end",
        intent: nit_tui::swarm::intent::OperatorIntent::default(),
    };
    let violations = validate_plan(&ctx);
    assert!(
        has_violation_id(&violations, "integrate_present_for_code_change"),
        "expected integrate_present_for_code_change violation; got {violations:?}"
    );
    let viol = violations
        .iter()
        .find(|v| v.id.contains("integrate_present_for_code_change"))
        .unwrap();
    assert!(matches!(viol.severity, Severity::MustFix));
}

#[test]
fn duplicate_judge_tasks_are_caught() {
    // Two judge tasks violates the singleton invariant. The plan also has
    // an integrate task that depends on both judges so the rest of the DAG
    // is still well-formed — the violation should be exactly singleton_judge.
    let tasks = vec![
        task("propose-01", "agent-a", "propose", &[]),
        task("propose-02", "agent-b", "propose", &[]),
        task("judge-1", "agent-j", "judge", &["propose-01", "propose-02"]),
        task("judge-2", "agent-k", "judge", &["propose-01", "propose-02"]),
        task(
            "integrate",
            "agent-int",
            "integrate",
            &["judge-1", "judge-2"],
        ),
    ];
    let available = agents(&["agent-a", "agent-b", "agent-j", "agent-k", "agent-int"]);
    let hints: HashMap<String, String> = HashMap::new();
    let ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: Some("agent-int"),
        role_hints: &hints,
        template: SwarmTemplate::Bulk,
        mission_kind: SwarmMissionKind::General,
        root_prompt: "rewrite the swarm planner architecture",
        intent: nit_tui::swarm::intent::OperatorIntent::default(),
    };
    let violations = validate_plan(&ctx);
    assert!(
        has_violation_id(&violations, "singleton_judge"),
        "expected singleton_judge violation; got {violations:?}"
    );
}

#[test]
fn clean_bulk_plan_has_no_must_fix_violations() {
    // Sanity check: a well-shaped bulk plan with two proposers, one judge,
    // and one integrate task on the integrator must pass with no MustFix
    // violations.
    let tasks = vec![
        task("propose-01", "agent-a", "propose", &[]),
        task("propose-02", "agent-b", "propose", &[]),
        task("judge", "agent-j", "judge", &["propose-01", "propose-02"]),
        task("integrate", "agent-int", "integrate", &["judge"]),
    ];
    let available = agents(&["agent-a", "agent-b", "agent-j", "agent-int"]);
    let hints: HashMap<String, String> = HashMap::new();
    let ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: Some("agent-int"),
        role_hints: &hints,
        template: SwarmTemplate::Bulk,
        mission_kind: SwarmMissionKind::General,
        root_prompt: "implement architecture G",
        intent: nit_tui::swarm::intent::OperatorIntent::default(),
    };
    let violations = validate_plan(&ctx);
    let must_fix: Vec<&Violation> = violations
        .iter()
        .filter(|v| matches!(v.severity, Severity::MustFix))
        .collect();
    assert!(
        must_fix.is_empty(),
        "expected no MustFix violations on a clean plan; got {must_fix:?}"
    );
}

#[test]
fn parallel_under_fanout_with_structured_intent_is_must_fix() {
    // Nine-ticket prompt + parallel template + plan with 1 integrator
    // → INV-17 fires as MustFix. This is the production scenario the
    // intent-aware validator was built for.
    let tasks = vec![
        task("recon", "agent-recon", "propose", &[]),
        task("integrate", "agent-int", "integrate", &["recon"]),
    ];
    let available = agents(&[
        "agent-recon",
        "agent-int",
        "agent-c",
        "agent-d",
        "agent-e",
        "agent-f",
        "agent-g",
        "agent-h",
        "agent-i",
        "agent-j",
        "agent-k",
    ]);
    let hints: HashMap<String, String> = HashMap::new();
    let prompt = "Tickets:\n\
        - T1 bracket highlight\n\
        - T2 percent motion\n\
        - T3 jumplist\n\
        - T4 sticky preferred col\n\
        - T5 visual indent\n\
        - T6 python smart enter\n\
        - T7 undo refactor\n\
        - T8 smart backspace\n\
        - T9 ctrl-c copy\n";
    let intent = nit_tui::swarm::intent::detect_intent(prompt);
    assert_eq!(
        intent.ticket_count,
        Some(9),
        "intent detector should find 9"
    );
    let ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: Some("agent-int"),
        role_hints: &hints,
        template: SwarmTemplate::Parallel,
        mission_kind: SwarmMissionKind::General,
        root_prompt: prompt,
        intent,
    };
    let violations = validate_plan(&ctx);
    let inv17: Vec<&Violation> = violations
        .iter()
        .filter(|v| v.id.contains("parallel_min_integrators"))
        .collect();
    assert!(
        !inv17.is_empty(),
        "expected INV-17 violation; got {violations:?}"
    );
    assert!(matches!(inv17[0].severity, Severity::MustFix));
    // Floor should be min(9, writer_budget=11, hard_cap=12) = 9
    assert!(
        inv17[0].human.contains("≥ 9") || inv17[0].human.contains(">= 9"),
        "violation should cite the floor of 9; got: {}",
        inv17[0].human
    );
}

#[test]
fn parallel_meeting_floor_passes_invariant() {
    // 9 tickets + 11 writers + 9 integrators in the plan → no INV-17.
    let mut tasks = vec![task("recon", "agent-recon", "propose", &[])];
    for n in 1..=9 {
        let id = format!("integrate-{n:02}");
        let agent = format!("agent-int-{n:02}");
        tasks.push(task(&id, &agent, "integrate", &["recon"]));
    }
    let mut available = vec!["agent-recon".to_string()];
    for n in 1..=9 {
        available.push(format!("agent-int-{n:02}"));
    }
    available.push("agent-test".into());
    let hints: HashMap<String, String> = HashMap::new();
    let prompt = "Tickets:\n- a\n- b\n- c\n- d\n- e\n- f\n- g\n- h\n- i\n";
    let intent = nit_tui::swarm::intent::detect_intent(prompt);
    let ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: Some("agent-int-01"),
        role_hints: &hints,
        template: SwarmTemplate::Parallel,
        mission_kind: SwarmMissionKind::General,
        root_prompt: prompt,
        intent,
    };
    let violations = validate_plan(&ctx);
    assert!(
        !has_violation_id(&violations, "parallel_min_integrators"),
        "expected no INV-17 with 9 integrators; got {violations:?}"
    );
}

#[test]
fn parallel_over_capacity_intent_triggers_bundling_hint() {
    // Operator named 30 tickets but only 8 writer slots. Plan with 1
    // integrator → INV-17 fires; the hint must mention "BUNDLE" so
    // the planner groups tickets instead of generating 30 integrators.
    let mut bullets = String::from("Tickets:\n");
    for n in 1..=30 {
        bullets.push_str(&format!("- ticket {n}\n"));
    }
    let intent = nit_tui::swarm::intent::detect_intent(&bullets);
    assert_eq!(intent.ticket_count, Some(30));

    let tasks = vec![
        task("recon", "agent-recon", "propose", &[]),
        task("integrate", "agent-int", "integrate", &["recon"]),
    ];
    let available = agents(&[
        "agent-recon",
        "agent-int",
        "agent-c",
        "agent-d",
        "agent-e",
        "agent-f",
        "agent-g",
        "agent-h",
    ]);
    let hints: HashMap<String, String> = HashMap::new();
    let ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: Some("agent-int"),
        role_hints: &hints,
        template: SwarmTemplate::Parallel,
        mission_kind: SwarmMissionKind::General,
        root_prompt: &bullets,
        intent,
    };
    let violations = validate_plan(&ctx);
    let inv17: Vec<&Violation> = violations
        .iter()
        .filter(|v| v.id.contains("parallel_min_integrators"))
        .collect();
    assert!(!inv17.is_empty(), "expected INV-17; got {violations:?}");
    assert!(
        inv17[0].hint.to_ascii_uppercase().contains("BUNDLE"),
        "over-capacity hint must mention BUNDLE; got: {}",
        inv17[0].hint
    );
    // Floor should cap at writer budget (8), not raw ticket count (30).
    assert!(
        inv17[0].human.contains("≥ 8") || inv17[0].human.contains(">= 8"),
        "floor should cap at writer budget of 8; got: {}",
        inv17[0].human
    );
}

#[test]
fn ambiguous_intent_does_not_ask_for_more_writers() {
    let tasks = vec![
        task("recon", "agent-recon", "propose", &[]),
        task("integrate", "agent-int", "integrate", &["recon"]),
    ];
    let available = agents(&[
        "agent-recon",
        "agent-int",
        "agent-c",
        "agent-d",
        "agent-e",
        "agent-f",
    ]);
    let hints: HashMap<String, String> = HashMap::new();
    let prompt = "Refactor the editor to be more vim-like. Fix the bugs. \
                  Make it feel smart.";
    let intent = nit_tui::swarm::intent::detect_intent(prompt);
    assert_eq!(intent.ticket_count, None);
    let ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: Some("agent-int"),
        role_hints: &hints,
        template: SwarmTemplate::Parallel,
        mission_kind: SwarmMissionKind::General,
        root_prompt: prompt,
        intent,
    };
    let violations = validate_plan(&ctx);
    let inv17: Vec<&Violation> = violations
        .iter()
        .filter(|v| v.id.contains("parallel_min_integrators"))
        .collect();
    assert!(inv17.is_empty(), "extra capacity should not invent work");
}

#[test]
fn lab_template_skips_parallel_fanout_invariant() {
    // Lab template intentionally has 1 integrator; INV-17 only applies
    // to Parallel.
    let tasks = vec![
        task("propose-01", "agent-a", "propose", &[]),
        task("judge", "agent-j", "judge", &["propose-01"]),
        task("integrate", "agent-int", "integrate", &["judge"]),
    ];
    let available = agents(&[
        "agent-a",
        "agent-j",
        "agent-int",
        "agent-d",
        "agent-e",
        "agent-f",
    ]);
    let hints: HashMap<String, String> = HashMap::new();
    let prompt = "Tickets:\n- one\n- two\n- three\n- four\n- five\n- six\n";
    let intent = nit_tui::swarm::intent::detect_intent(prompt);
    let ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: Some("agent-int"),
        role_hints: &hints,
        template: SwarmTemplate::Lab,
        mission_kind: SwarmMissionKind::General,
        root_prompt: prompt,
        intent,
    };
    let violations = validate_plan(&ctx);
    assert!(
        !has_violation_id(&violations, "parallel_min_integrators"),
        "lab plan must not trip INV-17; got {violations:?}"
    );
}

#[test]
fn parallel_single_proposer_no_judge_is_clean() {
    // The small-fanout shape: one recon proposer + N integrators, no judge.
    // INV-18 must NOT fire — it only kicks in once the planner emits ≥2
    // propose tasks under Parallel.
    let mut tasks = vec![task("recon", "agent-recon", "propose", &[])];
    for n in 1..=3 {
        let id = format!("integrate-{n:02}");
        let agent = format!("agent-int-{n:02}");
        tasks.push(task(&id, &agent, "integrate", &["recon"]));
    }
    let available = agents(&[
        "agent-recon",
        "agent-int-01",
        "agent-int-02",
        "agent-int-03",
    ]);
    let hints: HashMap<String, String> = HashMap::new();
    let prompt = "Tickets:\n- a\n- b\n- c\n";
    let intent = nit_tui::swarm::intent::detect_intent(prompt);
    let ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: Some("agent-int-01"),
        role_hints: &hints,
        template: SwarmTemplate::Parallel,
        mission_kind: SwarmMissionKind::General,
        root_prompt: prompt,
        intent,
    };
    let violations = validate_plan(&ctx);
    assert!(
        !has_violation_id(&violations, "parallel_multi_proposer_needs_judge"),
        "single-proposer parallel plan must not trip INV-18; got {violations:?}"
    );
}

#[test]
fn parallel_multi_proposer_without_judge_is_must_fix() {
    // The planner emitted 3 lens proposers but forgot the judge. INV-18
    // must surface MustFix so the repair loop catches it before dispatch
    // — without a judge, integrators consume raw multi-lens output and
    // the upgraded shape's whole point (synthesised guidance) is lost.
    let tasks = vec![
        task("propose-01", "agent-p1", "propose", &[]),
        task("propose-02", "agent-p2", "propose", &[]),
        task("propose-03", "agent-p3", "propose", &[]),
        task(
            "integrate-01",
            "agent-int-01",
            "integrate",
            &["propose-01", "propose-02", "propose-03"],
        ),
        task(
            "integrate-02",
            "agent-int-02",
            "integrate",
            &["propose-01", "propose-02", "propose-03"],
        ),
        task(
            "integrate-03",
            "agent-int-03",
            "integrate",
            &["propose-01", "propose-02", "propose-03"],
        ),
    ];
    let available = agents(&[
        "agent-p1",
        "agent-p2",
        "agent-p3",
        "agent-int-01",
        "agent-int-02",
        "agent-int-03",
    ]);
    let hints: HashMap<String, String> = HashMap::new();
    let prompt = "Tickets:\n- a\n- b\n- c\n";
    let intent = nit_tui::swarm::intent::detect_intent(prompt);
    let ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: Some("agent-int-01"),
        role_hints: &hints,
        template: SwarmTemplate::Parallel,
        mission_kind: SwarmMissionKind::General,
        root_prompt: prompt,
        intent,
    };
    let violations = validate_plan(&ctx);
    let inv18: Vec<&Violation> = violations
        .iter()
        .filter(|v| v.id.contains("parallel_multi_proposer_needs_judge"))
        .collect();
    assert_eq!(inv18.len(), 1, "expected INV-18; got {violations:?}");
    assert!(matches!(inv18[0].severity, Severity::MustFix));
    // Hint should mention every proposer id so the planner knows what to wire.
    assert!(
        inv18[0].hint.contains("propose-01")
            && inv18[0].hint.contains("propose-02")
            && inv18[0].hint.contains("propose-03"),
        "hint should enumerate proposer ids; got: {}",
        inv18[0].hint
    );
}

#[test]
fn parallel_multi_proposer_with_judge_is_clean() {
    // The full upgraded shape: 3 lens proposers + judge + N integrators
    // (deps=[judge]). INV-18 must be silent.
    let tasks = vec![
        task("propose-01", "agent-p1", "propose", &[]),
        task("propose-02", "agent-p2", "propose", &[]),
        task("propose-03", "agent-p3", "propose", &[]),
        task(
            "judge",
            "agent-judge",
            "judge",
            &["propose-01", "propose-02", "propose-03"],
        ),
        task("integrate-01", "agent-int-01", "integrate", &["judge"]),
        task("integrate-02", "agent-int-02", "integrate", &["judge"]),
        task("integrate-03", "agent-int-03", "integrate", &["judge"]),
    ];
    let available = agents(&[
        "agent-p1",
        "agent-p2",
        "agent-p3",
        "agent-judge",
        "agent-int-01",
        "agent-int-02",
        "agent-int-03",
    ]);
    let hints: HashMap<String, String> = HashMap::new();
    let prompt = "Tickets:\n- a\n- b\n- c\n";
    let intent = nit_tui::swarm::intent::detect_intent(prompt);
    let ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: Some("agent-int-01"),
        role_hints: &hints,
        template: SwarmTemplate::Parallel,
        mission_kind: SwarmMissionKind::General,
        root_prompt: prompt,
        intent,
    };
    let violations = validate_plan(&ctx);
    assert!(
        !has_violation_id(&violations, "parallel_multi_proposer_needs_judge"),
        "upgraded parallel shape must not trip INV-18; got {violations:?}"
    );
}

#[test]
fn lab_multi_proposer_without_judge_skips_inv18() {
    // INV-18 is parallel-template-only. A lab plan with 2 proposers
    // and no judge is a different invariant's concern (and lab's own
    // singleton rules), not INV-18.
    let tasks = vec![
        task("propose-01", "agent-p1", "propose", &[]),
        task("propose-02", "agent-p2", "propose", &[]),
        task(
            "integrate",
            "agent-int",
            "integrate",
            &["propose-01", "propose-02"],
        ),
    ];
    let available = agents(&["agent-p1", "agent-p2", "agent-int"]);
    let hints: HashMap<String, String> = HashMap::new();
    let intent = nit_tui::swarm::intent::OperatorIntent::default();
    let ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: Some("agent-int"),
        role_hints: &hints,
        template: SwarmTemplate::Lab,
        mission_kind: SwarmMissionKind::General,
        root_prompt: "refactor x",
        intent,
    };
    let violations = validate_plan(&ctx);
    assert!(
        !has_violation_id(&violations, "parallel_multi_proposer_needs_judge"),
        "lab plan must not trip INV-18; got {violations:?}"
    );
}

// A task that writes regardless of role (the `task` helper marks only
// integrate tasks as writers).
fn writing_task(id: &str, agent: &str, role: &str, deps: &[&str]) -> SwarmTask {
    let dep_strings: Vec<String> = deps.iter().map(|s| (*s).to_string()).collect();
    SwarmTask::new_for_test(id, agent, Some(role), dep_strings, true)
}

fn no_must_fix(violations: &[Violation]) -> bool {
    !violations
        .iter()
        .any(|v| matches!(v.severity, Severity::MustFix))
}

fn research_ctx<'a>(
    tasks: &'a [SwarmTask],
    available: &'a [String],
    hints: &'a HashMap<String, String>,
    template: SwarmTemplate,
    mission: SwarmMissionKind,
) -> ValidationContext<'a> {
    ValidationContext {
        tasks,
        available_agents: available,
        integrator_agent_id: Some("int"),
        role_hints: hints,
        template,
        mission_kind: mission,
        root_prompt: "research X and write each area to its own file with a master index",
        intent: nit_tui::swarm::intent::OperatorIntent::default(),
    }
}

#[test]
fn parallel_research_pipeline_is_clean() {
    // survey lenses → judge-A (map) → writers → judge-B (reconcile) → index → review.
    let tasks = vec![
        task("survey-1", "a", "research", &[]),
        task("survey-2", "b", "computational-research", &[]),
        task("judge-a", "j1", "judge", &["survey-1", "survey-2"]),
        writing_task("write-1", "a", "research", &["judge-a"]),
        writing_task("write-2", "b", "computational-research", &["judge-a"]),
        task("judge-b", "j2", "judge", &["write-1", "write-2"]),
        task("index", "int", "integrate", &["judge-b"]),
        task("review", "r", "review", &["index"]),
    ];
    let available = agents(&["a", "b", "j1", "j2", "int", "r"]);
    let hints: HashMap<String, String> = HashMap::new();
    let ctx = research_ctx(
        &tasks,
        &available,
        &hints,
        SwarmTemplate::Parallel,
        SwarmMissionKind::ComputationalResearch,
    );
    let violations = validate_plan(&ctx);
    assert!(
        no_must_fix(&violations),
        "parallel research pipeline must be MustFix-clean; got {violations:?}"
    );
}

#[test]
fn parallel_research_allows_two_judges_but_not_three() {
    let mk = |n: usize| {
        let mut t = vec![
            task("survey-1", "a", "research", &[]),
            task("survey-2", "b", "research", &[]),
        ];
        for i in 0..n {
            t.push(task(
                Box::leak(format!("judge-{i}").into_boxed_str()),
                "j",
                "judge",
                &["survey-1", "survey-2"],
            ));
        }
        t.push(writing_task("write-1", "a", "research", &[]));
        t.push(task("index", "int", "integrate", &[]));
        t
    };
    let available = agents(&["a", "b", "j", "int"]);
    let hints: HashMap<String, String> = HashMap::new();
    // 2 judges = OK under parallel research.
    let two = mk(2);
    let ctx = research_ctx(
        &two,
        &available,
        &hints,
        SwarmTemplate::Parallel,
        SwarmMissionKind::Research,
    );
    assert!(
        !has_violation_id(&validate_plan(&ctx), "singleton_judge"),
        "2 judges must be allowed under parallel research"
    );
    // 3 judges = singleton_judge fires.
    let three = mk(3);
    let ctx = research_ctx(
        &three,
        &available,
        &hints,
        SwarmTemplate::Parallel,
        SwarmMissionKind::Research,
    );
    assert!(
        has_violation_id(&validate_plan(&ctx), "singleton_judge"),
        "3 judges must be rejected even under parallel research"
    );
}

#[test]
fn parallel_research_caps_integrate_at_one() {
    let tasks = vec![
        task("survey-1", "a", "research", &[]),
        task("judge-a", "j", "judge", &["survey-1"]),
        task("index-1", "int", "integrate", &["judge-a"]),
        task("index-2", "b", "integrate", &["judge-a"]),
    ];
    let available = agents(&["a", "j", "int", "b"]);
    let hints: HashMap<String, String> = HashMap::new();
    let ctx = research_ctx(
        &tasks,
        &available,
        &hints,
        SwarmTemplate::Parallel,
        SwarmMissionKind::Research,
    );
    assert!(
        has_violation_id(&validate_plan(&ctx), "singleton_integrate"),
        "parallel research must cap integrate at one (the index)"
    );
}

#[test]
fn bulk_research_convergence_is_clean() {
    // read-only research lenses → 1 judge → 1 integrate → review (bulk single-writer).
    let tasks = vec![
        task("survey-1", "a", "computational-research", &[]),
        task("survey-2", "b", "computational-research", &[]),
        task("judge", "j", "judge", &["survey-1", "survey-2"]),
        task("index", "int", "integrate", &["judge"]),
        task("review", "r", "review", &["index"]),
    ];
    let available = agents(&["a", "b", "j", "int", "r"]);
    let hints: HashMap<String, String> = HashMap::new();
    let ctx = research_ctx(
        &tasks,
        &available,
        &hints,
        SwarmTemplate::Bulk,
        SwarmMissionKind::ComputationalResearch,
    );
    let violations = validate_plan(&ctx);
    assert!(
        no_must_fix(&violations),
        "bulk research convergence must be MustFix-clean; got {violations:?}"
    );
}

#[test]
fn bulk_research_rejects_non_integrate_writer() {
    // Bulk is single-writer: a research-role writer is rejected even in research.
    let tasks = vec![
        task("survey-1", "a", "research", &[]),
        task("judge", "j", "judge", &["survey-1"]),
        writing_task("write-1", "a", "research", &["judge"]),
        task("index", "int", "integrate", &["judge"]),
    ];
    let available = agents(&["a", "j", "int"]);
    let hints: HashMap<String, String> = HashMap::new();
    let ctx = research_ctx(
        &tasks,
        &available,
        &hints,
        SwarmTemplate::Bulk,
        SwarmMissionKind::Research,
    );
    assert!(
        has_violation_id(&validate_plan(&ctx), "writes_only_on_integrator"),
        "bulk research must reject a research-role writer (single-writer convergence)"
    );
}

#[test]
fn general_parallel_rejects_two_judges() {
    // General keeps the single-judge rule even under parallel.
    let tasks = vec![
        task("propose-1", "a", "propose", &[]),
        task("propose-2", "b", "propose", &[]),
        task("judge-1", "j", "judge", &["propose-1", "propose-2"]),
        task("judge-2", "k", "judge", &["propose-1", "propose-2"]),
        task("integrate", "int", "integrate", &["judge-1"]),
    ];
    let available = agents(&["a", "b", "j", "k", "int"]);
    let hints: HashMap<String, String> = HashMap::new();
    let ctx = ValidationContext {
        tasks: &tasks,
        available_agents: &available,
        integrator_agent_id: Some("int"),
        role_hints: &hints,
        template: SwarmTemplate::Parallel,
        mission_kind: SwarmMissionKind::General,
        root_prompt: "refactor things",
        intent: nit_tui::swarm::intent::OperatorIntent::default(),
    };
    assert!(
        has_violation_id(&validate_plan(&ctx), "singleton_judge"),
        "general parallel must keep the single-judge rule"
    );
}
