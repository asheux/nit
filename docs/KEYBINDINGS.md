# Editor and station controls

Run `nit .` to open your project. The main screen, called the station, shows files on the left and **Agent Chat** in the center.

1. Click a file to open it in **Editor**. To open a file directly from your terminal, run `nit path/to/file`.
2. Press **i** to type, **Esc** to stop typing, then **Ctrl+S** to save.
3. Press **F6** or click **Agent Chat** to return to your draft. Press **F6** again to return to the file.

A blue-gray outline marks the active section of the screen, called a pane. Its name appears after **FOCUS** at the bottom. Press **F1** for help.

Scroll over **Agent Chat**, **Editor**, or **NITTree** to move one row at a time. Hold **Shift** or **Ctrl** while scrolling for larger steps if your terminal passes the key through. A marker on the right border shows your position when more content is available. Scroll up in chat to read earlier messages. Return to the bottom to follow new replies.

Shortcuts are case-sensitive. For `gg`, press lowercase **g** twice. To run a command that starts with `:`, press **Esc** in the editor, type the command, and press **Enter**.

## Find and open a file

| Find by | Control |
| --- | --- |
| File name | **Ctrl+P** or `:find` |
| Text across files | **Ctrl+F** or `:grep` |
| Known path | `:e path/to/file`. Relative paths start in the project folder. |
| Folder | **Ctrl+T** or `:tree` opens the file list, **NITTree**. |

### Search the project

1. Press **Ctrl+P** for a file name or path, or **Ctrl+F** for text inside files. Press **Tab** or click **Files** or **Content** to try the same query in the other mode.
2. Click a result or select one with **↑** and **↓** or **Ctrl+K** and **Ctrl+J**. Use **PageUp** and **PageDown** to move by a page, or **Home** and **End** to jump to the first and last results.
3. Press **Enter** to open the file at the match, or **Esc** to close the search.

| While searching | Control |
| --- | --- |
| Move the caret | Click in the query or press **←** and **→**. Pasting inserts the first line at the caret. |
| Delete a character or the preceding word | **Backspace**, **Delete**, or **Ctrl+Backspace** |
| Include or hide hidden files | **F2** or **Ctrl+.** |
| Include or hide ignored files | **F3** or **Ctrl+G** |
| Rebuild the file list and refresh previews | **F5** or **Ctrl+R** |
| Scroll the preview | **Ctrl+↑** and **Ctrl+↓** or **Ctrl+Y** and **Ctrl+E** move one visible row. **Ctrl+U** and **Ctrl+D** move half a page. |

Scroll over the results or preview to move just that pane. Hold **Shift** or **Ctrl** for larger steps. In a narrow window, the preview moves below the list. If space runs out, the list takes priority.

**Files** shows up to 2,000 ranked paths. **Content** searches saved UTF-8 files up to 5 MiB for literal, case-sensitive text and lists the first 2,000 matching lines. Matches from the same file share a label. Each row still opens its own line. Long preview lines wrap at word boundaries where possible. A **↳** marks a continuation. The preview header shows the line and column of the first match on the selected line. Previews show up to 240 lines and include unsaved edits, so they can differ from the saved matches.

### Browse and organize files

In **NITTree**, move with **↑** and **↓** or `k` and `j`. Click a file or press **Enter** to open it. The same controls expand or collapse a folder. Press **→** or `l` to expand a folder or move to its first child. Press **←** or `h` to collapse a folder or move to its parent. Press **Esc** to return to the center pane.

The icon beside a name identifies the file type in both the tree and search results. The right edge shows unsaved changes (`●`), Git status (`M`, `A`, `D`, `R`, `?`, or `!` for a conflict), or the active file (`•`). If your terminal uses a Nerd Font, try `NIT_TREE_ICONS=nerd nit .` for language logos.

- **Find a file in the list.** Press `/` and type part of its name or path. Search includes collapsed folders. Click a result or press **Enter** to open it. **Esc** returns to the list. Use **Tab** to search file contents. **F2**, **F3**, and **F5** work here too.
- **Create a file or folder.** Select the folder to put it in, press **Home** for the project folder, or select a file to create an item alongside it. Press `n` for a file or `N` for a folder. Type or paste one name. Press **Enter** to confirm or **Esc** to cancel.
- **Rename an item.** Press `r` and enter the new name. Open files follow a successful rename, including files inside a renamed folder.
- **Refresh the list.** Press `R`. Outside search, `.` shows or hides hidden files and `i` shows or hides ignored files.

## Edit and save

In **Normal** mode, letter keys run commands. In **Insert** mode, they type text. In **Visual** mode, moving the cursor selects text. Press **Esc** to return to Normal mode.

| Task | Keys |
| --- | --- |
| Start typing at or after the cursor | `i` or `a` |
| Open a line below or above | `o` or `O` |
| Start a new line while typing | **Enter** keeps the indentation. **Tab** indents. |
| Save | **Ctrl+S** or `:w`. Typing `jj` quickly in Insert mode saves and returns to Normal mode. |
| Undo | `u` in Normal mode, **Ctrl+Z**, or **Cmd+Z** |
| Redo | `R` in Normal mode, **Ctrl+Y**, **Ctrl+Shift+Z**, or **Cmd+Shift+Z** |

A **●** beside the path marks unsaved edits. Next to the line numbers, `+` marks additions, `~` marks edits, and `▔` marks a deletion above the line. Saving clears these marks. Use `:changes` to [compare the saved file with Git](#review-changes-switch-panes-or-quit).

Reopening a file through another path brings back the same edits. nit refreshes files with no unsaved changes. If another program changes the file while you edit it, nit keeps your edits and refuses to overwrite different contents on disk. Saving preserves supported extra file attributes on macOS and user attributes on Linux.

### Select, copy, and replace text

In **Editor** and **Scratchpad**, use **Ctrl+A** to select all, **Ctrl+C** to copy, **Ctrl+X** to cut, and **Ctrl+V** to paste. The same shortcuts work with **Cmd**. Pasting replaces selected text.

Hold **Ctrl** or **Alt** with **←** or **→** to move by word, or with **Backspace** or **Delete** to erase a word.

1. In Normal mode, press `v` to start a selection.
2. Move the cursor to extend it.
3. Press `y` to copy, `d` to delete, `U` or `u` to change case, or `>` or `<` to increase or decrease indentation.

| In Normal mode | Keys |
| --- | --- |
| Copy the current line | `yy` or `Y` |
| Paste or paste a line above | `p` or `P` |
| Delete at or before the cursor | `x` or `X` |
| Delete the line or delete to its end | `dd` or `D` |
| Replace a word or replace to the end of the line | `cw` or `C`, then type the replacement |
| Replace one character | `r` followed by the new character. Use `s` to delete the character and keep typing. |
| Switch letter case or join the next line | `~` or `J` |

### Read and edit Markdown

Markdown files (`.md` and `.markdown`) open in **Read**. Press **F7** or click **Edit** to change the file. Press **F7** again to read your unsaved changes. Empty files, files larger than 1 MiB, and jumps to a specific source position open in **Edit**.

**Copy text.** Drag across the words you want and release the mouse. nit copies the selection automatically. It joins text that wrapped to fit the pane and leaves out Markdown formatting and code borders. If your system clipboard is unavailable, you can still paste the selection in nit with `p` in Normal mode.

**Follow a link.** Click a web link to open it in your browser. To check the address first, use `n` or `N` to move to the link and look at the bottom of the pane. Press `o` to open it. Dragging across a link copies its label. Reading a file never downloads linked content.

| In Read | Control |
| --- | --- |
| Move the cursor | Click, use the arrow keys, or press `h`, `j`, `k`, `l` |
| Copy a word or a whole line | Double-click or triple-click |
| Extend the selection and copy it | **Shift** with an arrow key or **Shift**+click |
| Copy all displayed text | **Ctrl+A** or **Cmd+A** |
| Copy the selection again | **Ctrl+C**, **Cmd+C**, or `y` |
| Clear the selection | **Esc** |
| Scroll | Mouse wheel |
| Move forward a page | **Space**, **PageDown**, or **Ctrl+D** |
| Move back a page | **PageUp** or **Ctrl+U** |
| Jump to the start or end | **Home** or **End** |
| Visit the previous or next heading | `[` or `]` |
| Visit the next or previous link | `n` or `N` |
| Return after following a link to a heading in this file | **Backspace** |
| Edit at the reading cursor | **Enter** |
| Return to the original editing position | **F7**, **Edit**, or **Esc** with no selection |

If nit can’t match a displayed word to a single place in the source, **Enter** takes you to the start of the line. Read shows up to 50,000 rows, including wrapped lines. Press **Enter** to continue in **Edit** if you reach that limit.

With wrapping on, **Edit** lines up table columns and wraps long cells separately. Colons in the separator row set the alignment. Copying and saving keep the original spacing. Tables inside code blocks or too wide for the pane wrap like ordinary text.

Use `:set nomdstyle` to see the original spacing and `:set mdstyle` to align columns again. These commands last for the session and leave wrapping unchanged. Both `markdown_style` and `soft_wrap` default to `true` under `[editor]`.

### Navigate within a file

In Normal or Visual mode, use the arrows or `h`, `j`, `k`, and `l` to move left, down, up, and right. Type a number first to repeat a movement. For example, `5j` moves down five rows.

Long lines wrap to fit the editor. Vertical movements follow screen rows. Line numbers, jumps, and saved text follow the original file. Use `:set nowrap` to scroll sideways or `:set wrap` to restore wrapping for all files in this session.

| Destination | Keys |
| --- | --- |
| Line start, first nonblank character, or line end | `0`, `^`, or `$`. **Home** and **End** also move within the line. |
| Next word, word end, or previous word | `w`, `e`, or `b`. Use `W`, `E`, or `B` to treat everything between spaces as one word. |
| Previous or next paragraph | `{` or `}` |
| File start, file end, or a line number | `gg`, `G`, or a command such as `:56` for line 56 |
| Matching bracket or definition | `%` or `gd` |
| Top, middle, or bottom visible line | `H`, `M`, or `L` |
| Half a page up or down | **Ctrl+U** or **Ctrl+D** |
| Move the current line to the top, middle, or bottom of the screen | `zt`, `zz`, or `zb` |
| Previous or next location in Normal mode | **Ctrl+O** or **Ctrl+I**. Some terminals send **Tab** for **Ctrl+I**. |

To find text in the file, type `/` followed by the text and press **Enter**. **Esc** cancels. Use `*` or `#` to find the whole word under the cursor forward or backward. Press `n` to repeat the search or `N` to reverse it.

To find a character on this line, press `f` or `F` and the character to search forward or backward. Use `t` or `T` to stop one position short. Press `;` to repeat or `,` to reverse.

In the default theme, functions and methods are gold, types blue, keywords lavender, strings green, and numbers peach. The current line is shaded. Markdown code blocks with a recognized language use that language's colors. Press `S` outside Insert mode to switch code colors on or off.

## Review changes, switch panes, or quit

Run `:changes` to inspect saved changes in Git. Use **↑** and **↓**, `k` and `j`, or a click to select a file or commit. Press `r` to refresh immediately. The pane also refreshes automatically.

### Review uncommitted changes

Two characters beside a file show its Git status. The first describes changes **staged** for the next commit. The second describes edits made since staging.

- `MM` means the file has both staged and unstaged edits.
- `??` means Git does not track the file yet.
- `UU` means both sides changed the file and Git needs you to resolve a conflict.

Press **Enter** to open the selected file. For a practice project, [compare staged and unstaged edits](SMOKE_TEST.md#read-a-staged-and-an-unstaged-change).

### Browse recent commits

When you have no local changes, **Changes** shows up to 24 commits, newest first. Widen the pane to see when each commit landed in your local time.

Leave the first row selected to follow new commits. Open a patch, scroll through it or select an older commit to keep your place. Click **↑ 2 newer** to jump to the latest commit, or press **Home** in the list. The number counts all commits above the one you're reading.

The ahead and behind counts compare your branch with Git's last local record of the branch it tracks.

Press **Enter** or **→** to expand a commit's changes. Press **Esc** or **←** to return. Within a commit, use `,` and `.` for the previous and next file, `<` and `>` to move ten files, or `g` and `G` for the first and last file.

### Ask about a change

1. Press **PageUp** or **PageDown** to scroll. Use `[` and `]` or the arrows beside the change counter to visit each group of changed lines. Use **Alt+←** or **Alt+→** to read long lines.
2. Drag to select text. Dragging past the edge scrolls. nit copies the selection into its own clipboard and the system clipboard when available. Use `y` or **Ctrl+C** to copy again.
3. Click **Follow up** or press `f`. The unsent draft includes the file or commit, the group of changes, and your selection. Pasting a question with **Changes** selected also adds it to the draft.
4. Check the recipient and task in **Agent Chat** before sending. Creating the draft leaves your files and staged changes intact.

### Move between panes

Click a pane, or use **Tab** and **Shift+Tab** where the current input or tab list leaves those keys available.

| Task | Control |
| --- | --- |
| Move left, down, up, or right | **Ctrl+H**, **Ctrl+J**, **Ctrl+K**, or **Ctrl+L** |
| Select Editor, Agent Ops, or Agent Chat | **Ctrl+1**, **Ctrl+2**, or **Ctrl+3** if your terminal supports them |
| Open a [terminal](TERMINAL.md) | **F4** |
| Open help | **F1**, `?` in Normal mode, or `:help` |
| Show or hide debugging information | **Ctrl+B** |

### Close a file or quit

- If you opened a **folder**, `:q` closes the file and returns to another file or the file list. Use `:wq` to save first.
- If you opened a **file**, `:q` quits nit. Use `:wq` to save the active file and check for other unsaved edits.
- **Ctrl+Q** quits the station. When prompted, press **Y** to discard unsaved changes or **N** to stay.

## Verify saved code

1. Run `:verification` to focus **Verification** in the lower right.
2. Click **Verify workspace** or press `v` to check saved files. Saving your own edits leaves the checker idle. Agent work can trigger automatic checks.
3. Press `w` to see which files the latest scan checked or skipped, any warnings, and which conditions nit examined.
4. Select a run with **←** or **→**, or click it on the timeline. Press **Enter** to show or hide the evidence. Scroll with the wheel, arrows, **PageUp**, or **PageDown**.
5. Press `e` to export a record, or `l` or **Home** to follow new results.

See [what the results cover](VERIFICATION.md#choose-what-to-verify).

## Read a built-in reference

1. Run `:skills` to open **NitSkills**. Press `/` to search by title, ID, group, or description. Press **Enter** to keep the results or **Esc** to clear the filter.
2. Choose a guide with **↑** and **↓**, `k` and `j`, a click, or the wheel. A preview appears beside or below the list if space allows.
3. Press **Enter** or click **Open**. Scroll with the wheel, arrows, **PageUp**, or **PageDown**. Press **Esc**, **←**, or **Backspace**, or click **Back**, to return.
4. Press `a` or click **Use skill** to add a reference to your **Agent Chat** draft. Your existing text stays in place. Add your question and press **Enter** when ready.

To read the guide in a shell, run the command shown at the top of the guide.

## Work with agents

### Choose an agent

1. Open **Agent Ops**. Click a tab or press **Tab** to go forward and **Shift+Tab** to go back. In a narrow pane, look for a second row of tabs or click the arrows at the ends of the row.
2. In **Roster**, press **Enter** or **Space** on a provider to expand or collapse it. The heading counts models and workers, including any hidden rows. It also shows activity and errors when the pane has room.
3. Press **Enter** on a model to open its chat. Click **◇** or press **Space** to give that model priority for team work. **◆** marks a priority model. In ASCII mode, these appear as `[ ]` and `[x]`.
4. On a model with options, press `l` to choose a reasoning effort or role, **Space** or **Enter** to apply it, and `h` to return to the model.

Use **↑** and **↓** or `k` and `j` to move between rows. **←** and **→** switch tabs except while typing in **Scratchpad**, where they move the caret. **Scratchpad** follows the editor’s `:set wrap` and `:set nowrap` settings. Press **Ctrl+S** to save your notes.

For a [team of agents](SWARM.md), click a **Template** or **Mission** option in **Roster**. Keys `1` through `3` select lab, parallel and bulk. Keys `4` through `7` select auto, general, research and computational research.

### Address a message

1. In **Agent Chat**, type `@` to list recipients. Running agents appear first, then queued and waiting work. Type part of a model, role, task title, or ID to filter.
2. Use **↑** and **↓** to highlight a result. Click it or press **Tab** or **Enter** to insert it. **Esc** closes the list and keeps your draft.
3. Check the recipient. Choosing a name in a draft such as `Check the deadline @reviewer` moves the address to the front. If a selection disappears, use the arrows to choose again.
4. Press **Enter** to send. Use **Shift+Enter** for a new line. The up and down arrows move through a multiline draft, then through previous messages at either end.

Use `@task` followed by a space to see team tasks, or `@agent` followed by a space to narrow by owner. If one agent owns several tasks, select the specific task.

### Add a reference or look up a command

Type `@file`, `@git`, `@verify`, `@artifact`, `@diagnostic`, `@skill`, or `@mcp`. Narrow the results with a name such as `@file:main.rs`, `@tool:emit`, or `@task:review`. File suggestions come from open files, Git changes, the file list, and recent searches or scans. Choosing an item inserts a visible reference without attaching file contents or running tools.

Type `/` for commands. Use `/tools` to list built-in tools, `/tools emit_signal` to inspect the inputs to that tool, or `/skills formal-verification` to read a guide. These lookups stay on your computer.

### Choose how a message runs

| Start your message with | What happens |
| --- | --- |
| `@single` | Send to the selected model. |
| `@queue` | Wait until the agent finishes its current request. |
| `@new` | Start a fresh conversation. |
| `@all` | Send to several agents. |
| `@swarm` | [Divide work among a team](SWARM.md). |
| `@shadow` | [Compare proposals before one agent acts](SHADOWS.md). |

### Answer a permission request

Before sending your draft, **Ctrl+N** keeps the provider's settings **and sends the draft**. **Esc** keeps it unsent.

If an agent already at work asks for permission, check the folder, task, and action. Press **PageDown** to read more. **Ctrl+Y** approves the request. **Ctrl+N** or **Esc** denies it. **Enter** leaves it open. Press **Tab** if prompted before using **Ctrl+Y** again. [Check what each approval allows](SECURITY.md#choose-access-in-agent-chat).

### Follow up while work continues

Send a correction in the same chat. A **turn** is the work an agent does for one request. The delivery notice tells you whether the correction reached the current turn or will wait for the next one.

- Compatible Codex sessions using `nit --codex-runtime app-server` can accept a correction immediately.
- With `NIT_CLAUDE_POOL=1`, a compatible Claude session can acknowledge and answer the correction. Other connections queue it.
- Use `/followups` to check delivery and `/followups recover ID` to restore a note. Use `/drafts` to find unsent follow-ups saved when nit could not identify a recipient.

For a team, check which task nit selects for a message such as `Review the error handling`. If several tasks fit, click a task above the draft or select it with **↑**, **↓**, and **Enter**. **Esc** returns to editing. You can also use **Alt+←** or **Alt+→** (**Option** on Mac), or type `@task TASK-ID MESSAGE`. Confirm the recipient and press **Enter** to send. See [how to follow up on a change](SWARM.md#follow-up-on-a-change).

### Read updates and replies

- Scroll with **Ctrl+↑** or **Ctrl+↓**. In the center chat, **PageUp** and **PageDown** move by a page. **Ctrl+PageDown** returns to the latest reply.
- Press **Ctrl+O** or click **team updates** to show or hide recent reports. The list fits about a third of the chat pane. Click **Older** or **Newer**, or press **Alt+PageUp** or **Alt+PageDown**, to read the rest. Your draft stays in place.
- During planning you see the planner. Once work begins, the bar counts finished tasks. Only agents with work appear. **●** means running, **○** means queued and **!** means the agent missed a heartbeat. Press **Ctrl+B** to see elapsed time, time since the last heartbeat and time since the last output.
- A public progress message appears under the agent’s name as it arrives. Some agents send only a final answer. Press **Ctrl+O** to read each worker’s last update after it finishes. These updates stay in memory until you close nit.
- In direct chat, the final reply replaces the live text. nit marks live updates it shortens at 16 KiB (16,384 bytes).
- nit counts edits from the agent's file reports. A change on disk could come from another editor.
- Click **Artifacts** beside a reply to read the original. In the **Artifacts** tab, click a prompt’s triangle or press **Enter** on the prompt to hide or show its replies. Item numbers stay the same. **Enter** on a prompt without replies opens its full text. Click a result or press **Enter** on it to read it. Press **Esc** to close the viewer or `q` on a read-only prompt. Press `r` in the list to browse saved runs.

### Stop work or reconnect

| Task | Control |
| --- | --- |
| Cancel current work in Agent Chat | Send `/abort`, press **Esc** twice quickly, or press **Ctrl+C** with empty input. |
| Stop one agent or mission | Send `/abort AGENT-ID`, or press `x` on an active mission in **Missions**. |
| Stop all teams and queued work in the main station | Send `/abort all`. In a [pane grid](MULTIPANE.md), this stops only the current pane's work. |
| Manage Codex in the **MCP** tab | `r` reconnects and keeps saved conversation details. `s` starts the server. `x` stops it and clears those details. |

MCP stands for Model Context Protocol, one way nit communicates with Codex. During an active MCP request, nit asks the server to stop that request. The server may ignore it. Check for file changes before starting overlapping work.

Press **F3** to see [notes shared by agents](SUBSTRATE.md). **Tab** switches tables, the wheel scrolls, and **Esc** closes the view. Use `:signals`, `:claims`, or `:assumptions` to open one table directly.

When [multiway search](MULTIWAY.md) is enabled, **Ctrl+Shift+M** opens the graph of changes being compared.
