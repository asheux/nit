# Run an agent team in nit

Use a **swarm** when you can split a job into pieces or want someone to check the result. One agent plans the work, assigns tasks and writes the summary. nit calls the whole run a **mission**. Each agent can make several requests to your provider, so a larger team can cost more.

Describe the result you need, who will use it and how to check it. For example, you can turn notes into a lesson, translate a guide, plan an event or compare expenses. You can also ask for an answer in chat and leave the files alone.

```text
@swarm 4 No edits. Turn notes.md into a five-minute lesson for beginners. Draft the lesson and have someone else check each claim against the notes. Reply in chat.
```

The number sets how many agents the team can use, including the planner.
For example, `@swarm 100` can produce 11 tasks. Seven workers might start
together while four tasks wait for their results. Chat shows the team size,
active workers, queued turns and task progress separately.
[See how nit assigns tasks.](SWARM_SCHEDULING.md#choose-roles-by-the-result)

## Start from one prompt

1. Sign in to Codex or Claude Code. In your project, run `nit --agents codex .` or `nit --agents claude .`. Choose the planner in **Agent Ops → Roster** and press **Enter**.
2. Review the [workspace permissions](SECURITY.md#understand-swarm-permissions) and [project checks](#verification-gates). In **Agent Chat**, describe the problem and how to check the fix.

   ```text
   @swarm 4 Fix the importer so it reports the line number of an incomplete record. Test empty and partial records, check that valid files still load, and update the documentation.
   ```

3. Check the team size in chat. Open **Agent Ops → DAG** to see the task map. It shows who owns each task and what must finish before it can start.
4. When the team finishes, open **Changes** for the Git diff and **Artifacts** for [task results](#find-the-evidence). Check that the tests ran and covered the bug.

To stop the mission, enter `/abort` in chat. Changes already made stay on disk. Other conversations can keep using the same agents.

### When nit starts a team automatically

In a new chat with the default **lab** setting, try the same request without `@swarm 4`. nit can start a team for English requests that begin with “Fix” or “Implement” and include several tasks, checks or parts of a project. If you ask it to compare two approaches and implement one, it may choose [the bulk workflow](#choose-the-team-and-workflow).

nit makes this choice locally and explains it in chat. It uses the selected model and sizes the team from the work you describe. For example, a list of ten independent fixes can start ten workers and one planner. One agent makes the edits.

**Automatic teams skip the project’s required commands and the background Rust check**, even on follow-ups. Agent permissions still apply. A [required local proof](VERIFICATION.md#put-a-proof-on-a-swarm) still runs.

| To control the choice | What to do |
| --- | --- |
| Ask one agent | Send `@single MESSAGE`. This also skips [shadow review](SHADOWS.md), [local file hints](INTAKE.md) and the [Multiway](MULTIWAY.md) default. For a team draft, open a separate agent chat first. |
| Wait for the current request to finish | Send `@queue MESSAGE`. |
| Turn off automatic team selection | Start with `NIT_AUTO_SWARM=0 nit .` in Bash or Zsh. Explicit commands and roster choices still work. |

Existing conversations, busy agents, mission follow-ups and separate panes keep their usual behavior. Short requests and questions can stay with one agent.

If you start nit with `--require-proof HARNESS --proof-source FILE`, even a small change can start a lab team of two or three. `HARNESS` names the file that states the rule. `FILE` names the code to check.

A direct chat can continue without that proof. Multiway cannot run it, so nit skips the Multiway default and keeps explicit Multiway requests as drafts. Use `@swarm` and confirm the proof covered the intended files and rules.

## Follow up on a change

1. In **Changes**, drag across the lines you want to discuss. Press **f** or click **Follow up**. The draft includes your selection, the file path, the surrounding change and the commit if you’re reading history.
2. Add your correction. You can also type directly in **Agent Chat**. For example, “Use C17” goes to the only writer. nit uses the task title, role, file owner and recent messages to suggest a recipient locally.
3. Check the name above the draft. In **Choose a task**, click a row or use **↑** or **↓** and **Enter**. Press **Esc** to keep editing.
4. Press **Enter** to send. Use `/followups` to check delivery.

Use **Alt+Left** or **Alt+Right** to switch tasks. For a specific recipient, copy the ID from **DAG**.

| Message | Destination |
| --- | --- |
| `@task TASK-ID MESSAGE` | The named task |
| `@agent AGENT-ID MESSAGE` | That agent’s only eligible task |
| `@queue @task TASK-ID MESSAGE` | The next request for the named task |

nit can send a correction immediately if it finds the exact Codex request in progress. For Claude or when there’s no match to a running request, nit includes your note with the next request for that task. Notes arrive in order.

If a writer has finished, nit can assign a follow-up and ask another agent to review it. Once final checks begin, choose another active mission.

### Check delivery or recover a draft

Use `/followups ID` for one message or run `nit followups` in the project folder to see all receipts.

| Status | Meaning |
| --- | --- |
| Pending | nit saved the message. |
| Submitted | nit included it in the next request. |
| Steering | nit is sending it to a running task. |
| Accepted | Codex acknowledged the live correction. |
| Unknown | The agent may have received it. Check before sending again. |
| Delivered | The agent finished the request. Check the result against your note. |
| Failed | Delivery failed. Read the reason before trying again. |

After a failure or interruption, `/followups recover ID` restores the note as an unsent draft. Select an active mission and choose a task before resending.

If several tasks match, nit saves the draft locally. After restart, a single saved draft returns to an empty message box. Use `/drafts` to list drafts, `/drafts ID` to restore one or `/drafts discard ID` to delete it.

### Ask a question after a mission

Continue in the same conversation. A request such as “No edits. Which check rejects this input?” can make new tasks read-only. nit recognizes common English instructions. For a firm limit, use the provider’s [read-only controls](SECURITY.md#review-a-repository). A new message cannot take away permissions from a running task.

## Choose the team and workflow

Choose a workflow in **Roster** or include `template=` in chat.

| Key | Template | How the team works |
| --- | --- | --- |
| **1** | `lab` (default) | Use the steps the job needs. One agent makes any requested edits. |
| **2** | `parallel` | Several agents can edit at once. Give each one separate files. |
| **3** | `bulk` | Agents propose alternatives without editing. A judge compares them. One agent makes any requested edits. |

```text
@swarm 3 template=bulk Compare checking each record when it loads with checking the whole file first. Implement one approach and test the reported line number.
```

The `@swarm` command defaults to four agents including the planner. Add a count or `all`. Use `t=` for `template=` and `m=` for `mission=`. You can also [limit the text sent to a role](#control-cost-and-cancel-work).

- In parallel or bulk, use **Space** to mark workers. When the team has fewer places than available workers, nit chooses idle workers first, then shorter queues. Ties keep roster order.
- Expand a worker to suggest a role. nit uses the role and workload to suggest who should combine edits. It gives no model or provider priority. In bulk, you can pick the writer yourself. Follow-ups and broadcasts stay with the original team when you change the roster.
- nit can use multiple copies of a model. `@swarm all` uses the planner and available marked agents. Without marks, it counts the available models and uses that many copies of the selected model.
- The roster counts all entries for each provider, including idle models. **Workers used** in chat counts each worker once per plan, even if it takes several tasks. **Active** counts workers running now. A task waiting for another result stays off the queue until that result arrives.
- A new copy appears in the roster when it receives work. Follow names like **Kestrel** or **Arctic Kite** across chat, the roster and the board. In the `@agent` picker, search for `ArcticKite` or `Arctic-Kite` and select the matching row. Each name belongs to one worker in that mission. Check the full agent ID in approval requests.
- A mission can have more tasks than agents. nit queues extra work and reuses workers as they finish. There is no fixed maximum number of agents or tasks in a standard swarm. Large teams still need enough memory, disk space and model context for their plans.
- Use `--codex-max-parallel-turns` to choose how many turns each provider can run at once. The default is eight. nit estimates how many turns your computer can support and queues the rest. For example, `nit --codex-max-parallel-turns 2 .` lets a large team work through its queue two turns at a time per provider.
- A `Template:` line in your message or a parallel or bulk roster choice with at least two Codex agents can also start a team. These choices take priority over automatic selection and use configured project checks.

## Research missions

Use `mission=research` to compare sources or `mission=computational-research` to run experiments. The default is `general`. Specify the evidence and output file you need.

```text
@swarm 4 t=parallel m=computational-research Compare how quickly the importer reads small and large files. Save input sizes, commands, repeated timings and limitations in benchmark.md.
```

Parallel teams can write separate topic files and a shared index. Bulk teams produce one combined report. Check the sources and repeat the measurements before relying on the result.

## Plan and task dependencies

A dependency is a task that must finish first. For example, a reviewer waits for the edit. Each agent handles one task at a time. nit requests fresh read-only sessions for planning, tasks marked `writes=false` and the final summary. Writers use their session permissions.

If the plan names a missing task or two tasks wait on each other, nit can ask the planner to correct it. Strict checking rejects unresolved problems. To let nit drop invalid dependencies with a warning, add this setting to `.nit/config.toml`. A task may then start without a result it expected.

```toml
[swarm]
dag_validation = "repair"
```

To change which roles wait for others, list their prerequisites separately. Here both review and testing wait for the agent who combines the changes, called the integrator.

```toml
[swarm.role_deps]
judge = ["research", "computational-research", "propose"]
integrate = ["judge", "research", "computational-research", "propose"]
review = ["integrate"]
test = ["integrate"]
```

## Verification gates

A **gate** is a check that must pass. In an explicit swarm, an agent runs the configured commands. Review those commands before starting a team in an unfamiliar project.

1. Choose checks in `.nit/config.toml`. For a Rust project, use the following setting.

   ```toml
   [swarm.gates]
   default = "rust-ci"
   ```

2. Start an explicit `@swarm`. nit rejects invalid settings at launch.
3. Open **DAG** for the result and **Artifacts** for command output. A mission can finish with no checks configured.

| Setting | Checks |
| --- | --- |
| `auto` | Choose checks from project files and the approved plan |
| `rust-ci` | Formatting, Clippy and tests |
| `node-ci` | npm lint and build scripts if present, then tests |
| `python-ci` | Ruff, mypy and pytest |
| `go-ci` | gofmt, go vet and tests |
| `none` | Skip built-in commands |

With `auto`, a read-only plan for a chat reply can skip project commands. For example, asking for a feasibility report with an implementation timeline and no file edits can skip Rust CI even in a Rust workspace. Look for `auto:skipped(read-only reply)` in `run.json`. Planned edits and requests to run project checks keep verification enabled. nit evaluates each follow-up plan separately. Explicit bundles, custom commands and local proofs keep their own rules.

The background Rust check is separate. After a writer changes Rust inputs, nit checks the affected packages together with Cargo's default features. Documentation-only edits skip this step. nit runs one background check at a time per workspace and combines identical pending checks for the same writer and mission. An edit during a check gets a fresh check. The `rust-ci` verifier still runs its all-features checks.

Install the tools where the agent runs. Replace the retired `genome` setting with a supported option. Custom checks replace the built-in commands.

```toml
[[swarm.gates.custom]]
name = "parser tests"
command = "cargo test --workspace"
scoped_command = "cargo test {cargo_packages}"
```

The optional `scoped_command` limits checks to packages identified by paths under `crates/<pkg>/`. For a package called `parser`, `{cargo_packages}` becomes `-p parser` and `{packages}` becomes `parser`. Unclear or project-wide paths use the full command. A package test covers only that package.

nit checks the agent’s report for exactly one result per required check, with the expected name, command and status. Failed or skipped checks prevent a pass. Missing or malformed reports produce an error. For [a local proof](VERIFICATION.md#put-a-proof-on-a-swarm), nit runs the checker itself after the agents finish. Use CBMC for C or C++ and Kani for Rust.

File conflicts, compiler warnings and [source review findings](QUALITY.md) cannot trigger another edit on their own. The team’s plan controls repair tasks.

## How nit shares the work

When one worker has several independent tasks, idle teammates can take unopened
read-only work. Writers and reviewers keep their assignments. Open **Tasks**
on the local board and select **Reassigned** to see which tasks moved and why.
[See how nit assigns work and how a worker can volunteer.](SWARM_SCHEDULING.md)

## How tasks share results

nit sends your request and the assignment as ordinary input. The provider keeps its own system instructions. For a request that explicitly rules out edits, nit dispatches read-only tasks. They can still produce a finished answer in chat.

When a task finishes, its agent puts `<SWARM_TASK_COMPLETE>` alone on the last line. nit gives an incomplete reply up to two more attempts. If the agent still cannot finish, tasks that depend on it stop. Independent work can continue. Check the tests and proof results separately.

Use the [local agent board](SUBSTRATE_TESTING.md#watch-a-swarm-on-the-local-board) to see which results nit included in each request. If you set a size limit, nit can shorten earlier replies and keeps the judge’s decision ahead of the proposals. Your request, the files in scope and the completion instructions stay intact.

### Send a note to the next task

When another task needs a result, nit lists its ID in the worker’s instructions. A worker can use that ID to leave a note just before it finishes. For example, if `review` and `build` both depend on the current task, the worker can finish with these lines.

```text
@review evidence: The timer stayed at zero for 100 frames.
@build risk: Pausing during a jump resets the timer.
<SWARM_TASK_COMPLETE>
```

nit includes each message in the named task’s next request. It does not start an extra turn. Two tasks can share an agent and still receive different notes. Notes stay in the sender’s saved output, so keep sensitive information out of them. A note cannot grant permission to edit or make a verification check pass.

Use `note`, `risk`, `question` or `evidence`. A worker can also [offer to take a follow-up](SWARM_SCHEDULING.md#offer-to-take-the-next-task) with `@ID offer: context`. Put each message on one line, next to the final list of results or immediately before sign-off. Only tasks that directly depend on the sender can receive mail. To report a bug to a writer who has already finished, use [structured review findings](SUBSTRATE.md#how-reviews-reach-the-writer).

nit removes duplicate messages and takes one note from each sender in plan order before taking a second. By default, nit sets no size or count limit on task mail. If you set a limit and a note cannot fit, the board marks it as omitted. Open the sender’s `output.md` to read the original.

### Follow a check through the team

Suppose two agents check the same game timer. One sees a normal countdown. The other finds that two requests can spend fuel twice. They can tell the judge which input each tried.

```text
@judge evidence: check game/relay.py cooldown pass trace active-timer
@judge evidence: check game/relay.py cooldown fail trace duplicate-request
```

Use a file in the task’s scope, the same short name for the rule, a result (`pass` or `fail`), a method and a case name or input. The judge can pass the checks it received to a dependent task named `build`.

```text
@build evidence: forward game/relay.py cooldown
```

Open **Claims** on the board to see who ran each check. nit counts the same method, case and result once per file version, even when several agents repeat it. It keeps both results if they disagree. When two read-only tasks are ready for the same agent, nit puts conflicting reports ahead of routine agreement.

After a file changes, nit marks earlier checks stale. A reviewer can repeat the checks on the saved file and, when prompted, use `@board` to send the new results to the final summary. **Corroborated** means at least two tasks reported distinct passing checks on the current version and no current check failed. Only the separate verification step can establish that a proof passed.

## Find the evidence

Open `.nit/swarm/<mission-id>/` in the project. Replace `<mission-id>` with the ID in **Missions**.

| File inside the mission folder | Contents |
| --- | --- |
| `run.json` | Task status, reported checks and what nit passed between tasks |
| `summary.json` | Team summary |
| `report/final.md` | Final reply or summary failure details |
| `tasks/<task-id>/output.md` | Full task reply |
| `tasks/<task-id>/artifacts.json` | Reported files, commands, risks and notes |
| `gates/report.json` | Results for each check and overall status |
| `gates/output.txt` and `gates/verify.md` | Command report and readable summary |
| `gates/proof.json` | Local proof result, checked rules and input identifiers, if a proof ran |

For some task names, nit uses a separate folder name so that two tasks cannot overwrite each other’s results. If a task in `run.json` has an `evidence_dir` field, use it in place of `<task-id>` in the paths above.

If the file list is missing, read `output.md`. nit looks for a JSON code block with `type` set to `swarm_artifacts`, `version` set to `1`, plus `task_id`, `summary` and `artifacts`. Run `nit skills swarm-handoff` for an example.

Agents can read built-in guides for their role, including `swarm-plan`, `swarm-judge` and `research-experiment`.

## Control cost and cancel work

When reports exceed the receiving model’s estimated input budget, nit marks missing evidence and sends excerpts. It preserves short reports where possible, gives priority to verdicts and failures, and keeps the beginning and end of long reports. **DAG** shows how much text each task received. Check the handoffs in `run.json` for the delivery mode and byte count.

If a provider still rejects the input, look for **input too long** in chat. Open **Artifacts** for completed reports and **Agent Ops → Diag** for diagnostics. A rejected task blocks dependent work. Independent tasks can finish. To recover, ask for smaller groups of reports to be summarized separately.

To limit incoming text for one mission, add `budget=integrate:600000` to `@swarm`. This gives the agent combining edits up to 600,000 bytes. You can also [set limits by role](ENVIRONMENT.md#limit-how-much-text-each-agent-receives). Full reports stay on disk.

### Stop a team or a single agent

- Use `/abort` for the current mission or select it in **Missions** and press **x**. Use `/abort AGENT-ID` to stop one agent’s current work. Other teams waiting for that agent stay queued. Use `/abort all` for all work in the current pane.
- nit drops queued work and asks active turns to stop. Look for **ABORTED** and **Skipped**. Inspect `:changes` for edits already made.

### If Codex stops responding

Open **Agent Ops → MCP** to [check the Codex connection](ARCHITECTURE.md#providers-and-saved-records). If nit keeps a Codex server running between requests, choose one of these actions.

- Press **r** to reconnect and cancel active requests.
- Press **x** to stop the server and clear saved conversation IDs.
- To run Codex directly next time, start nit with `--codex-runtime exec`.
