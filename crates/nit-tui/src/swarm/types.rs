use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use super::{normalize_role_label, read_workspace_gate_default, COMPUTATIONAL_RESEARCH_ROLE};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SwarmSize {
    Default,
    All,
    Count(usize),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SwarmTemplate {
    /// v1-style: keep tasks independent and preferably one per agent.
    Parallel,
    /// Read-only analysis/proposal/review feeding a single-writer integrator.
    Lab,
    /// Propose many candidate solutions in parallel, then converge via a
    /// judge step feeding a single-writer integrator.
    Bulk,
}

pub(super) fn parse_swarm_template(value: Option<&str>) -> SwarmTemplate {
    let Some(value) = value else {
        return SwarmTemplate::Lab;
    };
    let value = value.trim();
    if value.eq_ignore_ascii_case("parallel") || value.eq_ignore_ascii_case("v1") {
        return SwarmTemplate::Parallel;
    }
    if value.eq_ignore_ascii_case("bulk") || value.eq_ignore_ascii_case("bo") {
        return SwarmTemplate::Bulk;
    }
    if value.eq_ignore_ascii_case("lab")
        || value.eq_ignore_ascii_case("default")
        || value.eq_ignore_ascii_case("v2")
    {
        return SwarmTemplate::Lab;
    }
    SwarmTemplate::Lab
}

impl SwarmTemplate {
    pub fn label(&self) -> &'static str {
        match self {
            SwarmTemplate::Parallel => "parallel",
            SwarmTemplate::Lab => "lab",
            SwarmTemplate::Bulk => "bulk",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SwarmMissionKind {
    General,
    Research,
    ComputationalResearch,
}

impl SwarmMissionKind {
    pub(super) fn label(&self) -> &'static str {
        match self {
            SwarmMissionKind::General => "general",
            SwarmMissionKind::Research => "research",
            SwarmMissionKind::ComputationalResearch => COMPUTATIONAL_RESEARCH_ROLE,
        }
    }

    pub(super) fn allows_research_roles(&self) -> bool {
        !matches!(self, SwarmMissionKind::General)
    }

    pub(super) fn allows_role(&self, role: &str) -> bool {
        // `research` is allowed in any mission kind: even on a General
        // coding mission the planner may want a read-only research clone
        // to compare prior-art / patterns before the integrator writes.
        // `computational-research` stays gated to ComputationalResearch
        // since it carries the heavier simulation/numerical contract.
        match normalize_role_label(role).as_deref() {
            Some(COMPUTATIONAL_RESEARCH_ROLE) => {
                matches!(self, SwarmMissionKind::ComputationalResearch)
            }
            _ => true,
        }
    }
}

pub(crate) fn parse_swarm_mission_kind(value: Option<&str>) -> Option<SwarmMissionKind> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    if value.eq_ignore_ascii_case("general")
        || value.eq_ignore_ascii_case("default")
        || value.eq_ignore_ascii_case("code")
        || value.eq_ignore_ascii_case("coding")
    {
        return Some(SwarmMissionKind::General);
    }
    if value.eq_ignore_ascii_case("research") {
        return Some(SwarmMissionKind::Research);
    }
    if value.eq_ignore_ascii_case("computational")
        || value.eq_ignore_ascii_case("computational-research")
        || value.eq_ignore_ascii_case("computational research")
        || value.eq_ignore_ascii_case("comp-research")
        || value.eq_ignore_ascii_case("comp_research")
    {
        return Some(SwarmMissionKind::ComputationalResearch);
    }
    None
}

pub(crate) fn explicit_swarm_mission_kind_from_prompt(
    root_prompt: &str,
) -> Option<SwarmMissionKind> {
    for line in root_prompt.lines() {
        let trimmed = line.trim().trim_start_matches(['-', '*', '•']).trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let Some(rest) = lower.strip_prefix("mission:") else {
            continue;
        };
        let value = rest.trim();
        if value.is_empty() {
            continue;
        }
        let value = value
            .trim_matches(|ch: char| matches!(ch, '`' | '"' | '\''))
            .trim();
        let token = value
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_matches(|ch: char| matches!(ch, ',' | '.' | ';' | ')'));
        if let Some(kind) = parse_swarm_mission_kind(Some(token)) {
            return Some(kind);
        }
    }
    None
}

#[derive(Clone, Debug)]
pub struct SwarmDispatch {
    /// Taken from the finalized task, never inferred from prompt text or lane role.
    pub read_only: bool,
    pub agent_id: String,
    pub mission_id: String,
    pub prompt: String,
    pub task_role: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SwarmArtifactFocus {
    Task { mission_id: String, task_id: String },
    Report { mission_id: String },
}

#[derive(Default)]
pub(crate) struct SwarmEventOutcome {
    pub dispatches: Vec<SwarmDispatch>,
    pub artifact_focus: Option<SwarmArtifactFocus>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum SwarmStage {
    Planning,
    Executing,
    Verifying,
    Synthesizing,
    Proving,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GateBundle {
    Rust,
    Node,
    Python,
    Go,
    /// Recognized for migration diagnostics only.
    Genome,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Gate {
    pub(crate) name: String,
    /// Full command run when no cargo-package scope is known. Typically
    /// hits the whole workspace (e.g. `cargo test --workspace`).
    pub(crate) command: String,
    /// Renders with `{cargo_packages}` → `-p pkg1 -p pkg2 ...` when the
    /// swarm knows which packages it touched. `None` = always full command.
    pub(crate) scoped_command: Option<String>,
}

impl Gate {
    pub(super) fn rendered_command(&self, cargo_packages: &[String]) -> String {
        if !cargo_packages.is_empty() {
            if let Some(template) = self.scoped_command.as_deref() {
                let cargo_flags = cargo_packages
                    .iter()
                    .map(|pkg| format!("-p {pkg}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                let packages_list = cargo_packages.join(" ");
                return template
                    .replace("{cargo_packages}", &cargo_flags)
                    .replace("{packages}", &packages_list);
            }
        }
        self.command.clone()
    }
}

/// Checks `Cargo.toml` directly at the spawn cwd — no walk-up — so a child
/// project nested under an unrelated Rust workspace does not inherit Rust
/// framing. Suppresses cargo-specific text on non-Rust workspaces.
pub(crate) fn is_cargo_workspace(cwd: &Path) -> bool {
    cwd.join("Cargo.toml").is_file()
}

// Bounds `GateBundle::detect`'s ancestor walk so a stray ancestor manifest
// cannot leak gates into an unrelated child. `.git` may be a file (worktree)
// or a dir (plain repo).
fn git_repo_root(cwd: &Path) -> Option<PathBuf> {
    let mut cursor = Some(cwd);
    while let Some(path) = cursor {
        if path.join(".git").exists() {
            return Some(path.to_path_buf());
        }
        cursor = path.parent();
    }
    None
}

impl GateBundle {
    pub(super) fn from_label(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.eq_ignore_ascii_case("rust-ci") {
            return Some(Self::Rust);
        }
        if value.eq_ignore_ascii_case("node-ci") {
            return Some(Self::Node);
        }
        if value.eq_ignore_ascii_case("python-ci") {
            return Some(Self::Python);
        }
        if value.eq_ignore_ascii_case("go-ci") {
            return Some(Self::Go);
        }
        if value.eq_ignore_ascii_case("genome") || value.eq_ignore_ascii_case("genome-quality") {
            return Some(Self::Genome);
        }
        None
    }

    /// Walk is bounded at `cwd` or the surrounding git root (whichever is
    /// shallower) so a stray ancestor `Cargo.toml` cannot impose Rust gates
    /// on an unrelated child project.
    pub(crate) fn detect(cwd: &Path) -> GateBundleSelection {
        let config_default = super::config::gate_config(cwd)
            .and_then(|config| read_workspace_gate_default(config.as_ref()));
        let mut detected =
            Self::detect_with_default(cwd, config_default.as_ref().ok().and_then(|d| d.as_deref()));
        if let Err(error) = config_default {
            detected.source = format!("config-error:{error}|{}", detected.source);
        }
        detected
    }

    pub(super) fn detect_with_default(cwd: &Path, default: Option<&str>) -> GateBundleSelection {
        if let Some(default) = default {
            if default.eq_ignore_ascii_case("none") {
                return GateBundleSelection {
                    bundle: None,
                    source: "config:none".into(),
                };
            }
            if default.eq_ignore_ascii_case("auto") {
                // continue with auto-detection below
            } else if let Some(bundle) = Self::from_label(default) {
                return GateBundleSelection {
                    bundle: Some(bundle.clone()),
                    source: format!("config:{}", bundle.label()),
                };
            }
        }

        let walk_root = git_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
        let mut detected = None;
        let mut cursor = Some(cwd);
        while let Some(path) = cursor {
            if path.join("Cargo.toml").exists() {
                detected = Some((Self::Rust, "Cargo.toml"));
                break;
            }
            if path.join("package.json").exists() {
                detected = Some((Self::Node, "package.json"));
                break;
            }
            if path.join("pyproject.toml").exists() {
                detected = Some((Self::Python, "pyproject.toml"));
                break;
            }
            if path.join("requirements.txt").exists() {
                detected = Some((Self::Python, "requirements.txt"));
                break;
            }
            if path.join("setup.cfg").exists() {
                detected = Some((Self::Python, "setup.cfg"));
                break;
            }
            if path.join("setup.py").exists() {
                detected = Some((Self::Python, "setup.py"));
                break;
            }
            if path.join("go.mod").exists() {
                detected = Some((Self::Go, "go.mod"));
                break;
            }
            if path == walk_root.as_path() {
                break;
            }
            cursor = path.parent();
        }

        if let Some((bundle, marker)) = detected {
            return GateBundleSelection {
                bundle: Some(bundle.clone()),
                source: format!("auto:{}({marker})", bundle.label()),
            };
        }

        GateBundleSelection {
            bundle: None,
            source: "auto:none".into(),
        }
    }

    pub(super) fn label(&self) -> &'static str {
        match self {
            GateBundle::Rust => "rust-ci",
            GateBundle::Node => "node-ci",
            GateBundle::Python => "python-ci",
            GateBundle::Go => "go-ci",
            GateBundle::Genome => "genome",
        }
    }

    /// Rust gates include `scoped_command` templates so the verifier can run
    /// `-p <pkg>` when the swarm's scope maps cleanly onto cargo packages.
    /// Other bundles only expose full-workspace commands — users who want
    /// scoped runs can provide custom gates via `.nit/config.toml`.
    pub(crate) fn gates(&self) -> Vec<Gate> {
        match self {
            GateBundle::Rust => vec![
                Gate {
                    name: "fmt".into(),
                    command: "cargo fmt --all -- --check".into(),
                    scoped_command: Some("cargo fmt {cargo_packages} -- --check".into()),
                },
                Gate {
                    name: "clippy".into(),
                    command: "cargo clippy --all-targets --all-features -- -D warnings".into(),
                    scoped_command: Some(
                        "cargo clippy {cargo_packages} --all-targets --all-features -- -D warnings"
                            .into(),
                    ),
                },
                Gate {
                    name: "test".into(),
                    command: "cargo test --workspace --all-features".into(),
                    scoped_command: Some("cargo test {cargo_packages} --all-features".into()),
                },
            ],
            GateBundle::Node => vec![
                Gate {
                    name: "lint".into(),
                    command: "npm run lint --if-present".into(),
                    scoped_command: None,
                },
                Gate {
                    name: "build".into(),
                    command: "npm run build --if-present".into(),
                    scoped_command: None,
                },
                Gate {
                    name: "test".into(),
                    command: "npm test -- --watch=false --passWithNoTests".into(),
                    scoped_command: None,
                },
            ],
            GateBundle::Python => vec![
                Gate {
                    name: "ruff".into(),
                    command: "python3 -m ruff check .".into(),
                    scoped_command: None,
                },
                Gate {
                    name: "mypy".into(),
                    command: "python3 -m mypy .".into(),
                    scoped_command: None,
                },
                Gate {
                    name: "pytest".into(),
                    command: "python3 -m pytest -q".into(),
                    scoped_command: None,
                },
            ],
            GateBundle::Go => vec![
                Gate {
                    name: "fmt".into(),
                    command: "gofmt -l .".into(),
                    scoped_command: None,
                },
                Gate {
                    name: "vet".into(),
                    command: "go vet ./...".into(),
                    scoped_command: None,
                },
                Gate {
                    name: "test".into(),
                    command: "go test ./...".into(),
                    scoped_command: None,
                },
            ],
            GateBundle::Genome => Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GateBundleSelection {
    pub(crate) bundle: Option<GateBundle>,
    pub(crate) source: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct GateReport {
    pub overall_ok: bool,
    pub gates: Vec<GateReportGate>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct GateReportGate {
    pub name: String,
    pub command: String,
    pub ok: bool,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

impl GateReportGate {
    pub(crate) fn ui_status(&self) -> &'static str {
        if let Some(status) = self.status.as_deref() {
            if status.eq_ignore_ascii_case("pass")
                || status.eq_ignore_ascii_case("ok")
                || status.eq_ignore_ascii_case("success")
            {
                return if self.ok { "PASS" } else { "ERROR" };
            }
            if status.eq_ignore_ascii_case("skip") || status.eq_ignore_ascii_case("skipped") {
                return if self.ok { "ERROR" } else { "SKIP" };
            }
            if status.eq_ignore_ascii_case("fail") || status.eq_ignore_ascii_case("failed") {
                return if self.ok { "ERROR" } else { "FAIL" };
            }
            return "ERROR";
        }
        if self.ok {
            "PASS"
        } else {
            "FAIL"
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum SwarmTaskState {
    Pending,
    Ready,
    Dispatched,
    Running,
    Done,
    Failed,
    Skipped,
}

impl SwarmTaskState {
    pub(super) fn is_terminal(self) -> bool {
        matches!(
            self,
            SwarmTaskState::Done | SwarmTaskState::Failed | SwarmTaskState::Skipped
        )
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum SwarmDagValidationMode {
    /// Reject plans with cycles or unknown deps; do not auto-repair.
    Strict,
    /// Drop unknown deps and break cycles to make the graph runnable.
    Repair,
}

pub(super) const DEFAULT_DAG_VALIDATION_MODE: SwarmDagValidationMode =
    SwarmDagValidationMode::Strict;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct SwarmTaskArtifacts {
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub files: Vec<SwarmArtifactFile>,
    #[serde(default)]
    pub diffs: Vec<SwarmArtifactDiff>,
    #[serde(default)]
    pub commands: Vec<SwarmArtifactCommand>,
    #[serde(default)]
    pub risks: Vec<SwarmArtifactRisk>,
    #[serde(default)]
    pub notes: Vec<String>,
    /// Structured issues a verifier (test / review) saw that a writer
    /// could plausibly fix on a retry turn. Distinct from `risks` (which
    /// is advisory / strategic) and `notes` (free-form prose). The
    /// runtime parses these in TurnCompleted; if a test/review task
    /// finishes with `findings.len() > 0` and the run's
    /// `verifier_retry_budget` > 0, a follow-up integrator task is
    /// generated scoped to the cited files. Verifier roles emit these;
    /// writer roles don't.
    #[serde(default)]
    pub findings: Vec<SwarmArtifactFinding>,
}

impl SwarmTaskArtifacts {
    pub(super) fn is_empty(&self) -> bool {
        self.summary
            .as_deref()
            .is_none_or(|summary| summary.trim().is_empty())
            && self.files.is_empty()
            && self.diffs.is_empty()
            && self.commands.is_empty()
            && self.risks.is_empty()
            && self.notes.is_empty()
            && self.findings.is_empty()
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct SwarmArtifactFile {
    pub path: String,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct SwarmArtifactDiff {
    #[serde(default)]
    pub path: Option<String>,
    pub summary: String,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct SwarmArtifactCommand {
    pub cmd: String,
    #[serde(default)]
    pub purpose: Option<String>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct SwarmArtifactRisk {
    #[serde(default)]
    pub level: Option<String>,
    pub item: String,
    #[serde(default)]
    pub mitigation: Option<String>,
}

/// Concrete actionable issue a verifier (test / review) saw and a writer
/// could plausibly fix on a retry turn.
///
/// Category constrains the kind of issue so the runtime can decide
/// whether a retry is even useful — `Fmt` / `Clippy` are mechanical and
/// almost always fixable; `Test` is sometimes fixable; `Other` is
/// best-effort. The retry path treats all four categories the same
/// today (single retry, dispatched to the integrator) but the field is
/// preserved through the artifact JSON so future tuning has a hook.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct SwarmArtifactFinding {
    /// Repo-relative path the issue lives in. Required so the retry
    /// turn's `files` scope can target it.
    pub file: String,
    /// 1-indexed line number when known. Optional because some failures
    /// (e.g. clippy `manual_contains` across a whole file) don't point
    /// at one line.
    #[serde(default)]
    pub line: Option<u32>,
    /// `error` (must fix to ship) | `warning` (advisory).
    #[serde(default)]
    pub severity: Option<String>,
    /// One-line description of the issue. The retry prompt quotes this
    /// verbatim, so phrasing matters: "let x = …" hits ID rules,
    /// "missing trailing semicolon" reads like a compile error to the
    /// integrator.
    pub issue: String,
    /// `fmt` | `clippy` | `test` | `other` — see the type doc.
    #[serde(default)]
    pub category: Option<String>,
    /// Optional concrete suggestion the integrator can copy. Verifiers
    /// are encouraged to fill this when the fix is mechanical (e.g.
    /// `replace ".iter().any(|e| *e == ext)" with ".contains(&ext)"`).
    #[serde(default)]
    pub suggestion: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SwarmTaskDashboardRow {
    pub id: String,
    pub title: String,
    pub role: Option<String>,
    pub agent_id: String,
    pub state: String,
    pub deps: Vec<String>,
    pub blocked_on: Vec<String>,
    pub writes: bool,
    pub done_when: Option<String>,
    pub output_present: bool,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct SwarmGateDashboardRow {
    pub name: String,
    pub command: String,
    pub status: String,
    pub notes: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SwarmDashboardView {
    pub mission_id: String,
    pub template: String,
    pub phase: String,
    pub done: usize,
    pub failed: usize,
    pub skipped: usize,
    pub running: usize,
    pub queued: usize,
    pub pending: usize,
    pub tasks: Vec<SwarmTaskDashboardRow>,
    pub gate_bundle: Option<String>,
    pub gates: Vec<SwarmGateDashboardRow>,
}

/// Measures only the upstream payload inserted into a local worker prompt.
/// No provider acknowledgement or claim about what the agent read.
#[derive(Clone, Debug, serde::Serialize)]
pub struct SwarmHandoff {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) mail: Vec<super::task_mail::Note>,
    pub from_task: String,
    pub dispatch: usize,
    pub mode: HandoffMode,
    pub bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum HandoffMode {
    Full,
    Summary,
    Truncated,
    SummarizedViaJudge,
    Findings,
    Duplicate,
    Omitted,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct ScheduleDecision {
    pub from_agent: String,
    pub to_agent: String,
    pub reason: &'static str,
    pub depth: usize,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct SwarmTaskPersistenceView {
    pub schedule: Vec<ScheduleDecision>,
    pub handoffs: Vec<SwarmHandoff>,
    pub id: String,
    pub title: String,
    pub role: Option<String>,
    pub agent_id: String,
    pub state: String,
    pub deps: Vec<String>,
    pub blocked_on: Vec<String>,
    pub writes: bool,
    pub done_when: Option<String>,
    pub expected_artifacts: Vec<String>,
    pub expected_artifacts_missing: bool,
    pub output_present: bool,
    pub output: Option<String>,
    pub artifacts: Option<SwarmTaskArtifacts>,
}

impl SwarmTaskPersistenceView {
    pub(crate) fn missing_artifacts_note(&self) -> &'static str {
        if self.writes {
            "Workspace delivery failed. See the mission report for details."
        } else {
            "expected artifacts but no parseable swarm_artifacts JSON block was captured"
        }
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct SwarmPersistenceView {
    pub evidence: Vec<nit_core::substrate::evidence::Summary>,
    pub proof: Option<SwarmGateDashboardRow>,
    pub workspace: std::path::PathBuf,
    pub mission_id: String,
    pub template: String,
    pub phase: String,
    pub gate_bundle: Option<String>,
    pub gate_selection: String,
    pub gate_report: Option<GateReport>,
    pub gate_output: Option<String>,
    pub report_status: Option<String>,
    pub report_agent_id: Option<String>,
    pub report_output: Option<String>,
    pub tasks: Vec<SwarmTaskPersistenceView>,
}

impl SwarmPersistenceView {
    pub(crate) fn has_verification(&self) -> bool {
        self.proof.is_some()
            || self.gate_bundle.is_some()
            || self.gate_output.is_some()
            || self.gate_report.is_some()
    }

    pub(crate) fn verify_status(&self) -> &'static str {
        let command_status = match self.gate_report.as_ref() {
            Some(report) if report.overall_ok => "PASS",
            Some(_) => "FAIL",
            None if self.gate_output.is_some() => "ERROR",
            None if self.gate_bundle.is_some() => "PENDING",
            None => "--",
        };
        if matches!(command_status, "FAIL" | "ERROR") {
            return command_status;
        }
        match self.proof.as_ref().map(|proof| proof.status.as_str()) {
            None => command_status,
            Some("PASS") if command_status == "PENDING" => "PENDING",
            Some("PASS") => "PASS",
            Some("FAIL") => "FAIL",
            Some("ERROR") => "ERROR",
            Some("SKIP") => "SKIP",
            _ => "PENDING",
        }
    }
}

#[derive(Clone, Debug)]
pub struct SwarmTask {
    pub id: String,
    pub agent_id: String,
    pub role: Option<String>,
    pub title: String,
    pub task_prompt: String,
    pub deps: Vec<String>,
    pub writes: bool,
    pub artifacts: Vec<String>,
    pub done_when: Option<String>,
    pub(super) state: SwarmTaskState,
    pub(super) output: Option<String>,
    pub(super) parsed_artifacts: Option<SwarmTaskArtifacts>,
    pub(super) expected_artifacts_missing: bool,
    pub(super) failed: bool,
    pub(super) retries: u8,
    /// Files declared in proposer/judge artifacts that the previous turn
    /// failed to modify. Populated by the structural-compliance retry path
    /// so the continuation preamble can list them back to the integrator.
    /// Empty on first dispatch and after a turn that closed the gap.
    pub(super) compliance_missing_files: Vec<String>,
    /// `(shard_index_1based, shard_total)` when the runtime sharded a
    /// large-scope integrate task into N sequential pieces. None for normal
    /// non-sharded tasks. Used by dispatch to inject the shard's file slice
    /// and by the structural-compliance check to scope coverage per shard.
    pub(super) shard_index: Option<(usize, usize)>,
    /// Snapshot of (existed, line_count) for each declared file at the
    /// moment this write-role task is first dispatched. Empty for read-only
    /// tasks. Populated by `dispatch_ready_tasks`. Compared post-turn to
    /// detect stub-only file creations and incomplete splits — the runtime
    /// checks new files for empty or comment-only shells and expects
    /// declared "huge" source files (>1500 lines) to shrink meaningfully
    /// when same-stem-dir siblings get created.
    pub(super) pre_dispatch_file_state: HashMap<String, FilePreState>,
}

impl SwarmTask {
    pub(super) fn reply_plan(tasks: &[SwarmTask]) -> bool {
        !tasks.is_empty()
            && tasks.iter().all(|t| {
                !t.writes
                    && matches!(
                        t.role
                            .as_deref()
                            .and_then(super::normalize_role_label)
                            .as_deref(),
                        Some("analyze" | "draft" | "check")
                    )
            })
    }

    pub(super) fn is_implementation_writer(&self) -> bool {
        self.writes
            && self
                .role
                .as_deref()
                .and_then(normalize_role_label)
                .as_deref()
                == Some("integrate")
    }

    #[doc(hidden)]
    pub fn set_parsed_artifacts_for_test(&mut self, artifacts: SwarmTaskArtifacts) {
        self.parsed_artifacts = Some(artifacts);
    }

    /// Test-only builder. Production paths construct `SwarmTask` directly in
    /// the swarm planner; this exists so integration tests can synthesize
    /// minimal plans without depending on planner internals.
    #[doc(hidden)]
    pub fn new_for_test(
        id: impl Into<String>,
        agent_id: impl Into<String>,
        role: Option<&str>,
        deps: Vec<String>,
        writes: bool,
    ) -> Self {
        Self::pending(
            id.into(),
            agent_id.into(),
            role.map(str::to_string),
            deps,
            writes,
        )
    }

    pub(super) fn pending(
        id: String,
        agent_id: String,
        role: Option<String>,
        deps: Vec<String>,
        writes: bool,
    ) -> Self {
        Self {
            id,
            agent_id,
            role,
            title: String::new(),
            task_prompt: String::new(),
            deps,
            writes,
            artifacts: Vec::new(),
            done_when: None,
            state: SwarmTaskState::Pending,
            output: None,
            parsed_artifacts: None,
            expected_artifacts_missing: false,
            failed: false,
            retries: 0,
            compliance_missing_files: Vec::new(),
            shard_index: None,
            pre_dispatch_file_state: HashMap::new(),
        }
    }
}

/// Snapshot of a file's state at integrate-task dispatch time. Used by the
/// structural-compliance check to detect stub creations and incomplete
/// splits after the agent's turn finishes.
#[derive(Clone, Debug)]
pub(super) struct FilePreState {
    pub(super) existed: bool,
    pub(super) line_count: usize,
}

/// Captured the moment a completed run is re-activated for a follow-up so
/// the new planner prompt can splice the prior synthesis, artifacts, gate
/// report, and scope verbatim without consulting state that the wipe
/// would otherwise have cleared.
#[derive(Clone, Debug)]
pub(super) struct FollowupContext {
    pub(super) mission_kind: SwarmMissionKind,
    pub(super) template: SwarmTemplate,
    pub(super) gate_selection: String,
    pub(super) gate_report: Option<GateReport>,
    pub(super) report_status: Option<String>,
    pub(super) report_output: Option<String>,
    pub(super) scope_files: Vec<String>,
    pub(super) tasks: Vec<FollowupTaskSnapshot>,
    /// `Some(prev_kind)` only when the operator explicitly switched mission
    /// kinds on the follow-up command (e.g. `mission: general` on a prior
    /// Research run). The prelude renders a `from -> to` annotation so the
    /// new planner knows the kind changed mid-flight.
    pub(super) prior_mission_kind: Option<SwarmMissionKind>,
}

#[derive(Clone, Debug)]
pub(super) struct FollowupTaskSnapshot {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) role: Option<String>,
    pub(super) agent_id: String,
    /// Pre-truncated headline: first FOLLOWUP_TASK_HEADLINE_CHARS chars of
    /// `parsed_artifacts.notes.join(" ")` (or the prose `task.output` if no
    /// structured notes). Empty when both sources are empty.
    pub(super) headline: String,
}

const FOLLOWUP_TASK_HEADLINE_CHARS: usize = 80;

impl FollowupTaskSnapshot {
    pub(super) fn from_task(task: &SwarmTask) -> Self {
        Self {
            id: task.id.clone(),
            title: task.title.clone(),
            role: task.role.clone(),
            agent_id: task.agent_id.clone(),
            headline: Self::headline_from_task(task),
        }
    }

    fn headline_from_task(task: &SwarmTask) -> String {
        if let Some(artifacts) = task.parsed_artifacts.as_ref() {
            let joined = artifacts.notes.join(" ");
            let trimmed = joined.trim();
            if !trimmed.is_empty() {
                return super::truncate_chars(trimmed, FOLLOWUP_TASK_HEADLINE_CHARS);
            }
        }
        if let Some(output) = task.output.as_deref() {
            let ordinary = super::task_mail::ordinary(output);
            let trimmed = ordinary.trim();
            if !trimmed.is_empty() {
                return super::truncate_chars(trimmed, FOLLOWUP_TASK_HEADLINE_CHARS);
            }
        }
        String::new()
    }
}

#[derive(Clone, Debug)]
pub(super) struct FollowupMessage {
    pub(super) agent_id: Option<String>,
    pub(super) text: String,
    pub(super) kind: Option<String>,
}

pub(super) struct SwarmRun {
    pub(super) schedule: super::scheduler::Schedule,
    pub(super) mail: super::task_mail::TaskMail,
    pub(super) review_mail: Option<Box<super::verifier_retry::ReviewMail>>,
    /// Per-receiver dispatch history, scoped to this task graph.
    pub(super) handoffs: HashMap<String, Vec<SwarmHandoff>>,
    pub(super) launch: super::SwarmLaunch,
    pub(super) mission_id: String,
    pub(super) root_prompt: String,
    pub(super) template: SwarmTemplate,
    pub(super) mission_kind: SwarmMissionKind,
    /// Single-pane: `state.workspace_root`; multipane: the dispatching
    /// pane's cwd. Prompt builders consult this (not `state.workspace_root`)
    /// for cargo / language gating so a non-Rust pane never sees Rust
    /// framing even when the harness was launched from a Rust repo.
    pub(super) spawn_cwd: PathBuf,
    pub(super) planner_agent_id: String,
    pub(super) integrator_agent_id: Option<String>,
    pub(super) integrator_locked: bool,
    pub(super) verifier_agent_id: Option<String>,
    pub(super) gate_bundle: Option<GateBundle>,
    /// `.nit/config.toml` overrides — when `Some`, fully replace the
    /// auto-detected `gate_bundle` for verify/dashboard iteration. Kept
    /// separate from `gate_bundle` so the UI source label can still show
    /// which language was detected and whether the user overrode it.
    pub(super) gate_custom: Option<Vec<Gate>>,
    pub(super) gate_selection: String,
    pub(super) agent_ids: Vec<String>,
    pub(super) stage: SwarmStage,
    pub(super) tasks: Vec<SwarmTask>,
    pub(super) synthesis_prompt: Option<String>,
    pub(super) gate_output: Option<String>,
    pub(super) gate_report: Option<GateReport>,
    pub(super) report_status: Option<String>,
    pub(super) report_output: Option<String>,
    /// Files in the scope referenced by the operator prompt. Populated at
    /// run creation; injected into integrate task prompts so agents cannot
    /// skip files.
    pub(super) scope_files: Vec<String>,
    /// Bumped per gate-FAIL retry; capped by `settings.swarm.gate_retry_limit`
    /// (default 3). Each increment dispatches a fix task to the integrator
    /// and re-enters `Verifying`.
    pub(super) gate_retry_count: u8,
    /// One automatic repair wave per plan. Later findings go to the
    /// independent recheck. Local gate retries use a separate counter.
    pub(super) verifier_retry_budget: u8,
    /// Repair rounds attempted on the planner output (validator → repair
    /// prompt → planner). Capped by `REPAIR_RETRY_LIMIT`. Once the validator
    /// passes or the cap is hit, the run leaves the planning stage and this
    /// stays frozen as a record of how much repair was needed.
    pub(super) repair_round: u8,
    /// Last raw planner JSON that the v2 deserializer accepted. Kept across
    /// repair rounds so the repair prompt can quote the prior plan verbatim
    /// rather than asking the planner to remember its own previous output.
    pub(super) last_plan_json: Option<String>,
    /// MustFix violations from the previous repair round. Used by
    /// `evaluate_repair_round` to detect ping-pong (same defect surviving
    /// across rounds) and force-fallback when the planner stops making
    /// progress.
    pub(super) prior_violations: Vec<super::validator::Violation>,
    /// Snapshot of the runtime's `NIT_PROMPT_TIERS` / `NIT_PROMPT_BUDGET_*`
    /// resolution taken at `start()`. Frozen for the lifetime of this run so
    /// a mid-mission env flip cannot shift dispatch sizes between turns.
    pub(super) prompt_budget_defaults: super::budgets::PromptBudgets,
    /// Per-mission `budget=ROLE:N` overrides parsed from `@swarm` command
    /// tokens. Consulted before falling back to `prompt_budget_defaults` so
    /// operators can stretch or shrink a specific role for one mission.
    pub(super) prompt_budgets: std::collections::HashMap<String, usize>,
    /// Set by `reactivate_for_followup` to carry prior-run context into the
    /// next planner prompt. Drained via `.take()` in
    /// `build_followup_planner_prompt`, so a second follow-up build call
    /// for the same active mission gets no prelude — intentional, one
    /// follow-up = one prelude attempt.
    pub(super) prior_followup_snapshot: Option<FollowupContext>,
}

impl SwarmRun {
    pub(super) fn has_fixed_integrator(&self) -> bool {
        self.integrator_locked || matches!(self.launch, super::SwarmLaunch::Inferred(_))
    }

    // A repository marker alone is not a reason to run project commands for
    // an answer in chat. Recompute for each plan so a follow-up edit gets
    // the original project checks. The scope may contain unrelated git
    // changes even when the operator never mentioned a file.
    pub(super) fn skip_detected_gates(&self, tasks: &[SwarmTask]) -> bool {
        if self.gate_custom.is_some()
            || self.gate_bundle.is_none()
            || !self.gate_selection.starts_with("auto:")
        {
            return false;
        }
        // Accepted tasks keep their role and write permission. A repair can
        // extend the graph. A new request always gets a fresh schedule.
        if let Some(decision) = &self.schedule.auto_gates {
            if decision.tasks == tasks.len() {
                return decision.skip;
            }
        }
        let mut draft = false;
        let mut analysis = false;
        let mut research = false;
        let mut review = false;
        let mut proposal = false;
        for task in tasks {
            if task.writes {
                return false;
            }
            match task.role.as_deref() {
                Some("draft") => draft = true,
                Some("analyze" | "check") => analysis = true,
                Some("research" | COMPUTATIONAL_RESEARCH_ROLE) => research = true,
                Some("review") => review = true,
                Some("propose") => proposal = true,
                Some("judge" | "integrate") => {}
                _ => return false,
            }
        }
        // A research fallback includes a review of the evidence. Only
        // treat it as a chat answer with explicit delivery and edit limits.
        (draft
            || ((research || ((analysis || proposal) && !review))
                && super::intent::read_only_request(&self.root_prompt)))
            && super::intent::can_skip_project_checks(
                &self.root_prompt,
                proposal && !draft,
                research,
            )
    }

    pub(super) fn effective_gate_selection(&self) -> &str {
        if self.skip_detected_gates(&self.tasks) {
            "auto:skipped(read-only reply)"
        } else {
            &self.gate_selection
        }
    }

    pub(super) fn handoff_failed(&self) -> bool {
        // Only a delivery or sign-off failure records a report during
        // execution. Keep it until independent tasks finish.
        self.stage == SwarmStage::Executing && self.report_output.is_some()
    }

    pub(super) fn repair_blocked(&self) -> bool {
        self.handoff_failed()
            || self.tasks.iter().any(|t| {
                matches!(t.state, SwarmTaskState::Failed | SwarmTaskState::Skipped)
                    && t.is_implementation_writer()
            })
    }

    /// A diagnostic cannot turn a read-only worker or a topic writer into an integrator.
    pub(super) fn retry_writer(&self) -> Option<String> {
        if self.repair_blocked() {
            return None;
        }
        let id = self.integrator_agent_id.as_ref()?;
        self.tasks
            .iter()
            .any(|task| &task.agent_id == id && task.is_implementation_writer())
            .then(|| id.clone())
    }
}
