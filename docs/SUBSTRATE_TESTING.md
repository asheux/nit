# Check what agents reported

Find out which agent reported an edit and whether nit saved the report. To try this without an agent account, [run the local tests](#reproduce-a-specific-behavior).

## Inspect a live workspace

1. After an agent works in a test project, press **Esc** in the editor. Enter `:signals` and press **Enter**. Look for who reported the event, what it concerns and how many requests agents had finished at that point.
2. Press **Tab** to inspect **Claims** and **Assumptions**. These show expected file access and facts an agent relies on. Press **Esc** to close.
3. In the project folder, count the saved entries with `jq`, a tool for reading JSON files.

   ```sh
   jq '{generation, signals: (.signals | length), claims: (.claims | length), assumptions: (.assumptions | length)}' .nit/substrate/state.json
   ```

The editor may show newer information than the saved file. A reported edit can remove an assumption about that file. An outside edit may go unreported. Use `:changes` to see which lines changed in Git.

## Watch a swarm on the local board

From the nit source checkout on macOS or Linux, build nit and the replay example. Use Python 3 and set `GAME` to a trusted local workspace containing a saved mission.

```sh
cargo build --locked -p nit
cargo build --locked -p nit-core --example agent_board
GAME=/absolute/path/to/game
python3 -B scripts/agent_board/serve.py \
  --mission "Game=$GAME/.nit/swarm/mis-001/run.json" \
  --without-proofs
```

Open [localhost:4178](http://localhost:4178/). Repeat `--mission` to compare runs. One reader checks for changes every 250 ms and streams snapshots to the open tabs. The board follows the saved run and cannot launch agents or approve edits. Select a task to inspect its inputs and dependents. A handoff byte count measures UTF-8 text nit included when building the prompt. It cannot establish that a provider read or used the text. Older snapshots may lack this detail.

- Select **Messages** and filter by sender, task, or message type. A [task note](SWARM.md#send-a-note-to-the-next-task) shows its route and size by default. A zero byte count means nit left it out of that request.
- Add `--include-outputs` for the latest 512 saved messages and filtered excerpts of completed work, including delivered notes. Treat them as private workspace data. Filtering cannot remove every sensitive detail. If the sender’s output is missing, too large or has changed, a note may show only its type and size.
- To show heartbeat and approval status, use `--terminal "Game=/path/to/screen.txt"` with a regularly refreshed plain-text snapshot of the matching single-pane nit screen. Status expires after five seconds.
- Omit `--mission` for the scripted replay. It runs 160 simulated agents in 32 teams without provider calls. With CBMC installed, omit `--without-proofs` to check four example cooldown functions against failing controls. This flag affects only the replay. Live missions display their own recorded checks.

### Test the board without a provider account

Run the following from the repository root with Rust, Python 3 and Node.js installed. The first two tests check the local server and the browser’s message filters and network layout. The rest check the replay, directed messages, concurrent findings and blocked repairs.

```sh
python3 -B -m unittest discover -s scripts/agent_board
node --test scripts/agent_board/test_live.js
cargo test --locked -p nit-core --example agent_board
cargo test --locked -p nit-tui --lib task_mail
cargo test --locked -p nit-tui --lib review_mail
```

## Reproduce a specific behavior

Run these commands from [your copy of the nit source code](REPO_HEALTH.md). Check that each command runs matching tests and reports no failures.

```sh
cargo test --locked -p nit-core file_write_auto_claim_conflict
cargo test --locked -p nit-core file_write_invalidates_overlapping_assumption
cargo test --locked -p nit-core tick_does_not_advance_generation
cargo test --locked -p nit-core mission_memory
cargo test --locked -p nit-mcp --test discovery --test tools_call
```

The first two tests cover conflicting edits and invalid assumptions. The third checks that idle time leaves the counter unchanged. The remaining tests cover finding previous missions and using agent tools over a local connection.

## Diagnose a missing event

| Symptom | What to check |
| --- | --- |
| Guides open but events never appear | Check that `nit-mcp-server` is beside `nit` and the editor is running on Unix. |
| A claim is missing | Check the [tool arguments](SUBSTRATE.md#mcp-tools) and look for a conflicting claim in `:signals`. |
| A warning disappeared | Older warnings expire. Read the [saved team report](SWARM.md#find-the-evidence). |
| An agent retried a task | Compare **Agent Ops → Diag** with **Artifacts** to [find the trigger](LIVING_SYSTEM.md). |
