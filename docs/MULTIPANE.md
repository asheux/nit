# Work in several directories at once

Use `nit multipane` when you want to follow several agent conversations or shells in one terminal. Each pane has its own working directory, prompt history, and agent selection. Click a pane to type in it. The others keep running.

## Start a grid

```sh
nit multipane --panes 4
nit multipane --panes 4 --backend claude --cwd .
nit multipane --panes 2 --terminal-command "git status" --terminal-command "git log -5"
```

The first command opens four agent pickers. The second limits each picker to Claude models. The third runs one shell command in each of two panes. A pane returns to its chat or picker when its command exits. For a persistent live display, use a command that keeps running, such as a test watcher.

| Option | What it changes |
|---|---|
| `--panes N` | Opens 1–32 panes. The default is 8 in three columns. Enlarge the terminal or choose fewer panes if the grid cannot fit. |
| `--cwd PATH` | Use an existing directory. An equivalent spelling is `nit PATH multipane`. Supply only one of these. The default is the directory where you launch nit. |
| `--backend ID` | A specific model ID opens chat in each pane. A family name (`codex`, `claude`, `gemini`, or `local`) filters the picker. Omit the flag to see the available roster. |
| `--terminal-command COMMAND` | Runs once at launch in the requested workspace. Supply one nonempty command per pane, in pane order. |

Saved pane directories still apply to chats and ordinary shells. A startup command always uses the launch workspace, even if the pane previously pointed elsewhere. After the command exits, opening **TERM** starts an interactive shell in the pane’s current directory. Switching tabs while a shell is alive preserves the session.

## Choose an agent and send work

Use the arrows or `j`/`k` to select a model and press `Enter` to open its chat. Use Left/Right or `h`/`l` to collapse or expand a group. Use Down to reach a reasoning effort, then press `Space` or `Enter` to select it. Press Left to return to its model and `Enter` to start chat. `PageUp`/`PageDown` move through long rosters, and `g`/`G` jump to the ends. Click a **Template** or **Mission** choice to set how that pane starts a swarm.

Type a prompt and press `Enter`. Use `Shift+Enter` for a newline on terminals that distinguish it. Prefix a prompt with `@new` to start a fresh conversation. Use Up/Down for prompt history and `PageUp`/`PageDown` or the wheel to read replies. Use `Ctrl+R` to pick another agent. This preserves the draft and clears the active mission selection. See [Swarm](SWARM.md) for task distribution and [Shadow](SHADOWS.md) for single-agent review.

When a turn finishes, its header shows the outcome, elapsed time when available, and an **Artifacts** action. Narrow panes abbreviate the action to **Art**. Click it to read the original reply or send a follow-up. If you dismiss the popup, reopening that reply during the same run restores its unsent text.

| While working | Control |
|---|---|
| Focus another pane | Click it, or cycle with `Tab` / `Shift+Tab`. While [chat suggestions](KEYBINDINGS.md#work-with-agents) are open, `Tab` inserts the highlighted item. Press `Esc` to dismiss them first. |
| Open a shell in this pane | Click **TERM** or press `Ctrl+\`. Click **NIT** to resume chat. Traditional terminals encode the shortcut as `Ctrl+4`, which also toggles the shell. See [Terminal](TERMINAL.md). |
| Cancel work in this pane | Send `/abort`, press `Ctrl+C` with empty input, or press `Esc` twice quickly. |
| Cancel all work owned by this pane | Send `/abort all`. Other panes continue. Use `/abort AGENT-ID` for one agent in this pane. |
| See the grid's shortcuts | Press `F1`, or `?` with empty chat input. |

## Point a pane at another directory

In chat, press **F2** or **Ctrl+/**. An empty query lists the current directory's children. Type or paste part of a name to search descendants. Start with `../` or `../../` to search from a parent, `/` for an absolute path, or `~/` for your home directory.

- Use Up/Down or `Ctrl+K`/`Ctrl+J` to highlight a result. Right/Left or `Ctrl+L`/`Ctrl+H` expands or collapses it.
- Press `Alt+F` to include hidden directories. The search skips common build directories and directories excluded by workspace settings.
- Click a result to highlight it. Press `Enter` to use the highlighted directory for subsequent agent work. Press `Esc` to return with the draft intact. Switching panes also closes the search.

Changing directories starts a separate chat. Earlier replies stay in the transcript. Following up on an earlier reply in Artifacts uses its original directory and conversation, including after you start another chat with `@new`.

## Leave and resume

`Ctrl+Q` exits the grid and ends its shells, including while Help or the terminal popup is open. If saving fails, nit reports the error after restoring the terminal. On macOS, layouts live in the per-user Application Support directory. Relaunch in the same workspace with the same pane count to restore a saved layout, including working directories, focus, drafts (up to 4 KiB per pane), prompt histories, and swarm settings. If you quit while browsing prompt history, press Down through the remaining history to recover the unsent draft. A first session in which no pane has run a mission leaves no saved layout. Use plain `nit` to return to the editor and Git change review.
