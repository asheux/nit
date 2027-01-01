//! A missing planner answer tells us nothing about independent edit scopes.
//! Only split work on assignments the operator actually listed.

use std::collections::HashSet;

use super::{
    intent::read_only_request, validator::explicit_edit_request, ParsedSwarmPlan, SwarmMissionKind,
    SwarmTask, SwarmTaskState, SwarmTemplate, COMPUTATIONAL_RESEARCH_ROLE,
};

pub(super) fn fallback_tasks(
    template: SwarmTemplate,
    mission_kind: SwarmMissionKind,
    root_prompt: &str,
    available_agents: &[String],
    plan_error: Option<&str>,
    integrator_hint: Option<&str>,
) -> ParsedSwarmPlan {
    let integrator = integrator_hint
        .map(str::trim)
        .and_then(|hint| available_agents.iter().find(|id| *id == hint))
        .or_else(|| available_agents.first());
    let mut plan = ParsedSwarmPlan {
        tasks: Vec::new(),
        synthesis_prompt: plan_error.map(|err| {
            format!("The planner could not finish ({err}). Summarize the fallback results.")
        }),
        integrator_agent_id: None,
        parts: Default::default(),
        warnings: Vec::new(),
    };
    let Some(writer) = integrator else {
        return plan;
    };
    // Preserve the designated writer. Small teams reuse readers in later
    // stages, without giving the writer its own review when a peer exists.
    let peers: Vec<_> = available_agents
        .iter()
        .filter(|id| *id != writer)
        .map(String::as_str)
        .collect();
    let team = Team { writer, peers };
    let read_only = read_only_request(root_prompt);
    let items = requested_items(root_prompt);
    if mission_kind.allows_research_roles() {
        let persist = !read_only && report_requested(root_prompt);
        research(
            &mut plan.tasks,
            &team,
            template,
            mission_kind,
            &items,
            read_only,
            persist,
        );
    } else if read_only && super::intent::reply_requested(&root_prompt.to_ascii_lowercase()) {
        // A list of ingredients or constraints can belong to one answer.
        // Keep the complete brief together when no plan was returned.
        plan.tasks.push(task("answer", writer, "draft", "Prepare the answer",
            "Return the complete requested result in the specified format. Use all relevant inputs and flag missing information.",
            Vec::new()));
    } else if read_only {
        let readers: Vec<_> = available_agents.iter().map(String::as_str).collect();
        analyze(
            &mut plan.tasks,
            &readers,
            &items,
            "Address the request using the available evidence. Cite sources and identify any uncertainty.",
        );
    } else if template == SwarmTemplate::Bulk {
        bulk(&mut plan.tasks, &team, &items);
    } else {
        general(&mut plan.tasks, &team, template, &items);
    }
    if plan.tasks.iter().any(|task| task.writes) {
        plan.integrator_agent_id = Some(writer.clone());
    }
    plan
}

struct Team<'a> {
    writer: &'a str,
    peers: Vec<&'a str>,
}

impl<'a> Team<'a> {
    fn peer(&self, index: usize) -> &'a str {
        self.peers
            .get(index % self.peers.len().max(1))
            .copied()
            .unwrap_or(self.writer)
    }

    fn readers(&self, reserved: usize) -> &[&'a str] {
        if self.peers.len() > reserved {
            &self.peers[reserved..]
        } else if !self.peers.is_empty() {
            &self.peers[..1]
        } else {
            std::slice::from_ref(&self.writer)
        }
    }
}

fn task(
    id: &str,
    agent: &str,
    role: &str,
    title: &str,
    prompt: &str,
    deps: Vec<String>,
) -> SwarmTask {
    let artifacts: &[&str] = match role {
        "propose" => &["options", "risks"],
        "judge" => &["decision", "plan", "risks"],
        "research" => &["sources", "risks"],
        COMPUTATIONAL_RESEARCH_ROLE => &["methods", "options"],
        "review" => &["risks", "notes"],
        _ => &[],
    };
    SwarmTask {
        id: id.into(),
        agent_id: agent.into(),
        role: Some(role.to_owned()),
        title: title.into(),
        task_prompt: prompt.into(),
        deps,
        writes: false,
        artifacts: artifacts.iter().map(|s| (*s).to_owned()).collect(),
        done_when: None,
        state: SwarmTaskState::Pending,
        output: None,
        parsed_artifacts: None,
        expected_artifacts_missing: false,
        failed: false,
        retries: 0,
        compliance_missing_files: Vec::new(),
        shard_index: None,
        pre_dispatch_file_state: std::collections::HashMap::new(),
    }
}

// Keep the actual assignments, including continuation lines. Avoid treating
// list examples in a code fence and nested checklists as new assignments.
fn requested_items(prompt: &str) -> Vec<&str> {
    let mut starts = Vec::new();
    let mut files = Vec::new();
    let mut fence = None;
    let mut offset = 0;
    for line in prompt.split_inclusive('\n') {
        let pos = offset;
        offset += line.len();
        let text = line.trim_start();
        if let Some(delimiter) = fence {
            if text.starts_with(delimiter) {
                fence = None;
            }
            continue;
        }
        fence = ["```", "~~~"].into_iter().find(|d| text.starts_with(*d));
        let number = text.strip_prefix(['T', 't']).unwrap_or(text);
        let tail = number.trim_start_matches(|c: char| c.is_ascii_digit());
        let numbered = tail.len() < number.len()
            && tail
                .strip_prefix(['.', ')'])
                .is_some_and(|s| s.starts_with(char::is_whitespace));
        let bullet = text
            .strip_prefix(['-', '*', '•'])
            .is_some_and(|s| s.starts_with(char::is_whitespace));
        if numbered || bullet {
            starts.push((line.len() - text.len(), pos));
        } else if text
            .split_once(':')
            .is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case("files"))
        {
            files.push((line.len() - text.len(), pos));
        }
    }
    if starts.is_empty() {
        starts = files;
    }
    let Some(indent) = starts.iter().map(|(indent, _)| *indent).min() else {
        return Vec::new();
    };
    let mut boundaries = starts
        .into_iter()
        .filter(|(i, _)| *i == indent)
        .map(|(_, pos)| pos)
        .chain([prompt.len()]);
    let mut start = boundaries.next().unwrap_or(0);
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for end in boundaries {
        let item = prompt[start..end].trim();
        if seen.insert(item) {
            items.push(item);
        }
        start = end;
    }
    items
}

// A request for several studies can exceed the available worker count.
// Bundle adjacent items, leaving no tail behind. Unstructured requests
// have exactly one scope, regardless of how many workers are available.
fn analyze(
    tasks: &mut Vec<SwarmTask>,
    readers: &[&str],
    items: &[&str],
    instruction: &str,
) -> Vec<String> {
    let count = items.len().max(1).min(readers.len());
    let mut ids = Vec::with_capacity(count);
    for (index, reader) in readers.iter().take(count).enumerate() {
        let id = format!("analyze-{:02}", index + 1);
        let mut prompt = instruction.to_owned();
        let first = index * items.len() / count;
        let end = (index + 1) * items.len() / count;
        if !items.is_empty() {
            prompt.push_str("\nFocus on these items in the operator request:\n");
            prompt.push_str(&items[first..end].join("\n"));
        }
        let title = if count == 1 {
            "Analyze the request".into()
        } else if end == first + 1 {
            format!("Analyze item {end}")
        } else {
            format!("Analyze items {}–{end}", first + 1)
        };
        tasks.push(task(&id, reader, "analyze", &title, &prompt, Vec::new()));
        ids.push(id);
    }
    ids
}

fn review(tasks: &mut Vec<SwarmTask>, agent: &str, deps: Vec<String>) {
    tasks.push(task("review", agent, "review", "Check the result",
        "Compare the result with each requested outcome. Cite evidence for any gaps, explain their impact and suggest a correction.",
        deps));
}

fn bulk(tasks: &mut Vec<SwarmTask>, team: &Team<'_>, items: &[&str]) {
    let mut inputs = Vec::new();
    let alternatives = [
        ("propose-01", "Find the simplest approach",
         "Reuse the available material to meet the request with the least extra work. Identify the steps and how to confirm the result."),
        ("propose-02", "Plan for difficult cases",
         "Identify the assumption most likely to fail. Propose an approach that still works in that case and explain the cost and benefits."),
    ];
    for (index, (id, title, prompt)) in alternatives
        .iter()
        .take(team.peers.len().max(1))
        .enumerate()
    {
        tasks.push(task(
            id,
            team.peer(index),
            "propose",
            title,
            prompt,
            Vec::new(),
        ));
        inputs.push((*id).into());
    }
    if items.len() > 1 {
        inputs.extend(analyze(tasks, team.readers(4), items,
            "Identify constraints, evidence and success criteria for each assigned item. Send the findings to the judge."));
    }
    tasks.push(task("judge", team.peer(2), "judge", "Choose an approach",
        "Use the evidence to decide which approach best meets the request. Explain the tradeoffs and how to check each outcome.", inputs));
    let mut writer = task(
        "integrate",
        team.writer,
        "integrate",
        "Complete the selected approach",
        "Use the decision to produce every requested result in the specified format. Check each outcome and explain any remaining uncertainty.",
        vec!["judge".into()],
    );
    writer.writes = true;
    tasks.push(writer);
    review(tasks, team.peer(3), vec!["integrate".into()]);
}

fn general(tasks: &mut Vec<SwarmTask>, team: &Team<'_>, template: SwarmTemplate, items: &[&str]) {
    let mut inputs = if template == SwarmTemplate::Lab && items.len() <= 1 {
        tasks.push(task(
                "recon",
                team.peer(0),
                "analyze",
                "Identify requirements and constraints",
                "Examine the available material. Identify what the result must accomplish, the constraints and any evidence gaps.",
                Vec::new(),
            ));
        vec!["recon".into()]
    } else {
        analyze(
            tasks,
            team.readers(0),
            items,
            "Identify the constraints and evidence for each item. Explain how to check the result.",
        )
    };
    if template == SwarmTemplate::Lab {
        tasks.push(task("design", team.peer(1), "propose", "Choose an approach",
            "Use the findings to propose a concrete approach. Explain the main tradeoff and how to verify the result.", inputs.clone()));
        inputs.push("design".into());
    }
    // Separate tickets may still edit the same files. A planner failure
    // does not establish independent ownership or extra write permissions.
    let mut writer = task(
        "implement",
        team.writer,
        "integrate",
        "Complete the request",
        "Use the findings to produce every requested result in the specified format. Verify the outcome against the request.",
        inputs,
    );
    writer.writes = true;
    tasks.push(writer);
    review(
        tasks,
        team.peer(if template == SwarmTemplate::Lab { 2 } else { 1 }),
        vec!["implement".into()],
    );
}

fn report_requested(prompt: &str) -> bool {
    // "Research energy use and save fuel" includes an edit verb but
    // doesn't ask for a file. Require both an action and an output.
    let text = prompt.to_ascii_lowercase();
    text.split(['\n', ';'])
        .flat_map(|line| line.split(". "))
        .flat_map(|s| s.split(" and "))
        .any(|clause| {
            if !explicit_edit_request(clause) || clause.contains("in chat") {
                return false;
            }
            let mut words = clause
                .split_whitespace()
                .filter(|w| !matches!(*w, "please" | "just"));
            if !matches!(
                words.next(),
                Some("write" | "save" | "create" | "update" | "edit")
            ) {
                return false;
            }
            words.any(|word| {
                let word = word.trim_matches(['.', ',', '`', '"', '\'']);
                matches!(
                    word,
                    "file" | "files" | "report" | "notes" | "findings" | "document" | "readme"
                ) || word
                    .rsplit_once('.')
                    .is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
            })
        })
}

fn research(
    tasks: &mut Vec<SwarmTask>,
    team: &Team<'_>,
    template: SwarmTemplate,
    mission: SwarmMissionKind,
    items: &[&str],
    read_only: bool,
    persist: bool,
) {
    let judge = template == SwarmTemplate::Bulk && persist;
    let inputs = if items.len() > 1 {
        analyze(tasks, team.readers(if judge { 4 } else { 3 }), items,
            "Identify evidence, assumptions and outstanding questions for the assigned research topics. Cite sources.")
    } else {
        Vec::new()
    };
    tasks.push(task("recon", team.peer(0), "research", "Survey the evidence",
        "Identify the strongest relevant sources, compare their claims and flag unsupported assumptions.", inputs.clone()));
    let (role, title, prompt) = if mission == SwarmMissionKind::ComputationalResearch {
        (COMPUTATIONAL_RESEARCH_ROLE, "Evaluate the methods", "Compare the requested methods using reproducible calculations or simulations. Report the inputs, assumptions, steps and limitations.")
    } else {
        ("research", "Compare alternatives", "Evaluate competing approaches against the operator's criteria. Explain the tradeoffs and what evidence would change the conclusion.")
    };
    tasks.push(task("design", team.peer(1), role, title, prompt, inputs));
    let mut deps = vec!["recon".into(), "design".into()];
    if judge {
        tasks.push(task("judge", team.peer(3), "judge", "Weigh the evidence",
            "Compare the findings against the research question. Identify supported conclusions and disagreements for the report.",
            deps));
        deps = vec!["judge".into()];
    }
    if !read_only {
        let instruction = if persist {
            "Write only the requested research deliverables at the specified destinations. Include sources, methods, conclusions and open questions. Leave unrelated material unchanged."
        } else {
            "Return the findings in chat, including sources, methods, conclusions and open questions. Leave the workspace unchanged."
        };
        let mut report = task(
            "implement",
            team.writer,
            "integrate",
            "Synthesize the findings",
            instruction,
            deps,
        );
        report.writes = persist;
        tasks.push(report);
        deps = vec!["implement".into()];
    }
    tasks.push(task("review", team.peer(2), "review", "Check the evidence",
        "Check the findings against the operator's questions. Flag weak sources, unsupported conclusions and missing methods.", deps));
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPLATES: [SwarmTemplate; 3] = [
        SwarmTemplate::Lab,
        SwarmTemplate::Parallel,
        SwarmTemplate::Bulk,
    ];

    fn fallback(
        template: SwarmTemplate,
        mission: SwarmMissionKind,
        request: &str,
        count: usize,
    ) -> Vec<SwarmTask> {
        let agents: Vec<_> = (0..count).map(|i| format!("lane-{i}")).collect();
        let plan = fallback_tasks(
            template,
            mission,
            request,
            &agents,
            Some("planner failed"),
            agents.last().map(String::as_str),
        );
        let mut finished = HashSet::new();
        for t in &plan.tasks {
            assert!(agents.contains(&t.agent_id));
            assert!(
                t.deps.iter().all(|id| finished.contains(id)),
                "unresolved dependency on {}",
                t.id
            );
            assert!(finished.insert(t.id.clone()));
            if t.writes {
                assert_eq!(Some(&t.agent_id), agents.last());
                assert_eq!(Some(&t.agent_id), plan.integrator_agent_id.as_ref());
            }
        }
        plan.tasks
    }

    #[test]
    fn spare_workers_do_not_multiply_proposals_or_reviews() {
        for template in TEMPLATES {
            let tasks = fallback(template, SwarmMissionKind::General, "Fix the timer", 255);
            let expected = match template {
                SwarmTemplate::Lab => 4,
                SwarmTemplate::Parallel => 3,
                SwarmTemplate::Bulk => 5,
            };
            assert_eq!(tasks.len(), expected);
            assert_eq!(
                tasks
                    .iter()
                    .map(|t| &t.agent_id)
                    .collect::<HashSet<_>>()
                    .len(),
                expected
            );
            let writer = tasks.iter().find(|t| t.writes).unwrap();
            let reviewer = tasks.iter().find(|t| t.id == "review").unwrap();
            assert_eq!(reviewer.deps, [writer.id.clone()]);
        }
    }

    #[test]
    fn bulk_reuses_readers_only_when_needed() {
        for count in 1..=6 {
            let tasks = fallback(
                SwarmTemplate::Bulk,
                SwarmMissionKind::General,
                "Fix the timer",
                count,
            );
            let judge = tasks.iter().find(|t| t.id == "judge").unwrap();
            let proposals: Vec<_> = tasks
                .iter()
                .filter(|t| t.role.as_deref() == Some("propose"))
                .collect();
            assert_eq!(proposals.len(), if count >= 3 { 2 } else { 1 });
            assert!(proposals.iter().all(|p| judge.deps.contains(&p.id)));
            if count >= 4 {
                assert!(proposals.iter().all(|p| p.agent_id != judge.agent_id));
            }
            if count > 1 {
                let review = tasks.iter().find(|t| t.id == "review").unwrap();
                assert_ne!(
                    review.agent_id,
                    tasks.iter().find(|t| t.writes).unwrap().agent_id
                );
            }
        }
    }

    #[test]
    fn read_only_inspections_never_request_an_edit_or_an_artificial_quorum() {
        for template in TEMPLATES {
            let tasks = fallback(
                template,
                SwarmMissionKind::General,
                "Inspect the parser. No edits.",
                255,
            );
            assert_eq!(tasks.len(), 1);
            assert_eq!(tasks[0].role.as_deref(), Some("analyze"));
            assert!(!tasks[0].writes);
        }
    }

    #[test]
    fn every_item_is_covered_once_even_beyond_the_ticket_estimate() {
        let mut request = String::from("Fix each item:\n");
        for i in 1..=45 {
            request.push_str(&format!(
                "T{i}. Handle case {i}\n  Files: src/case-{i}.rs\n"
            ));
        }
        for template in TEMPLATES {
            for count in [7, 255] {
                let tasks = fallback(template, SwarmMissionKind::General, &request, count);
                let checks: Vec<_> = tasks
                    .iter()
                    .filter(|t| t.role.as_deref() == Some("analyze"))
                    .collect();
                assert!(checks.len() <= count);
                if count == 255 {
                    assert_eq!(checks.len(), 45);
                }
                for i in 1..=45 {
                    let path = format!("src/case-{i}.rs");
                    assert_eq!(
                        checks
                            .iter()
                            .filter(|t| t.task_prompt.contains(&path))
                            .count(),
                        1
                    );
                }
                assert_eq!(tasks.iter().filter(|t| t.writes).count(), 1);
            }
        }
    }

    #[test]
    fn nested_examples_and_identical_items_do_not_create_extra_work() {
        let input = "Inspect:\n```\n- example\n```\n- parser\n  - checks\n- renderer\n- renderer";
        assert_eq!(
            requested_items(input),
            ["- parser\n  - checks", "- renderer"]
        );
        assert_eq!(requested_items("Files: a.rs\nFiles: b.rs").len(), 2);
    }

    #[test]
    fn a_list_of_inputs_can_feed_one_translation_or_draft() {
        for template in TEMPLATES {
            let tasks = fallback(
                template,
                SwarmMissionKind::General,
                "Draft one invitation.\n- Noon\n- East entrance\n- Bring water",
                255,
            );
            assert_eq!(tasks.len(), 1);
            assert_eq!(tasks[0].role.as_deref(), Some("draft"));
            assert!(!tasks[0].writes);
        }
    }

    #[test]
    fn non_code_work_uses_the_requested_outcomes() {
        for template in TEMPLATES {
            let tasks = fallback(
                template,
                SwarmMissionKind::General,
                "Create a travel itinerary for ten days in Nairobi.",
                8,
            );
            for task in tasks {
                let instructions = format!("{} {}", task.title, task.task_prompt).to_lowercase();
                for word in ["code", "diff", "repo", "files", "implementation", "tests"] {
                    assert!(
                        !instructions.split_whitespace().any(|w| w == word),
                        "{instructions}"
                    );
                }
            }
        }
    }

    #[test]
    fn research_keeps_its_evidence_roles_and_only_persists_a_requested_report() {
        for template in TEMPLATES {
            for mission in [
                SwarmMissionKind::Research,
                SwarmMissionKind::ComputationalResearch,
            ] {
                for (prompt, writes) in [
                    ("Research the timer", false),
                    ("Research transport and save energy", false),
                    ("Research the options and write the report in chat", false),
                    ("Compare timers. No edits.", false),
                    (
                        "Research timers and save the report to docs/timers.md",
                        true,
                    ),
                    (
                        "Research timers and save the report to docs/timers.md. No edits.",
                        false,
                    ),
                ] {
                    let tasks = fallback(template, mission, prompt, 255);
                    assert_eq!(
                        tasks.iter().filter(|t| t.writes).count(),
                        usize::from(writes)
                    );
                    assert!(tasks.iter().any(|t| t.role.as_deref() == Some("research")));
                    assert_eq!(
                        tasks
                            .iter()
                            .any(|t| t.role.as_deref() == Some(COMPUTATIONAL_RESEARCH_ROLE)),
                        mission == SwarmMissionKind::ComputationalResearch
                    );
                    assert!(tasks.iter().all(|t| t.role.as_deref() != Some("propose")));
                    if writes {
                        let writer = tasks.iter().find(|t| t.writes).unwrap();
                        assert!(writer
                            .task_prompt
                            .contains("only the requested research deliverables"));
                    }
                }
            }
        }
    }
}
