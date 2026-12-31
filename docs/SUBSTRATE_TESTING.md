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

Open [localhost:4178](http://localhost:4178/). The board checks for changes every 250 ms. It cannot launch agents or approve edits. To compare runs, repeat `--mission` with a different label for each run.

- Open **Tasks** to see what nit included in each request. Byte counts measure the included text. They cannot tell you whether an agent read it.
- In **Messages**, search [task notes](SWARM.md#send-a-note-to-the-next-task) by sender, task or type. **In prompt** means nit included the text. **In summary** means nit summarized the result. **Omitted** means it left the note out.
- The **Claims** tab appears when agents [report checks](SWARM.md#follow-a-check-through-the-team). Select a source task to inspect its work. Repeating or forwarding the same result adds no votes. Earlier checks become stale when the file changes.
- **Verification** shows proof results and command checks separately. Agreement between agents cannot establish a proof.

By default, nit sets no limit on the number or size of task notes. You can [limit request size](ENVIRONMENT.md#limit-how-much-text-each-agent-receives).

### Choose what the board shows

- The board warns you if a mission’s `run.json` exceeds 8 MiB. For trusted missions, restart with `--max-run-mib 32` to read up to 32 MiB per mission. Larger files need more memory. The limits for agent logs, reports and output excerpts stay the same.
- Add `--include-outputs` to see filtered claim names, file names, methods and excerpts from saved replies. Use it only with trusted data. Filtering can miss sensitive text. The board may omit excerpts from large or changed files.
- To show heartbeat and approval status, use `--terminal "Game=/path/to/screen.txt"` with a regularly refreshed plain-text snapshot of the matching single-pane nit screen. Status expires after five seconds. If several tasks share a worker, the board shows an approval on a task only when it can identify which one is active.
- Omit `--mission` for the scripted replay. It runs 160 simulated agents in 32 teams without provider calls. With CBMC installed, omit `--without-proofs` to check four example cooldown functions against failing controls. This flag affects only the replay. Live missions display their own recorded checks.

### Try a conflicting report

After building nit and the replay example above, use Python 3.9 or later with `pyte==0.8.2` installed. This test runs nit with seven simulated agents. Local scripts answer in place of Codex and Claude. Choose a new folder for `--save`.

```sh
python3 -B scripts/test_swarm_evidence.py target/debug/nit --save runs/games/evidence
python3 -B scripts/agent_board/serve.py --port 4179 --without-proofs --include-outputs \
  --mission "Orbital Relay=runs/games/evidence/.nit/swarm/mis-001/run.json"
```

Open [localhost:4179](http://localhost:4179/) and select **Claims**. The timer passes at three ticks but fails at zero, so `cooldown` is **Contested**. Editing the score file leaves the original `bonus` check **Unresolved**. A fresh check supports `double`.

To see how nit handles repeated reports, add `--agents 512` to the test command and choose another folder. The timer should still show one pass and one failure.

### Check who gets a repair request

With the same setup, run the following offline test. Two writers edit separate files at the same time. Each should receive only the issue in its own file. A read-only reviewer then checks both fixes. The test repeats the request in the same mission and checks that each writer gets a fresh repair request. It uses scripted replies for Codex in `exec` and `app-server` modes, each with and without Claude.

```sh
python3 -B scripts/test_swarm_reviews.py target/debug/nit
```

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
