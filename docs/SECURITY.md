# Permissions, network access and local records

Choose what a session can access before sending it a repository question. Opening a file in the editor, launching a model and starting a shell have different effects.

| Action | What it can access |
| --- | --- |
| Edit and save | Files your OS account can write. Saving an existing symlink updates its target. The target can be outside the workspace. Existing regular files retain their Unix read, write and execute bits. |
| Open **Changes** | Local Git status and the selected path’s staged and unstaged patches. Opening the pane leaves the index and working tree alone. |
| Use the embedded terminal | A shell running with your account’s permissions. Commands you enter can change files and make network requests. |
| Send a Codex or Claude turn | An external provider CLI using its configured credentials. The prompt, repository material read by that CLI and tool results may reach the provider. |
| Run a swarm verification command | The project’s tests or commands specified in `.nit/config.toml`. Read custom commands before running a mission in an unfamiliar checkout. |
| Open the single-pane editor | Nit loads available proof settings and can recognize reviewed swarm-sizing inputs. The verification pane starts idle. |
| Run `nit verify`, request a workspace check or let agents work with a configured proof | Local compiler and checker processes running with your OS account. Only use trusted inputs and tools. A swarm repair can send checker output to your provider. [Proof scope and limits](VERIFICATION.md) |
| Start or update nit | The release check can contact `download.nit.tools`. Set `NIT_NO_VERSION_CHECK=1` to skip the startup check. Updating downloads release software. |

## Model discovery

Nit can run the installed provider CLIs to populate the roster. Use trusted executables and interpreters. `nit --agents local .` skips provider discovery subprocesses.

For Claude Code, Nit sends a single initialization request with no chat message. It runs the CLI with `--bare`, tools disabled, a temporary working directory and home, and a restricted environment. Nit reads the model catalog and effort levels from the response. On older versions, Nit can use aliases from `--help` or labeled entries in small legacy executables. These fallback results last for one session. A completely failed probe leaves the default Claude entry usable. The account, organization or provider used for a real turn can restrict model access further.

Gemini discovery only reads the installed package's model list. Nit never launches Gemini to guess model names. A missing or unsupported catalog leaves model discovery unavailable. The Gemini roster is informational and does not run turns.

Nit caches successful catalogs for up to 24 hours under its user cache directory, separately in `claude_models.json` and `gemini_models.json`. The cache records the Claude CLI or Gemini catalog path, size and modification time, model IDs and model settings. It stores no raw initialization response. Updating that file triggers discovery on the next launch. To force a refresh after changing providers, quit Nit and remove that provider's cache file.

## Automatic proof checks

Without an explicitly selected or saved proof, the editor accepts no project command, build script or arbitrary harness. The branch condition checker reads source locally. The built-in Kani check recognizes two reviewed file digests in a Nit checkout and pins both during every run. It uses the existing Kani 0.69.0 installation in your home directory and trusts that installation, its toolchain and system tools. It does not run the setup proxy. Set `NIT_BUILTIN_KANI=0` to use only the workspace scan when no proof is configured.

Exported evidence is unsigned and can contain source paths, diagnostics, assignments and mission identifiers. Review the JSON before sharing. Offline inspection checks the format and digest only. Anyone with the file can edit it and recompute its ID.

Use `--remember-proof` only when you trust the workspace, tools on your PATH and future changes to the selected files. Nit pins the harness and records the implementation paths in your local state outside the workspace. After a branch switch or checkout replacement, a manual request, a matching agent write report, or a required swarm gate can run the checker on new implementation bytes. A checker can read other files or start subprocesses. This feature provides no OS sandbox. Before working with untrusted changes, quit the editor and run `nit --forget-proof DIR`. This removes the saved configuration without running the checker. [Set up a proof](VERIFICATION.md#choose-what-to-verify)

## Review a repository

For a local editing session, use `nit --agents local .`. For a live Codex review where the agent should only read files, start a session from the project directory.

```sh
nit --agents codex --codex-sandbox read-only .
```

Codex uses its own sandbox configuration when you omit the flag. Nit defaults to `on-request` for interactive Codex writers and `never` for read-only roles and noninteractive connections. The sandbox controls what commands may do, and the approval setting controls requests for escalation. Claude’s standard writing turns allow file editing, shell commands and web tools subject to the CLI and account configuration. File claims displayed by the station are advisory. Other processes can still write the same files. [Agent coordination](SUBSTRATE.md)

## Choose access in Agent Chat

When Nit recognizes an edit request, it asks before sending it. **Allow & send** grants workspace edits for the session. Codex receives `workspace-write` and Claude receives `acceptEdits`. **Ctrl+N** keeps the provider settings. **Esc** keeps the draft. Nit uses the words in the prompt to decide when to ask. Use explicit provider restrictions when reviewing untrusted projects. To skip this question and use provider settings, launch with `--inherit-permissions`.

With **Auto off**, Nit can display a live request from the provider during a turn. The card names the agent, mission, working folder and requested action. A busy team shares one queue. Read the full request with Page Down. **Allow once** answers one command, patch or tool call. **Allow for turn** grants the listed filesystem or network access for the rest of that Codex turn. **Deny** refuses the request. The agent can continue or report a blocker. Already permitted actions may run without asking.

- Codex runtime `auto` prefers [app-server](https://developers.openai.com/codex/app-server/) when its stdio interface is available. Explicit `exec`, `mcp` and legacy fallback connections cannot display live approvals. Use `--codex-runtime app-server` to require that connection.
- Claude uses its native tool permission requests for interactive writers. Each gets a dedicated process, so live notes that need a pooled worker queue for the next turn.
- Read-only roles cannot ask to become writers. Nit declines unsupported requests, lasting policy changes and requests too large to review. Provider and organization policy still applies. Turning Auto off cannot revoke access from an already running process.

For unattended work, click **Auto** or type `/auto on` and confirm. The switch applies to both Claude and Codex writers for this workspace session, even if you switch models. The dialog lists the selected backend first. Enabling Auto keeps the current recipient and draft. **Mission auto** separately lets Nit choose a mission type.

Starting with `nit --auto .` grants permission immediately. Use it only in a trusted environment. Explicit Codex policy flags take precedence and disable the switch.

* **Codex** receives `danger-full-access` and `never`. Commands can change files outside the checkout and run without asking. Use an isolated development machine when working with unfamiliar code.
* **Claude Code** receives `--permission-mode auto`. Claude can still decline actions or fall back to manual review if the account does not support automatic review.
* Gemini is available for model discovery only. The local editor does not run an external agent.

Click **Auto** again or send `/auto off` to restore the normal permission flow for future turns. Queued turns lose the Auto grant. A running command keeps its original permissions. A provider may start a fresh thread when permissions change. Nit does not save the grant to disk or change provider configuration.

## Understand swarm permissions

Nit starts a fresh provider turn for each swarm assignment, including queued tasks. Planning, synthesis and tasks marked `writes=false` request the Codex read-only sandbox or restrict Claude to Read, Glob and Grep with configured MCP servers excluded. A read-only Claude task cannot run tests or fetch web sources. Look for the separate verification report to see which commands ran.

Writing tasks and the command verifier use the provider permissions you configured. The plan controls which tasks may write. A file list in a task guides the agent and does not restrict filesystem access.

For a trusted checkout where you want Codex to edit files, request workspace access for that session.

```sh
nit --agents codex --codex-sandbox workspace-write .
```

If a swarm writer reports blocked access or lists files Nit cannot find in the mission workspace, Nit fails the handoff and skips dependent tasks. Check the mission report and local changes before retrying. Use workspace-relative paths in the writer’s `files` list and describe deletions in `notes`. Nit checks the presence of up to 1,024 reported files per handoff. This check cannot establish who changed an existing file, whether its contents are correct or whether the list is complete.

## Decide what to share

| Location | What to inspect |
| --- | --- |
| `.nit/agents/runs/` | Mission records, messages and patch evidence |
| `.nit/swarm/` | Task outputs, verification results, final reports and follow-up receipts containing the operator’s note and selected source |
| `.nit/chat/followups/` | Direct chat corrections, their recipient and delivery status |
| `.nit/followup-drafts/` | Unsent follow-ups saved after a routing error, with their original text and source context |
| nit’s application state or data directory | Workspace logs and saved sessions. `NIT_LOG_PATH` selects a path for the workspace log. |

Review generated files before committing them or attaching them to an issue. Provider sessions and credentials are also subject to the provider CLI’s storage settings. [Configuration](ENVIRONMENT.md)

## Report a security issue

Contact the project maintainers privately for a vulnerability involving active credentials, private repository contents or a risk to other users. A version, platform and minimal example with synthetic data help maintainers reproduce the problem.
