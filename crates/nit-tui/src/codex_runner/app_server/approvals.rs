//! One approval tracker per turn. Request IDs address RPC replies, item IDs
//! associate a file approval with the exact patch received on this turn.
use super::{CodexLiveTurn, CodexRunnerConfig, Rpc};
use nit_core::approval::{ApprovalQueue, ApprovalRequest, ApprovalTicket};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

const COMMAND: &str = "item/commandExecution/requestApproval";
const FILE: &str = "item/fileChange/requestApproval";
const PERMISSIONS: &str = "item/permissions/requestApproval";
const MAX_DETAILS: usize = 64 * 1024;

struct Waiting {
    ticket: ApprovalTicket,
    item: String,
    permissions: Option<Value>,
}

enum Preview {
    Command { command: String, cwd: String },
    Patch(String),
    Invalid,
}

pub(super) struct Approvals<'a> {
    target: &'a CodexLiveTurn,
    queue: Option<&'a ApprovalQueue>,
    waiting: HashMap<Value, Waiting>,
    seen: HashSet<Value>,
    previews: HashMap<String, Preview>,
}

impl<'a> Approvals<'a> {
    pub(super) fn new(target: &'a CodexLiveTurn, config: &'a CodexRunnerConfig) -> Self {
        let queue = config.approvals.as_ref().filter(|_| {
            matches!(
                config.approval_policy.as_deref(),
                Some("on-request" | "untrusted")
            ) && config.sandbox.as_deref() != Some("read-only")
        });
        Self {
            target,
            queue,
            waiting: HashMap::new(),
            seen: HashSet::new(),
            previews: HashMap::new(),
        }
    }

    // Caller has already matched the notification's thread and turn.
    pub(super) fn observe(&mut self, rpc: &Rpc, message: &Value) -> Result<(), String> {
        if self.queue.is_none() {
            return Ok(());
        }
        let p = &message["params"];
        let item = &p["item"];
        let patch =
            |changes: &Value| describe_patch(changes).map_or(Preview::Invalid, Preview::Patch);
        let (id, preview) = match message["method"].as_str() {
            Some("item/started") if item["type"] == "fileChange" => {
                (&item["id"], Some(patch(&item["changes"])))
            }
            Some("item/started") if item["type"] == "commandExecution" => {
                let preview = match (item["command"].as_str(), absolute(&item["cwd"])) {
                    (Some(command), Some(cwd)) if command.len() + cwd.len() <= MAX_DETAILS => {
                        Preview::Command {
                            command: command.into(),
                            cwd: cwd.into(),
                        }
                    }
                    _ => Preview::Invalid,
                };
                (&item["id"], Some(preview))
            }
            Some("item/fileChange/patchUpdated") => (&p["itemId"], Some(patch(&p["changes"]))),
            Some("item/completed") => (&item["id"], None),
            _ => return Ok(()),
        };
        let Some(id) = identifier(id) else {
            return Ok(());
        };
        self.previews.remove(id);
        // A decision on an earlier preview cannot authorize a replacement.
        let stale: Vec<_> = self
            .waiting
            .iter()
            .filter(|(_, pending)| pending.item == id)
            .map(|(key, _)| key.clone())
            .collect();
        for key in stale {
            self.waiting.remove(&key);
            if preview.is_some() {
                rpc.send(json!({"id":key,"result":{"decision":"decline"}}))?;
            }
        }
        if let Some(preview) = preview {
            if self.previews.len() >= 32 {
                return Err("Too many concurrent Codex approval previews".into());
            }
            self.previews.insert(id.into(), preview);
        }
        Ok(())
    }

    pub(super) fn pending(&self) -> bool {
        !self.waiting.is_empty()
    }

    pub(super) fn withdraw(&mut self, id: &Value) {
        self.waiting.remove(id);
    }

    pub(super) fn request(&mut self, rpc: &Rpc, msg: &Value) -> Result<(), String> {
        let id = &msg["id"];
        if !id.is_i64() && identifier(id).is_none() {
            return Err("Invalid Codex request ID".into());
        }
        if self.seen.len() >= 2048 || !self.seen.insert(id.clone()) {
            // A duplicate RPC ID could apply an old answer to another action.
            return Err("Ambiguous Codex request ID".into());
        }
        if let Some(waiting) = self.prepare(msg) {
            self.waiting.insert(id.clone(), waiting);
            Ok(())
        } else {
            rpc.reject_server_request(msg)
        }
    }

    fn prepare(&self, msg: &Value) -> Option<Waiting> {
        let queue = self.queue?;
        let p = &msg["params"];
        let item = identifier(&p["itemId"])?;
        if self.waiting.len() >= 16
            || p["threadId"].as_str() != Some(&self.target.thread_id)
            || p["turnId"].as_str() != Some(&self.target.turn_id)
            || !(p["environmentId"].is_null() || p["environmentId"] == "local")
            || !(p["startedAtMs"].is_null() || p["startedAtMs"].is_i64())
            || msg.get("result").is_some()
            || msg.get("error").is_some()
        {
            return None;
        }
        let mut permissions = None;
        let (action, mut details) = match msg["method"].as_str()? {
            COMMAND => {
                // A standalone approval can precede item/started. If both
                // sources are present, they must agree on the operation.
                if let Some(preview) = self.previews.get(item) {
                    let Preview::Command { command, cwd } = preview else {
                        return None;
                    };
                    if p["command"] != *command || p["cwd"] != *cwd {
                        return None;
                    }
                }
                ("Run command", describe_command(p, &self.target.cwd)?)
            }
            FILE => {
                if !p["grantRoot"].is_null() || !known_fields(p, &["grantRoot"]) {
                    return None;
                }
                let Preview::Patch(patch) = self.previews.get(item)? else {
                    return None;
                };
                ("Apply file changes", format!(
                    "This patch only. It can overwrite, move or delete files, including paths outside the workspace.\n{patch}"
                ))
            }
            PERMISSIONS => {
                if self.previews.contains_key(item) || !known_fields(p, &["permissions", "cwd"]) {
                    return None;
                }
                let cwd = absolute(&p["cwd"])?;
                let profile = &p["permissions"];
                let description = describe_permissions(profile)?;
                permissions = Some(profile.clone());
                let mut details = description;
                if self.target.cwd.as_os_str() != cwd {
                    details.push_str(&format!("Working directory {cwd:?}\n"));
                }
                details.push_str("All remaining actions in this turn may use this access.");
                (nit_core::approval::TURN_PERMISSION, details)
            }
            _ => return None,
        };
        if !p["reason"].is_null() {
            let reason = p["reason"].as_str()?;
            if reason.len() > MAX_DETAILS {
                return None;
            }
            details.push_str(&format!("\nProvider reason {reason:?}"));
        }
        if details.len() > MAX_DETAILS {
            return None;
        }
        let ticket = queue.request(ApprovalRequest {
            provider: "Codex",
            agent: self.target.agent_id.clone(),
            mission: self.target.mission_id.clone(),
            cwd: self.target.cwd.clone(),
            action: action.into(),
            details,
        })?;
        Some(Waiting {
            ticket,
            item: item.into(),
            permissions,
        })
    }

    pub(super) fn respond(&mut self, rpc: &Rpc) -> Result<(), String> {
        let done: Vec<_> = self
            .waiting
            .iter()
            .filter_map(|(id, w)| w.ticket.decision().map(|allow| (id.clone(), allow)))
            .collect();
        for (id, allow) in done {
            let waiting = self.waiting.remove(&id).expect("pending Codex approval");
            let result = match waiting.permissions {
                Some(profile) => {
                    json!({"permissions": if allow { profile } else { json!({}) }, "scope":"turn"})
                }
                None => json!({"decision": if allow { "accept" } else { "decline" }}),
            };
            rpc.send(json!({"id":id,"result":result}))?;
        }
        Ok(())
    }
}

fn identifier(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|id| !id.trim().is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
}
fn absolute(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|s| s.len() <= MAX_DETAILS && Path::new(s).is_absolute() && !s.contains('\0'))
}
fn only(value: &Value, names: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|m| m.keys().all(|k| names.contains(&k.as_str())))
}
fn known_fields(value: &Value, extra: &[&str]) -> bool {
    value.as_object().is_some_and(|m| {
        m.keys().all(|k| {
            matches!(
                k.as_str(),
                "threadId" | "turnId" | "itemId" | "startedAtMs" | "reason" | "environmentId"
            ) || extra.contains(&k.as_str())
        })
    })
}

fn describe_command(p: &Value, workspace: &Path) -> Option<String> {
    if !known_fields(
        p,
        &[
            "kind",
            "command",
            "cwd",
            "approvalId",
            "commandActions",
            "availableDecisions",
            "additionalPermissions",
            "networkApprovalContext",
            "proposedExecpolicyAmendment",
            "proposedNetworkPolicyAmendments",
        ],
    ) || p.get("kind").is_some_and(|kind| kind != "command")
        || (!p["approvalId"].is_null() && identifier(&p["approvalId"]).is_none())
    {
        return None;
    }
    // Never apply a policy amendment, even if the server suggests one.
    if !p["availableDecisions"].is_null()
        && !p["availableDecisions"]
            .as_array()?
            .iter()
            .any(|d| d == "accept")
    {
        return None;
    }
    let cwd = absolute(&p["cwd"])?;
    let command = p["command"].as_str()?;
    if command.len() > MAX_DETAILS || command.trim().is_empty() || command.contains('\0') {
        return None;
    }
    let mut out = format!("Command  {command:?}");
    if workspace.as_os_str() != cwd {
        out.push_str(&format!("\nRun in   {cwd:?}"));
    }
    out.push_str("\nMay run outside the sandbox, change files or send data over the network.");
    let network = &p["networkApprovalContext"];
    if !network.is_null() {
        let protocol = network["protocol"].as_str()?;
        if !only(network, &["host", "protocol"])
            || !matches!(protocol, "http" | "https" | "socks5Tcp" | "socks5Udp")
        {
            return None;
        }
        let host = identifier(&network["host"])?;
        out.push_str(&format!("\nNetwork destination {protocol} {host:?}"));
    }
    if !p["additionalPermissions"].is_null() {
        out.push('\n');
        out.push_str(&describe_permissions(&p["additionalPermissions"])?);
    }
    Some(out)
}

// A profile can carry both legacy lists and entries. Display every grant
// and reject unrecognized path schemes instead of forwarding opaque fields.
fn describe_permissions(profile: &Value) -> Option<String> {
    if !only(profile, &["network", "fileSystem"]) {
        return None;
    }
    let mut access = String::new();
    let network = &profile["network"];
    if !network.is_null() {
        if !only(network, &["enabled"]) || !network["enabled"].as_bool()? {
            return None;
        }
        access.push_str("Network access requested. Data may leave this machine.\n");
    }
    let fs = &profile["fileSystem"];
    if !fs.is_null() {
        if !only(fs, &["read", "write", "entries", "globScanMaxDepth"])
            || !fs["globScanMaxDepth"].is_null()
        {
            return None;
        }
        for mode in ["read", "write"] {
            if fs[mode].is_null() {
                continue;
            }
            for path in fs[mode].as_array()? {
                let path = absolute(path)?;
                access.push_str(&format!("File access {mode} {path:?}\n"));
                if access.len() > MAX_DETAILS {
                    return None;
                }
            }
        }
        if !fs["entries"].is_null() {
            for entry in fs["entries"].as_array()? {
                let mode = entry["access"].as_str()?;
                let path = &entry["path"];
                if !only(entry, &["access", "path"])
                    || !only(path, &["type", "path"])
                    || !matches!(mode, "read" | "write")
                    || path["type"] != "path"
                {
                    return None;
                }
                let path = absolute(&path["path"])?;
                access.push_str(&format!("File entry {mode} {path:?}\n"));
                if access.len() > MAX_DETAILS {
                    return None;
                }
            }
        }
    }
    (!access.is_empty()).then_some(access)
}

fn describe_patch(changes: &Value) -> Option<String> {
    let mut patch = String::new();
    for file in changes.as_array()? {
        let kind = &file["kind"];
        let op = kind["type"].as_str()?;
        let path = file["path"].as_str()?;
        let diff = file["diff"].as_str()?;
        if !only(file, &["path", "kind", "diff"])
            || !only(kind, &["type", "move_path"])
            || !matches!(op, "add" | "update" | "delete")
            || path.len() > MAX_DETAILS
            || path.trim().is_empty()
            || path.contains('\0')
            || diff.contains('\0')
            || diff.len() > MAX_DETAILS
        {
            return None;
        }
        patch.push_str(&format!("\n{op} {path:?}"));
        if !kind["move_path"].is_null() {
            let to = kind["move_path"].as_str()?;
            if op != "update" || to.len() > MAX_DETAILS || to.trim().is_empty() || to.contains('\0')
            {
                return None;
            }
            patch.push_str(&format!(" to {to:?}"));
        }
        patch.push('\n');
        // Keep each line distinct from the trusted labels. Debug escaping
        // preserves control characters and invisible Unicode without emitting them.
        for line in diff.split('\n') {
            patch.push_str(&format!("  {line:?}\n"));
            if patch.len() > MAX_DETAILS {
                return None;
            }
        }
    }
    (!patch.is_empty()).then_some(patch)
}

#[cfg(test)]
#[path = "../../tests/codex_runner/approvals.rs"]
mod tests;
