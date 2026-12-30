# CLAUDE.md

## Build and test

```bash
just ci             # fmt-check + clippy + test + cargo deny
just test           # cargo test --all
just clippy         # cargo clippy --all-targets --all-features -- -D warnings
just run -- <args>  # cargo run -- <args>
```

- CI uses `--locked`. Do not update `Cargo.lock` unless the change is intentional.
- MSRV: Rust 1.88.0, pinned in `rust-toolchain.toml`.
- Clippy must pass with zero warnings.
- Run `cargo test --all` for the live test count.

## Workspace layout

| Crate | Purpose |
|-------|---------|
| `nit` | CLI binary entry point |
| `nit-core` | State (`AppState`), agent bus, config, buffers, substrate, source reports |
| `nit-tui` | TUI loop, widgets, swarm, shadows, intake, multipane, terminal, Codex and Claude runners |
| `nit-multiway` | Best-first search engine over git worktrees (opt-in, `NIT_MULTIWAY=1`) |
| `nit-mcp` | MCP stdio JSON-RPC server (`nit-mcp-server`) that exposes substrate tools to spawned `codex` |
| `nit-syntax` | Tree-sitter highlighting (30 grammars; the language table is `nit-core::languages::LANGUAGES`) |
| `nit-verify` | Local CBMC and Kani verification, pinned harness inputs and structured checker results |
| `nit-utils` | Shared filesystem, hashing, and path helpers |

## Key source files

- `crates/nit-tui/src/app/mod.rs`: main event loop, input handling, key dispatch.
- `crates/nit-tui/src/app/source_review.rs` reports source observations. Claim and arbiter corrections share a budget. Source analysis cannot trigger a rewrite.
- `crates/nit-tui/src/app/dispatch.rs`: agent prompt dispatch (Codex and Claude routing, queues).
- `crates/nit-tui/src/app/chat_input.rs`: chat command parsing (`@all`, `@swarm`, `@shadow`, `@multiway`, `@new`, `@queue`, `/abort`).
- `crates/nit-core/src/agent_bus/`: `AgentBusEvent` and how events apply to state.
- `crates/nit-core/src/state/`: `AppState`, `AgentsState`, `AgentLane`, `MissionRecord`, queue types, `AgentOpsTab` (8 UI tabs plus one internal `Patch` tab).
- `crates/nit-core/src/genome_report/` contains the syntax analysis used by the editor and `nit quality`. See [source analysis benchmarks](docs/QUALITY.md#run-the-source-analysis-examples) for timing and paired edit examples.
- `crates/nit-core/src/languages.rs` defines `LANGUAGES` for syntax detection, file watching and swarm scope. To add a language, register its `LanguageInfo` and its highlighting grammar in `nit-syntax/src/language/grammars.rs`. For source analysis, include the grammar in `SourceLanguage` in `nit-core/src/source.rs`.
- `crates/nit-tui/src/swarm/`: swarm orchestrator (DAG planning and execution, gate bundles `rust-ci` / `node-ci` / `python-ci` / `go-ci`, custom gates, validator, repair, budgets).
- `crates/nit-tui/src/shadow.rs`: shadow pipeline (`propose-a` / `propose-b`, then `judge`, then `review`, then the main agent).
- `crates/nit-tui/src/intake.rs`: local directory hints for direct Claude chats.
- `crates/nit-tui/src/multiway/` and `crates/nit-multiway/`: multiway runtime and engine.
- `crates/nit-tui/src/codex_runner/`: Codex integration (MCP server and exec runtime).
- `crates/nit-tui/src/claude_runner.rs` and `claude_pool.rs`: Claude subprocess runner and warm pool.
- `crates/nit-tui/src/widgets/`: all TUI widgets.

## Conventions

- nit makes no network calls. It spawns `codex`, `claude`, and `git` directly, never through a shell.
- The `time` crate is vendored at `vendor/time`.
- Codex turns use the MCP or exec runtime; Claude turns spawn `claude -p`.
- `queue_len` on `AgentLane` is the UI-visible queue depth. Increment on enqueue, decrement on `TurnCompleted` or `TurnFailed`.
- Document every new environment variable in both this file and `docs/ENVIRONMENT.md`.

## Environment variables

`docs/ENVIRONMENT.md` is the full public reference (synced to the website). This table is
the quick version; keep the two in sync.

| Variable | Default | Purpose |
|----------|---------|---------|
| `NIT_LOG_PATH` | `<state_dir>/logs/<hash>.log` | Log file path. |
| `NIT_NO_VERSION_CHECK` | unset | `1` mutes the launch-time update prompt. |
| `NIT_INSTALL_DIR` | `~/.nit/bin` — Choose the destination for the script installers and self-update. |
| `NIT_VERSION` | `latest` — Pin a version tag for a manual install. Self-update selects the latest stable tag. |
| `NIT_DOWNLOAD_BASE` | `https://download.nit.tools` — Use a trusted mirror for release checks, archives and checksums. |
| `NIT_NO_MODIFY_PATH` | Unset — Set to `1` to skip shell startup edits and Windows user PATH changes. Self-update always skips them. |
| `NIT_TUI_FPS` | `60` | Redraw cap for both event loops, clamped to `15..=120`. Read once at start. |
| `NIT_ASCII_FALLBACK` | unset | ASCII glyphs instead of Unicode in the agent ops UI. |
| `NIT_ROSTER_NO_TRUNCATE` | unset | `1` shows every clone in the roster, missions, and chat breather. |
| `NIT_CLAUDE_POOL` | `0` | `1` enables the warm pool of long-lived `claude -p --input-format stream-json` workers. Only plain turns use it; integrators, resumed sessions, and custom `--effort` turns cold-spawn. The `0` path stays as the rollback. |
| `NIT_CLAUDE_POOL_SIZE` | `clamp(effective_max_swarm_size / 4, 2..=8)` | Pool worker cap. Allow four open files per parked worker. Multipane users with N panes should set at least N. |
| `NIT_CLAUDE_TURN_IDLE_TIMEOUT_SECS` | `900` | Kills a Claude turn that has produced no stream-json for N seconds and recovers the last message. Only fires on turns that have not used a write tool. `0` disables. |
| `NIT_SCOPE_WALK_TIMEOUT_MS` | `200` | How long chat dispatch waits for the background scope walk before sending empty `scope_files`. `0` skips the walk. |
| `NIT_PLANNER_LEGACY` | unset | Truthy disables the plan validator and repair loop (`swarm/validator.rs`, `repair.rs`). Read once when `SwarmRuntime` is built. |
| `NIT_PROMPT_TIERS` | unset | Set to `1` to enable the [role limits](docs/ENVIRONMENT.md#limit-how-much-text-each-agent-receives). Use `@swarm budget=ROLE:N` for one mission. |
| `NIT_PROMPT_BUDGET_<ROLE>` | unset | Byte ceiling override for `INTEGRATE`, `JUDGE`, `PROPOSE`, `REVIEW`, `TEST`, `RESEARCH`, or `DEFAULT`. Decimal bytes only. |
| `NIT_STRICT_CHECKLIST` | unset | `1` makes a missed checklist file on an integrate turn emit a Warning signal and re-dispatch, instead of an Info diag. |
| `NIT_NO_COMPILE_GATE` | unset | Skips the `cargo check` nit runs on each crate an integrator touched (`app/compile_gate.rs`). |
| `NIT_MULTIWAY` | `0` | `1` enables the multiway engine, `@multiway`, `mode=multiway`, the graph view, and the roster controls. Read once in `MultiwayRuntime::from_env`. Claude-only, single-pane. See `docs/MULTIWAY.md`. |
| `NIT_MULTIWAY_GATES` | unset | Unset: auto-detect the gate bundle per worktree. Set: `;`-separated commands that replace it (argv-split, no shell, all must pass). An empty value disables command gates. |
| `NIT_MCP_TURN_TIMEOUT_SECS` | none | Hard timeout for a Codex MCP turn. `0` or unset means no limit. |
| `NIT_MCP_TURN_IDLE_TIMEOUT_SECS` | disabled | Idle timeout for a Codex MCP turn, for example `600`. |
| `NIT_AUTO_SWARM` | enabled | Set to `0`, `false`, `no` or `off` to disable task-based team selection in single-pane chat. Explicit commands and roster choices still apply. |
| `NIT_INTAKE_DISABLED` | unset | `1` disables local directory hints for direct Claude chats. |

## Swarm size and active turns

The [swarm roster](docs/SWARM.md) has no fixed agent count. Agents waiting for
work do not each need an open subprocess. Schedule more turns as slots free up.

`compute_effective_max_swarm_size` in `crates/nit-tui/src/swarm/capacity.rs`
estimates how many turns can run at once. It reserves 32 open files for nit and
allows four per active turn. With `ulimit -n` at 256, the estimate is 56 active
turns. A limit of 4,096 gives 1,016. Below 36, nit attempts one turn even though
the operating system may refuse to start it. Without a finite open-file limit,
nit estimates one turn per available CPU.

Allow for other open files, including four per parked Claude worker when
`NIT_CLAUDE_POOL=1`. The [Kani proof](docs/VERIFICATION.md#verify-swarm-size-with-kani)
checks the arithmetic for every `usize` input. After changing the calculation,
review and verify both files before updating their LF and CRLF fingerprints in
`crates/nit-verify/src/builtin.rs`.

## Agent chat commands

- `@all <prompt>`: same prompt to several agents.
- `@swarm [all|N] [template=lab|parallel|bulk] [mission=general|research|computational-research] <prompt>`: orchestrated mission. See `docs/SWARM.md`.
- `@shadow <prompt>`: one agent with hidden propose, judge, and review support. Auto-enables for heavy prompts. See `docs/SHADOWS.md`.
- `@multiway [mood=explore|balanced|exploit] [k=N] <prompt>`: best-first search over git worktrees. Needs `NIT_MULTIWAY=1`; otherwise it dispatches as plain chat. See `docs/MULTIWAY.md`.
- `mode=multiway`: modifier on `@shadow`, `@swarm`, `@all`, and bare chat that routes the command into the multiway engine (`@shadow` gives `k=2` balanced; `@swarm` maps `N` and `template` to `k` and `mood`; `@all` gives one wide expansion). Without the token, or with the flag off, the command is unchanged. Also needs `NIT_MULTIWAY=1`.
- `@multiway-graph`: render the current search DAG with Graphviz and open it. `Ctrl+Shift+M` or `@multiway-popup` toggles the live popup. Both need `NIT_MULTIWAY=1`.
- `@new <prompt>`: fresh-context clone when the agent is busy.
- `@queue` / `@q`: explicit queue (same as the default queueing).
- `/abort` (or `@abort`): abort the active swarm mission. `/abort all` cancels every mission and clears both runner queues. `/abort <agent-id>` kills one agent's in-flight and queued turns. See `docs/SWARM.md` "Aborting a swarm".

## Multipane mode

`nit multipane [--backend <model>] [--panes N] [--cwd PATH] [--terminal-command CMD ...]`
opens N independent chat panes (default 8, range `1..=32`, grid `ceil(sqrt(N))` columns).
`--backend` is optional: omit it for a per-pane picker, name a family (`claude` / `codex`)
to filter the picker, or name a lane id to pre-pick every pane. `--terminal-command`
takes exactly one command per pane and starts that pane in its terminal. Per-pane agent
ids are `<base>#mp-pane-NN`. Multipane supports chat and pane terminals. Use the
single-pane station for the editor, Agent Ops and Changes.

Every pane runs the standard `app::chat_input::submit_chat_input_and_dispatch` through
the alias-and-restore wrapper `multipane::dispatch::with_pane_aliased`, so every chat
command works per pane. Prompts land in `state.agents.messages` tagged with the pane's
`mission_id`, and `agent_console_view::render_pane` draws the pane. Sessions persist to
`<state_dir>/multipane/session-<workspace-hash>.json` on Ctrl+Q and on focus change
(at most one write per second); `chat_input` is capped at 4 KB. Keys are in
`docs/KEYBINDINGS.md` under "Multipane mode"; the spec is `docs/MULTIPANE.md`.

## Aborting in-flight work

User-facing triggers and behaviour are in `docs/SWARM.md` under "Aborting a swarm". Wiring:

- All triggers go through `chat_input::handle_abort`. `/abort` parsing is
  `app/chat_input.rs::parse_abort_command`; Ctrl+C and `x` (Missions tab) live in
  `app/agent_station.rs`; Esc-Esc uses `chat_input::record_chat_esc_press` (thread-local).
- The swarm runtime moves the run to `completed_runs` with `report_status = "ABORTED"`,
  drains queued turns, and pushes a `SYSTEM_ALERT_KIND` message. `CancelTurn { agent_id }`
  sets the per-turn cancel flag; the worker thread sees it within about 50 ms and kills
  the child.
- Operator cancels ride the same `TurnFailed` event but carry the
  `OPERATOR_CANCEL_TURN_MESSAGE` sentinel (`nit-core::agent_bus`), which takes the soft
  path: `AgentStatus::Idle`, no alert or signal, an Info diag, no LAB to WARN promotion.
