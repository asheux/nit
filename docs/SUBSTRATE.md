# Coordinate agents working in the same workspace

If two agents plan to edit the same file, check who expects to use it. Assign one writer before they start. nit calls the shared record of agent activity the **substrate**.

1. In the editor, press **Esc** for Normal mode.
2. Enter a command from the table and press **Enter**.
3. Use **Tab** to switch views, **↑** and **↓** to scroll, and **Esc** to close.

| Command | What to look for |
| --- | --- |
| `:claims` | Who expects to read or change a file, such as lines 100–180 of an importer |
| `:assumptions` | A fact an agent relies on, such as which inputs a function accepts |
| `:signals` | A report from nit or an agent, such as a warning about a failed test |

Each time an agent finishes a request, the **generation** counter goes up. Signals fade at different rates as this count rises. Stronger signals can stay visible longer. The current [coordination policy](LIVING_SYSTEM.md#check-whether-a-retry-started) also affects how long records last.

## How file conflicts work

**A claim cannot prevent a write.** When nit sees an edit, it can record an exclusive claim, report a conflict or request a retry. Review `:changes` before asking anyone to try again.

- A workspace claim covers all files. A file claim covers every line. Two ranges overlap if they share even one line.
- If one agent claims sole access to edit, it conflicts with any other agent claiming to read, edit or add text to the same lines. Readers and agents adding text can share access. A soft claim only announces intent and never conflicts.
- When nit sees a change to the lines an agent relied on, it removes the assumption and alerts its author. The agent must recheck whether the fact still holds.

## Share a guide with an agent

Use `:skills` to find a built-in guide. Press **a** to add a reference to your request. Read it yourself with `/skills swarm-integrate` in chat or run these commands in a terminal.

```sh
nit skills
nit skills swarm-integrate
nit skills genome-quality
```

The last guide explains [how to review changed functions](QUALITY.md).

## MCP tools

Codex can ask `nit-mcp-server` to read a guide or record an event using Model Context Protocol (MCP). Install the server beside `nit`. Guides work on their own. To record activity, the server connects to the running editor through a Unix socket, a connection between programs on the same computer.

| Tool | Arguments | Purpose |
| --- | --- | --- |
| `nit_skill` | Optional `name` | List or read guides |
| `emit_signal` | `kind`, `target`, optional `payload` and `strength` | Report an event |
| `assert_claim` | `kind`, `target`, `ttl_gens`, `rationale` | Request access |
| `assert_assumption` | `target`, `ttl_gens`, `rationale`, optional `fact` | Record a dependency |

Use these arguments with `tools/call` to ask for five generations of exclusive access. `ttl_gens` must be a positive integer. The current policy can adjust the duration. `rationale` explains the reason in text.

```json
{
  "name": "assert_claim",
  "arguments": {
    "kind": "exclusive_write",
    "target": { "kind": "file", "path": "src/parser.rs" },
    "ttl_gens": 5,
    "rationale": "Correct the line number shown for an incomplete record."
  }
}
```

Send one JSON object per line, up to 1 MiB. Use `ping` to check the connection. Only requests with an ID receive replies. nit attributes events to the agent or session that started the server.

## How reviews reach the writer

A reviewer can report an issue even after the writer has finished. For example, two agents change the menu and the game clock. A reviewer finds a missing label in `menu.c`. Who gets the report?

- In a parallel run, nit checks which task actually wrote `menu.c` during this mission. If one eligible writer changed it, that writer gets a new task. The original result stays in the history.
- If several writers touched the file, or the provider did not report a write, nit sends the finding to the designated integrator. The integrator also handles single-writer runs.
- In a read-only mission, the report stays available for the operator. A finding cannot grant permission to edit.

A review or test task must include the file and issue in `artifacts.findings` and sign off. Ordinary comments and mentions do not reopen finished tasks. The board carries a reference and a count. The issue text goes into the repair request.

nit waits for the checks already running or ready on that version, groups duplicate reports by file, line and issue, and sends one request per responsible writer. A blocked write stops pending repairs. If you set a prompt limit, check the handoff records for omitted details.

One independent reviewer checks the repairs together. The reviewer must identify the task in a version 1 report, describe what they checked in `artifacts.notes` and return an empty `artifacts.findings` list in that same report. If the reviewer stops, leaves issues open or skips the evidence, nit cannot mark the recheck as passed. Project tests and formal proofs have separate results.

nit compares the files named in the findings with the versions the reviewer started with. It checks again before accepting the final summary or a successful local proof. If a file changed or nit could not read it, inspect the reported path and ask the team to review the current version. Edits to unrelated files leave the review intact.

If a later task edits the files, nit asks for a fresh check. Each plan gets one automatic round of repairs. When you send a new request to the same team after it finishes, the new plan gets its own repair round.

Agents can also [send short notes to dependent tasks](SWARM.md#send-a-note-to-the-next-task). The [local agent board](SUBSTRATE_TESTING.md#watch-a-swarm-on-the-local-board) shows the sender, recipient and which messages fit in the request. The replay separately demonstrates simulated teams replying and acknowledging messages.

## Saved state and previous missions

- `.nit/substrate/state.json` stores current records. A missing or unreadable file can leave the views empty.
- `.nit/swarm/<mission-id>/` holds [team reports](SWARM.md#find-the-evidence).
- `.nit/memory/index.json` lists completed missions. The planner can see up to three with similar words and paths. Uncommon terms carry more weight. Check older findings against today’s code.

[Inspect saved events](SUBSTRATE_TESTING.md) · [Investigate retries](LIVING_SYSTEM.md)
