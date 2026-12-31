# Local file hints for agent requests

For a direct Claude edit request such as `Update crates/foo to extract the iterator helper`, nit can append a short list of source paths under the named directory. It resolves the directory relative to the active pane and sends the request straight to the selected agent. Intake makes no model call, sends no system prompt and reads no file contents.

The list supplies context only. It gives the agent no additional permissions or requirement to edit every file. Your original message stays intact in the transcript and history.

## When hints appear

The request must begin with an edit verb followed by one explicit relative directory, such as `crates/foo`, `./src` or `src/`. Questions, read-only requests, unclear instructions and paths that cannot be resolved pass through unchanged. Intake skips symlinks, hidden paths, `target` and `node_modules`. It never adds unrelated files from Git.

The lookup visits at most 256 directory entries and waits at most 40 ms. A shorter `NIT_SCOPE_WALK_TIMEOUT_MS` setting takes precedence. The hint is omitted when the lookup times out, exhausts its entry budget, finds more than 12 source paths or needs more than 1 KiB of path data.

## Controls

Local intake is enabled by default. To disable it for one launch, use `NIT_INTAKE_DISABLED=1 nit`. To disable it for the workspace, add this top-level setting to `.nit/config.toml`.

```toml
intake_enabled = false
```

[Task-based team selection](SWARM.md#start-from-one-prompt) runs first and has its own control, `NIT_AUTO_SWARM=0`. Codex chats, swarms, shadow reviews, broadcasts, explicit single-agent requests, queue commands and new conversations started with `@new` use their own dispatch paths.
