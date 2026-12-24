//! Local routing for fresh engineering requests. No extra model call and
//! no repository reads. Prefer an existing conversation on ambiguous input.
use super::{
    chat_recipient, effective_swarm_mission_kind, AppState, SwarmCommand, SwarmLaunch,
    SwarmMissionKind, SwarmSize,
};
use crate::swarm::intent::detect_intent;
use crate::swarm::{
    effective_max_swarm_size, is_agent_busy, is_agent_family_busy, is_any_clone_agent_id,
    SwarmTemplate,
};

const MAX_TEAM: usize = 6;

pub(super) fn infer(
    state: &AppState,
    raw: &str,
    requires_proof: bool,
) -> Option<(SwarmCommand, SwarmLaunch)> {
    if state.multipane.is_some()
        || state.agents.selected_context_mission().is_some()
        || state.agents.swarm_draft_target.is_some()
        || state.agents.pending_intake.is_some()
        || state.agents.swarm_default_template != "lab"
        || !enabled(std::env::var("NIT_AUTO_SWARM").ok().as_deref())
    {
        return None;
    }

    let id = chat_recipient(state)?;
    // A new planner cannot see constraints established in a direct session.
    if state.agents.codex_thread_ids.contains_key(id)
        || state.agents.claude_session_ids.contains_key(id)
        || is_any_clone_agent_id(id)
        || is_agent_busy(state, id)
        || is_agent_family_busy(state, id)
    {
        return None;
    }
    let capacity = if state.agents.agents_get(id)?.is_codex() {
        state.agents.codex_max_parallel_turns
    } else {
        state.agents.claude_max_parallel_turns
    };
    let route = classify(
        raw,
        capacity.min(effective_max_swarm_size()),
        requires_proof,
    )?;
    let mission_kind =
        effective_swarm_mission_kind(state, raw, None).unwrap_or(SwarmMissionKind::General);
    if mission_kind != SwarmMissionKind::General {
        return None;
    }
    Some((
        SwarmCommand {
            size: SwarmSize::Count(route.size),
            template: Some(route.template.label().to_owned()),
            mission_kind: Some(mission_kind),
            prompt: raw.to_owned(),
            prompt_budgets: Default::default(),
        },
        SwarmLaunch::Inferred(route.reason),
    ))
}

fn enabled(value: Option<&str>) -> bool {
    !value.is_some_and(|s| {
        matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "0" | "no" | "false" | "off"
        )
    })
}

fn write_verb(word: &str) -> bool {
    matches!(
        word,
        "implement"
            | "build"
            | "create"
            | "add"
            | "fix"
            | "update"
            | "migrate"
            | "refactor"
            | "replace"
            | "rewrite"
            | "extend"
            | "edit"
            | "change"
            | "remove"
            | "patch"
    )
}

// Warn on a broader set of prompts than we automatically promote. A question
// such as “Can you fix this?” still deserves a clear statement of coverage.
pub(super) fn may_request_edits(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric())
        .any(|word| write_verb(&word.to_ascii_lowercase()))
}

#[derive(Debug)]
struct Route {
    template: SwarmTemplate,
    size: usize,
    reason: &'static str,
}

/// Keep one owner for edits. Normally we need a planner and two workers
/// to benefit from concurrent analysis. With a proof requested, a single
/// worker still benefits from the mission's proof gate.
fn classify(raw: &str, capacity: usize, requires_proof: bool) -> Option<Route> {
    if capacity < 2
        || (capacity < 3 && !requires_proof)
        || raw.trim_start().starts_with(['@', '/'])
        || raw.contains("~~~")
        || raw.contains("```")
    {
        return None;
    }
    let lower = raw.trim().to_ascii_lowercase();
    let mentions = |phrases: &[&str]| phrases.iter().any(|s| lower.contains(s));
    if mentions(&[
        "read-only",
        "read only",
        "no edits",
        "no changes",
        "do not edit",
        "do not write",
        "don't edit",
        "don't write",
        "plan only",
        "only plan",
        "single agent",
        "single-agent",
        "no swarm",
        "without a swarm",
        "no agents",
        "no parallel",
        "no subagents",
    ]) || lower.ends_with('?')
    {
        return None;
    }
    let words = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty());
    let tickets = detect_intent(raw).ticket_count;
    let mut lead = words.clone();
    let mut first = lead.next()?;
    if tickets.is_some() && first.trim_start_matches('t').parse::<u8>().is_ok() {
        first = lead.next()?;
    }
    if first == "please" {
        first = lead.next()?;
    }
    if !write_verb(first) {
        return None;
    }

    let cap = capacity.min(MAX_TEAM);
    let lab = |size: usize, reason| {
        Some(Route {
            template: SwarmTemplate::Lab,
            size: size.min(cap),
            reason,
        })
    };
    if cap >= 4
        && mentions(&[
            "compare approaches",
            "compare two approaches",
            "compare alternative",
            "competing solutions",
            "evaluate alternatives",
        ])
    {
        return Some(Route {
            template: SwarmTemplate::Bulk,
            size: 4,
            reason: "competing implementations",
        });
    }
    if let Some(n) = tickets {
        return lab(n + 1, "a list of deliverables");
    }

    // Count each type of deliverable once. Repeated keywords and length
    // alone should never multiply the number of turns.
    let has = |terms: &[&str]| words.clone().any(|w| terms.contains(&w));
    let checks = [
        has(&["test", "tests", "testing", "regressions"]),
        has(&["docs", "documentation", "document", "readme"]),
        has(&["benchmark", "benchmarks", "benchmarking"]),
        has(&[
            "review",
            "audit",
            "verify",
            "verification",
            "prove",
            "proof",
        ]),
    ]
    .into_iter()
    .filter(|s| *s)
    .count();

    let components = [
        has(&["ui", "frontend", "editor", "client"]),
        has(&["api", "backend", "server", "service"]),
        has(&["storage", "database", "schema", "migrations"]),
        has(&["cli", "sdk"]),
    ]
    .into_iter()
    .filter(|s| *s)
    .count();
    if checks >= 2 || (components >= 2 && checks >= 1) {
        return lab(
            2 + checks + components.saturating_sub(1),
            "implementation and independent checks",
        );
    }
    if requires_proof {
        return lab(3, "the requested proof");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_team_to_the_request_and_runner_capacity() {
        let prompt = "Implement these fixes:\n- selection\n- clipboard\n- scrolling";
        assert_eq!(classify(prompt, 8, false).unwrap().size, 4);
        assert_eq!(classify(prompt, 3, false).unwrap().size, 3);
        assert!(classify(prompt, 2, false).is_none());
        let many = "- Fix one error\n".repeat(100);
        assert_eq!(classify(&many, usize::MAX, false).unwrap().size, MAX_TEAM);
        assert_eq!(
            classify("1. Fix parser\n2. Add tests\n3. Document usage", 4, false)
                .unwrap()
                .template,
            SwarmTemplate::Lab
        );
        assert_eq!(
            classify("Please implement the API and CLI with tests.", 8, false)
                .unwrap()
                .template,
            SwarmTemplate::Lab
        );
        assert_eq!(
            classify(
                "Build an index, compare two approaches and implement the faster one",
                8,
                false
            )
            .unwrap()
            .template,
            SwarmTemplate::Bulk
        );
    }

    #[test]
    fn requests_proof_for_a_small_edit_but_respects_questions_and_commands() {
        assert_eq!(classify("Fix the cursor", 2, true).unwrap().size, 2);
        assert!(classify("How would you fix this?", 4, true).is_none());
        assert!(classify("@queue Fix the cursor", 8, true).is_none());
    }

    #[test]
    fn leaves_questions_commands_and_narrow_requests_alone() {
        for request in [
            "Review this change:\n- API\n- tests\n- docs",
            "How do I build an API and CLI with tests?",
            "Fix the cursor and add a test",
            "Add tests, tests and more tests",
            "Implement the API, CLI and tests. Plan only.",
            "Implement this with a single agent:\n- one\n- two\n- three",
            "Implement this with tests and docs.\n```\ninput\n```",
            "  @queue implement the CLI, tests and docs",
            "/fix the CLI, tests and docs",
            "Fix timings:\n1.23 ms\n2.38 ms\n3.12 ms",
        ] {
            assert!(classify(request, 8, false).is_none(), "{request}");
        }
        assert!(enabled(None));
        for value in ["0", "no", "False", " OFF "] {
            assert!(!enabled(Some(value)));
        }
    }
}
