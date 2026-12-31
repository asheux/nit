# Work with an agent in the editor

Ask Codex or Claude Code to trace a change, then check the answer against your files. Sign in to the Codex or Claude Code command-line tool before you start.

## Ask a question you can verify

1. In your project folder, start a read-only Codex session.

   ```sh
   nit --agents codex --codex-sandbox read-only .
   ```

   For Claude Code, run `nit --agents claude .` with your usual Claude permissions.
2. In **Agent Ops → Roster**, choose a model and press **Enter**.
3. Check **To** in **Agent Chat**. In a Git project with local changes, send this request.

   ```text
   Which test covers my changes? Cite the test file and line. Show me the command to run it. Leave the files unchanged.
   ```

4. Use **Ctrl+F** to find the cited code. Review the command. Press **F4** to open the project terminal, then run the command.

If **To** is empty, click **Select agent**. Your draft stays in place. Confirm the recipient and press **Enter** to send.

Before asking for edits, [choose workspace access](SECURITY.md#choose-access-in-agent-chat). Name the files the agent may change and how you’ll check the result. Use `:changes` to inspect the Git diff.

## Read a team’s answer

In **Agent Chat**, click **team updates** or press **Ctrl+O** to read individual contributions. Chat shows up to 128 rows or 16 KiB of each reply. Open **Artifacts** for the full text.

A summary can arrive while checks are running. A team can also finish without any [required checks](SWARM.md#verification-gates). Check which commands ran and whether they passed.

## Find a result

| Look for | Open |
| --- | --- |
| Running tasks and their owners | **Missions** and **DAG**, the map showing which tasks must finish first |
| Local checks, inputs and evidence | **Verification**, then **Enter** |
| Command status and output | **DAG** for status, **Artifacts** for the report |
| Staged and unstaged changes | **Changes**, then **Enter** to open a file |
| Provider errors | **Diag** and **Alerts**. For a Codex connection error, also check **MCP**. |

### Add a reference to a request

Enter `:skills`, search with `/`, then press **a** or click **Use skill**. This adds a reference to your draft. Agents can read a guide on demand with `nit skills NAME` or the `nit_skill` tool when available. Include any required steps in the request itself.

Read a guide locally with `/skills swarm-plan` in chat or `nit skills swarm-plan` in a terminal.

## Choose how many conversations to start

| Goal | Action |
| --- | --- |
| Ask one model | Send `@single MESSAGE`. Use `@queue MESSAGE` to wait for the current request to finish. |
| Work on independent tasks in different directories | [Open separate panes](MULTIPANE.md) |
| Divide one task among several agents | [Start a swarm](SWARM.md#start-from-one-prompt) with `@swarm` |
| Compare two proposals before one agent acts | [Request a shadow review](SHADOWS.md) with `@shadow` |

## Send a correction while Codex is working

For live corrections, use a Codex version that supports `codex app-server`.

```sh
nit --agents codex --codex-runtime app-server --codex-sandbox read-only .
```

Send your correction in the same chat. If the connection drops, check delivery before resending. Use `@queue MESSAGE` to send a separate request later.

For `model_not_found`, choose a model available to your account or restart with `--codex-runtime auto` and resend. [How nit finds models](SECURITY.md#model-discovery)

## Providers and saved records

- **Codex** uses the same program to list models and answer requests. nit also looks in `~/.local/bin`. In `auto` mode, nit tries `app-server` for approvals in chat, then a connection through Model Context Protocol (MCP), then `codex exec`. If MCP fails to start, nit retries the connection. Resend failed requests once it connects.
- **Claude Code** uses the installed command-line tool and account permissions.
- **Local** simulates replies so you can explore the interface. **Gemini** lists models from a local catalog only. Requests to unavailable providers stop before sending.

Check `.nit/agents/runs/` and `.nit/swarm/` before sharing a workspace. Records can include messages, file paths, changes and command output. [Review local data](SECURITY.md) · [Connect agent tools](SUBSTRATE.md#mcp-tools)
