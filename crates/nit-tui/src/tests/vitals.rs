use super::*;

fn baseline_input() -> CriticalityInput {
    CriticalityInput {
        job_running: true,
        hb_age: Some(Duration::from_millis(1900)),
        agent_enabled: false,
        agent_connected: false,
        agent_connection_error: false,
        agent_active_tasks: false,
        ag_age: None,
        recent_errors: 0,
        fatal_error: false,
    }
}

fn last_ecg_sample(snap: &LabVitalsSnapshot) -> u64 {
    *snap.ecg_samples.last().unwrap_or(&0)
}

#[test]
fn idle_roster_only_warns_on_an_actual_link_error() {
    let idle = CriticalityInput {
        job_running: false,
        hb_age: None,
        agent_enabled: true,
        ..baseline_input()
    };
    assert_eq!(LabCriticality::classify(idle), LabCriticality::Idle);
    assert_eq!(
        LabCriticality::classify(CriticalityInput {
            agent_connection_error: true,
            ..idle
        }),
        LabCriticality::Warn
    );
    assert_eq!(
        LabCriticality::classify(CriticalityInput {
            agent_active_tasks: true,
            ..idle
        }),
        LabCriticality::Crit
    );
}

#[test]
fn criticality_boundaries_match_spec_thresholds() {
    let base = baseline_input();
    assert_eq!(LabCriticality::classify(base), LabCriticality::Ok);
    assert_eq!(
        LabCriticality::classify(CriticalityInput {
            hb_age: Some(Duration::from_secs(2)),
            ..base
        }),
        LabCriticality::Warn
    );
    assert_eq!(
        LabCriticality::classify(CriticalityInput {
            hb_age: Some(Duration::from_secs(5)),
            ..base
        }),
        LabCriticality::Hot
    );
    assert_eq!(
        LabCriticality::classify(CriticalityInput {
            hb_age: Some(Duration::from_secs(10)),
            ..base
        }),
        LabCriticality::Crit
    );
    assert_eq!(
        LabCriticality::classify(CriticalityInput {
            job_running: false,
            hb_age: None,
            ..base
        }),
        LabCriticality::Idle
    );
}

#[test]
fn sampler_flatlines_then_spikes_on_real_event() {
    let mut vitals = VitalsState::new(24);
    let mut now = Instant::now();
    let dt = Duration::from_millis(100);
    let mut idle_last = 0;

    for _ in 0..30 {
        now += dt;
        let snap = vitals.tick(now, dt, false, AgentVitalsState::disabled());
        idle_last = last_ecg_sample(&snap);
    }
    assert!(
        idle_last <= 20,
        "idle signal should remain low, got {idle_last}"
    );

    vitals.record_job_event(now);
    now += dt;
    let spike = last_ecg_sample(&vitals.tick(now, dt, true, AgentVitalsState::disabled()));
    assert!(spike > idle_last + 35, "expected spike above idle");

    now += dt;
    let decay = last_ecg_sample(&vitals.tick(now, dt, true, AgentVitalsState::disabled()));
    assert!(decay < spike, "signal should decay after spike");
}

#[test]
fn sampler_does_not_pin_full_scale_under_continuous_events() {
    let mut vitals = VitalsState::new(32);
    let mut now = Instant::now();
    let dt = Duration::from_millis(50);
    let mut tail = Vec::new();

    for i in 0..120 {
        now += dt;
        vitals.record_job_event(now);
        let snap = vitals.tick(now, dt, true, AgentVitalsState::disabled());
        if i >= 90 {
            tail.push(last_ecg_sample(&snap));
        }
    }

    assert!(
        tail.iter().any(|v| *v < 95),
        "continuous events should not lock ECG at full bar: {tail:?}"
    );
    let min = tail.iter().min().copied().unwrap_or(0);
    let max = tail.iter().max().copied().unwrap_or(0);
    assert!(
        max.saturating_sub(min) >= 12,
        "continuous events should still oscillate, tail={tail:?}"
    );
}

#[test]
fn heartbeat_tracker_throttles_to_avoid_zero_age_lock() {
    let mut hb = HeartbeatTracker::default();
    let start = Instant::now();
    hb.record(start);
    hb.record(start + Duration::from_millis(30));

    let age = hb
        .age(start + Duration::from_millis(30))
        .unwrap_or_default();
    assert!(
        age >= Duration::from_millis(30),
        "throttled heartbeat should not refresh too quickly"
    );
}

#[test]
fn idle_redraws_do_not_generate_activity_or_keep_a_spike_alive() {
    let mut vitals = VitalsState::default();
    let mut now = Instant::now();
    let dt = Duration::from_millis(250);
    let idle = AgentVitalsState::disabled();
    assert_eq!(last_ecg_sample(&vitals.tick(now, dt, false, idle)), 0);
    vitals.record_agent_events(now, u64::MAX);
    assert!(last_ecg_sample(&vitals.tick(now, dt, false, idle)) > 0);
    for _ in 0..64 {
        now += dt;
        vitals.tick(now, dt, false, idle);
    }
    let snap = vitals.tick(now, dt, false, idle);
    assert_eq!(snap.waveform(28), "▁".repeat(28));
    assert_eq!(snap.criticality, LabCriticality::Idle);
}

#[test]
fn error_bursts_keep_only_the_timestamps_needed_for_severity() {
    let mut errors = SlidingWindowCounter::new(ERROR_WINDOW);
    let now = Instant::now();
    for i in 0..10_000 {
        errors.add(now + Duration::from_millis(i));
    }
    assert_eq!(errors.timestamps.len(), 3);
    let last = now + Duration::from_millis(9999) + ERROR_WINDOW;
    assert_eq!(errors.count(last), 1);
    assert_eq!(errors.count(last + Duration::from_millis(1)), 0);
}
