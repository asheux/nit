# Permissions, network access and local records

To inspect a project without starting an external agent, open a terminal in the project folder and run `nit --agents local .`. This also skips the programs nit would run to find available models.

If you send a question to Codex or Claude, nit uses the provider's installed command-line tool and the account you signed in with. Your question, files the tool reads, and command results may reach that provider.

## Review a repository

1. Choose how much access to give the agent. Run one command from the project folder.

   | Goal | Command |
   | --- | --- |
   | Edit files yourself | `nit --agents local .` |
   | Ask Codex to review files with read-only access | `nit --agents codex --codex-sandbox read-only .` |
   | Allow Codex to edit a trusted project | `nit --agents codex --codex-sandbox workspace-write .` |
   | Use Claude Code with its usual permissions | `nit --agents claude .` |

2. Before requesting edits, check what the provider allows. Claude Code may edit files, run commands, and use web tools if your account and settings allow it.
3. Review the project's tests and any custom commands in `.nit/config.toml` before asking a team to run them.

The Codex **sandbox** limits what a command can do. Without `--codex-sandbox`, Codex uses its own settings unless you grant access in chat. The **approval policy** controls whether Codex can ask for more access. nit defaults to `on-request` for interactive agents that can edit and `never` for read-only roles and connections that cannot show requests.

### What can happen without an agent?

- **Saving a file** uses your computer account's permissions. If the path is a symbolic link, nit writes to the file it points to, which can be outside the project. Existing regular files keep their Unix read, write, and execute permissions.
- **Opening Changes** reads local Git status and the selected file's changes. It leaves the files and the changes you selected for the next commit untouched.
- **Running a command in a terminal** uses your account's permissions. Commands can change files and contact other computers.
- **Starting nit** can contact `download.nit.tools` to check for releases. Set `NIT_NO_VERSION_CHECK=1` to skip this check. Running `nit update` can still download software.
- **Checking code** can start local tools. Review [which checks can run](#automatic-proof-checks) before opening untrusted changes.

## Choose access in Agent Chat

By default, when nit recognizes a request to edit files in the main **Agent Chat**, it asks before sending. nit uses the wording of your request, so it can miss an edit request. Use an explicit read-only setting when you need to prevent edits.

| Choice before sending | What happens |
| --- | --- |
| **Allow & send** or **Ctrl+Y** | Send the draft and allow edits in this project for the session. Codex gets `workspace-write` and Claude gets `acceptEdits`. |
| **Keep provider settings & send** or **Ctrl+N** | Send the draft using your provider's existing permissions. These may already allow edits. |
| **Esc** | Keep the draft without sending it. |

To skip the question and keep provider settings, start nit with `--inherit-permissions`. The first-edit question applies to the main chat. It does not appear in the pane grid or **Artifacts**.

### Review a request while an agent works

With **Auto off**, supported agents can pause to ask for permission during a **turn**, the work they do in response to one request. Already permitted actions may run without asking.

1. Check the agent, task, folder, and requested action. Team members share one list of requests. Use **PageDown** to read a long request.
2. Decide how much access to allow.

   | Choice during a turn | What it allows |
   | --- | --- |
   | **Allow once** or **Ctrl+Y** | One command, file change, or use of a tool |
   | **Allow for turn** | The listed file or network access until this Codex turn ends |
   | **Deny**, **Ctrl+N**, or **Esc** | Refuses this request. The agent can continue or explain why it stopped. |

3. If you need more time, leave the request open. **Enter** leaves it unanswered. If your terminal cannot report when you release a key, press **Tab** when prompted before using **Ctrl+Y** again.

Read-only agents cannot ask to become writers. nit rejects requests it cannot handle, requests for permanent permission changes, and requests too large to review. Your provider's and organization's rules still apply.

**Codex.** The default connection setting, `--codex-runtime auto`, prefers [app-server](https://developers.openai.com/codex/app-server/) when available. Use `--codex-runtime app-server` to require a connection that supports live approvals. The `exec`, `mcp`, and older connections cannot show them.

**Claude Code.** nit shows Claude's own permission requests for interactive editing. Each agent runs a separate copy of Claude. Follow-ups that require a [shared copy](ENVIRONMENT.md#claude) wait for the next turn.

### Let agents work unattended

**Auto allows Codex to run commands without asking and change files outside the project.** Use it only in an environment you trust. For unfamiliar code, use a separate, isolated development machine.

1. In **Agent Chat**, click **Auto** or type `/auto on`. You can do this while agents work.
2. Read the confirmation and choose **Enable Auto**. The dialog lists the selected provider first. Your recipient and draft stay in place.
3. Click **Auto** again or send `/auto off` to restore the usual permission checks for future turns.

Auto applies to new Codex and Claude writer turns in this project session, including later tasks in a running team. Enabling it leaves running turns, queued prompts, and open permission requests unchanged. Read-only tasks stay read-only.

- Codex gets `danger-full-access` and an approval policy of `never`.
- Claude Code gets `--permission-mode auto`. Claude can still refuse an action or ask for manual review if the account lacks automatic review.

Starting nit with `--auto` grants this access immediately. You cannot combine it with `--inherit-permissions`, `--codex-sandbox`, or `--codex-approval-policy`. Either explicit Codex setting disables the chat switch. The separate **Mission auto** setting lets nit choose a type of task.

Turning Auto off removes the grant from queued turns. Running commands keep their original permissions. A provider may start a new conversation after the change. nit keeps this grant in memory and leaves your provider settings unchanged.

## Understand swarm permissions

A [swarm](SWARM.md) is a team of agents working on one request. nit starts a new turn for each assignment, including work that waited in a queue.

- **Planning, summarizing, and tasks marked `writes=false`** use read-only Codex access. Claude can read files and search names and contents with `Read`, `Glob`, and `Grep`. It cannot run tests, fetch web pages, or use your configured external tool servers. Check the separate verification report to see which commands ran.
- **Editing and running verification commands** use the provider permissions you configured. The plan decides which agents may write. A task's file list guides the agent. [File claims](SUBSTRATE.md) tell you who plans to work on a file. Neither prevents other changes.

If an agent reports that it could not write, or lists a file nit cannot find, nit stops tasks that depend on that work. Check the team report and local changes before retrying.

nit checks whether up to 1,024 reported files exist for each completed writing task. Use paths relative to the project folder in `files` and describe deletions in `notes`. This check cannot tell who changed a file, whether it is correct, or whether the list is complete.

## Model discovery

nit can run the tools you installed to find available models. Use tools you trust. Your account or organization may limit which models you can use.

### Claude Code

nit asks once for model names and effort levels without sending a chat message. It uses `--bare`, disables tools, provides temporary working and home folders, and limits the settings passed to Claude.

For older versions, nit can read model names from `--help` or labeled entries in small program files. Those results last one session. If the lookup fails, the default Claude entry remains available.

### Gemini

nit reads the list of models from the installed package without starting Gemini. If the list is missing or unreadable, nit can’t show the models. Gemini models are available for viewing only.

### Refresh the model lists

nit saves successful lists for up to 24 hours in `claude_models.json` and `gemini_models.json` in your user cache folder. These files contain model IDs and settings, plus the path, size, and last change time of the Claude program or Gemini list. nit discards the original response.

Updating the program or list triggers a new check at the next launch. To refresh sooner, quit nit, remove the corresponding saved list, and restart.

## Automatic proof checks

A **proof** checks whether code follows a rule under stated conditions. Opening the main editor loads the settings and leaves **Verification** idle. The basic scan reads code locally. Without a selected or saved proof, the automatic checks accept no project commands, build scripts, or custom test programs.

When you open nit’s own source code, nit can check the rule for choosing team size. It checks the exact contents of two reviewed files on each run.

This check uses Kani 0.69.0 from your home folder, its compiler, and system tools. It skips the setup program. To use only the scan when you haven’t chosen another proof, set `NIT_BUILTIN_KANI=0`.

### Before saving a proof

Running `nit verify` or requesting a check can start tools with your account's permissions. A checker can read other files or start more programs. If an agent team tries to fix a failed check, the provider may receive the output.

Review the [proof setup](VERIFICATION.md#choose-what-to-verify), project, and programs your shell finds through `PATH`. Use `--remember-proof` only if you trust future changes to the selected files.

nit records the exact version of the program that states the rule (the **harness**) and the paths to the files being checked. It saves these settings outside your project. Switching branches or replacing the project can put new code at those paths.

A manual request, an agent changing a selected file, or a required team check can run the checker on that new code. To remove the saved settings before working with untrusted changes, quit nit and run this command from the project folder.

```sh
nit --forget-proof .
```

This removes the saved settings without running the checker.

## Decide what to share

Review these files before committing them or attaching them to an issue.

| Location | What it may contain |
| --- | --- |
| `.nit/agents/runs/` | Task records, messages, and file changes |
| `.nit/swarm/` | Agent replies, check results, final reports, and follow-ups with your note and selected code |
| `.nit/chat/followups/` | Corrections, recipients, and delivery status |
| `.nit/followup-drafts/` | Unsent follow-ups and selected code saved when nit could not route a message |
| nit's user state or data folder | Project logs and saved sessions. [NIT_LOG_PATH](ENVIRONMENT.md#display-logs-and-update-checks) chooses where to write the log. |

An exported verification record can include file paths, errors, values from the check, and task IDs. Inspect its JSON contents before sharing. The record is unsigned. Offline inspection checks its format and whether its ID matches the contents. Anyone can change the file and calculate a new ID.

Your provider's software also controls how it stores conversations and sign-in details.

## Report a security issue

Contact the project maintainers privately if a problem exposes sign-in details, private files, or other users to risk. Include the nit version, operating system, and a small example using invented data.
