use super::{summarize, Observation, Report, Revisions, State, Topic};
use nit_utils::SplitMix64;
use std::time::Instant;

const TIMER: &str = "game/timer.rs";

fn topic() -> Topic {
    Topic {
        file: TIMER.into(),
        claim: "cooldown".into(),
    }
}

fn check(source: &str, method: &str, case: &str, pass: bool, revision: &str) -> Report {
    Report::check(
        topic(),
        Observation {
            source: source.into(),
            method: method.into(),
            case: case.into(),
            pass,
            revision: Some(revision.into()),
        },
    )
}

#[test]
fn forwarded_evidence_requires_an_exact_inbox_match_and_excludes_the_recipient() {
    let revisions = Revisions::from([(TIMER.into(), "v1".into())]);
    let a = check("a", "test", "zero", true, "v1");
    assert_eq!(a.original().unwrap().source, "a");
    assert!(Report::forward(topic(), std::iter::empty()).is_none());
    let other_file = Topic {
        file: "ui/timer.rs".into(),
        ..topic()
    };
    let other_claim = Topic {
        claim: "duration".into(),
        ..topic()
    };
    for unrelated in [other_file, other_claim] {
        assert!(Report::forward(unrelated, std::iter::once(&a)).is_none());
    }

    let relay = Report::forward(topic(), std::iter::once(&a)).unwrap();
    assert!(relay.original().is_none());
    assert!(summarize(std::iter::once(&relay), &revisions, Some("a")).is_empty());
    let b = check("b", "test", "zero", false, "v1");
    let merged = Report::forward(topic(), [&a, &relay, &b].into_iter()).unwrap();
    let view = |recipient| summarize(std::iter::once(&merged), &revisions, recipient);
    assert_eq!(view(None)[0].state, State::Contested);
    let for_a = view(Some("a"));
    assert_eq!(for_a[0].state, State::Refuted);
    assert_eq!(for_a[0].sources, ["b".into()].into());
    assert_eq!(view(Some("b"))[0].state, State::Supported);
}

#[test]
fn partial_receipts_can_only_relay_checks_the_recipient_actually_saw() {
    let revisions = Revisions::from([(TIMER.into(), "v1".into())]);
    let observations = [
        check("a", "test", "zero", true, "v1"),
        check("b", "test", "three", false, "v1"),
        check("c", "test", "four", true, "v1"),
    ];
    let all = Report::forward(topic(), observations.iter()).unwrap();
    let mut visible = all.clone();
    assert!(visible.retain_checks(|_| true));
    assert!(std::sync::Arc::ptr_eq(&visible.roots, &all.roots));
    let mut calls = 0;
    assert!(visible.retain_checks(|obs| {
        calls += 1;
        !obs.pass
    }));
    assert_eq!(calls, 3);
    assert!(visible.original().is_none());
    let relay = Report::forward(topic(), std::iter::once(&visible)).unwrap();
    let row = &summarize(std::iter::once(&relay), &revisions, None)[0];
    assert_eq!((row.support, row.against, row.forwards), (0, 1, 1));
    assert_eq!(row.sources, ["b".into()].into());
    assert_eq!(all.roots.len(), 3);
    assert!(!visible.retain_checks(|_| false));
    assert!(std::sync::Arc::ptr_eq(&visible.roots, &relay.roots));
}

#[test]
fn rejoining_thousands_of_identical_relays_shares_roots_and_counts_deliveries() {
    const WORKERS: usize = 4096;
    let revisions = Revisions::from([(TIMER.into(), "v1".into())]);
    let reports: Vec<_> = (0..WORKERS)
        .map(|i| {
            check(
                &i.to_string(),
                "test",
                &i.to_string(),
                i + 1 < WORKERS,
                "v1",
            )
        })
        .collect();
    let batch = Report::forward(topic(), reports.iter()).unwrap();
    let start = Instant::now();
    let relays: Vec<_> = (0..WORKERS)
        .map(|_| Report::forward(topic(), std::iter::once(&batch)).unwrap())
        .collect();
    let rejoined = Report::forward(topic(), relays.iter()).unwrap();
    assert!(std::sync::Arc::ptr_eq(&batch.roots, &rejoined.roots));
    let rows = summarize(relays.iter(), &revisions, Some("0"));
    eprintln!(
        "4096 relays of 4096 checks merged and summarized in {:?}",
        start.elapsed()
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, State::Contested);
    assert_eq!(rows[0].support, WORKERS - 2);
    assert_eq!(rows[0].against, 1);
    assert_eq!(rows[0].forwards, (WORKERS - 1) * WORKERS);
    assert_eq!(rows[0].example_failure.as_deref(), Some("test/4095"));
}

#[test]
fn repeated_forwarding_converges_without_inventing_support() {
    let revisions = Revisions::from([(TIMER.into(), "v1".into())]);
    let source = check("origin", "test", "zero", true, "v1");
    let fan_in: Vec<_> = (0..256)
        .map(|_| Report::forward(topic(), std::iter::once(&source)).unwrap())
        .collect();
    let summaries = summarize(fan_in.iter(), &revisions, None);
    assert_eq!(summaries.len(), 1);
    let row = &summaries[0];
    assert_eq!((row.support, row.against, row.forwards), (1, 0, 256));
    assert_eq!(row.action(), "tentative");
    assert_eq!(row.sources, ["origin".into()].into());

    // Rejoining multiple paths must not multiply the history at each hop.
    let mut relay = Report::forward(topic(), fan_in.iter()).unwrap();
    let fixed = summarize(std::iter::once(&relay), &revisions, None);
    assert_eq!(fixed[0].forwards, 1);
    for _ in 0..32 {
        relay = Report::forward(topic(), [&relay, &relay].into_iter()).unwrap();
        assert_eq!(summarize(std::iter::once(&relay), &revisions, None), fixed);
    }
}

#[test]
fn mixed_512_reports_preserve_253_distinct_sectors_and_one_counterexample_in_any_order() {
    let revisions = Revisions::from([(TIMER.into(), "v1".into())]);
    let mut reports: Vec<_> = (0..253)
        .map(|sector| {
            let backend = if sector % 2 == 0 { "codex" } else { "claude" };
            check(
                &format!("{backend}-{sector}"),
                "test",
                &format!("sector-{sector}"),
                true,
                "v1",
            )
        })
        .collect();
    let distinct = summarize(reports.iter(), &revisions, None);
    assert_eq!(distinct[0].support, 253);
    assert_eq!(distinct[0].sources.len(), 253);
    assert_eq!(distinct[0].action(), "corroborated");

    // A shared dependency can return via many branches. Exclude the
    // receiving task before counting the distinct cases that remain.
    let shared = Report::forward(topic(), reports.iter()).unwrap();
    let start = Instant::now();
    let rejoined = summarize(
        std::iter::repeat_n(&shared, 512),
        &revisions,
        Some("codex-0"),
    );
    eprintln!(
        "512 copies of one 253-case report summarized in {:?}",
        start.elapsed()
    );
    assert_eq!(rejoined[0].support, 252);
    assert_eq!(rejoined[0].sources.len(), 252);
    assert!(!rejoined[0].sources.contains("codex-0"));

    let relay = Report::forward(topic(), reports[..1].iter()).unwrap();
    reports.extend(std::iter::repeat_n(relay, 256));
    // Even a new sender cannot turn an identical observation into a new case.
    reports.push(check("repeat", "test", "sector-0", true, "v1"));
    reports.push(check("late", "test", "sector-0", false, "v0"));
    reports.push(check("counterexample", "test", "sector-0", false, "v1"));
    assert_eq!(reports.len(), 512);
    let expected = summarize(reports.iter(), &revisions, None);
    assert_eq!(expected.len(), 1);
    let row = &expected[0];
    assert_eq!(row.state, State::Contested);
    assert_eq!(
        (row.support, row.against, row.stale, row.forwards),
        (253, 1, 1, 256)
    );
    assert_eq!(row.example_failure.as_deref(), Some("test/sector-0"));
    assert_eq!(row.checks.len(), 255);
    let repeated = row
        .checks
        .iter()
        .find(|c| c.case == "sector-0" && c.pass)
        .unwrap();
    assert_eq!(repeated.sources, ["codex-0".into(), "repeat".into()].into());

    let mut rng = SplitMix64::new(42);
    let start = Instant::now();
    for _ in 0..32 {
        for i in (1..reports.len()).rev() {
            reports.swap(i, rng.next_bounded(i as u64 + 1) as usize);
        }
        assert_eq!(summarize(reports.iter(), &revisions, None), expected);
    }
    eprintln!(
        "32 shuffles, summaries and comparisons of 512 reports in {:?}",
        start.elapsed()
    );
}

#[test]
fn changing_one_file_retires_both_outcomes_until_a_fresh_check_arrives() {
    let mut revisions = Revisions::from([
        (TIMER.into(), "v1".into()),
        ("ui/timer.rs".into(), "v1".into()),
    ]);
    let mut other = check("display", "test", "zero", true, "v1");
    other.topic.file = "ui/timer.rs".into();
    let prior = [
        check("a", "test", "zero", false, "v1"),
        check("b", "test", "one", true, "v1"),
    ];
    let mut reports = vec![Report::forward(topic(), prior.iter()).unwrap(), other];
    let initial = summarize(reports.iter(), &revisions, None);
    assert_eq!(initial[0].state, State::Contested);
    assert_eq!(initial[1].state, State::Supported);

    revisions.remove(TIMER);
    let mut missing = summarize(reports.iter(), &revisions, None);
    assert_eq!(missing[0].current_revision, None);
    assert_eq!(missing[0].state, State::Unresolved);
    assert_eq!(
        (missing[0].support, missing[0].against, missing[0].stale),
        (0, 0, 2)
    );
    assert!(missing[0].example_failure.is_none());
    assert_eq!(missing[1], initial[1]);
    revisions.insert(TIMER.into(), "v2".into());
    missing[0].current_revision = Some("v2".into());
    assert_eq!(summarize(reports.iter(), &revisions, None), missing);

    reports.push(check("a", "test", "zero", true, "v2"));
    let fresh = summarize(reports.iter(), &revisions, None);
    assert_eq!(fresh[0].topic, topic());
    assert_eq!(fresh[0].state, State::Supported);
    assert_eq!(
        (fresh[0].support, fresh[0].against, fresh[0].stale),
        (1, 0, 2)
    );
    assert_eq!(fresh[1], initial[1]);
}

#[test]
fn missing_and_conflicting_checks_take_priority_over_repeated_agreement() {
    let revisions = Revisions::from([(TIMER.into(), "v1".into())]);
    let for_claim = |claim: &str, method, pass, revision| {
        let mut report = check("review", method, "zero", pass, revision);
        report.topic.claim = claim.into();
        report
    };
    let reports = [
        for_claim("a", "test", true, "v1"),
        for_claim("a", "replay", true, "v1"),
        for_claim("b", "test", true, "v1"),
        for_claim("c", "test", true, "old"),
        for_claim("d", "test", false, "v1"),
        for_claim("e", "test", false, "v1"),
        for_claim("e", "replay", true, "v1"),
    ];
    let rows = summarize(reports.iter(), &revisions, None);
    assert_eq!(rows, summarize(reports.iter().rev(), &revisions, None));
    assert_eq!(
        rows.iter()
            .map(|r| r.topic.claim.as_str())
            .collect::<Vec<_>>(),
        ["e", "d", "c", "b", "a"]
    );
}

#[test]
fn corroboration_requires_different_current_checks_and_original_tasks() {
    let revisions = Revisions::from([(TIMER.into(), "now".into())]);
    let mut notes = vec![
        check("reader", "test", "zero", true, "now"),
        check("reader", "test", "three", true, "now"),
        check("other", "trace", "four", true, "old"),
    ];
    let rating = |reports: &[Report]| summarize(reports.iter(), &revisions, None)[0].action();
    assert_eq!(rating(&notes), "tentative");
    notes.push(check("other", "test", "four", true, "now"));
    assert_eq!(rating(&notes), "corroborated");
    notes.push(check("third", "test", "zero", false, "now"));
    assert_eq!(rating(&notes), "reproduce conflicting results");
    let echoes = [
        check("one", "test", "zero", true, "now"),
        check("two", "test", "zero", true, "now"),
    ];
    assert_eq!(rating(&echoes), "tentative");
}
