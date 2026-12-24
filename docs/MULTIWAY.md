# Compare candidate changes in Git worktrees

Multiway is an experimental, single-pane Claude workflow. Use it to try alternative changes to the same task without applying them to your checked-out files. Each candidate runs in a separate Git worktree. Nit checks candidates against the configured gates and saves a graph of the search.

## Enable and run

Open a Git workspace with `NIT_MULTIWAY=1 nit --agents claude .`, then enter a request in Agent Chat. For example, `@multiway k=2 mood=balanced Fix the parser offset for truncated input and exercise the regression test.`

```text
@multiway [mood=explore|balanced|exploit] [k=N] <task>
```

| Option | Meaning | Default |
|---|---|---|
| `mood` | How wide the search stays. `explore` keeps every viable branch, `exploit` follows one viable branch, `balanced` sits between. | `balanced` |
| `k` | How many candidates each expansion forks. Clamped by the effective swarm size. | `3` |

The default search budget is 64 candidate nodes and 32 turns. The broadcast form below uses one expansion.

- Each turn runs in its own git worktree under
  `<state_dir>/multiway/worktrees/<mission>/…`. nit never edits your working
  tree.
- The search DAG is saved to `<state_dir>/multiway/<mission>.json`. Progress
  shows on the status line.
- `/abort` and `/abort all` stop the search, remove the worktrees, and prune
  `refs/nit-multiway/<mission>/*`.
- With the flag off, `@multiway …` is sent as an ordinary chat prompt.

## Reaching it from other commands

Add the `mode=multiway` token to `@shadow`, `@swarm`, `@all`, or an ordinary chat request to start a candidate search.

- `@shadow mode=multiway <task>`: a `k=2`, `balanced` search. The judge evaluates merges.
- `@swarm [N] [template=lab|parallel|bulk] [mission=…] mode=multiway <task>`:
  `N` maps to `k`. `parallel` and `bulk` map to `explore`, `lab` to
  `balanced`. The mission type selects the task role. nit assigns the run its own archive ID.
- `@all mode=multiway <task>`: one expansion with `k` equal to the fan-out
  count.
- A bare chat prompt with the token runs with the default mood and `k`, and the
  prompt is the task.

Without the token, or with the flag off, every command behaves as normal and
`mode=multiway` stays literal prompt text.

## Watching a search

During a run, inspect the candidates and the budget in either view.

- `@multiway-graph` renders the most recent saved DAG as Graphviz DOT, runs
  `dot -Tpng`, and opens the image with the OS viewer. The status line shows
  `multiway: rendering graph…` while it works. When graphviz is missing, nit
  saves the `.dot` file and shows its path.
- `Ctrl+Shift+M`, or `@multiway-popup`, toggles a live popup. It opens on its
  own when a search starts. Closing and reopening loses nothing.

The popup shows the whole search as a depth-indented tree, one node per row:

| Element | Meaning |
|---|---|
| Header | Mood and `k`, turns and nodes against the budget, frontier size, and the stop reason. |
| Row colour | The node’s search status. |
| Status glyph | frontier `●`, held `⊙`, expanded `○`, gate-failed `✗`, solution `★`. |
| Turn summary | What the agent tried, with its changed-file count. |
| Gold path | First-parent path to one viable candidate, selected by commit ID. |
| Next marker | The node the engine will expand next. |

Nodes deeper than six levels collapse into one marker.

### Roster controls

With the flag on, the agent roster gains two selector rows and two buttons:

| Control | Effect |
|---|---|
| `Mood:` row (`explore`, `balanced`, `exploit`) | The default search mood. Starts at `balanced`. |
| `Mode:` row (`linear`, `multiway`) | With `multiway` picked, a dispatch with no `mode=` token routes through the engine using the selected mood. Starts at `linear`. |
| `[ Live view ]` | Toggles the live popup. |
| `[ Graph ]` | Renders and opens the DAG. Greyed while there is no DAG to render. |

A typed `mode=` or `mood=` token always overrides the roster selection.

## Choose the checks that candidates must pass

A failed check excludes a candidate from further expansion and from the result. Successful candidates remain unranked. Check behavior, maintainability and performance before adopting a change.

By default Nit detects a gate bundle once in the original checkout and runs it in each worktree. Supported bundles include `rust-ci`, `node-ci`,
`python-ci`, or `go-ci`. These are the same bundles used by [swarm verification](SWARM.md#verification-gates).
`NIT_MULTIWAY_GATES` overrides them:

| Value | Effect |
|---|---|
| Unset | Auto-detect the bundle. If none is available, only the conflict marker check runs. |
| `;`-separated commands | Those commands replace the bundle. Each is split into argv and run in the worktree with no shell. All must pass. |
| Empty (`NIT_MULTIWAY_GATES=`) | Skip build and test commands. Only the conflict marker check remains. |

The retired `genome` gate is rejected. A gate program that cannot be started fails that node instead of aborting the
search. When every candidate fails its gates, the result says so and points at
the override. For a `uv` project that means
`NIT_MULTIWAY_GATES="uv run pytest -q"`. Nit also checks scanned source files for matching opening and closing Git conflict markers.

## How candidates are selected

Viable candidates tie. Nit orders them by ascending commit ID for a deterministic choice within a saved graph. A different run can generate different commit IDs. After each expansion, `exploit` follows the first viable child, `balanced` keeps the first half rounded up, and `explore` keeps all viable children. The scheduler can return to other candidates on the frontier.

Balanced and explore can merge the first two viable candidates from one expansion. A clean merge uses `git merge-tree --write-tree`, available with Git 2.38 or newer. If there is a conflict, a Claude judge turn can resolve it in an isolated worktree. Nit checks the merged result before considering it for further work. Exploit follows a single branch.

Candidate edits and commits stay in temporary worktrees and refs, which Nit cleans up after a run or cancellation. Your checkout stays unchanged. Live searches stop when the budget runs out or when the frontier empties.

## Interpret a result

Read the stop reason, the gate outcomes and the number of turns used. The highlighted candidate is one option to review. Passing a weak or empty gate set says little about correctness. Older graphs may show a historical solution status. Nit ignores their saved scores and tiers. The saved graph records what was tried. In the original repository, use `git show <commit>` with the candidate’s commit ID from that graph to read its patch. To keep a candidate, create a named branch at its commit while the object is still available. Git can eventually prune commits left without a reference.

To export a saved graph from a source checkout, replace the path with your mission's graph file.

```sh
cargo run --locked -p nit-multiway --example dag_to_dot -- path/to/mission.json > mission.dot
dot -Tpng mission.dot -o mission.png
```

For a reproducible demonstration of the scheduling policy, run `cargo run --locked -p nit-multiway --example multiway_bench`. The benchmark uses fixed synthetic search trees and a simulated executor. It compares branching policies under a shared budget. Its results do not measure the quality or latency of a live model on your repository.
