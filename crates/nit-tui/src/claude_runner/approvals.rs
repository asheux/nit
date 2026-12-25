//! Claude's stdio permission protocol. Each answer is tied to one request on
//! one child's input stream. Never apply permission suggestions or settings.
use nit_core::approval::{ApprovalQueue, ApprovalRequest, ApprovalTicket};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    io::{self, Write},
    path::Path,
    process::Child,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{sync_channel, SyncSender},
        Arc,
    },
    thread::{self, JoinHandle},
};

struct Pending {
    id: String,
    input: Value,
    ticket: ApprovalTicket,
}

pub(super) struct Host {
    queue: ApprovalQueue,
    pending: Vec<Pending>,
    seen: HashSet<String>,
    tx: SyncSender<String>,
    writer: JoinHandle<()>,
}

impl Host {
    pub(super) fn start(
        child: &mut Child,
        queue: ApprovalQueue,
        prompt: &str,
        cancel: Arc<AtomicBool>,
    ) -> io::Result<Self> {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("Missing Claude stdin"))?;
        let envelope = super::build_stream_json_envelope(prompt);
        // A provider that stops reading must not block the cancellation loop.
        let (tx, rx) = sync_channel::<String>(64);
        let writer = thread::Builder::new()
            .name("nit-claude-control".into())
            .spawn(move || {
                for frame in std::iter::once(envelope).chain(rx) {
                    if cancel.load(Ordering::Acquire)
                        || stdin
                            .write_all(frame.as_bytes())
                            .and_then(|_| stdin.flush())
                            .is_err()
                    {
                        break;
                    }
                }
            })?;
        Ok(Self {
            queue,
            pending: Vec::new(),
            seen: HashSet::new(),
            tx,
            writer,
        })
    }

    pub(super) fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }

    // Run after draining stdout so a provider cancellation in the same batch
    // withdraws the ticket before a UI decision can reach the child.
    pub(super) fn poll(&mut self) -> Result<(), ()> {
        if self.writer.is_finished() {
            return Err(());
        }
        let mut i = 0;
        while i < self.pending.len() {
            if let Some(allow) = self.pending[i].ticket.decision() {
                let pending = self.pending.remove(i);
                self.respond(&pending.id, allow.then_some(pending.input))?;
            } else {
                i += 1;
            }
        }
        Ok(())
    }

    /// Return true for private protocol traffic. Neither the control request
    /// nor its permission suggestions belong in turn history or diagnostics.
    pub(super) fn handle(
        &mut self,
        frame: &Value,
        agent: &str,
        mission: Option<&str>,
        cwd: &Path,
    ) -> Result<bool, ()> {
        let kind = frame["type"].as_str().ok_or(())?;
        if !kind.starts_with("control_") {
            return Ok(false);
        }
        let id = frame["request_id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
            .ok_or(())?;
        if kind == "control_cancel_request" {
            self.seen.insert(id.to_owned());
            self.pending.retain(|entry| entry.id != id);
            return Ok(true);
        }
        if kind != "control_request" || !self.seen.insert(id.to_owned()) {
            return Err(());
        }
        let request = &frame["request"];
        if request["subtype"] != "can_use_tool" {
            self.send(json!({"subtype":"error", "request_id":id, "error":"Unsupported Claude control request."}))?;
            return Ok(true);
        }
        let input = &request["input"];
        let ticket = tool_details(request).and_then(|(action, details)| {
            self.queue.request(ApprovalRequest {
                provider: "Claude",
                agent: agent.to_owned(),
                mission: mission.map(str::to_owned),
                cwd: cwd.to_owned(),
                action,
                details,
            })
        });
        if let Some(ticket) = ticket {
            self.pending.push(Pending {
                id: id.to_owned(),
                input: input.clone(),
                ticket,
            });
        } else {
            self.respond(id, None)?;
        }
        Ok(true)
    }

    fn respond(&self, id: &str, input: Option<Value>) -> Result<(), ()> {
        let result = match input {
            Some(input) => json!({"behavior":"allow", "updatedInput":input}),
            None => json!({"behavior":"deny", "message":"Nit did not approve this tool call."}),
        };
        self.send(json!({"subtype":"success", "request_id":id, "response":result}))
    }

    fn send(&self, response: Value) -> Result<(), ()> {
        let frame = json!({"type":"control_response", "response":response});
        self.tx.try_send(format!("{frame}\n")).map_err(|_| ())
    }
}

fn tool_details(request: &Value) -> Option<(String, String)> {
    let tool = request["tool_name"].as_str()?;
    let input = &request["input"];
    let target = match tool {
        "Bash" => "command",
        "Read" => "file_path",
        "Write" if input["content"].is_string() => "file_path",
        "Edit" if valid_edit(input) => "file_path",
        "MultiEdit"
            if input["edits"]
                .as_array()
                .is_some_and(|edits| !edits.is_empty() && edits.iter().all(valid_edit)) =>
        {
            "file_path"
        }
        "NotebookEdit" if input["new_source"].is_string() => "notebook_path",
        "Glob" | "Grep" => "pattern",
        "WebFetch" => "url",
        "WebSearch" => "query",
        _ => return None,
    };
    if input[target].as_str()?.trim().is_empty() {
        return None;
    }
    let action = match tool {
        "Write" => "Write file",
        "Edit" | "MultiEdit" => "Edit file",
        "Read" => "Read file",
        "Bash" => "Run Bash command",
        "NotebookEdit" => "Edit notebook",
        "Glob" => "Find files",
        "Grep" => "Search files",
        "WebFetch" => "Fetch web page",
        "WebSearch" => "Search the web",
        _ => return None,
    };
    // Lead with the target. Keep values quoted so newlines in code cannot
    // impersonate a separate field. Include every input sent back to Claude.
    let mut details = format!("{}  {}", target.replace('_', " "), input[target]);
    if let Some(path) = request.get("blocked_path").filter(|p| !p.is_null()) {
        path.as_str()?;
        details.push_str(&format!("\nBlocked path  {path}"));
    }
    for (key, value) in input.as_object()? {
        if key != target {
            details.push_str(&format!("\n{key:?}  {value}"));
        }
    }
    Some((action.into(), details))
}

fn valid_edit(input: &Value) -> bool {
    input["old_string"].is_string() && input["new_string"].is_string()
}
