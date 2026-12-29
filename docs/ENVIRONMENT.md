# Environment settings

nit runs with its defaults. To override a setting for one launch in a POSIX shell, put it before the command.

```sh
NIT_TUI_FPS=30 nit .
```

For a PowerShell session, use `$env:NIT_TUI_FPS = "30"` before launching nit. Remove the variable to restore the default (`Remove-Item Env:NIT_TUI_FPS` in PowerShell).

## Install, update or remove nit

Choose an [install command](../README.md#install) for your system. The downloads include the editor (`nit`) and its companion server (`nit-mcp-server`).

| System | Supported processors |
| --- | --- |
| macOS | Apple silicon and Intel in one download |
| Linux and WSL | x86-64 and ARM64 with glibc 2.36 or newer |
| Windows | x86-64 and ARM64 |

On Linux or WSL, run `getconf GNU_LIBC_VERSION` to check your version. On older systems, [build nit from source](REPO_HEALTH.md#build-the-editor-you-will-test).

### Check the installer

The scripts verify the download against the release checksum before replacing either program. To read the shell script before running it, use a temporary directory and run each command separately.

```sh
curl -fsSL https://download.nit.tools/install.sh -o install.sh
less install.sh
bash install.sh
```

Open a new terminal and run `nit --version`. If the command isn't found, try the full path printed by the installer. Set `NIT_NO_MODIFY_PATH=1` before installing if you prefer to manage your own PATH.

### Update

Run `nit update` for the latest stable release. If you set `NIT_INSTALL_DIR` when installing, keep it set when updating. For Homebrew installations, nit runs `brew upgrade asheux/tap/nit`.

### Uninstall

- **Homebrew** — Run `brew uninstall asheux/tap/nit`.
- **macOS, Linux or WSL script** — Delete `nit` and `nit-mcp-server` from `~/.nit/bin` or your chosen directory. Remove the block between `# >>> nit >>>` and `# <<< nit <<<` from your shell configuration if present.
- **Windows script** — Delete `nit.exe` and `nit-mcp-server.exe` from `%USERPROFILE%\.nit\bin` or your chosen directory. Remove that directory from your user PATH if the installer added it.

These steps leave your project files in place.

## Display, logs, and update checks

| Variable | Default | When to use it |
|---|---|---|
| `NIT_TUI_FPS` | About 60 frames/s | Set a redraw cap from 15 to 120 for the station and multipane grid. Values outside the range use the default. |
| `NIT_ASCII_FALLBACK` | Unset | Set to `1` if your terminal has trouble displaying Agent Ops symbols. |
| `NIT_ROSTER_NO_TRUNCATE` | Unset | Set to `1` to show all agent rows in large swarms, including per-mission and chat activity rows. |
| `NIT_LOG_PATH` | Workspace-specific file in nit's state directory under `logs/` | Set a path to collect a session's log in a known location. |
| `NIT_NO_VERSION_CHECK` | Unset | Set to `1` to disable the launch-time update check. |
| `NIT_INSTALL_DIR` | `~/.nit/bin` | Choose the destination for the script installers and self-update. |
| `NIT_VERSION` | `latest` | Pin a version tag for a manual install. Self-update selects the latest stable tag. |
| `NIT_DOWNLOAD_BASE` | `https://download.nit.tools` | Use a trusted mirror for release checks, archives and checksums. |
| `NIT_NO_MODIFY_PATH` | Unset | Set to `1` to skip shell startup edits and Windows user PATH changes. Self-update always skips them. |

The shell installer checks `SHELL` and writes a marked block in `~/.bashrc`, `$ZDOTDIR/.zshrc` (default `~/.zshrc`), or `$XDG_CONFIG_HOME/fish/config.fish` (default `~/.config/fish/config.fish`). Other shells use `~/.profile`. If you move the installation, update the existing block. For Windows, the default install directory is `%USERPROFILE%\.nit\bin`.

## Manage agent resources and timeouts

| Variable | Default | Effect |
|---|---|---|
| `NIT_CLAUDE_POOL` | Off | Set to `1` to reuse Claude processes. A compatible direct chat can accept follow-ups while its turn runs. nit binds the worker to the agent, workspace, session, effort, permissions, and turn limit. |
| `NIT_CLAUDE_POOL_SIZE` | One quarter of the effective swarm limit, bounded to 2–8 | Set a positive worker count when pooling is enabled. Parked workers use file descriptors and reduce capacity for other concurrent turns. |
| `NIT_CLAUDE_TURN_IDLE_TIMEOUT_SECS` | 900 seconds | End a turn after this long without streamed output. A turn that has used a recognized write tool is exempt. Set to `0` to disable. |
| `NIT_MCP_TURN_TIMEOUT_SECS` | No limit | Limit total duration of a Codex MCP turn, in seconds. `0` disables the limit. |
| `NIT_MCP_TURN_IDLE_TIMEOUT_SECS` | No limit | Limit time without Codex turn notifications, in seconds. `0` disables the limit. |

When a Codex MCP timeout fires, nit restarts the shared MCP server. **All turns in flight on that server fail**, including turns that were still making progress.

nit supplies `NIT_MCP_AGENT_ID` and the connection address (`NIT_MCP_BACKCHANNEL_SOCKET` or `NIT_MCP_BACKCHANNEL_PORT`) to its MCP subprocesses automatically.

## Tune planning and verification

| Variable | Default | Effect |
|---|---|---|
| `NIT_AUTO_SWARM` | Enabled | Set to `0`, `false`, `no` or `off` to disable task-based team selection in single-pane chat. Explicit commands and roster choices still apply. |
| `NIT_INTAKE_DISABLED` | Unset | Set to `1` or `true` to send prompts without the preliminary file-checklist step. The config equivalent is `intake_enabled = false`. See [Prompt intake](INTAKE.md). |
| `NIT_SCOPE_WALK_TIMEOUT_MS` | 200 ms | Set how long a dispatch waits to identify source files mentioned by directory in the prompt. `0` proceeds immediately. |
| `NIT_PROMPT_TIERS` | Enabled | Set to `0`, `false`, `no`, or `off` to disable role-specific prompt size limits. |
| `NIT_PROMPT_BUDGET_<ROLE>` | See below | Set one role's maximum prompt size in decimal bytes. For example, `NIT_PROMPT_BUDGET_INTEGRATE=600000`. |
| `NIT_PLANNER_LEGACY` | Unset | Set to `1`, `true`, `yes`, or `on` to use a single planning pass and skip plan validation and repair. |
| `NIT_STRICT_CHECKLIST` | Unset | Set to `1` to request another integration pass when the agent skips a file on its checklist. |
| `NIT_NO_COMPILE_GATE` | Unset | Set to `1` to skip the automatic post-edit Cargo check for affected Rust crates. |

The default byte limits are **INTEGRATE** 480,000, **JUDGE** 320,000, **RESEARCH** 240,000, **PROPOSE** 160,000, **REVIEW** 120,000, **TEST** 96,000, and **DEFAULT** 96,000. To override a limit for one mission, use the `budget=ROLE:N` option in its `@swarm` prompt. [Swarm](SWARM.md)

## Enable multiway search

| Variable | Default | Effect |
|---|---|---|
| `NIT_MULTIWAY` | Off | Set to `1` to enable `@multiway` and its search graph. |
| `NIT_MULTIWAY_GATES` | Detect checks for each worktree | Set the checks each candidate must pass, separated by semicolons. An explicitly empty value disables command checks. |

For example, `NIT_MULTIWAY_GATES="uv run pytest -q"` runs that command inside each candidate worktree. Commands are executed directly, so shell pipes and redirection require a separate script. See [Multiway search](MULTIWAY.md).
