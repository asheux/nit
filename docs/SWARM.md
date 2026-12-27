# Run an agent team on one engineering task

A swarm splits a request into named tasks, waits for prerequisites, and collects the outputs into a mission report. Use it when several people could reasonably investigate different parts of the same problem. A single-agent chat has less setup for a small edit.

In Agent Ops → Roster, select a Codex or Claude model and press Enter. That model plans the work and writes the final summary. Give it a concrete issue and a way to check the outcome.

## Start from one prompt

In a fresh single-pane chat with the default **lab** template, try an implementation request with several deliverables.

```text
Fix the parser's offset on truncated input, add regression tests for empty and partial records, and update the documentation.
```

nit checks the prompt locally before sending it. An English request starting with an action such as “Fix” or “Implement” can start a team when it includes three or more listed items, several kinds of checks or documentation, or changes across multiple components with a check. A request to compare two approaches and implement one can select **bulk**. The chat shows the reason, template and team size. Use `/abort` to stop the mission.

- nit uses the selected model and clones of that model. It normally selects three to six agents including the planner, capped by the runner's parallel turn limit and available file descriptors. The planner can assign several tasks to each agent, so a mission can cost more turns than its team size.
- The team can investigate alternatives concurrently. One integrator owns edits. Use `@swarm 4 template=parallel` followed by your request to allow multiple writers with separate file scopes.
- Questions and smaller requests keep the existing chat, [shadow](SHADOWS.md) or [intake](INTAKE.md) behavior. Existing direct provider conversations, mission follow-ups, busy agents and multipane chats keep their own routing. The classifier is a heuristic and can miss or misread a request.
- Use `@single MESSAGE` to send one request directly to the selected model. This skips automatic team selection, shadow review, intake and the Multiway default. The usual workspace permissions and [checks on reported edits](VERIFICATION.md) still apply. If the model is busy, nit uses normal follow-up delivery. Use `@queue MESSAGE` to wait for the next turn. In an active swarm or a draft pinned to a task, nit keeps the draft so you can choose a separate agent chat.
- To turn off task-based team selection for the session, run `NIT_AUTO_SWARM=0 nit .`. Explicit commands and roster choices still apply.

**Automatically selected teams skip command gates and nit's background Cargo check**, including on their follow-ups. Workers retain their usual provider permissions for assigned work. Review the commands in a project before using an explicit swarm to run them.

When you launch nit with `--require-proof HARNESS --proof-source FILE`, even a small implementation request can start a **lab** mission with two or three agents. The local proof gate applies to swarm missions, including automatically selected ones. A plain chat is outside that gate. An existing direct conversation keeps its context. With a proof configured, the Multiway roster default cannot intercept the request and an explicit Multiway search retains the draft with an explanation. If coverage matters, use an explicit `@swarm` and check the reported proof result for the expected files and properties.

Open **Agent Ops → DAG** to see task IDs, owners, dependencies and blocked work. **Agent Chat** shows active and queued turns. After completion, open **Agent Ops → Artifacts** for the selected mission and inspect the diff, task outputs and verification report.

## Follow up on a change

Select the changed file in **Changes**, drag across the relevant lines, then click **Follow up** or press `f`. nit opens an unsent chat draft with the path, hunk and selected text. A historical patch also includes its commit. Add the correction and check the destination above the draft.

During execution, write a follow-up in Agent Chat. nit looks for one matching task in the current mission, using the action, role, task title and file ownership. “Use C17” goes to the sole writer. “Fix the terminal layout” can distinguish the terminal writer from the simulation writer. “Also keep it compact” can continue the last addressed task while it remains open. This local selection makes no model call and grants no additional access.

An explicit destination takes priority. A file selected in Changes can supply the destination when it has one known owner. When several tasks could own it, use Alt+Left or Alt+Right to choose one, or enter `@task TASK-ID MESSAGE`. You can also use `@agent AGENT-ID MESSAGE` when that lane has one eligible task. Find the exact IDs in **Agent Ops → DAG**.

Press Enter to send the note. When Codex supports steering and nit can identify the exact running task turn, it sends the correction to that turn. For a continuation instead, type `@queue MESSAGE` with a task selected, or `@queue @task TASK-ID MESSAGE`. Waiting tasks receive queued notes in order with their instructions. Busy Claude workers and other turns without live steering receive them at the next boundary of the same task. If the writer has finished and the mission is still executing, nit can assign that writer a follow-up task and have a second worker review the result. Once final verification starts, choose another live mission for the follow-up. You can continue reviewing while the worker finishes.

Type `/followups` in chat to see recent receipts, or run `nit followups` in the workspace to see them all. Use `/followups ID` to read the original note and its status. **Pending** means nit saved it. **Submitted** means nit prepared the assigned turn with the note. **Steering** means a live submission has started. **Accepted** means Codex acknowledged the correction for this turn. **Unknown** means the provider may have accepted it. Check the turn before resending. **Delivered** means the provider completed a turn that contained it. Inspect the resulting patch or tests to check the outcome. If the worker fails or the editor closes before confirming delivery, `/followups recover ID` restores the text to an unsent draft. Select a live mission and use Alt+Left or Alt+Right to bind the recovered draft to a task before sending again.

If a plain follow-up has several possible recipients, nit keeps your text in the composer and saves a local draft. Click a row in **Choose a task** or use ↑/↓ and Enter to select a task. Confirm the name above the draft, then press Enter to send. Esc closes the list for editing. A task that finishes before selection cannot receive that click. After a restart, a single saved draft returns to its empty composer. Use `/drafts` to list saved drafts, `/drafts ID` to restore one, or `/drafts discard ID` to remove it.

### Ask a question after a mission

A follow-up to a completed team reuses the conversation. nit checks the new request before assigning work. For example, “No edits. Which guard rejects this input?” keeps the new team tasks read-only, even if the prior turn changed files or the planner proposed another edit. The composer shows the team’s template and mission type.

nit recognizes common English instructions and questions. Use an explicit provider sandbox for a hard permission boundary. A message sent to an already running task does not revoke that process’s permissions. Use `/abort` to stop active work.

## Choose the team and workflow

| Template | Choose it for | How work is shared |
|---|---|---|
| `lab` (default) | A change that needs investigation, implementation and review | Work follows a dependency graph. One integrator owns the edits. |
| `parallel` | Independent pieces of work or separate research topics | Tasks can run as soon as their prerequisites finish. Give writers distinct paths. |
| `bulk` | Several competing solutions to one problem | Read-only proposers present candidates, a judge compares them, and an integrator implements the selected approach. |

The chat syntax is `@swarm [all|N] [template=...] [mission=...] [budget=ROLE:N] <request>`. The short forms are `t=` and `m=`. The default explicit swarm has four agents including the planner. The eligible roster, template and available file descriptors can reduce the number that starts. The launch message reports any reduction. `--codex-max-parallel-turns` controls how many turns can run at once. Queued agents can belong to the same mission.

In Roster, press **1**, **2** or **3** to select lab, parallel or bulk. Use Space to mark the workers you want to include. Only the operator sets these marks. If the team has fewer slots than eligible workers, nit favors idle workers, then shorter queues. Ties preserve roster order. Extra workers use the selected planner’s model.

Expand a worker to set a role preference. nit suggests a writer by role fit and workload. Neither the model name nor the provider enters this comparison. An explicit Bulk designation pins the writer. Otherwise a valid plan can choose another authorized writer in an explicitly launched swarm. For command gates, nit looks for an independent worker with a review or test assignment. When you resume a mission, follow-ups and broadcasts use the original team, even if you have since changed the roster marks.

`@swarm all` uses the selected planner and available marked agents. When no agent is marked, nit stays on the planner’s model and limits the team to the available base roster, the default team size and the file descriptor budget. A disabled backend cannot receive a turn.

A plain request containing a `Template: ...` line can start a swarm. Selecting parallel or bulk in Roster can also route ordinary prompts to a swarm when the roster includes at least two Codex lanes. These selections take precedence over task-based routing and use the configured command gates. For example, you can choose the template and team size directly in chat.

```text
@swarm 3 template=bulk Fix the parser's incorrect offset on truncated input. Compare a decoder change with a caller-side fix. Preserve offsets for valid input and add a regression test.
```

## Research missions

Use `mission=research` for a source survey and `mission=computational-research` for measurements, models or experiments. The default `general` mission uses engineering roles. State the question, deliverables and required evidence. Specify an output filename or extension if the report must fit another workflow.

```text
@swarm 4 t=parallel m=computational-research Compare parser throughput on ASCII and UTF-8 fixtures. Save the fixture sizes, commands, repeated timings and limitations in benchmark.md.
```

A parallel research plan can assign separate topic files to research workers, have judges compare the survey and written results, and use one integrator for the master index. Bulk research converges on one consolidated output. Review the source, inputs and method behind each reported result. Agreement across agents does not constitute independent replication.

## Plan and task dependencies

The planner supplies a directed acyclic graph. The validator can ask for bounded repairs. Execution starts when tasks have valid prerequisites. A judge typically depends on proposals or research, an integrator on the judge, and review and testing on integration. Tasks assigned to one agent run in sequence. nit requests fresh read-only sessions for planning, tasks marked `writes=false` and final synthesis. A writing task uses the provider permissions for that session. [Agent permissions](SECURITY.md)

nit sends the operator request and task-specific context through the provider's ordinary input. It leaves the provider's own system instructions in place. Direct messages skip the global coding checklist. A planner receives the roster, the current request and the applicable plan rules. For an explicit no-edit request, nit asks for analysis and restricts dispatch to read-only tasks.

A task handoff carries the assignment, relevant dependencies and a reference to the role's NitSkill. Under size pressure nit shortens dependency text first, then replaces proposal bodies before judge verdicts. It uses each producer's role even when task IDs are arbitrary. The operator request, scope and completion instructions stay intact, so the budget is a target rather than a hard limit.

A worker signals completion with a single `<SWARM_TASK_COMPLETE>` on its own final line. A draft does not count as a handoff. After two unsuccessful continuations nit fails the task and blocks dependents. Independent tasks can still finish. A completion marker does not certify correctness. Review the test and proof results separately.

Strict dependency validation rejects missing IDs and cycles. To allow nit to drop invalid dependencies with a warning, configure the workspace explicitly. The optional role mapping below changes the inferred order.

```toml
[swarm]
dag_validation = "repair"

[swarm.role_deps]
judge = ["research", "computational-research", "propose"]
integrate = ["judge", "research", "computational-research", "propose"]
review = ["integrate"]
test = ["integrate"]
```

Place these settings in `.nit/config.toml`. A warning about a dropped dependency means a task may run without an upstream result that the planner expected.

## Verification gates

Use [a local proof harness](VERIFICATION.md) to require CBMC or Kani evidence after the last agent turn.

In an explicit swarm, the verifier agent runs the configured commands and reports their outcomes. nit rejects malformed gate configuration at launch. The verifier's JSON must include exactly one result for each required gate, matching its name, command and status fields. A failed or skipped required gate prevents a pass. Missing or malformed reports produce an error.

Open **DAG** for gate status and **Artifacts** for details. These command results come from the agent. nit checks the report's consistency and separately runs any requested local proof. A mission can finish with no gates configured. Check what ran and whether it covered the requested behavior before accepting the change.

nit detects built-in bundles from workspace markers. Rust uses formatting, Clippy and tests. Node uses npm scripts and tests. Python uses Ruff, mypy and pytest. Go uses gofmt, vet and tests. Each command depends on the corresponding tool being available in the verifier's working environment.

To select a bundle, add the following to `.nit/config.toml`.

```toml
[swarm.gates]
default = "rust-ci"
```

Other values are `auto`, `node-ci`, `python-ci`, `go-ci` and `none`. Custom gates take precedence over built-ins. The former `genome` gate is retired. Replace an explicit selection with a reviewed command or supported bundle. nit rejects the old selection to avoid silently dropping a required check.

```toml
[[swarm.gates.custom]]
name = "parser tests"
command = "cargo test --workspace"
scoped_command = "cargo test {cargo_packages}"
```

When the prompt identifies paths under `crates/<pkg>/`, a scoped Rust gate can restrict the check to those packages. `{cargo_packages}` expands to Cargo's `-p <pkg>` arguments. `{packages}` expands to package names. A root-level or otherwise unmapped scope uses the full command. A scoped pass covers only those packages.

During a swarm, file conflicts, coordination warnings, source observations and background compiler diagnostics remain available for inspection. They cannot independently start another writing turn. The swarm scheduler controls repair tasks, including retries during verification.

[Source review](QUALITY.md) shows functions, branches and substitutions worth checking. These observations cannot trigger a rewrite.

## Find the evidence

| Workspace path | Contents |
|---|---|
| `.nit/swarm/<mission-id>/summary.json` | Mission summary |
| `tasks/<task-id>/output.md` under the mission directory | Task response |
| `tasks/<task-id>/artifacts.json` | Parsed files, commands, risks and notes supplied by the task |
| `gates/proof.json` | Local checker verdict, input hashes and property results when a proof ran |
| `gates/report.json` | Per-gate results and overall verification status |
| `gates/output.txt` and `gates/verify.md` | Captured verifier output and readable summary |

A task that declares artifacts places a fenced JSON block in its response. Its top-level fields are `type: "swarm_artifacts"`, `version: 1`, `task_id`, `summary` and `artifacts`. A missing-block message means nit could not parse the structured handoff. Read the task's Markdown output before relying on the artifact list. nit includes the required handoff fields in the task. It also names references according to the assignment. The planner gets `swarm-plan`, a judge gets `swarm-judge`, and a computational researcher gets `research-experiment`. Agents read the playbooks on demand. Run `nit skills swarm-handoff` to see an example handoff.

## Control cost and cancel work

The DAG displays a per-dependency budget when upstream outputs compete for space. Large teams can leave less of each proposal for the judge to see. The default prompt ceilings in decimal kilobytes are 480 for integration, 320 for judging, 240 for research, 160 for proposals, 120 for review and 96 for tests or unclassified tasks. These limits measure input bytes. Provider token usage also depends on encoding, conversation history, tool definitions and replies.

Use `budget=integrate:600k` for a per-mission override. nit can shorten dependency excerpts or the structural-metrics section when a role prompt exceeds its budget. The files and reports remain available for inspection. [Environment settings](ENVIRONMENT.md)

- Enter `/abort` in Agent Chat to cancel the current mission, `/abort <agent-id>` for one agent, or `/abort all` to cancel all. In Missions, select a mission and press **x** to target it directly.
- Cancellation drops queued work and requests termination of active turns. The mission shows **ABORTED** and unfinished tasks can show **Skipped**. Inspect the working tree for edits already made.
- For a stalled Codex turn, check Agent Ops → MCP for the transport, connection status and last error. With a persistent MCP server, **r** reconnects and cancels in-flight requests. **x** stops the server and clears saved thread IDs. A fresh dispatch can use `--codex-runtime exec` on the next launch. [Agent station controls](KEYBINDINGS.md)
