# Environment settings

Use environment variables to pass settings to nit from your terminal. For example, `NIT_TUI_FPS=30` limits screen updates to 30 frames per second.

In **Bash** or **Zsh**, set it for one launch.

```sh
NIT_TUI_FPS=30 nit .
```

**PowerShell** keeps the setting in your current terminal. The last command removes it after nit exits.

```powershell
$env:NIT_TUI_FPS = "30"
nit .
Remove-Item Env:NIT_TUI_FPS
```

To restore a default, remove the variable. Some settings take effect whenever the variable exists, even if you set it to `0`.

## Install, update or remove nit

Choose the [install command for your system](../README.md#install). The download includes the editor, `nit`, and its companion program, `nit-mcp-server`.

| System | Supported processors |
| --- | --- |
| macOS | Apple silicon and Intel in one download |
| Linux and Windows Subsystem for Linux (WSL) | x86-64 and ARM64 with glibc 2.36 or newer |
| Windows | x86-64 and ARM64 |

On Linux or WSL, run `getconf GNU_LIBC_VERSION` to check the version of the system library glibc. If it's older than 2.36, [build nit from source](REPO_HEALTH.md#build-the-editor-you-will-test).

### Check the installer

Before replacing either program, the installer checks the download against the release's **checksum**, a value calculated from the file. A mismatch stops the installation.

To read the shell installer before running it, start in an empty temporary folder.

1. Download the script and open it for review.

   ```sh
   curl -fsSL https://download.nit.tools/install.sh -o install.sh
   less install.sh
   ```

2. Press **q** to close the viewer. If you're ready to install, run `bash install.sh`.
3. Open a new terminal and run `nit --version`. You should see the installed version. If the shell cannot find nit, try the full path printed by the installer.

### Choose an install location

The default folder is `~/.nit/bin` on macOS, Linux, and WSL, or `%USERPROFILE%\.nit\bin` on Windows.

| Variable | Default | What you can change |
| --- | --- | --- |
| `NIT_INSTALL_DIR` | Folder above | Install and update both programs in a different folder. |
| `NIT_VERSION` | `latest` | Choose a release tag for a manual install. `nit update` always checks for the latest stable release. |
| `NIT_DOWNLOAD_BASE` | `https://download.nit.tools` | Use a trusted download site for release checks, files, and checksums. |
| `NIT_NO_MODIFY_PATH` | Unset | Set to `1` to leave your shell startup files or Windows user `PATH` unchanged. Updates already do this. |

`PATH` lists the folders your shell searches for commands. On Windows the installer can add nit's folder to your user `PATH`. On other systems, it checks `SHELL` and adds a marked section to the corresponding file if needed.

| Shell | Startup file |
| --- | --- |
| Bash | `~/.bashrc` |
| Zsh | `$ZDOTDIR/.zshrc`, usually `~/.zshrc` |
| Fish | `$XDG_CONFIG_HOME/fish/config.fish`, usually `~/.config/fish/config.fish` |
| Other | `~/.profile` |

If you move nit, edit the existing section to point to its new folder.

### Update

1. If you installed with `NIT_INSTALL_DIR`, set it to the same folder.
2. Run `nit update`. For Homebrew installations, nit runs `brew upgrade asheux/tap/nit`.
3. Run `nit --version` to check the result.

### Uninstall

- **Homebrew.** Run `brew uninstall asheux/tap/nit`.
- **macOS, Linux, or WSL script.** Delete `nit` and `nit-mcp-server` from the install folder. If present, remove the section from `# >>> nit >>>` through `# <<< nit <<<` in your shell startup file.
- **Windows script.** Delete `nit.exe` and `nit-mcp-server.exe` from the install folder. Remove that folder from your user `PATH` if the installer added it.

These steps leave your project files in place.

## Display, logs, and update checks

| Variable | Default | What you can change |
| --- | --- | --- |
| `NIT_TUI_FPS` | About 60 frames per second | Choose 15 to 120 frames per second for the editor and grid. Other values use the default. |
| `NIT_TERMINAL_STYLE` | `auto` | Set the current session’s title and supported colors while nit is open. Use `keep-tab` to preserve an iTerm2 tab color or `off` to leave the terminal title and colors alone. |
| `NO_COLOR` | Unset | Any nonempty value disables ANSI colors and leaves the terminal palette and tab color alone. Underlining, emphasis and the workspace title still work. |
| `NIT_TREE_ICONS` | Portable symbols | Set to `nerd` for file and folder icons in NITTree and its search results. Select a Nerd Font v3 in your terminal first. |
| `NIT_ASCII_FALLBACK` | Unset | Set to `1` to use simpler symbols in **Agent Ops**. |
| `NIT_ROSTER_NO_TRUNCATE` | Unset | Set to `1` to show all agent rows, including team and chat activity. |
| `NIT_LOG_PATH` | A file for each project under `logs/` in nit's user state folder | Choose where nit writes the session log. |
| `NIT_NO_VERSION_CHECK` | Unset | Set to `1` to skip the update check at startup. You can still run `nit update`. |

### Terminal appearance

On supported terminals, nit saves the title, shows `nit · project` using only the workspace folder name, then restores the title on exit. A workspace named `nit` shows just `nit`.

- **[iTerm2 3.6 and later](https://iterm2.com/3.6/documentation-escape-codes.html)** applies nit’s background, text and selection colors to the current session and tints its tab. On exit, nit restores those session colors and resets the tab to its default color. If you set a custom tab color, start with `NIT_TERMINAL_STYLE=keep-tab nit .` to keep it.
- **[kitty](https://sw.kovidgoyal.net/kitty/color-stack/) and [xterm patch 357 or later](https://invisible-island.net/xterm/xterm.log.html#xterm_357)** also follow the theme’s background and text colors. nit restores both on exit.
- **Ghostty, Alacritty, VTE 0.56 and later, older xterm and older iTerm2** get the temporary title only.

nit skips these changes inside tmux, GNU Screen and Zellij, with redirected output, or when it cannot identify a supported terminal. The editor theme still applies inside nit. Terminal profiles stay unchanged.

**iTerm2 on macOS** controls the [window title bar](https://github.com/gnachman/iTerm2/blob/v3.6.10/sources/PseudoTerminal.m#L7716-L7788) and the [strip behind the tabs](https://github.com/gnachman/iTerm2/blob/v3.6.10/ThirdParty/PSMTabBarControl/source/PSMTahoeTabStyle.swift#L1605-L1622). nit can’t recolor either for a single window. To hide the title bar for the current window, choose **Window → Window Style → No Title Bar**. The tab strip can still appear. Choose **Normal** in the same menu to restore the title bar.

**Windows Terminal** controls the tab bar. To open a [dedicated tab](https://learn.microsoft.com/en-us/windows/terminal/command-line-arguments#new-tab-command) in the current folder with the default nit panel color, run this in PowerShell with `nit` on your PATH.

```powershell
wt new-tab -d . --title nit --suppressApplicationTitle --tabColor '#17242e' nit .
```

## Manage agent resources and timeouts

An agent's **turn** starts when it takes a request and ends when it finishes or stops. A timeout limits how long nit waits.

### Claude

| Variable | Default | What you can change |
| --- | --- | --- |
| `NIT_CLAUDE_POOL` | Off | Set to `1` to keep Claude programs running between turns and reuse them for compatible requests. |
| `NIT_CLAUDE_POOL_SIZE` | One quarter of the estimated number of simultaneous turns, with a minimum of 2 and a maximum of 8 | Choose how many Claude programs to keep available. Use a positive number. |
| `NIT_CLAUDE_TURN_IDLE_TIMEOUT_SECS` | 900 seconds | Stop a turn after this long without new output. Once nit sees a recognized file-writing tool, the limit no longer applies to that turn. Use `0` to disable it. |

Reuse depends on the agent, project, session, effort, permissions, and turn limit. A compatible chat can accept follow-ups while Claude works. Each idle program keeps some files and connections open, which can reduce how many other agents can run at once.

### Codex

These limits apply when nit uses the Model Context Protocol (MCP) to communicate with Codex. Both default to no limit. Set either to `0` to disable that limit.

**If either limit expires, nit restarts the shared MCP server. Every active turn on that server fails**, including turns that were still making progress.

| Variable | Limit in seconds |
| --- | --- |
| `NIT_MCP_TURN_TIMEOUT_SECS` | Total time for one turn |
| `NIT_MCP_TURN_IDLE_TIMEOUT_SECS` | Time since the last update from Codex |

nit sets `NIT_MCP_AGENT_ID` and the connection address (`NIT_MCP_BACKCHANNEL_SOCKET` or `NIT_MCP_BACKCHANNEL_PORT`) for its MCP programs automatically.

## Tune planning and verification

### Choose how nit plans work

| Variable | Default | What you can change |
| --- | --- | --- |
| `NIT_AUTO_SWARM` | On | Set to `0`, `false`, `no`, or `off` to stop nit from choosing a team automatically in single-pane chat. Your commands and agent selections still apply. |
| `NIT_INTAKE_DISABLED` | Unset | Set to `1` or `true` to skip [local file hints in Claude chat](INTAKE.md). The equivalent configuration setting is `intake_enabled = false`. |
| `NIT_SCOPE_WALK_TIMEOUT_MS` | 200 milliseconds | Limit how long nit spends finding files in folders named in a request before sending it. Use `0` to proceed immediately. |
| `NIT_PLANNER_LEGACY` | Unset | Set to `1`, `true`, `yes`, or `on` to make a single plan and skip checking and repairing it. |

### Change which checks run

| Variable | Default | What you can change |
| --- | --- | --- |
| `NIT_STRICT_CHECKLIST` | Unset | Set to `1` to request another attempt when the agent combining the edits misses a file on its checklist. |
| `NIT_NO_COMPILE_GATE` | Unset | Set to `1` to skip the automatic `cargo check` for affected Rust packages after an agent edits them. |
| `NIT_BUILTIN_KANI` | On when available | Set to `0` to skip the [built-in Kani check](SECURITY.md#automatic-proof-checks) when you have no saved or selected proof. The project scan remains available. |

### Limit how much text each agent receives

nit fits shared reports and the team summary request to the receiving model. When its context window is known, nit budgets two bytes per token and reserves 4 KiB for turn instructions. This estimate leaves space for tools and the reply. Codex also has a separate limit of 1,048,576 input characters. When the window is unknown, nit uses that ceiling in bytes, with room for framing. nit keeps your instructions intact.

Role limits are optional. Set `NIT_PROMPT_TIERS=1` to use the limits below. To limit just one role, set `NIT_PROMPT_BUDGET_<ROLE>` with a role from the table. An explicit role limit works even when tiers are off. A higher role limit cannot raise the provider limit.

| Role | Bytes with tiers enabled |
| --- | ---: |
| `INTEGRATE` | 480,000 |
| `JUDGE` | 320,000 |
| `RESEARCH` | 240,000 |
| `PROPOSE` | 160,000 |
| `REVIEW` | 120,000 |
| `TEST` | 96,000 |
| `DEFAULT` | 96,000 |

For example, `NIT_PROMPT_BUDGET_INTEGRATE=600000` sets a 600,000-byte limit for the agent combining changes. To change it for just one [team request](SWARM.md), include `budget=integrate:600000` after `@swarm`.

## Enable multiway search

[Multiway search](MULTIWAY.md) tries several changes in separate working copies of a Git project. This feature is off by default. To enable `@multiway` and its graph, run this command in your project folder.

```sh
NIT_MULTIWAY=1 nit --agents claude .
```

By default, nit looks for checks in each copy. Set `NIT_MULTIWAY_GATES` to choose which commands each change must pass. Separate commands with semicolons. An empty value disables command checks.

For example, `NIT_MULTIWAY_GATES="uv run pytest -q"` runs that test command in each copy. nit starts the programs directly. To pass output between commands or redirect it to a file, put the commands in a script.
