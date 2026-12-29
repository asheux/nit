# Compare candidate changes in Git worktrees

Use **Multiway** to try several fixes without changing your current files. nit runs Claude in separate Git worktrees, temporary copies of the project at its last Git commit. Uncommitted changes stay out of the comparison. nit checks each fix and records the results. You choose which change to keep.

This experimental feature works in the single-pane editor. For a required local proof, [start a swarm](SWARM.md#verification-gates) instead.

## Enable and run

1. Sign in to Claude Code. In a trusted Git project with at least one commit, start nit in Bash or Zsh.

   ```sh
   NIT_MULTIWAY=1 nit --agents claude .
   ```

2. In **Agent Chat**, describe the problem and the test. Adapt this example to your project.

   ```text
   @multiway k=2 mood=balanced Fix the line number shown when the last record in a file is incomplete. Run the import tests.
   ```

3. The live view shows each attempt and marks any that failed a check. Use `/abort` or `/abort all` to stop.

`k` is the number of alternatives to try at each step. It defaults to 3 and cannot exceed the [team size limit](SWARM.md#choose-the-team-and-workflow). `mood` controls [which changes nit follows](#how-candidates-are-selected). The default limits are 64 entries in the search and 32 turns, or attempts by Claude.

**Enable Multiway before sending a request.** With the setting off, nit treats `@multiway` as ordinary chat text.

## Choose the checks that candidates must pass

A **gate** is a check that a change must pass. nit looks for lines Git leaves behind after a merge conflict. It stops opening new folders after finding 512 source files and skips folders more than 16 levels deep. It also detects a [set of project checks](SWARM.md#verification-gates) once in your original project and runs those checks in each worktree.

To choose your own checks, set `NIT_MULTIWAY_GATES` when starting nit. For a Python project that uses `uv`, run the following command.

```sh
NIT_MULTIWAY=1 NIT_MULTIWAY_GATES="uv run pytest -q" nit --agents claude .
```

| Setting | What runs |
| --- | --- |
| Unset | Detected Rust, Node, Python or Go checks, if available |
| One or more commands separated by `;` | Those commands replace the detected checks. nit still looks for conflicts. |
| Empty (`NIT_MULTIWAY_GATES=`) | Only the conflict check |

nit splits each command into words and runs it directly. Avoid shell operators like `|` and `>`. The retired `genome` check is rejected. A missing program, failed command or 10-minute timeout rules out that attempt. If every attempt fails, check that the command works in a clean copy of your project.

## Watching a search

Press **Ctrl+Shift+M** or enter `@multiway-popup` to close or reopen the live view. Closing it leaves the search running.

- The header shows the settings, turns used and why the search stopped. **Frontier** counts the remaining choices.
- Each row shows a change, the number of files it touched and its status. **●** means available to try next, **⊙** set aside, **○** already explored and **✗** failed a check. Older results may show **★** for a solution.
- The gold path shows the steps that led to one passing change. The next marker shows where the search will continue. Rows deeper than six levels collapse.

Enter `@multiway-graph` to open the latest saved diagram. nit uses Graphviz to create a PNG. If `dot` is missing, nit saves the `.dot` file and shows its path.

### Roster controls

In **Agent Ops → Roster**, choose **Mode → multiway** for future requests or **linear** for normal chat. Set **Mood** to choose how widely to search. **Live view** shows progress. **Graph** opens a saved diagram when available. Explicit chat options override the roster defaults.

## How candidates are selected

nit gives every passing change equal weight. It sorts them by Git commit ID, which can change between runs. The first choice can still miss a requirement.

| Mood | Which passing changes continue |
| --- | --- |
| `balanced` (default) | First half, rounded up |
| `explore` | All |
| `exploit` | First only |

The first two modes can combine two passing changes from the same step. Automatic merging uses `git merge-tree --write-tree` with Git 2.38 or newer. Claude can resolve conflicts in another worktree. nit checks the merged change again.

The search ends when it runs out of choices or reaches a limit. nit ignores scores and rankings in older reports.

## Interpret a result

1. Read the stop reason and check which tests ran. Review behavior, readability and performance yourself.
2. Copy the Git commit ID from the live view or from `multiway/<mission>.json` in nit’s state folder. In the original project, replace `COMMIT_ID` with that ID. The first command shows the last step. The second compares the whole change against your current commit.

   ```sh
   git show COMMIT_ID
   git diff HEAD COMMIT_ID
   ```

3. To keep it, create a branch while Git still has the commit.

   ```sh
   git branch candidate-fix COMMIT_ID
   ```

When the search ends or you cancel it, nit removes temporary copies from `multiway/worktrees/<mission>/` in its state folder. It also removes temporary Git references under `refs/nit-multiway/<mission>/`. The saved report remains. Git can eventually delete commits that no branch references.

## Reaching it from other commands

With Multiway enabled, add `mode=multiway` to a message. Without it, ordinary commands follow your roster settings.

| Request | Search settings |
| --- | --- |
| `@shadow mode=multiway TASK` | Two alternatives, balanced |
| `@swarm N template=parallel mode=multiway TASK` | `N` alternatives. Parallel and bulk use explore. Lab uses balanced. `mission=` selects the role. |
| `@all mode=multiway TASK` | One step with one alternative per recipient |
| `mode=multiway TASK` | Default settings |

With Multiway off, `mode=multiway` remains part of the message.

## Export a diagram or test the search rules

From a nit source checkout, replace the path with the saved report.

```sh
cargo run --locked -p nit-multiway --example dag_to_dot -- path/to/mission.json > mission.dot
dot -Tpng mission.dot -o mission.png
```

To compare the three moods on the same simulated tasks, run the benchmark.

```sh
cargo run --locked -p nit-multiway --example multiway_bench
```

The results describe the search rules. They cannot predict Claude’s speed or the quality of its changes.
