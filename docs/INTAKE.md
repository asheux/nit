# File checklists for agent requests

nit can ask Claude to identify files before it starts work. This step, called **intake**, is on by default. For a request that includes edits, the checklist can instruct Claude to change every listed file. Name the paths and checks you care about.

Intake receives your request, the working directory and up to 50 top-level entries. It skips hidden names, `target` and `node_modules`. This list can miss nested files. For this step, Claude can read files and search by name or content using **Read**, **Glob** and **Grep**. nit leaves out any [external tool servers](SUBSTRATE.md#mcp-tools) you configured.

## Control the extra turn

- For one direct request, send `@single` followed by your message.
- For one launch in Bash or Zsh, run `NIT_INTAKE_DISABLED=1 nit .`.
- For a workspace, add this setting **before the first section** in `.nit/config.toml`.

  ```toml
  intake_enabled = false
  ```

[Automatic team selection](SWARM.md#start-from-one-prompt) runs first and has its own switch, `NIT_AUTO_SWARM=0`. Use `/abort` to cancel a waiting request. If work has started, [stop the active task](SWARM.md#control-cost-and-cancel-work).

## When the checklist is missing

Questions and requests to read files usually pass through unchanged. nit skips intake for ordinary Codex chats, messages shorter than three characters, team tasks and [shadow reviews](SHADOWS.md). It also skips messages sent to everyone, queued explicitly or sent to a new copy of an agent.

Check **Agent Ops → Diag**. nit sends the original request if intake times out after 30 seconds, fails, changes your text or omits the required checklist heading. Look for `intake.skipped`, `intake.timeout`, `intake.turn_failed`, `intake.parse_failed` or `intake.prefix_violation`.
