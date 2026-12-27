# Work with an agent in the editor

Use the station when you want an agent to read or change a specific checkout and you want to inspect the evidence before accepting its answer.

## Ask a question you can verify

1. Open the checkout with `nit --agents codex .` or `nit --agents claude .`. Use a provider CLI that you have already authenticated. For a read-only Codex session, add `--codex-sandbox read-only`.
2. Select a model in **Agent Ops → Roster**, then press Enter. In **Agent Chat**, name the file, the decision you want explained and the evidence you want back. For example, ask “Read the session-expiry check in `auth.py`. Which test exercises an expired session? Cite the file and line.” Substitute files that exist in your project.
3. Read the answer under your prompt in **Agent Chat**. Click **Artifacts** beside any reply to inspect the original. Use `Ctrl+F` to find the cited code. Press F4 to run its test in the workspace.
4. For follow-up work, state which files the agent may change and what behavior should hold afterward. Review the diff with `:changes`. The branch name and the two Git status columns help you see what is already staged.

If your draft has no recipient, press Enter or click **Select agent** to choose a model. The draft stays in the composer. Check the name beside **To**, then press Enter to send.

## Read a team’s answer

While agents work, the live table shows who is running. When the team writes a summary, it appears in the conversation. Click **team updates** or press `Ctrl+O` to inspect individual contributions. A summary may arrive while checks are still running. Look in **Verification** for the result of a check.

nit shows up to 128 lines or 16 KiB of each reply in chat. **Artifacts** opens the original message, including any code beyond the preview.

## Find a result

| Question | Where to look |
| --- | --- |
| Which agent is running, and what did it say? | **Agent Chat** for progress and replies, **Artifacts** for the full text |
| What is blocking a team task? | **Missions** and **DAG**. A dependency is a task that must finish before another starts. |
| What has nit checked locally? | **Verification** opens by default. Press Enter for the saved inputs, properties and evidence. |
| Did the requested check actually run? | **DAG** for the verification result and **Artifacts** for the gate report or command output |
| What changed on disk? | **Changes** for the Git patch, then Enter to read the file |
| Why did the provider turn fail? | **Diag** and **Alerts** for the provider error. With Codex MCP, the **MCP** tab also shows the connection state. |
| What guidance can the agent read? | Open **NitSkills** with `:skills`, filter with `/`, then click **Use skill** or press `a` to add that reference to your draft. |

You can inspect a playbook with `/skills NAME` in chat or `nit skills NAME` in a shell. The chat command displays the playbook locally. Choosing **Use skill** adds a reference to your request. Agents can fetch the playbook on demand with `nit skills NAME` or the `nit_skill` MCP tool when available. Read-only Claude workers can also open the local playbook files. Include any requirement you need the agent to follow in the task itself.

A swarm can finish with no verification commands configured. Check which commands ran, their exit status and their coverage of your acceptance criterion before treating a mission as verified. [Swarm verification](SWARM.md)

## Choose how many conversations to start

- **One agent** suits a question with a clear owner. Use `@single MESSAGE` to address only the selected model. A prompt sent to a busy agent can queue for its next turn. Use `@queue` to make that intention explicit.
- **Multipane** suits independent questions. Give each conversation a working directory and a separate task. [Multipane guide](MULTIPANE.md)
- **A swarm** suits a single deliverable that needs independent proposals, implementation and a final check. Use `@swarm` in chat and inspect the plan. More agents can increase both provider usage and coordination time. [Swarm guide](SWARM.md)
- **Shadow review** lets hidden agents propose and critique an answer before the selected agent replies. [Shadow guide](SHADOWS.md)

## Send a correction while Codex is working

To send a correction during a read-only review, use a Codex CLI that supports `codex app-server`.

```sh
nit --agents codex --codex-runtime app-server --codex-sandbox read-only .
```

Send your correction in the same chat. Check the delivery confirmation before sending it again, especially if the connection drops. Use `@queue MESSAGE` to start a separate turn instead.

If Codex reports `model_not_found`, choose a model your account can use or restart with `--codex-runtime auto` and resend the request. A model can appear in the list even when your account cannot use it. [Model discovery](SECURITY.md#model-discovery)

## Providers and saved records

nit uses the same Codex executable for discovery and every turn, even when the CLI is installed in `~/.local/bin` outside your `PATH`. In the default `auto` mode, nit prefers `codex app-server` for interactive sessions that support [live approvals](SECURITY.md#choose-access-in-agent-chat). Otherwise it uses MCP (Model Context Protocol) when available or falls back to `codex exec`. If MCP startup fails, nit marks waiting turns as failed. It retries the connection without replaying them. After stopping MCP, start it again before resubmitting your request.

Claude uses its CLI and follows its account permissions. The local option is a mock for exploring the interface. nit reads Gemini model names from a local package catalog. Gemini is visible in the roster for discovery only. Explicit requests for unsupported or disabled providers stop before dispatch.

The MCP bridge accepts one JSON object per line up to 1 MiB. It supports `ping`, `nit_skill`, `emit_signal`, `assert_claim` and `assert_assumption`. Only requests with IDs receive replies. Claims and assumptions require a positive integer `ttl_gens` and a string `rationale`.

Agent records may contain prompts, replies, paths, patches and command output. Mission records live under `.nit/agents/runs/` and swarm task output under `.nit/swarm/` in the workspace. Inspect those files before sharing the directory. [Security and local data](SECURITY.md)
