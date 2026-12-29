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
