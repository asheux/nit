# What triggers an automatic agent retry?

If an agent repeats a task, check what failed and whether it already changed files.

1. Open **Agent Ops → Diag** and find the first failure.
2. In the editor, enter `:signals`. Match the warning to the agent, task or file. Press **Esc** to close the view.
3. Compare the last output in **Artifacts** with the diff in `:changes`. Cancelling or retrying leaves prior edits on disk.

## Decide what to do next

| Warning | What nit can do | Your next step |
| --- | --- | --- |
| Two agents want to change the same file | Retry or ask one agent to give up its claim | Check `:claims` and assign one writer. A claim announces a plan to edit. It cannot prevent changes. |
| One agent triggers repeated warnings | Ask what prevented progress | Read the earliest failed command and its output. |
| The planner keeps naming missing tasks | Ask which tasks must run first | Check the task IDs in **DAG**, the team’s task map. |
| An agent relied on a file that changed | Remove the assumption and alert its author | Recheck the fact against the current file. |

## Check whether a retry started

In the event list, **workers** report what happened, **observers** flag patterns and **arbiters** can ask for another attempt. A warning may remain while nit waits between retries or after the limit is reached. For [team tasks](SWARM.md#verification-gates), the team’s plan controls retries.

On wide screens the top bar shows **mood**, the rules nit uses to coordinate agents. Exploration, Consolidation and Defensive change how soon nit warns you, how long records last and how often nit checks the workspace. Use the diff and tests to judge the code.

[Read coordination records](SUBSTRATE.md) · [Check a saved event](SUBSTRATE_TESTING.md)
