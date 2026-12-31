# Work in several directories at once

Run `nit multipane` to split one terminal into a grid. Each section, called a pane, has its own folder, agent, draft, and message history. Click a pane to work in it while the others continue.

## Start a grid

1. From your project directory, open a four-pane grid.

   ```sh
   nit multipane --panes 4
   ```

2. On a first launch, each pane shows a list of agents. Click a pane, highlight a model with the arrow keys, and press `Enter` to open its chat.
3. Click another pane to choose a different model or [change its directory](#point-a-pane-at-another-directory).

To list only Claude models, run `nit multipane --panes 4 --backend claude --cwd .`.

| Option | What it does |
| --- | --- |
| `--panes N` | Opens 1 to 32 panes. The default is 8 panes in 3 columns. If the grid is too small to use, enlarge the terminal or choose fewer panes. |
| `--cwd PATH` | Starts in an existing directory. You can also use `nit PATH multipane`. Supply the path once. The default is the current directory. |
| `--backend ID` | A model ID opens that model's chat in every pane. A family name (`codex`, `claude`, `gemini`, or `local`) filters the list. Omit this option to see all available agents. |

nit can [list Gemini models](SECURITY.md#model-discovery) but cannot send them work.

### Run a command in each pane

Give each pane one nonempty `--terminal-command`, in pane order.

```sh
nit multipane --panes 2 --terminal-command "git status" --terminal-command "git log -5"
```

Both commands run once in the **folder where you started nit**, even if a saved pane uses another folder. Each pane returns to chat or the agent list when the command ends. For a live display, choose a command that keeps running, such as one that reruns tests as you edit.

After the command exits, click **TERM** to open a terminal in the pane's current directory. Switching tabs keeps that shell running.

## Choose an agent and send work

1. In the agent list, use `↑` or `↓` to highlight a model. You can also use `k` or `j`. Press `PageUp` or `PageDown` to move faster, or `g` or `G` to jump to the first or last row.
2. To choose how much effort a model spends on the answer, expand the model with `→` or `l`. Move down to an effort and press `Space` or `Enter`. Press `←` or `h` to return to the model.
3. Press `Enter` on the model. Type a question and press `Enter` to send. Use `Shift+Enter` for a new line if your terminal supports it.
4. When the agent finishes, check the result and how long it took, if shown. Click **Artifacts** (**Art** in narrow panes) to read the original reply or send a follow-up. Reopening that reply during the same session restores any unsent text.

Start a message with `@new` for a fresh conversation. Press `Ctrl+R` to change agents. This keeps your draft and clears the selected task.

For a [team of agents](SWARM.md), use **Template** and **Mission** to choose how the team works. To compare proposals before one agent acts, see [Shadow](SHADOWS.md).

### Move between panes and manage work

| Task | Control |
| --- | --- |
| Switch panes | Click a pane or cycle with `Tab` and `Shift+Tab` in chat or the agent list. |
| Browse prompt history | `↑` or `↓` |
| Read earlier replies | `PageUp`, `PageDown`, or the mouse wheel |
| Switch between chat and a shell | Click **TERM** or **NIT**, or press `Ctrl+\` or `Ctrl+4`. See [Terminal](TERMINAL.md). |
| Cancel current work | Send `/abort`, press `Ctrl+C` with empty input, or press `Esc` twice quickly. |
| Stop one agent in this pane | Send `/abort AGENT-ID`. |
| Stop all work in this pane | Send `/abort all`. Other panes keep running. |
| Open grid help | `F1` or `?` with an empty draft |

When [chat suggestions](KEYBINDINGS.md#work-with-agents) are open, `Tab` inserts the highlighted suggestion. Press `Esc` to dismiss the list before switching panes.

## Point a pane at another directory

1. In chat, press `F2` or `Ctrl+/`. You see the folders directly inside the current one.
2. Type or paste part of a name to search deeper. Start with `../` or `../../` to search from a parent, `/` for an absolute path, or `~/` for your home directory.
3. Click a result or highlight it with `↑` and `↓` or `Ctrl+K` and `Ctrl+J`. Expand with `→` or `Ctrl+L`. Collapse with `←` or `Ctrl+H`.
4. Press `Enter` to use that directory for new work. Press `Esc` to cancel and keep your draft. Switching panes also closes the search.

Use `Alt+F` to include hidden directories. Search skips common folders for build output and folders your project settings exclude.

Changing directories starts a new chat. If an agent is still answering, its reply stays with the original question. Your next message waits for the agent and uses the new directory.

A team keeps the directory where it started, even if the planner is still in the queue when you switch. Its writers and reviewers work in that same directory. A follow-up from **Artifacts** uses the original reply's directory and conversation, even after `@new`.

## Leave and resume

Press `Ctrl+Q` to exit the grid and end its shells. This also works in Help and the terminal popup. If nit cannot save the layout, it reports the error after restoring your terminal.

To resume, use the same project folder and pane count. nit restores the active pane, folders, message histories, team settings, and selected agents that are still available. nit saves the first layout only after a pane has sent work to an agent.

nit saves up to 4 KiB (4,096 bytes) of an ordinary draft per pane. If you quit while browsing old messages, press `↓` through the remaining entries to reach your draft. Look for saved layouts in your user account’s application data or state folder. On macOS, check Application Support.

Run `nit` without `multipane` to use the editor and review Git changes.
