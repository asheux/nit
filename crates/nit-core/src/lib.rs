//! Core state, agent bus protocol, configuration, and text buffers for the nit workspace.

#![forbid(unsafe_code)]

pub mod actions;
pub mod agent_bus;
pub mod arbiters;
pub mod buffer;
pub mod config;
pub mod cursor;
pub mod followups;
pub mod genome_report;
pub mod genome_report_cache;
pub mod genome_storage;
pub mod gol_rules;
pub mod guard_check;
pub mod io;
pub mod languages;
pub mod metabolism;
pub mod mission_memory;
pub mod mode;
pub mod mood;
pub mod observers;
pub mod pane;
pub mod prompt;
pub mod rule_config;
pub mod rule_protocol;
pub mod search;
pub mod seed;
pub mod skills;
pub mod state;
pub mod substrate;
pub mod verification;
pub mod viewport;

pub use verification::{
    PropertyEvidence, VerificationPanel, VerificationRecord, VerificationVerdict,
};

#[cfg(test)]
pub(crate) mod test_helpers;

pub use actions::Action;
pub use agent_bus::{
    AgentBusEvent, AgentTokenCount, BackendKind, BackendModelsMetadata,
    OPERATOR_CANCEL_TURN_MESSAGE,
};
pub use arbiters::{
    Arbiter, ArbiterFn, InterventionKind, InterventionProposal, InterventionTarget,
    ARBITER_INITIAL_STRENGTH, ARBITER_RETRY_LIMIT, REGISTERED_ARBITERS,
};
pub use buffer::{
    find_matching_bracket, BracketMatch, Buffer, BufferEdit, BufferPoint, JumpEntry, JumpList,
    LineDiffStatus, JUMPLIST_CAPACITY,
};
pub use config::{
    AgentGenomeConfig, EditorConfig, GolConfig, GolRuleConfig, GolRulesConfig, GolSearchConfig,
    GolSearchIntensity, GolSeedSource, GolSnapshotsConfig, GolUserRule, HighlightConfig,
    HighlightEngine, Settings, SnapshotPrunePolicy,
};
pub use cursor::Cursor;
#[cfg(any(test, feature = "genome-study"))]
pub use genome_report::compute_genome_report;
pub use genome_report::{
    compute_genome_diff, compute_source_report, format_genome_diff, format_genome_report,
    EncoderDiff, EncoderScore, GenomeDiff, GenomeRecommendation, GenomeReport, GenomeTier,
    GrowthClass, ParsimonyInfo, RecommendationSeverity, GENOME_AGENT_INSTRUCTIONS,
};
pub use genome_report_cache::{count_at_or_above, tier_histogram, GenomeReportMap};
pub use gol_rules::{load_rule_catalog, NamedRule, RuleCatalog, RuleSelectError, SelectedRule};
pub use io::{load_to_string, save_buffer};
pub use metabolism::{MetabolicTickOutcome, METABOLIC_TICK_INTERVAL};
pub use mission_memory::{IndexedMission, MissionHit, MissionMemoryIndex};
pub use mode::Mode;
pub use mood::{Mood, MoodModulation};
pub use observers::{ObservedEmission, Observer, OBSERVER_INITIAL_STRENGTH, REGISTERED_OBSERVERS};
pub use pane::{PaneId, StationCenterTab};
pub use prompt::Prompt;
pub use rule_config::{load_rule_config, persist_rule_selection, RuleConfigLoad, RulePersistence};
pub use rule_protocol::{
    builtin_protocols, parse_protocol_spec, ProtocolPreset, RuleMode, RulePhase, RuleProtocol,
    RuleRef,
};
pub use search::{FuzzySearchState, SearchMode, SearchResultFile, SearchResultMatch};
pub use seed::{
    encode_seed, EncodedSeed, SeedEncoderId, SeedParams, SeedPlacement, SeedPreviewMode, SeedStats,
    SeedSymmetry,
};
pub use state::jumplist::{
    apply_step as jumplist_apply_step, step_back as jumplist_step_back,
    step_forward as jumplist_step_forward, JumpDirection, JumpStepOutcome,
};
pub use state::{
    apply_action, AgentAlert, AgentAlertSeverity, AgentChannel, AgentConsoleRow,
    AgentConsoleRowKind, AgentConsoleRowsCache, AgentConsoleRowsCacheKey, AgentConsoleTab,
    AgentDiagnosticEvent, AgentLane, AgentLaneKind, AgentMessage, AgentOpsTab, AgentStatus,
    AgentTurnState, AgentsState, AppState, ClaimRetryRequest, DirEntryModel, DirSearchState,
    EvidenceItem, FileTreeKind, FileTreeRow, FileTreeState, GateMonitorSubView, GenomeEvalBatch,
    GlobalArchiveEntry, GlobalArchiveSourceKind, GolRenderMode, Intervention, JobState, LogBuffer,
    McpConnectionState, McpStatus, Metrics, MissionPhase, MissionRecord, MultipaneState,
    MultiwayHeader, MultiwayNodeStatus, MultiwayNodeView, MultiwaySearchMood, MultiwaySource,
    MultiwayView, PaneSelection, PaneSession, PatchProposal, PatchStatus, PendingIntake,
    PendingMultiway, QueuedClaudeTurn, QueuedCodexTurn, RosterTreeBranch, RosterTreeSelection,
    SavedRunHistoryFilter, SavedRunHistoryPendingAction, SubstrateOverlayTab, SyntaxDebugInfo,
    TerminalPopupState, TerminalSelectRegion, UiSelection, UiSelectionPane, VisualizerMode,
    VisualizerRuleEntry, VisualizerState, YankKind, CONSOLE_SCROLL_BOTTOM,
};
pub use state::{SwarmDraftTarget, YankRegister};
pub use substrate::{
    claims_conflict, targets_overlap, Assumption, AssumptionId, AssumptionTarget, Claim,
    ClaimConflict, ClaimId, ClaimKind, ClaimTarget, Signal, SignalId, SignalKind, SignalTarget,
    SubstrateError, SubstrateState,
};
pub use viewport::Viewport;
