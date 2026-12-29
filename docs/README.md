# Using nit

[Install nit](../README.md#install), open a terminal in your project folder, and run `nit .`. Click a file to open it. Press **F1** for help or **Ctrl+Q** to quit.

## Try your first edit

1. Press **i** to type, **Esc** to stop typing, then **Ctrl+S** to save.
2. In a Git project, type `:changes` and press **Enter**. Select the file to see the lines you changed.
3. Press **F4** to [open a terminal](TERMINAL.md) and run your tests. Press **F4** again to return.

Want to practice without touching your project? [Review a change in a temporary repository](SMOKE_TEST.md).

## Edit and review files

- [Find a command or keyboard shortcut](KEYBINDINGS.md)
- [Read a Markdown file and jump back to the source](KEYBINDINGS.md#read-and-edit-markdown)
- [Find changes that deserve a closer look](QUALITY.md)
- [Work in several directories at once](MULTIPANE.md)

## Work with coding agents

Start by [asking an agent about a file](ARCHITECTURE.md). Before you allow edits, [review what the agent can access](SECURITY.md).

| If you want to… | Read about… |
| --- | --- |
| See which files Claude might need | [Local file hints](INTAKE.md) |
| Compare two approaches before editing | [Getting a second opinion](SHADOWS.md) |
| Split a task among agents | [Running a team](SWARM.md) and [automatic retries](LIVING_SYSTEM.md) |
| See who is working on a file | [Shared notes and file claims](SUBSTRATE.md) and [how to inspect them](SUBSTRATE_TESTING.md) |
| Try alternatives in separate copies of a repository | [Comparing solutions side by side](MULTIWAY.md) |

## Check a rule

- [Find an input that breaks a C function](VERIFICATION.md). The guide also covers C++ and Rust.
- [Check whether an order can ship twice](PORTABLE_VERIFICATION.md#one-specification-for-multiple-implementations).
- [Check a theorem with Lean](PORTABLE_VERIFICATION.md#check-a-theorem).

## Configure or contribute to nit

- [Install, update, or remove nit](ENVIRONMENT.md#install-update-or-remove-nit) and [change settings](ENVIRONMENT.md).
- [Measure editor speed and prompt size](PERF.md).
- [Build and test nit](REPO_HEALTH.md) or [read the development plan](ROADMAP.md).

For help inside nit, type `:skills`. In a terminal, run `nit skills` to list the same built-in guides.
