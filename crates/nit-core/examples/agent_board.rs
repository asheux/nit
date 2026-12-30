//! A deterministic discrete-event workload. The agents and game files are
//! simulated. Optional proof records are imported from a separate checker run.
use nit_core::substrate::{
    board::{Board, Evidence, Kind, Message, Post},
    Assumption, AssumptionTarget, Claim, ClaimKind, ClaimTarget, SubstrateState,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::sync::Arc;

#[path = "agent_board/proofs.rs"]
mod proofs;
use proofs::Proof;

// Each group of four exchanges exclusive-write and shared-read claims in a
// cycle. A reviewer can also forward a trace to dependent groups. Those
// integrators must receive every required trace before they can close.
const GROUPS: [&str; 8] = [
    "Mobility",
    "Combat",
    "Abilities",
    "Encounters",
    "World",
    "Economy",
    "Exploration",
    "Feedback",
];
const GROUP_SIZE: usize = 4;
const SUBSCRIPTIONS: &[(&str, &str)] = &[
    ("Movement", "Combat"),
    ("Flight", "Weather"),
    ("Vehicles", "Seafaring"),
    ("Combat", "Enemies"),
    ("Archery", "Particles"),
    ("Magic", "Particles"),
    ("Healing", "Arena"),
    ("Alchemy", "Crafting"),
    ("Bosses", "Camera"),
    ("Traps", "Dungeons"),
    ("Terrain", "Mining"),
    ("Fishing", "Trading"),
    ("Inventory", "Interface"),
    ("Portals", "Movement"),
    ("Dialogue", "Audio"),
];

const TEAMS: [(&str, &str, u8); GROUPS.len() * GROUP_SIZE] = [
    ("Movement", "dash", 18),
    ("Traversal", "grapple", 36),
    ("Flight", "wing boost", 32),
    ("Vehicles", "turbo", 54),
    ("Combat", "parry", 12),
    ("Defense", "shield", 42),
    ("Archery", "volley", 30),
    ("Stealth", "cloak", 90),
    ("Magic", "spell", 24),
    ("Companions", "summon", 75),
    ("Healing", "regeneration", 33),
    ("Alchemy", "transmute", 40),
    ("Enemies", "charge", 50),
    ("Bosses", "ground slam", 48),
    ("Arena", "respawn", 180),
    ("Traps", "spike", 22),
    ("Terrain", "lava damage", 20),
    ("Weather", "lightning", 120),
    ("Seafaring", "cannon", 55),
    ("Fishing", "cast", 26),
    ("Mining", "pickaxe", 14),
    ("Crafting", "forge", 80),
    ("Inventory", "potion", 60),
    ("Trading", "restock", 200),
    ("Dungeons", "gate reset", 88),
    ("Puzzles", "switch", 16),
    ("Portals", "teleport", 64),
    ("Dialogue", "voice cue", 10),
    ("Camera", "impact shake", 8),
    ("Particles", "spark burst", 6),
    ("Audio", "footstep", 7),
    ("Interface", "alert", 45),
];

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
enum Role {
    Lead,
    Builder,
    Reviewer,
    Tester,
    Integrator,
}
use Role::*;

const ROLES: [Role; 5] = [Lead, Builder, Reviewer, Tester, Integrator];

#[derive(Serialize)]
struct Agent {
    id: String,
    team: &'static str,
    group: &'static str,
    role: Role,
    backend: &'static str,
    #[serde(skip)]
    done: bool,
    #[serde(skip)]
    evidence: Option<Arc<Message>>,
    #[serde(skip)]
    neighbor_ready: bool,
    #[serde(skip)]
    awaiting: HashSet<&'static str>,
}

struct Module {
    path: String,
    proof: Option<Proof>,
    fixed: bool,
}

// The control wraps at zero. The model of the candidate saturates at zero.
// These frame checks exercise game behavior, independently of imported proofs.
fn step(counter: u8, fixed: bool) -> u8 {
    if fixed {
        counter.saturating_sub(1)
    } else {
        counter.wrapping_sub(1)
    }
}

fn lane(team: usize, role: Role) -> usize {
    team * ROLES.len() + role as usize
}

fn roster() -> Vec<Agent> {
    TEAMS
        .iter()
        .enumerate()
        .flat_map(|(team, &(name, _, _))| {
            ROLES.map(|role| Agent {
                id: format!("{name}-{role:?}").to_ascii_lowercase(),
                team: name,
                group: GROUPS[team / GROUP_SIZE],
                role,
                backend: if (lane(team, role) + team / 2) % 2 == 0 {
                    "Codex"
                } else {
                    "Claude"
                },
                done: false,
                evidence: None,
                neighbor_ready: false,
                awaiting: SUBSCRIPTIONS
                    .iter()
                    .filter(|&&(_, to)| role == Integrator && to == name)
                    .map(|&(from, _)| from)
                    .collect(),
            })
        })
        .collect()
}

struct Simulation {
    state: SubstrateState,
    board: Board,
    agents: Vec<Agent>,
    modules: Vec<Module>,
    by_id: HashMap<String, usize>,
    delivered: HashSet<(String, String)>,
    duplicates: usize,
    misdirected: usize,
    blocked_retries: usize,
    cross_backend: usize,
    cross_team: usize,
    frame_checks: usize,
}

impl Simulation {
    fn new(proofs: Vec<Proof>) -> Result<Self, String> {
        let agents = roster();
        let board =
            Board::new("cooldown-regression", agents.iter().map(|a| a.id.as_str())).unwrap();
        let by_id = agents
            .iter()
            .enumerate()
            .map(|(i, a)| (a.id.clone(), i))
            .collect();
        let modules = proofs::modules(proofs)?;
        Ok(Self {
            state: SubstrateState::new(),
            board,
            agents,
            modules,
            by_id,
            delivered: HashSet::new(),
            duplicates: 0,
            misdirected: 0,
            blocked_retries: 0,
            cross_backend: 0,
            cross_team: 0,
            frame_checks: 0,
        })
    }

    fn send(
        &mut self,
        from: usize,
        to: &[usize],
        kind: Kind,
        parent: Option<&Message>,
        text: String,
        evidence: Option<Evidence>,
    ) {
        let sender = &self.agents[from].id;
        let post = Post {
            kind,
            text,
            mentions: to
                .iter()
                .map(|&i| format!("@{}", self.agents[i].id))
                .collect(),
            reply_to: parent.map(|p| p.id.clone()),
            evidence,
        };
        let key = format!("{:?}-{}", kind, self.state.signal_counter);
        let receipt = self
            .board
            .publish(&mut self.state, sender, &key, post.clone())
            .unwrap();
        assert!(!receipt.duplicate);
        if kind == Kind::Evidence {
            // Inject a replay as if a transport lost its submission receipt.
            let retry = self
                .board
                .publish(&mut self.state, sender, &key, post)
                .unwrap();
            assert_eq!(receipt.id, retry.id);
            self.blocked_retries += usize::from(retry.duplicate);
        }
    }

    fn claim(&mut self, who: usize, team: usize, kind: ClaimKind) -> Result<String, String> {
        let agent = &self.agents[who].id;
        let id = self.state.next_claim_id(agent);
        let request = Claim {
            id: id.clone(),
            kind,
            target: ClaimTarget::File {
                path: self.modules[team].path.clone().into(),
            },
            claimed_by: agent.clone(),
            claimed_at_gen: self.state.generation,
            ttl_gens: 12,
            rationale: format!("Inspect the {} timer", TEAMS[team].1),
        };
        self.state.assert_claim(request).map(|()| id).map_err(|e| {
            assert_eq!(e.conflicts.len(), 1);
            e.conflicts[0].claimed_by.clone()
        })
    }

    fn on_message(&mut self, who: usize, msg: Arc<Message>) {
        let team = who / ROLES.len();
        let (_, action, frames) = TEAMS[team];
        let sender = self.by_id[&msg.from];
        let source = sender / ROLES.len();
        let path = self.modules[team].path.clone();
        match (self.agents[who].role, msg.post.kind) {
            (Builder, Kind::Request) => {
                self.claim(who, team, ClaimKind::ExclusiveWrite).unwrap();
                let group_start = team / GROUP_SIZE * GROUP_SIZE;
                let neighbor = lane(group_start + (team + 1) % GROUP_SIZE, Integrator);
                self.send(who, &[neighbor], Kind::Claim, Some(&msg),
                    format!("I have the {action} timer open. Check the shared zero-frame boundary after my change."), None);
            }
            (Reviewer, Kind::Request) => {
                let id = self.state.next_assumption_id(&self.agents[who].id);
                let observed = step(0, self.modules[team].fixed);
                self.state.assert_assumption(Assumption {
                    id,
                    target: AssumptionTarget::File {
                        path: path.clone().into(),
                    },
                    fact: json!({"step_zero":observed}),
                    posted_by: self.agents[who].id.clone(),
                    posted_at_gen: self.state.generation,
                    ttl_gens: 12,
                    rationale: "Observed the old timer before the fix".into(),
                });
                let record = self.modules[team].proof.as_ref().map_or_else(
                    || format!("Simulated control: 0 → {observed}"),
                    |_| format!("CBMC rejected {action} at zero frames. The unsigned counter wraps on subtraction."),
                );
                self.send(who, &[lane(team, Builder)], Kind::Evidence, Some(&msg),
                    format!("The {action} timer wraps at zero. Keep it at zero until the next activation."),
                    Some(Evidence {path, revision:"control".into(), record}));
            }
            (Builder, Kind::Evidence) => self.agents[who].evidence = Some(msg),
            (Integrator, Kind::Claim) => {
                let owner = self.claim(who, source, ClaimKind::SharedRead).unwrap_err();
                assert_eq!(owner, msg.from);
                self.send(who, &[sender], Kind::Conflict, Some(&msg),
                    format!("Your write blocks my read of the {} timer. Let me know when the patch is ready.", TEAMS[source].1), None);
            }
            (Builder, Kind::Conflict) => {
                let control = self.agents[who]
                    .evidence
                    .take()
                    .expect("review before write");
                assert_eq!(control.post.evidence.as_ref().unwrap().path, path);
                let claim = self.state.claims_for_path(path.as_ref()).next().unwrap();
                assert_eq!(claim.claimed_by, self.agents[who].id);
                self.modules[team].fixed = true;
                let id = claim.id.clone();
                self.state.claims.remove(&id);
                let invalid = self.state.invalidate_assumptions_for_write(path.as_ref());
                assert_eq!(invalid.len(), 1);
                self.send(who, &[self.by_id[&invalid[0].posted_by]], Kind::Stale, Some(&control),
                    format!("The {action} timer changed. Discard the previous observation and wait for the new trace."), None);
                self.send(
                    who,
                    &[sender],
                    Kind::Reply,
                    Some(&msg),
                    format!("Released the {action} timer. You can read the candidate now."),
                    None,
                );
                self.send(
                    who,
                    &[lane(team, Tester)],
                    Kind::Evidence,
                    Some(&control),
                    format!(
                        "Check all {frames} frames of {action}, including one extra tick at zero."
                    ),
                    Some(Evidence {
                        path,
                        revision: "candidate".into(),
                        record: format!("Simulated patch: step(0) = {}", step(0, true)),
                    }),
                );
            }
            (Integrator, Kind::Reply) => {
                let id = self.claim(who, source, ClaimKind::SharedRead).unwrap();
                assert_eq!(step(0, self.modules[source].fixed), 0);
                self.state.claims.remove(&id);
                self.agents[who].neighbor_ready = true;
                self.send(
                    who,
                    &[sender],
                    Kind::Ack,
                    Some(&msg),
                    format!(
                        "Read succeeded. The {} timer stays at zero.",
                        TEAMS[source].1
                    ),
                    None,
                );
            }
            (Reviewer, Kind::Stale) => self.agents[who].evidence = Some(msg),
            (Tester, Kind::Evidence) => {
                let module = &self.modules[team];
                assert_eq!(msg.post.evidence.as_ref().unwrap().path, path);
                let mut current = frames;
                for frame in 1..=frames + 1 {
                    current = step(current, module.fixed);
                    assert_eq!(current, frames.saturating_sub(frame));
                    self.frame_checks += 1;
                }
                let record = module.proof.as_ref().map_or_else(
                    || format!("Simulated trace: {frames} → 0, next tick {current}"),
                    |_| format!("CBMC checked {action} for every starting value from 0 to {frames} frames. The counter now stops at zero."),
                );
                self.send(
                    who,
                    &[lane(team, Reviewer)],
                    Kind::Evidence,
                    Some(&msg),
                    format!("The {action} timer reached zero on frame {frames} and stayed there."),
                    Some(Evidence {
                        path,
                        revision: "candidate".into(),
                        record,
                    }),
                );
            }
            (Reviewer, Kind::Evidence) => {
                assert_eq!(
                    self.agents[who].evidence.take().unwrap().post.kind,
                    Kind::Stale
                );
                let evidence = msg.post.evidence.clone().unwrap();
                assert_eq!(evidence.revision, "candidate");
                self.send(
                    who,
                    &[sender],
                    Kind::Ack,
                    Some(&msg),
                    format!("Accepted the {action} trace. It covers the extra tick."),
                    None,
                );
                let mut recipients = vec![lane(team, Integrator)];
                for &(from, to) in SUBSCRIPTIONS {
                    if from == TEAMS[team].0 {
                        let target = TEAMS.iter().position(|t| t.0 == to).unwrap();
                        recipients.push(lane(target, Integrator));
                    }
                }
                self.send(who, &recipients, Kind::Evidence, Some(&msg),
                    format!("The new trace supersedes the failing {action} control. Ready for integration."), Some(evidence));
            }
            (Integrator, Kind::Evidence) if source != team => {
                let trace = msg.post.evidence.as_ref().unwrap();
                assert_eq!(trace.path, self.modules[source].path);
                assert_eq!(trace.revision, "candidate");
                assert!(self.agents[who].awaiting.remove(TEAMS[source].0));
            }
            (Integrator, Kind::Evidence) => self.agents[who].evidence = Some(msg),
            (Reviewer | Builder | Tester, Kind::Ack) => self.agents[who].done = true,
            (Lead, Kind::Done) => {
                self.send(
                    who,
                    &[],
                    Kind::Done,
                    Some(&msg),
                    format!("Closed the {action} regression. The cooldown is {frames} frames."),
                    None,
                );
                self.agents[who].done = true;
            }
            _ => panic!("unexpected message for {}: {:?}", self.agents[who].id, msg),
        }
    }

    fn tick(&mut self) {
        let tick = self.state.advance_generation();
        // Snapshot every mailbox first. No agent observes another agent's
        // actions in this tick, regardless of their iteration order.
        let incoming: Vec<_> = self
            .agents
            .iter()
            .map(|a| self.board.drain_shared(&a.id).unwrap())
            .collect();
        for (who, mailbox) in incoming.into_iter().enumerate() {
            let team = who / ROLES.len();
            let (_, action, frames) = TEAMS[team];
            if self.agents[who].role == Lead && tick == 1 + team as u64 % 5 {
                self.send(who, &[lane(team, Builder), lane(team, Reviewer)], Kind::Request, None,
                    format!("Check why {action} locks up after {frames} frames. Reproduce the zero tick before changing it."), None);
            }
            for msg in mailbox {
                let recipient = &self.agents[who];
                if msg.post.mentions.binary_search(&recipient.id).is_err() {
                    self.misdirected += 1;
                    continue;
                }
                if !self
                    .delivered
                    .insert((msg.id.clone(), recipient.id.clone()))
                {
                    self.duplicates += 1;
                    continue;
                }
                let author = &self.agents[self.by_id[&msg.from]];
                self.cross_backend += usize::from(author.backend != recipient.backend);
                self.cross_team += usize::from(author.team != recipient.team);
                self.on_message(who, msg);
            }
            if self.agents[who].role == Integrator
                && self.agents[who].neighbor_ready
                && self.agents[who].awaiting.is_empty()
            {
                if let Some(msg) = self.agents[who].evidence.take() {
                    self.send(
                        who,
                        &[lane(team, Reviewer)],
                        Kind::Ack,
                        Some(&msg),
                        format!(
                            "Accepted the {action} handoff. The adjacent module agrees on zero."
                        ),
                        None,
                    );
                    self.send(
                        who,
                        &[lane(team, Lead)],
                        Kind::Done,
                        Some(&msg),
                        format!(
                            "Integrated {action} in the game model. All required boundary checks passed."
                        ),
                        None,
                    );
                    self.agents[who].done = true;
                }
            }
        }
    }

    fn summary(&self) -> Value {
        let count = |kind| self.board.history().filter(|m| m.post.kind == kind).count();
        let mentions: usize = self.board.history().map(|m| m.post.mentions.len()).sum();
        let completed_teams = self
            .agents
            .chunks_exact(ROLES.len())
            .filter(|group| group.iter().all(|a| a.done))
            .count();
        json!({
            "agents":self.agents.len(), "teams":self.modules.len(), "ticks":self.state.generation,
            "posts":self.board.history().count(), "mentions":mentions, "delivered":self.delivered.len(),
            "missing":mentions - self.delivered.len(), "duplicates":self.duplicates,
            "misdirected":self.misdirected, "deduplicated":self.blocked_retries,
            "cross_backend":self.cross_backend, "cross_team":self.cross_team,
            "claims":count(Kind::Claim), "conflicts":count(Kind::Conflict), "stale":count(Kind::Stale),
            "evidence":count(Kind::Evidence), "replies":count(Kind::Reply), "acks":count(Kind::Ack),
            "completed":self.agents.iter().filter(|a| a.done).count(), "completed_teams":completed_teams,
            "proofs":self.modules.iter().filter(|m| m.proof.is_some()).count(),
            "frame_checks":self.frame_checks, "signals":self.state.signals.len(),
        })
    }

    fn run(mut self, mut output: impl Write) -> io::Result<()> {
        writeln!(output, "{}", json!({"agents":self.agents}))?;
        for _ in 0..32 {
            self.tick();
            if self.agents.iter().all(|a| a.done) {
                break;
            }
        }
        for msg in self.board.history() {
            let team = self.by_id[&msg.from] / ROLES.len();
            let source = if msg.post.kind == Kind::Conflict
                || (msg.post.kind == Kind::Ack
                    && self.agents[self.by_id[&msg.from]].role == Integrator
                    && self.agents[self.by_id[&msg.post.mentions[0]]].role == Builder)
            {
                self.by_id[&msg.post.mentions[0]] / ROLES.len()
            } else {
                team
            };
            // Builder patches describe the Rust model even when this team
            // has a real checker report. Only the control and test traces
            // (including the reviewer's forwarded copy) refer to that report.
            let proof_ref = msg
                .post
                .evidence
                .as_ref()
                .filter(|_| self.agents[self.by_id[&msg.from]].role != Builder)
                .and_then(|e| {
                    self.modules[team].proof.as_ref().map(|proof| {
                        json!({
                            "team":proof.team, "path":e.path, "revision":e.revision,
                            "property":proof.report["property"],
                        })
                    })
                });
            let evidence = msg
                .post
                .evidence
                .as_ref()
                .map(|e| format!("{} · {}", e.revision, e.record));
            let event = json!({
                "id":msg.id, "tick":msg.tick, "from":msg.from, "to":msg.post.mentions,
                "team":TEAMS[team].0, "kind":msg.post.kind, "text":msg.post.text, "proof_ref":proof_ref,
                "reply_to":msg.post.reply_to, "path":self.modules[source].path, "evidence":evidence,
            });
            writeln!(output, "{event}")?;
        }
        let summary = self.summary();
        writeln!(output, "{}", json!({"summary":summary}))?;
        assert_eq!(summary["missing"], 0);
        assert_eq!(summary["duplicates"], 0);
        assert_eq!(summary["misdirected"], 0);
        assert_eq!(summary["completed"], self.agents.len());
        assert!(self.state.claims.is_empty() && self.state.assumptions.is_empty());
        Ok(())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let proofs = match args.as_slice() {
        [] => Vec::new(),
        [flag, path] if flag == "--proofs" => serde_json::from_slice(&std::fs::read(path)?)?,
        _ => return Err("usage: agent_board [--proofs FILE]".into()),
    };
    Simulation::new(proofs)?.run(io::stdout().lock())?;
    Ok(())
}

#[cfg(test)]
#[path = "agent_board/tests.rs"]
mod tests;
