//! Scan saved source without running project code. Only the guards and
//! input bytes recorded in the certificate are part of the branch model.
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use nit_core::genome_report::delta::is_generated;
use nit_core::guard_check::{
    self, AnalysisError, GuardCheck, UnmodeledConditions, MAX_UNMODELED_LOCATIONS,
};
use nit_core::verification::{
    EarlierAgentModels, ModelEvidence, ScanScope, VerificationTurn, VerificationVerdict,
    WorkspaceCoverage,
};
use nit_core::{AppState, VerificationRecord};
use nit_verify::{certificate::GUARD_CHECKER, Check, Report, Verdict};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_FILES: usize = 4096;
const MAX_FILE: u64 = 512 * 1024;
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_GUARDS: usize = 512;
const MAX_ISSUES: usize = 32;
const AUDIT: Duration = Duration::from_secs(5);
const AUDIT_GROUPS: usize = 12;

struct Sample {
    coverage: WorkspaceCoverage,
    label: String,
    record: Option<VerificationRecord>,
}

enum Update {
    Progress(usize),
    Done(Box<Sample>),
    Invalidated,
}

struct Request {
    root: PathBuf,
    ignored: Vec<String>,
    turn: Option<Arc<VerificationTurn>>,
    updates: Sender<Update>,
    quit: Receiver<()>,
    changes: Receiver<PathBuf>,
}

impl Request {
    fn scan(self, cache: &mut Cache) {
        let Self {
            root,
            ignored,
            turn,
            updates,
            quit,
            changes,
        } = self;
        if quit.try_recv() != Err(TryRecvError::Empty) {
            return;
        }
        let mut next = Instant::now();
        let progress = |coverage: &WorkspaceCoverage| {
            if quit.try_recv() != Err(TryRecvError::Empty) {
                return false;
            }
            if coverage.visited > 0 && Instant::now() >= next {
                next = Instant::now() + Duration::from_millis(80);
                return updates.send(Update::Progress(coverage.visited)).is_ok();
            }
            true
        };
        // No open buffer, Git diff, workspace iterator or unrelated files
        // enter a runner's batch. Only an operator can request the walk.
        let result = if let Some(turn) = turn {
            let coverage = WorkspaceCoverage {
                scope: ScanScope::Agent(turn.agent.clone()),
                truncated: turn.truncated,
                ..Default::default()
            };
            // Normalize separators and internal "." components before turning
            // reported paths into certificate input names. Keep ".." and
            // symlinks intact for read_source to reject.
            let paths = turn.paths.iter().map(|p| Ok(p.components().collect()));
            check_scope(&root, paths, cache, coverage, progress)
        } else {
            check(
                &root,
                crate::file_watcher::startup_files(&root, ignored),
                cache,
                progress,
            )
        };
        let Some(result) = result else { return };
        if !unchanged(&root, cache, None) {
            let _ = updates.send(Update::Invalidated);
            return;
        }
        if updates.send(Update::Done(Box::new(result))).is_err() {
            return;
        }
        // A save can retire a result, never start a scan. Delayed mtime
        // notifications for the bytes just checked are common after a turn.
        let mut group = 0;
        let audit = crossbeam_channel::tick(AUDIT);
        loop {
            let current = crossbeam_channel::select! {
                recv(quit) -> _ => return,
                recv(changes) -> event => {
                    let Ok(path) = event else { return };
                    let mut left = MAX_FILE;
                    cache.get(&path).is_some_and(|old| matches_input(&root, &path, old, &mut left))
                }
                recv(audit) -> _ => {
                    let current = unchanged(&root, cache, Some(group));
                    group = (group + 1) % AUDIT_GROUPS;
                    current
                }
            };
            if !current {
                let _ = updates.send(Update::Invalidated);
                return;
            }
        }
    }
}

struct Active {
    turn: Option<Arc<VerificationTurn>>,
    earlier_models: Option<Arc<EarlierAgentModels>>,
    updates: Receiver<Update>,
    _cancel: Sender<()>,
    changes: Sender<PathBuf>,
}

pub(super) struct SourceWatch {
    requests: Sender<Request>,
    active: Option<Active>,
}

impl SourceWatch {
    pub(super) fn start() -> Self {
        let (requests, rx) = crossbeam_channel::unbounded::<Request>();
        // The worker starts idle. No startup verification or scheduling
        // from file-watcher events, even for a remembered proof.
        let _ = std::thread::Builder::new()
            .name("nit-source-check".into())
            .spawn(move || {
                // A one-file turn must not evict the last workspace scan or
                // revalidate unrelated files. Both caches retain digests and
                // bounded results only. Each pass rereads its actual inputs.
                let mut workspace = Cache::new();
                let mut agent = Cache::new();
                for request in rx {
                    let cache = if request.turn.is_some() {
                        &mut agent
                    } else {
                        &mut workspace
                    };
                    request.scan(cache);
                }
            });
        Self {
            requests,
            active: None,
        }
    }

    fn reset(state: &mut AppState, coverage: WorkspaceCoverage) {
        let panel = &mut state.verification;
        panel.source_record = None;
        panel.coverage = coverage;
        if panel.harness.is_none() {
            panel.checker = GUARD_CHECKER.into();
            panel.current = None;
            panel.running_since = panel.coverage.running_since;
        }
    }

    fn run(&mut self, state: &mut AppState, turn: Option<VerificationTurn>) -> String {
        let (updates, rx) = crossbeam_channel::unbounded();
        let (stop, quit) = crossbeam_channel::bounded(0);
        let (changes, events) = crossbeam_channel::bounded(128);
        let turn = turn.map(Arc::new);
        // Retain one model batch across unrelated agent edits, separately from
        // the live scan. A new model attempt supersedes it even if reading fails.
        // Inspect the full request, not just the paths previewed by the report.
        let previous = &mut state.verification.coverage;
        let earlier_models = turn.as_ref().and_then(|next| {
            let ScanScope::Agent(agent) = &previous.scope else {
                return None;
            };
            if previous.truncated
                || next.truncated
                || next
                    .paths
                    .iter()
                    .any(|p| crate::file_watcher::is_model_file(p))
            {
                return None;
            }
            if previous.models.is_empty() {
                return previous.earlier_models.take();
            }
            Some(Arc::new(EarlierAgentModels {
                agent: agent.clone(),
                models: std::mem::take(&mut previous.models),
            }))
        });
        self.active = Some(Active {
            turn: turn.clone(),
            earlier_models,
            updates: rx,
            _cancel: stop,
            changes,
        });
        state.verification.agent_only = false;
        let (scope, label) = if let Some(turn) = &turn {
            let matches = turn
                .paths
                .iter()
                .any(|p| state.verification.watched_paths.contains(p));
            state.verification.agent_only = !matches;
            (
                ScanScope::Agent(turn.agent.clone()),
                format!("Checking files reported by {}", turn.agent),
            )
        } else {
            (ScanScope::Workspace, "Checking workspace".to_owned())
        };
        Self::reset(
            state,
            WorkspaceCoverage {
                scope,
                running_since: Some(Instant::now()),
                ..Default::default()
            },
        );
        // A spawn failure or panic disconnects the receiver, handled in tick.
        let _ = self.requests.send(Request {
            root: state.workspace_root.clone(),
            ignored: if turn.is_none() {
                state.gitignored_dirs.clone()
            } else {
                Vec::new()
            },
            turn,
            updates,
            quit,
            changes: events,
        });
        label
    }

    pub(super) fn changed(&mut self, state: &mut AppState, path: &Path) {
        let Some(active) = &self.active else { return };
        let Ok(relative) = path.strip_prefix(&state.workspace_root) else {
            return;
        };
        if !crate::file_watcher::is_verification_file(relative) {
            return;
        }
        // Turn paths arrive sorted and deduplicated. Unrelated edits never
        // wake the worker or consume its bounded notification queue.
        if active.turn.as_ref().is_some_and(|turn| {
            turn.paths
                .binary_search_by(|p| p.as_path().cmp(path))
                .is_err()
        }) {
            return;
        }
        if active.changes.try_send(path.to_owned()).is_err() {
            // On overload prefer losing a live indicator to dropping an
            // invalidation. History remains inspectable as a snapshot.
            self.retire(state);
        }
    }

    fn retire(&mut self, state: &mut AppState) -> String {
        self.active = None;
        let was_agent_only = std::mem::take(&mut state.verification.agent_only);
        Self::reset(state, WorkspaceCoverage::default());
        state.verification.finish_pending_scan_view();
        let label = "Saved source changed · verify on demand".to_owned();
        if was_agent_only
            || state.verification.harness.is_none()
            || state.verification.proof_waiting
        {
            state.verification_status = Some(label.clone());
        }
        label
    }

    pub(super) fn tick(&mut self, state: &mut AppState) -> Option<String> {
        if state.verification.coverage.running_since.is_none() {
            if std::mem::take(&mut state.verification.scan_requested) {
                return Some(self.run(state, None));
            }
            if let Some(turn) = state.verification.pending_turns.pop_front() {
                return Some(self.run(state, Some(turn)));
            }
        }
        let active = self.active.as_mut()?;
        let rx = &active.updates;
        let panel = &mut state.verification;
        // An invalidation queued behind Done must supersede it.
        match rx.try_iter().last().map_or_else(|| rx.try_recv(), Ok) {
            Ok(Update::Progress(visited)) => {
                // The scope and start time are already installed by run().
                // Model evidence belongs only to a completed, revalidated batch.
                panel.coverage.visited = visited;
                Some(format!("Checking saved source · {visited} files"))
            }
            Ok(Update::Done(result)) => {
                panel.coverage = result.coverage;
                if panel.coverage.models.is_empty() {
                    panel.coverage.earlier_models = active.earlier_models.take();
                }
                if panel.harness.is_none() {
                    panel.running_since = None;
                }
                if let Some(record) = result.record {
                    if panel.harness.is_some() && panel.coverage.scope == ScanScope::Workspace {
                        panel.source_record = Some(record.into());
                    } else {
                        panel.push_source(record);
                    }
                }
                panel.finish_pending_scan_view();
                Some(result.label)
            }
            Ok(Update::Invalidated) => Some(self.retire(state)),
            Err(TryRecvError::Disconnected) => {
                self.active = None;
                panel.source_record = None;
                panel.coverage.running_since = None;
                panel.coverage.unavailable = true;
                if panel.harness.is_none() {
                    panel.current = None;
                    panel.running_since = None;
                }
                panel.finish_pending_scan_view();
                Some("Source check unavailable".into())
            }
            Err(TryRecvError::Empty) => None,
        }
    }
}

// The cache holds only the current pass's digests and bounded model results.
// Never cache source text or infer freshness from a timestamp.
type Cache = HashMap<PathBuf, Analysis>;

struct Analysis {
    digest: blake3::Hash,
    guards: Result<Vec<GuardCheck>, AnalysisError>,
    unmodeled: UnmodeledConditions,
    more: bool,
    warning: Option<String>,
    model: Option<ModelEvidence>,
}

impl Analysis {
    fn read(previous: Option<Self>, text: &str, path: &Path, limit: usize) -> Self {
        let digest = blake3::hash(text.as_bytes());
        let mut analysis = previous
            .filter(|old| {
                old.digest == digest
                    && match &old.guards {
                        // A smaller prefix may not reach all previously seen
                        // omissions. Recompute it when the counts could change.
                        Ok(found) => {
                            (!old.more || found.len() >= limit)
                                && (found.len() <= limit || old.unmodeled.count == 0)
                        }
                        Err(reason) => matches!(reason, AnalysisError::Syntax { .. }),
                    }
            })
            .unwrap_or_else(|| {
                let model = crate::file_watcher::is_model_file(path);
                // The extra match detects truncation. Count only unsupported
                // candidates seen before it, never the extra match itself.
                let mut unmodeled = UnmodeledConditions::default();
                let guards = if model {
                    Ok(Vec::new())
                } else {
                    guard_check::analyze_for_scan(text, path, limit + 1).map(|(found, skipped)| {
                        unmodeled = skipped;
                        found
                    })
                };
                Self {
                    digest,
                    guards,
                    unmodeled,
                    warning: crate::file_watcher::text_warning(text),
                    model: model.then(|| check_model(text, digest)),
                    more: false,
                }
            });
        if let Ok(guards) = &mut analysis.guards {
            if guards.len() > limit {
                guards.truncate(limit);
                guards.shrink_to_fit();
                analysis.more = true;
            }
        }
        analysis
    }
}

// Revalidate every analyzed file before publishing. While idle, recheck
// modeled inputs every five seconds and rotate through the rest in a minute.
fn unchanged(root: &Path, cache: &Cache, group: Option<usize>) -> bool {
    let mut remaining = MAX_BYTES;
    cache.iter().enumerate().all(|(i, (path, analysis))| {
        if group.is_some_and(|g| i % AUDIT_GROUPS != g)
            && analysis.model.is_none()
            && !analysis
                .guards
                .as_ref()
                .is_ok_and(|guards| !guards.is_empty())
        {
            return true;
        }
        matches_input(root, path, analysis, &mut remaining)
    })
}

fn matches_input(root: &Path, path: &Path, analysis: &Analysis, remaining: &mut u64) -> bool {
    read_source(root, path, remaining)
        .is_ok_and(|text| blake3::hash(text.as_bytes()) == analysis.digest)
}

fn check(
    root: &Path,
    paths: impl Iterator<Item = Result<PathBuf, PathBuf>>,
    cache: &mut Cache,
    progress: impl FnMut(&WorkspaceCoverage) -> bool,
) -> Option<Sample> {
    let coverage = WorkspaceCoverage {
        scope: ScanScope::Workspace,
        ..Default::default()
    };
    check_scope(root, paths, cache, coverage, progress)
}

fn check_scope(
    root: &Path,
    paths: impl Iterator<Item = Result<PathBuf, PathBuf>>,
    cache: &mut Cache,
    mut coverage: WorkspaceCoverage,
    mut progress: impl FnMut(&WorkspaceCoverage) -> bool,
) -> Option<Sample> {
    let started = Instant::now();
    let mut remaining = MAX_BYTES;
    let mut previous = std::mem::take(cache);
    // Sample one location per file before taking second or later locations.
    // A long first file shouldn't hide an unsupported guard in another file.
    let mut locations: Vec<(usize, String)> = Vec::new();
    let mut report = Report {
        verdict: Verdict::Verified,
        checker: GUARD_CHECKER.into(),
        harness: String::new(),
        inputs_blake3: Default::default(),
        unwind: 0,
        checks: Vec::new(),
        reason: String::new(),
    };
    for path in paths {
        if !progress(&coverage) {
            // A burst of edits can interrupt a warm scan long before it
            // reaches the unchanged files. Keep those results within budget.
            let mut slots = MAX_GUARDS - coverage.guards;
            for (path, old) in previous {
                if cache.len() >= MAX_FILES {
                    break;
                }
                let len = old.guards.as_ref().map_or(0, Vec::len);
                if len <= slots {
                    slots -= len;
                    cache.insert(path, old);
                }
            }
            return None;
        }
        if coverage.visited == MAX_FILES || remaining == 0 {
            coverage.truncated = true;
            break;
        }
        coverage.visited += 1;
        let path = match path {
            Ok(path) => path,
            Err(path) => {
                let relative = path.strip_prefix(root).unwrap_or(Path::new("<external>"));
                let label = if relative.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    relative
                };
                issue(&mut coverage, label, "could not traverse workspace");
                continue;
            }
        };
        let relative = path.strip_prefix(root).unwrap_or(Path::new("<external>"));
        let Some(name) = relative.to_str().filter(|name| {
            name.len() <= 256
                && !name.chars().any(unsafe_char)
                && name.as_bytes().get(1) != Some(&b':')
                && (cfg!(windows) || !name.contains('\\'))
        }) else {
            issue(&mut coverage, relative, "unsupported path");
            continue;
        };
        if matches!(coverage.scope, ScanScope::Agent(_)) && coverage.paths.len() < MAX_ISSUES {
            coverage.paths.push(name.to_owned());
        }
        let text = match read_source(root, &path, &mut remaining) {
            Ok(text) => text,
            Err(reason) => {
                issue(&mut coverage, relative, reason);
                continue;
            }
        };
        // The file and byte budgets apply to models too. The number of
        // diagnostic examples shown in the pane must not limit verification.
        let analysis = Analysis::read(
            previous.remove(&path),
            &text,
            &path,
            MAX_GUARDS - coverage.guards,
        );
        coverage.truncated |= analysis.more;
        let entry = cache.entry(path.clone()).or_insert(analysis);
        if let Some(warning) = &entry.warning {
            coverage.text_warnings += 1;
            if coverage.issues.len() < MAX_ISSUES {
                coverage.issues.push(format!("{warning} · {name}"));
            }
        }
        if let Some(model) = &entry.model {
            coverage.models.push(ModelEvidence {
                path: name.to_owned(),
                ..model.clone()
            });
            continue;
        }
        let guards = match &entry.guards {
            Ok(guards) => {
                coverage.parsed += 1;
                guards
            }
            Err(AnalysisError::Other("unsupported language")) => {
                coverage.text_only += 1;
                continue;
            }
            Err(reason) => {
                issue(&mut coverage, relative, *reason);
                continue;
            }
        };
        let label = nit_core::languages::detect_by_path(&path).map_or("unknown", |info| info.label);
        let language = coverage.languages.entry(label).or_default();
        language.parsed += 1;
        language.conditions += guards.len();
        language.unmodeled_conditions += entry.unmodeled.count;
        coverage.unmodeled_conditions += entry.unmodeled.count;
        for (index, line) in entry.unmodeled.lines.iter().enumerate() {
            let at = locations.partition_point(|(rank, _)| *rank <= index);
            if at >= MAX_UNMODELED_LOCATIONS {
                break;
            }
            locations.insert(at, (index, format!("{name}:{line}")));
            locations.truncate(MAX_UNMODELED_LOCATIONS);
        }
        if guards.is_empty() {
            continue;
        }
        coverage.guards += guards.len();
        coverage.guard_files += 1;
        report
            .inputs_blake3
            .insert(name.into(), entry.digest.to_string());
        for guard in guards {
            let mut witness = Vec::new();
            if let Some((yes, no)) = &guard.assignments {
                for (outcome, values) in [(true, yes), (false, no)] {
                    if let Some(values) = values {
                        witness.push(format!("{values} → {outcome}"));
                    }
                }
            } else {
                for (outcome, value) in [(true, guard.when_true), (false, guard.when_false)] {
                    if let Some(x) = value {
                        witness.push(format!("{} = {x} → {outcome}", guard.variable));
                    }
                }
            }
            let passes = witness.len() == 2;
            if report.checks.is_empty() || (!passes && report.verdict == Verdict::Verified) {
                report.harness = name.into();
            }
            if !passes {
                report.verdict = Verdict::Counterexample;
                coverage.constant += 1;
                language.constant += 1;
            }
            report.checks.push(Check {
                property: format!("if #{} · both outcomes possible", report.checks.len() + 1),
                description: if passes {
                    "True and false are both possible".into()
                } else if let Some((yes, _)) = &guard.assignments {
                    format!("Always {} in this model", yes.is_some())
                } else {
                    format!(
                        "Always {} for integer {}",
                        guard.when_true.is_some(),
                        guard.variable
                    )
                },
                harness_assertion: false,
                location: format!("{name}:{}:{}", guard.line, guard.column),
                status: if passes { "SUCCESS" } else { "FAILURE" }.into(),
                witness,
            });
        }
    }
    coverage.unmodeled_locations = locations
        .into_iter()
        .map(|(_, location)| location)
        .collect();
    let scope = match &coverage.scope {
        ScanScope::Agent(agent) => format!("Files reported by {agent}"),
        _ => "Workspace".to_owned(),
    };
    let mut counts = format!(
        "{scope} · {} scanned · {} parsed · {} · {} skipped {}{}",
        coverage.visited,
        coverage.parsed,
        if coverage.errors == 1 {
            "1 parser warning".into()
        } else {
            format!("{} parser warnings", coverage.errors)
        },
        coverage.skipped,
        if coverage.skipped == 1 {
            "file"
        } else {
            "files"
        },
        if coverage.truncated {
            " · partial"
        } else {
            ""
        }
    );
    if coverage.unmodeled_conditions > 0 {
        counts.push_str(&format!(" · {} unmodeled", coverage.unmodeled_conditions));
    }
    if coverage.text_only + coverage.text_warnings > 0 {
        counts.push_str(&format!(
            " · {} text only · {} text warnings",
            coverage.text_only, coverage.text_warnings
        ));
    }
    if !coverage.models.is_empty() {
        counts.push_str(&format!(
            " · {} models · {} model issues",
            coverage.models.len(),
            coverage.model_problems()
        ));
    }
    if report.checks.is_empty() {
        return Some(Sample {
            coverage,
            label: counts,
            record: None,
        });
    }
    let label = format!(
        "{} · {} constant · {counts}",
        condition_count(coverage.guards),
        coverage.constant
    );
    report.reason = format!("{label}. Each condition is checked independently. Names represent stable, independent integers or booleans. Source types, aliasing, macros and prior branches are outside this model.");
    Some(Sample {
        coverage,
        label,
        record: Some(crate::verification::summarize(
            &report,
            None,
            started.elapsed(),
            0,
        )),
    })
}

fn condition_count(n: usize) -> String {
    if n == 1 {
        "1 condition".into()
    } else {
        format!("{n} conditions")
    }
}

// Workspace evidence is a short preview. Quote labels that could be
// mistaken for a separator, an empty trace or an omission marker. Keep
// complete labels so an abbreviated witness never looks replayable.
fn quoted_label(label: &str, output: bool) -> String {
    let mut encoded = format!("{label:?}");
    // At a line break, padding can swallow even preserved trailing spaces.
    // A literal backslash is already doubled by Debug before this rewrite.
    if output
        || (label.contains(' ')
            && label
                .chars()
                .any(|c| unicode_width::UnicodeWidthChar::width(c) == Some(2)))
        || label.starts_with(' ')
        || label.ends_with(' ')
        || label.contains("  ")
    {
        encoded = encoded.replace(' ', r"\x20");
    }
    if encoded.chars().count() <= 132 {
        encoded
    } else {
        format!("… ({} bytes, see --model --json)", label.len())
    }
}

fn model_label(label: &str) -> String {
    if label
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    {
        label.to_owned()
    } else {
        quoted_label(label, false)
    }
}

fn model_trace(events: &[String]) -> String {
    if events.is_empty() {
        return "initial state".to_owned();
    }
    // Even with two 132-character state or output labels, the entire
    // diagnostic, separators and omission notice fit in 512 characters.
    let mut text = String::new();
    let mut width = 0;
    for event in events.iter().take(5) {
        let label = model_label(event);
        let separator = if text.is_empty() { "" } else { " → " };
        width += separator.chars().count() + label.chars().count();
        if width > 164 {
            break;
        }
        text.push_str(separator);
        text.push_str(&label);
    }
    if events.len() > 5 || width > 164 {
        text.push_str(&format!(
            " … ({} events total, see --model --json)",
            events.len()
        ));
    }
    text
}

fn check_model(text: &str, digest: blake3::Hash) -> ModelEvidence {
    use nit_verify::model::event_count;
    let mut failed_properties = Vec::new();
    let mut details = Vec::new();
    let mut progress_bound = None;
    let mut passed = Vec::new();
    let mut verdict = VerificationVerdict::Inconclusive;
    if let Ok(report) = nit_verify::model::check(text.as_bytes(), None) {
        verdict = match report.model_verdict {
            Verdict::Verified => VerificationVerdict::Verified,
            Verdict::Counterexample => VerificationVerdict::Counterexample,
            Verdict::Inconclusive => VerificationVerdict::Inconclusive,
        };
        if let Some(w) = report.witness {
            failed_properties.push("safety");
            details.push(format!(
                "Forbidden {} · {}",
                model_label(&w.forbidden),
                model_trace(&w.events)
            ));
        }
        if let Some(recovery) = report.recovery {
            if let Some(w) = recovery.witness {
                failed_properties.push("recovery");
                details.push(format!(
                    "No route to {} from {} · {}",
                    model_label(&recovery.goal),
                    model_label(&w.state),
                    model_trace(&w.events)
                ));
            } else if let Some(budget) = recovery.budget {
                if let Some(route) = &budget.worst {
                    let line = format!(
                        "Recovery to {} · worst case {} from {} · limit {}",
                        model_label(&recovery.goal),
                        event_count(route.events.len()),
                        model_label(&route.state),
                        budget.limit
                    );
                    if budget.exceeded() {
                        failed_properties.push("recovery");
                        details.push(line);
                        details.push(format!("Shortest repair · {}", model_trace(&route.events)));
                    } else {
                        passed.push(line);
                    }
                }
            } else if details.is_empty() {
                passed.push(format!(
                    "{} reachable · all can reach {} · no forbidden state reached",
                    report.reachable_states,
                    model_label(&recovery.goal)
                ));
            }
        }
        if let Some(progress) = report.progress {
            if let Some(w) = progress.witness {
                failed_properties.push("progress");
                details.push(format!(
                    "Can avoid {} forever · at {} repeat {}",
                    model_label(&progress.goal),
                    model_label(&w.state),
                    model_trace(&w.cycle)
                ));
            } else if let Some(bound) = progress.max_steps {
                progress_bound = Some(bound);
                passed.push(format!(
                    "Every stream reaches {} within {}",
                    model_label(&progress.goal),
                    event_count(bound)
                ));
            }
        }
        if let Some(r) = report.recurrence {
            if let Some(w) = r.witness {
                failed_properties.push("recurrence");
                details.push(format!(
                    "Can stop visiting {} · at {} repeat {}",
                    model_label(&r.goal),
                    model_label(&w.state),
                    model_trace(&w.cycle)
                ));
            } else if let (Some(first), Some(gap)) = (r.first_max_steps, r.return_max_steps) {
                passed.push(format!(
                    "Every stream visits {} within {} and returns within {} after each visit",
                    model_label(&r.goal),
                    event_count(first),
                    event_count(gap)
                ));
            }
        }
        if let Some(v) = report.visibility {
            if let Some(w) = v.witness {
                failed_properties.push("visibility");
                details.push(format!(
                    "Public outputs differ · {} · {} vs {}",
                    model_trace(&w.events),
                    quoted_label(&w.left_output, true),
                    quoted_label(&w.right_output, true)
                ));
            } else {
                passed.push(format!(
                    "Public outputs agree with {} on all shared event sequences",
                    quoted_label(&v.alternate, false)
                ));
            }
        }
        details.extend(passed);
        if details.is_empty() {
            details.push(report.error.unwrap_or_else(|| {
                format!(
                    "{} of {} states reachable · no forbidden state reached",
                    report.reachable_states, report.states
                )
            }));
        }
    } else {
        details.push("Invalid model".to_owned());
    }
    let mut details = details.into_iter().map(|line| {
        line.chars()
            .take(512)
            .map(|c| if unsafe_char(c) { ' ' } else { c })
            .collect()
    });
    ModelEvidence {
        path: String::new(),
        digest: digest.to_string(),
        verdict,
        detail: details.next().unwrap_or_default(),
        additional_details: details.collect(),
        failed_properties,
        progress_bound,
    }
}

mod saved;
pub use saved::{scan_saved_sources, SavedScan};

fn unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn issue(coverage: &mut WorkspaceCoverage, relative: &Path, reason: impl Into<AnalysisError>) {
    let (index, label, suffix) = match reason.into() {
        AnalysisError::Syntax { line, column } => {
            coverage.errors += 1;
            (
                coverage.errors - 1,
                "Parser warning".to_owned(),
                format!(":{line}:{column}"),
            )
        }
        AnalysisError::Other(reason) => {
            coverage.skipped += 1;
            coverage.truncated |= matches!(
                reason,
                "over 512 KiB" | "workspace byte limit" | "analysis timeout"
            );
            (
                coverage.issues.len(),
                format!("Skipped · {reason}"),
                String::new(),
            )
        }
    };
    if index < MAX_ISSUES {
        // Keep parser warnings before skips, even when the list has filled.
        let mut line = format!("{label} · ");
        let budget = 220usize.saturating_sub(line.chars().count() + suffix.len());
        let path = relative.to_string_lossy();
        let mut chars = path.chars().map(|c| if unsafe_char(c) { ' ' } else { c });
        line.extend(chars.by_ref().take(budget));
        if chars.next().is_some() && budget > 0 {
            line.pop();
            line.push('…');
        }
        line.push_str(&suffix);
        coverage.issues.insert(index, line);
        coverage.issues.truncate(MAX_ISSUES);
    }
}

fn read_source(root: &Path, path: &Path, remaining: &mut u64) -> Result<String, &'static str> {
    let meta = path.symlink_metadata().map_err(|_| "unreadable")?;
    if !meta.is_file()
        || !path.starts_with(root)
        || path.canonicalize().ok().as_deref() != Some(path)
    {
        return Err("not a regular workspace file");
    }
    let limit = MAX_FILE.min(*remaining);
    let over = if limit < MAX_FILE {
        "workspace byte limit"
    } else {
        "over 512 KiB"
    };
    if meta.len() > limit {
        return Err(over);
    }
    let mut bytes = Vec::new();
    crate::file_watcher::open_regular(path)
        .map_err(|_| "unreadable")?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "unreadable")?;
    *remaining = remaining.saturating_sub(bytes.len() as u64);
    if bytes.len() as u64 > limit {
        return Err(over);
    }
    if bytes.contains(&0) {
        return Err("binary file");
    }
    let text = String::from_utf8(bytes).map_err(|_| "invalid UTF-8")?;
    if is_generated(&text, path) {
        return Err("generated or minified");
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(root: &Path, paths: impl Iterator<Item = Result<PathBuf, PathBuf>>) -> Sample {
        check(root, paths, &mut Cache::new(), |_| true).unwrap()
    }

    #[test]
    fn workspace_traces_abbreviate_only_at_label_boundaries() {
        let long = "a".repeat(128);
        let two = super::model_trace(&[long.clone(), "→".repeat(42)]);
        assert_eq!(
            two,
            format!("{long} … (2 events total, see --model --json)")
        );
        assert_eq!(
            super::model_trace(&vec!["wait".to_owned(); 6]),
            "wait → wait → wait → wait → wait … (6 events total, see --model --json)"
        );
        for spaced in [" room", "room ", "room  A", "A 界"] {
            let quoted = super::model_label(spaced);
            assert!(quoted.contains(r"\x20") && !quoted.contains(' '));
            assert_ne!(quoted, super::model_label(&spaced.replace(' ', r"\x20")));
        }
        assert_eq!(super::model_label("x · y"), r#""x · y""#);
        assert!(!super::model_label("x\u{202e}y").contains('\u{202e}'));
    }

    #[test]
    fn analysis_timeout_is_a_skipped_file_and_marks_coverage_partial() {
        let mut coverage = WorkspaceCoverage::default();
        issue(
            &mut coverage,
            Path::new("sample.cpp"),
            AnalysisError::Other("analysis timeout"),
        );
        assert!(coverage.truncated);
        assert_eq!((coverage.skipped, coverage.errors), (1, 0));
        assert_eq!(coverage.issues, ["Skipped · analysis timeout · sample.cpp"]);
    }

    #[test]
    fn integer_guard_sample_pins_only_modeled_files_and_prioritizes_failures() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let paths = ["valid.rs", "noop.rs", "empty.py"].map(|n| root.join(n));
        std::fs::write(&paths[0], "fn f(x:i32) { if x > 1 && x <= 10 {} }").unwrap();
        std::fs::write(&paths[1], "fn f() {}").unwrap();
        std::fs::write(&paths[2], "if x < 0 and x >= 0:\n    pass\n").unwrap();
        let result = scan(&root, paths.into_iter().map(Ok));
        let record = result.record.unwrap();
        assert_eq!(record.harness, "empty.py");
        assert_eq!(record.inputs.len(), 2);
        assert_eq!(record.properties[0].location, "empty.py:1:1");
        assert_eq!(
            record.properties[0].description,
            "Always false for integer x"
        );
        assert_eq!(record.properties[1].witness.len(), 2);
        let bytes = record.certificate.unwrap();
        assert_eq!(
            nit_verify::certificate::inspect(&bytes).unwrap(),
            record.digest.unwrap()
        );
    }

    #[test]
    fn auditing_rejects_equal_length_edits_with_preserved_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("check.rs");
        std::fs::write(&path, "fn f(x:i32) { if x > 1 && x < 3 {} }").unwrap();
        let time = path.metadata().unwrap().modified().unwrap();
        let mut cache = Cache::new();
        check(&root, std::iter::once(Ok(path.clone())), &mut cache, |_| {
            true
        })
        .unwrap();
        assert!(unchanged(&root, &cache, None));
        std::fs::write(&path, "fn f(x:i32) { if x > 1 && x < 2 {} }").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time)
            .unwrap();
        assert!(!unchanged(&root, &cache, None));
        assert!((0..AUDIT_GROUPS).all(|g| !unchanged(&root, &cache, Some(g))));
        let result = check(&root, std::iter::once(Ok(path)), &mut cache, |_| true).unwrap();
        assert_eq!(result.coverage.constant, 1);
    }

    #[test]
    fn slow_frame_consumes_a_queued_invalidation_before_displaying_success() {
        use nit_core::Buffer;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("check.rs");
        std::fs::write(&path, "fn f(x:i32) { if x > 1 && x < 3 {} }").unwrap();
        let sample = scan(&root, std::iter::once(Ok(path)));
        assert!(sample.record.is_some());
        let (tx, rx) = crossbeam_channel::unbounded();
        tx.send(Update::Done(Box::new(sample))).unwrap();
        tx.send(Update::Invalidated).unwrap();
        let mut state = AppState::new(
            root,
            Buffer::empty("editor", None),
            Buffer::empty("notes", None),
        );
        let mut watch = SourceWatch {
            requests: crossbeam_channel::unbounded().0,
            active: Some(Active {
                turn: None,
                earlier_models: None,
                updates: rx,
                _cancel: crossbeam_channel::bounded(0).0,
                changes: crossbeam_channel::bounded(1).0,
            }),
        };
        watch.tick(&mut state);
        assert!(state.verification.history.is_empty());
        assert!(state.verification.current.is_none());
        assert!(state.verification.running_since.is_none());
    }

    fn wait_for(watch: &mut SourceWatch, state: &mut AppState, ready: impl Fn(&AppState) -> bool) {
        let start = Instant::now();
        while !ready(state) {
            watch.tick(state);
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    #[test]
    fn only_manual_runs_walk_the_workspace_and_saves_only_retire_results() {
        use nit_core::Buffer;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("check.rs");
        std::fs::write(&path, "fn f(x:i32) { if x > 1 && x < 3 {} }").unwrap();
        let mut state = AppState::new(
            root,
            Buffer::empty("editor", Some(path.clone())),
            Buffer::empty("notes", None),
        );
        let mut watch = SourceWatch::start();
        assert!(watch.tick(&mut state).is_none());
        watch.changed(&mut state, &path);
        assert!(watch.tick(&mut state).is_none());
        assert!(watch.active.is_none());
        assert_eq!(state.verification.coverage.scope, ScanScope::Watching);
        for count in 1..=2 {
            state.verification.scan_requested = true;
            watch.tick(&mut state);
            assert!(state.verification.current.is_none());
            wait_for(&mut watch, &mut state, |s| {
                s.verification.history.len() == count
            });
            assert_eq!(state.verification.coverage.scope, ScanScope::Workspace);
            assert_eq!(state.verification.current, Some(count as u64));
        }
        assert_eq!(
            state.verification.history[0].inputs,
            state.verification.history[1].inputs
        );
        std::fs::remove_file(&path).unwrap();
        watch.changed(&mut state, &path);
        wait_for(&mut watch, &mut state, |s| s.verification.current.is_none());
        assert!(watch.active.is_none());
        assert!(watch.tick(&mut state).is_none());
        assert_eq!(state.verification.history.len(), 2);
    }

    #[test]
    fn unrelated_agent_result_retires_without_leaving_a_stale_title() {
        use nit_core::Buffer;
        let mut state = AppState::new(
            ".".into(),
            Buffer::empty("editor", None),
            Buffer::empty("notes", None),
        );
        state.verification.harness = Some("proof.rs".into());
        state.verification.agent_only = true;
        state.verification_status = Some("1 condition".into());
        let mut watch = SourceWatch::start();
        let label = watch.retire(&mut state);
        assert_eq!(state.verification_status, Some(label));
        assert!(!state.verification.agent_only);
    }

    #[test]
    fn agent_model_snapshot_stays_separate_and_expires_on_a_failed_replacement() {
        use nit_core::Buffer;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let model = root.join("pump.nit-model.json");
        let source = root.join("observer.c");
        let safe = r#"{"version":1,"initial":"a","states":["a","b"],"events":["go"],
            "forbidden":["b"],"transitions":[{"from":"a","event":"go","to":"a"},
            {"from":"b","event":"go","to":"b"}]}"#;
        std::fs::write(&model, safe).unwrap();
        std::fs::write(&source, "int observe(void) { return 1; }").unwrap();
        let mut state = AppState::new(
            root.clone(),
            Buffer::empty("editor", None),
            Buffer::empty("notes", None),
        );
        let mut watch = SourceWatch::start();
        let mut check = |s: &mut AppState, agent: &str, path: &Path| {
            watch.run(
                s,
                Some(VerificationTurn {
                    agent: agent.into(),
                    paths: vec![path.to_owned()],
                    truncated: false,
                }),
            );
            wait_for(&mut watch, s, |s| {
                s.verification.coverage.running_since.is_none()
            });
        };
        check(&mut state, "model", &model);
        assert_eq!(
            state.verification.coverage.models[0].verdict,
            VerificationVerdict::Verified
        );
        check(&mut state, "observer", &source);
        let c = &state.verification.coverage;
        assert_eq!(c.paths, ["observer.c"]);
        assert_eq!((c.visited, c.parsed, c.model_problems()), (1, 1, 0));
        assert!(c.models.is_empty() && state.verification.live_id().is_none());
        assert!(!serde_json::to_string(c)
            .unwrap()
            .contains("pump.nit-model.json"));
        let earlier = c.earlier_models.as_ref().unwrap().clone();
        assert_eq!(earlier.agent, "model");
        assert_eq!(earlier.models[0].path, "pump.nit-model.json");
        state.verification.workspace_snapshot = Some(c.clone());
        check(&mut state, "next", &source);
        assert!(Arc::ptr_eq(
            &earlier,
            state.verification.coverage.earlier_models.as_ref().unwrap()
        ));

        std::fs::remove_file(&model).unwrap();
        check(&mut state, "model", &model);
        assert!(state.verification.coverage.earlier_models.is_none());
        check(&mut state, "next", &source);
        assert!(state.verification.coverage.earlier_models.is_none());
        let pin = state.verification.workspace_snapshot.as_ref().unwrap();
        assert!(Arc::ptr_eq(&earlier, pin.earlier_models.as_ref().unwrap()));
    }

    #[test]
    fn agent_scan_only_displays_matching_proofs_and_never_requeues_them() {
        use nit_core::Buffer;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let files = ["first.rs", "second.rs", "other.rs"].map(|n| root.join(n));
        for file in &files {
            std::fs::write(file, "fn f(x:i32) { if x > 1 && x < 3 {} }").unwrap();
        }
        let mut state = AppState::new(
            root,
            Buffer::empty("editor", Some(files[2].clone())),
            Buffer::empty("notes", None),
        );
        state.verification.harness = Some("proof.rs".into());
        state.verification.proof_waiting = true;
        let mut watch = SourceWatch::start();
        state.verification.watched_paths.insert(files[1].clone());
        for (agent, path) in ["first", "second"].into_iter().zip(&files) {
            state
                .verification
                .pending_turns
                .push_back(VerificationTurn {
                    agent: agent.into(),
                    paths: vec![path.clone()],
                    truncated: false,
                });
        }
        for (i, agent) in ["first", "second"].iter().enumerate() {
            wait_for(&mut watch, &mut state, |s| s.verification.history.len() > i);
            let panel = &state.verification;
            assert_eq!(panel.coverage.scope, ScanScope::Agent(agent.to_string()));
            assert_eq!(panel.coverage.visited, 1);
            assert_eq!(panel.coverage.paths, [format!("{agent}.rs")]);
            assert!(!panel.agent_proof_requested);
            assert_eq!(panel.agent_only, i == 0);
            assert_eq!(panel.live_id(), (i == 0).then_some(1));
            assert!(panel.current.is_none());
            let record = panel.source_record.as_ref().unwrap();
            assert_eq!(record.inputs.len(), 1);
            assert_eq!(record.harness, format!("{agent}.rs"));
            assert!(record.reason.contains(&format!("reported by {agent}")));
            assert!(record.mission.is_none());
        }
        // The metadata watcher can deliver late events for these exact bytes.
        watch.changed(&mut state, &files[1]);
        watch.changed(&mut state, &files[2]);
        std::fs::remove_file(&files[1]).unwrap();
        watch.changed(&mut state, &files[1]);
        wait_for(&mut watch, &mut state, |s| {
            s.verification.source_record.is_none()
        });
        assert!(watch.active.is_none());
        assert_eq!(state.verification.history.len(), 2);
    }

    #[test]
    fn agent_paths_with_dot_components_keep_exportable_evidence_and_invalidate() {
        use nit_core::Buffer;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        let path = root.join("src").join("check.rs");
        std::fs::write(&path, "fn f(x:i32) { if x > 1 && x < 3 {} }").unwrap();
        let mut state = AppState::new(
            root.clone(),
            Buffer::empty("editor", None),
            Buffer::empty("notes", None),
        );
        state
            .verification
            .pending_turns
            .push_back(VerificationTurn {
                agent: "first".into(),
                paths: vec![root.join("src/.//check.rs")],
                truncated: false,
            });
        let mut watch = SourceWatch::start();
        wait_for(&mut watch, &mut state, |s| {
            s.verification.source_record.is_some()
        });
        let panel = &state.verification;
        let record = panel.source_record.as_ref().unwrap();
        assert_eq!(
            nit_verify::certificate::inspect(record.certificate.as_deref().unwrap()).unwrap(),
            record.digest.as_deref().unwrap()
        );
        let name = path.strip_prefix(&root).unwrap().to_str().unwrap();
        assert_eq!(panel.coverage.paths, [name]);
        assert_eq!(record.harness, name);
        std::fs::remove_file(&path).unwrap();
        watch.changed(&mut state, &path);
        wait_for(&mut watch, &mut state, |s| {
            s.verification.live_id().is_none()
        });
        assert!(watch.active.is_none());
    }

    #[test]
    fn branch_certificate_binds_long_witnesses_to_their_outcomes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let name = "flag".repeat(26);
        let path = root.join(format!("{}.rs", "x".repeat(190)));
        std::fs::write(
            &path,
            format!("fn f() {{ if {name}1 && !{name}2 {{}} if enabled && !enabled {{}} }}"),
        )
        .unwrap();
        let sample = scan(&root, std::iter::once(Ok(path)));
        assert_eq!(sample.coverage.guards, 2);
        assert_eq!(sample.coverage.constant, 1);
        let record = sample.record.unwrap();
        assert_eq!(
            record.verdict,
            nit_core::VerificationVerdict::Counterexample
        );
        assert!(record.properties[0].description.contains("Always false"));
        assert!(record.properties[1].location.contains(".rs:1:"));
        for outcome in ["→ true", "→ false"] {
            assert!(record.properties[1]
                .witness
                .iter()
                .any(|v| v.ends_with(outcome)));
        }
        assert_eq!(
            nit_verify::certificate::inspect(&record.certificate.unwrap()).unwrap(),
            record.digest.unwrap()
        );
    }

    #[test]
    fn no_profile_runs_a_bounded_syntax_sample_without_claiming_a_proof() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for (name, text) in [
            ("good.rs", "fn parse() {}"),
            ("broken.rs", "fn parse({"),
            ("skip.generated.rs", "fn generated() {}"),
        ] {
            std::fs::write(root.join(name), text).unwrap();
        }
        let result = scan(&root, crate::file_watcher::startup_files(&root, Vec::new()));
        assert!(
            result
                .label
                .contains("1 parsed · 1 parser warning · 1 skipped")
                && result.record.is_none(),
            "{}",
            result.label
        );
        assert_eq!(
            result.coverage.issues,
            [
                "Parser warning · broken.rs:1:1",
                "Skipped · generated or minified · skip.generated.rs",
            ]
        );
        assert_eq!(result.coverage.visited, 3);
        assert!(!result.coverage.truncated);
        let many = scan(
            &root,
            (0..).map(|i| Ok(root.join(format!("missing{i}.rs")))),
        );
        assert_eq!(many.coverage.visited, MAX_FILES);
        assert!(many.coverage.truncated);
    }

    #[test]
    fn late_model_is_checked_cached_and_invalidated_beyond_the_issue_limit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let paths: Vec<_> = (0..=MAX_ISSUES)
            .map(|i| root.join(format!("case-{i}.nit-model.json")))
            .collect();
        let safe = r#"{"version":1,"initial":"a","states":["a","b"],"events":["go"],
            "forbidden":["b"],"transitions":[{"from":"a","event":"go","to":"a"},
            {"from":"b","event":"go","to":"b"}]}"#;
        for path in &paths {
            std::fs::write(path, safe).unwrap();
        }
        let mut cache = Cache::new();
        let scan = |cache: &mut Cache| {
            check(&root, paths.iter().cloned().map(Ok), cache, |_| true)
                .unwrap()
                .coverage
        };
        let clean = scan(&mut cache);
        assert_eq!(clean.models.len(), paths.len());
        assert_eq!(clean.model_problems(), 0);
        assert!(unchanged(&root, &cache, None));

        // Preserve length. The final model must participate in digest audits.
        std::fs::write(
            paths.last().unwrap(),
            safe.replace(r#""to":"a""#, r#""to":"b""#),
        )
        .unwrap();
        assert!(!unchanged(&root, &cache, None));
        let changed = scan(&mut cache);
        assert_eq!(changed.model_problems(), 1);
        assert_eq!(
            changed.models[MAX_ISSUES].verdict,
            VerificationVerdict::Counterexample
        );
        assert!(!changed.truncated);
        assert_eq!(changed.skipped, 0);
    }

    #[test]
    fn issue_list_is_bounded_sanitized_and_prioritizes_syntax() {
        let mut coverage = WorkspaceCoverage::default();
        for _ in 0..40 {
            issue(&mut coverage, Path::new("skip.rs"), "generated or minified");
        }
        issue(
            &mut coverage,
            Path::new(&format!("bad\n\u{202e}{}", "x".repeat(300))),
            AnalysisError::Syntax { line: 1, column: 1 },
        );
        assert_eq!(coverage.issues.len(), MAX_ISSUES);
        assert_eq!(coverage.skipped, 40);
        assert_eq!(coverage.errors, 1);
        assert!(coverage.issues[0].starts_with("Parser warning · bad  x"));
        assert_eq!(coverage.issues[0].chars().count(), 220);
        assert!(coverage.issues[0].ends_with("…:1:1"));
    }

    #[test]
    fn scans_a_large_workspace_and_rechecks_syntax_only_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let text = format!("fn f() {{}} // {}", " ".repeat(16 * 1024));
        for n in 0..800 {
            std::fs::write(root.join(format!("file{n}.rs")), &text).unwrap();
        }
        let mut cache = Cache::new();
        let paths = || crate::file_watcher::startup_files(&root, Vec::new());
        let mut progress = 0;
        let sample = check(&root, paths(), &mut cache, |coverage| {
            progress = coverage.visited;
            true
        })
        .unwrap();
        assert_eq!(sample.coverage.visited, 800);
        assert_eq!(progress, 799);
        assert!(sample.record.is_none());

        // A busy host can preempt a cold parser for its entire time slice.
        // Only explicit timeouts may be partial, and the next scan must
        // retry them even when the file contents haven't changed.
        let timed_out = cache
            .values()
            .filter(|entry| matches!(entry.guards, Err(AnalysisError::Other("analysis timeout"))))
            .count();
        let coverage = &sample.coverage;
        assert_eq!(coverage.parsed + timed_out, 800, "{:?}", coverage.issues);
        assert_eq!(coverage.skipped, timed_out, "{:?}", coverage.issues);
        assert_eq!(coverage.truncated, timed_out > 0);
        // Exercise recovery on fast machines too.
        cache.get_mut(&root.join("file0.rs")).unwrap().guards =
            Err(AnalysisError::Other("analysis timeout"));
        let sample = check(&root, paths(), &mut cache, |_| true).unwrap();
        assert_eq!(sample.coverage.parsed, 800, "{:?}", sample.coverage.issues);
        assert!(!sample.coverage.truncated);
        assert!(sample.record.is_none());
        assert!(unchanged(&root, &cache, None));

        let path = root.join("file799.rs");
        std::fs::write(&path, "fn f(x:i32) { if x > 1 && x < 3 {} }").unwrap();
        assert!(!unchanged(&root, &cache, None));
        assert!((0..AUDIT_GROUPS).any(|g| !unchanged(&root, &cache, Some(g))));
        let sample = check(&root, paths(), &mut cache, |_| true).unwrap();
        assert_eq!(sample.coverage.parsed, 800, "{:?}", sample.coverage.issues);
        assert_eq!(sample.coverage.guard_files, 1);
        assert_eq!(sample.record.unwrap().harness, "file799.rs");
    }

    #[test]
    fn agent_scan_samples_unmodeled_locations_across_files_without_claiming_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let first = root.join("many.py");
        let second = root.join("route.c");
        std::fs::write(&first, "if unavailable(): pass\n".repeat(45)).unwrap();
        std::fs::write(&second, "void f(int x) {\n if (x & 1) {}\n}").unwrap();
        let mut cache = Cache::new();
        let scan = |cache: &mut Cache| {
            check_scope(
                &root,
                [first.clone(), second.clone()].into_iter().map(Ok),
                cache,
                WorkspaceCoverage {
                    scope: ScanScope::Agent("Rowan".into()),
                    ..Default::default()
                },
                |_| true,
            )
            .unwrap()
        };
        for _ in 0..2 {
            let sample = scan(&mut cache);
            let c = sample.coverage;
            assert!(sample.record.is_none());
            assert_eq!((c.guards, c.skipped, c.unmodeled_conditions), (0, 0, 46));
            assert_eq!(c.unmodeled_locations.len(), MAX_UNMODELED_LOCATIONS);
            assert_eq!(&c.unmodeled_locations[..2], ["many.py:1", "route.c:2"]);
            assert!(!c.truncated);
        }
        std::fs::write(&second, "void f(int x) { if (x > 0 && x < 3) {} }").unwrap();
        assert!(!unchanged(&root, &cache, None));
        let updated = scan(&mut cache);
        assert_eq!(updated.coverage.unmodeled_conditions, 45);
        assert_eq!(updated.record.unwrap().inputs.len(), 1);
    }

    #[test]
    fn cached_omissions_match_the_guard_prefix_actually_visited() {
        let text = "if first(): pass\nif 0 < x < 3: pass\nif second(): pass\nif 0 < x < 4: pass\nif third(): pass\n";
        let mut previous = None;
        for (limit, lines) in [
            (2, vec![1, 3, 5]),
            (1, vec![1, 3]),
            (0, vec![1]),
            (2, vec![1, 3, 5]),
        ] {
            let found = Analysis::read(previous, text, Path::new("sample.py"), limit);
            assert_eq!(found.guards.as_ref().unwrap().len(), limit);
            assert_eq!(found.unmodeled.lines, lines);
            assert_eq!(found.unmodeled.count, lines.len());
            assert_eq!(found.more, limit < 2);
            previous = Some(found);
        }
    }

    #[test]
    fn guard_limit_does_not_stop_syntax_or_hide_newly_prioritized_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let full = root.join("full.rs");
        let extra = root.join("extra.rs");
        std::fs::write(
            &full,
            "fn f(x:i32) { if x > 1 && x < 3 {} }\n".repeat(MAX_GUARDS),
        )
        .unwrap();
        std::fs::write(&extra, "fn f(x:i32) { if x > 1 && x < 2 {} }").unwrap();
        let mut cache = Cache::new();
        let first = check(
            &root,
            [full.clone(), extra.clone()].into_iter().map(Ok),
            &mut cache,
            |_| true,
        )
        .unwrap();
        assert!(first.coverage.truncated);
        assert_eq!(first.coverage.parsed, 2);
        assert_eq!(first.coverage.guards, MAX_GUARDS);
        assert_eq!(first.coverage.unmodeled_conditions, 0);
        assert_eq!(first.coverage.guard_files, 1);
        assert_eq!(first.record.unwrap().inputs.len(), 1);
        let second = check(&root, [extra, full].into_iter().map(Ok), &mut cache, |_| {
            true
        })
        .unwrap();
        assert_eq!(second.coverage.constant, 1);
        assert_eq!(second.coverage.guard_files, 2);
        let record = second.record.unwrap();
        assert_eq!(record.harness, "extra.rs");
        assert_eq!(record.properties.len(), MAX_GUARDS);
        assert!(nit_verify::certificate::inspect(&record.certificate.unwrap()).is_ok());
    }

    #[test]
    fn source_watch_does_not_replace_a_configured_proof_or_its_history() {
        use nit_core::Buffer;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("check.rs");
        std::fs::write(&path, "fn f(x:i32) { if x > 1 && x < 3 {} }").unwrap();
        let mut state = AppState::new(
            root,
            Buffer::empty("editor", None),
            Buffer::empty("notes", None),
        );
        let started = Instant::now();
        state.verification.harness = Some("proof.rs".into());
        state.verification.checker = "Kani".into();
        state.verification.running_since = Some(started);
        state.verification.current = Some(17);
        state.verification_status = Some("Checking proof".into());
        let mut watch = SourceWatch::start();
        state.verification.scan_requested = true;
        watch.tick(&mut state);
        while state.verification.coverage.running_since.is_some() {
            watch.tick(&mut state);
            assert!(started.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(4));
        }
        assert_eq!(state.verification.coverage.visited, 1);
        assert_eq!(
            state.verification.source_record.as_ref().unwrap().harness,
            "check.rs"
        );
        std::fs::write(&path, "fn f() {}").unwrap();
        watch.changed(&mut state, &path);
        wait_for(&mut watch, &mut state, |s| {
            s.verification.source_record.is_none()
        });
        assert!(watch.active.is_none());
        assert_eq!(state.verification.checker, "Kani");
        assert_eq!(state.verification.current, Some(17));
        assert_eq!(state.verification.running_since, Some(started));
        assert_eq!(state.verification_status.as_deref(), Some("Checking proof"));
        assert!(state.verification.history.is_empty());
    }
}

#[cfg(test)]
mod benchmark;
