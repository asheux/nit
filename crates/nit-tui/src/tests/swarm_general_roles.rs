use super::*;
use crate::swarm::validator::role_can_write;

#[test]
fn general_roles_are_reply_only_in_every_mission() {
    for (role, instruction) in [
        ("analyze", "Separate observed facts from assumptions"),
        ("draft", "Write the requested content in your reply"),
        ("check", "Report met, unmet or unknown"),
    ] {
        for kind in [
            SwarmMissionKind::General,
            SwarmMissionKind::Research,
            SwarmMissionKind::ComputationalResearch,
        ] {
            assert!(kind.allows_role(role));
            for template in [
                SwarmTemplate::Lab,
                SwarmTemplate::Parallel,
                SwarmTemplate::Bulk,
            ] {
                assert!(!role_can_write(template, kind, Some(role)));
            }
        }
        let mut task = SwarmTask::pending(
            "item".into(),
            "worker".into(),
            Some(role.into()),
            vec![],
            false,
        );
        task.artifacts.push("notes".into());
        let prompt = wrap_task_prompt(
            "Prepare a briefing",
            SwarmMissionKind::General,
            &task,
            None,
            &["budget.csv".into()],
            Path::new("."),
            None,
            false,
        );
        assert!(prompt.contains(instruction), "{role}");
        assert!(prompt.contains("MODE: read-only"));
        assert!(prompt.contains("read-only commands such as cat"));
        assert!(prompt.contains("Do not edit files, run project code or take external actions"));
        assert!(prompt.contains("Read-only references"));
        assert!(prompt.contains("budget.csv"));
        assert!(prompt.contains("Leave `files`, `diffs` and `commands` empty"));
        assert!(!prompt.contains("UNKNOWN ROLE"));
        assert!(!prompt.contains(TEST_DISCIPLINE_CLAUSE));
        assert!(!prompt.contains(FINDINGS_RETRY_CLAUSE));
        assert!(!prompt.contains("\"findings\""));
        assert!(!prompt.contains(&crate::swarm::delivery::blocked_instruction()));
        assert!(prompt.trim_end().ends_with(TASK_COMPLETE_SENTINEL));
    }
}

#[test]
fn read_only_integration_delivers_the_answer_without_requesting_changes() {
    let mut contract = String::new();
    append_task_role_contract(&mut contract, false, Some("integrate"));
    assert!(contract.contains("requested answer in your reply"));
    assert!(contract.contains("Do not edit files"));
    assert!(!contract.contains("Implement"));
    assert!(!contract.contains(TEST_DISCIPLINE_CLAUSE));
}
