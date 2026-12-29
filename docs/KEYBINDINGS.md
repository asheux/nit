# Editor and station controls

Run `nit .` to open Agent Chat with NITTree on the left. Click a file to open it in the center and move keyboard focus to its source. Click **Agent Chat** or press **F6** to return to your draft. Launching `nit path/to/file` opens that file directly in Editor. In the editor, press **i** to type, **Esc** to return to Normal mode, and **Ctrl+S** to save. Press **F1** for help. Letter case matters in the tables below. A sequence such as `gg` means two lowercase keypresses.

The thin blue-gray outline marks the focused pane. The bottom bar also names it after **FOCUS**.

## Find and open a file

| Task | Control |
|---|---|
| Browse the file tree (NITTree) | `Ctrl+T` or `:tree` focuses NITTree. Click a file to open it or a directory to expand it. With the keyboard, move with Up/Down or `k`/`j` and press Enter. Esc brings you back to the center pane. |
| Find a file inside NITTREE | Press `/` and type part of its name or path. Search includes collapsed folders. Use ↑/↓ to choose, Enter or a click to open, Esc to return to the tree, and Tab for content search. F2 toggles hidden files, F3 toggles ignored files and F5 refreshes the search index. |
| Create a file or directory | Press `Home` to select the workspace root, select a directory to create inside it, or select a file to create alongside it. Press `n` for a file or `N` for a directory. Type or paste a single name and press `Enter` to confirm or `Esc` to cancel. |
| Rename or refresh in the tree | `r` renames the selected entry. Open files follow a successful rename, including files inside a renamed directory. `R` refreshes the tree. Use `.` for hidden files and `i` for ignored files. |
| Find by name | `Ctrl+P` or `:find`. Type part of the filename. |
| Find text across files | `Ctrl+F` or `:grep`. Type the text to find. Open a result with `Enter` to visit its location. |
| Open a known path | In Normal mode, type `:e path/to/file` and press `Enter`. Relative paths start at the workspace directory. |
| Go back to a location | `Ctrl+O` jumps back and `Ctrl+I` jumps forward in Normal mode when the terminal distinguishes it from Tab. |

In the search popup, `Tab` switches between filenames and contents. Up/Down or `Ctrl+K`/`Ctrl+J` selects a result. `PageUp`/`PageDown` moves by a page and `Home`/`End` jumps to the ends. Click to select, press `Enter` to open, or `Esc` to close.

| Search options | Control |
|---|---|
| Scroll the preview | `Ctrl+U`/`Ctrl+D` by a page, `Ctrl+Y`/`Ctrl+E` up/down by one line, or wheel over the preview. |
| Change the query | `Backspace` deletes a character, `Ctrl+Backspace` a word. |
| Include hidden or ignored files | `F2` or `Ctrl+.` toggles hidden files. `F3` or `Ctrl+G` toggles ignored files. |
| Refresh results | `F5` or `Ctrl+R`. |

## Edit and save

The center pane shows the open file's path. A `●` beside it means the buffer has unsaved edits. The gutter marks additions with `+`, modifications with `~`, and a deletion above a line with `▔`. Saving clears the dot and resets the gutter. Use `:changes` to review the saved patch against Git.

Long lines wrap to fit the editor by default. The arrow keys and `j`/`k` move through screen rows. Line numbers, jumps to a specific line and saved text still follow the original file. In Normal mode, use `:set nowrap` for horizontal scrolling or `:set wrap` to restore wrapping. The setting applies to all files for this session.

Reopening an existing path, including through a directory alias, reuses its buffer. nit refreshes clean buffers when you return to them. If another program changes a file while you have unsaved edits, nit keeps those edits and refuses to overwrite different contents on disk. Atomic saves preserve supported extended attributes on macOS and user attributes on Linux.

When reading unfamiliar code in the default theme, look for gold function and method names, blue types, lavender keywords, green strings and peach numbers. The current line has a shaded background. A Markdown code fence with a recognized language tag uses that language’s colors.

| Task | Keys |
|---|---|
| Start typing | From Normal mode, `i` inserts at the cursor, `a` appends, and `o`/`O` opens a line below/above. `Enter` keeps indentation and `Tab` indents while typing. |
| Save | `Ctrl+S` or `:w`. Typing `jj` quickly in Insert mode saves and returns to Normal mode. |
| Select, copy, cut, paste | `Ctrl+A/C/X/V` or `Cmd+A/C/X/V` in the editor or Scratchpad. Pasting replaces a selection. |
| Edit by word | Hold Ctrl or Alt with Left/Right to move, or with Backspace/Delete to erase a word. |
| Select a range | `v` enters Visual mode. Move to extend the selection, then `y` to copy, `d` to delete, `U`/`u` to change case, or `>`/`<` to indent/dedent. |
| Copy or paste whole lines | In Normal mode, `yy` or `Y` copies the line. `p` pastes, `P` pastes a line above. |
| Delete or change | `x`/`X` deletes at/before the cursor, `dd` deletes a line, `D` deletes to line end. `cw` changes a word, `C` changes to line end, and `s` replaces the current character in Insert mode. |
| Make a small correction | `r` followed by a character replaces one character. `~` toggles case, and `J` joins the following line. |
| Undo and redo | `u` / `R` in Normal mode. `Ctrl+Z` or `Cmd+Z` also undoes. Add Shift to redo, or use `Ctrl+Y`. |
| Toggle syntax colours | `S` in the focused editor outside Insert mode. |

### Read and edit Markdown

Files ending in `.md` or `.markdown` open in **Edit**. A small popup shows the reading shortcut without interrupting typing. Switch views with `F7` or the **Edit** and **Read** tabs in the editor header.

With soft wrapping on, **Edit** aligns table columns and wraps long cells independently. Colons in the separator row control alignment. Copying and saving preserve the original spacing. Tables inside code fences and tables too wide for the pane use ordinary wrapping.

In Normal mode, use `:set nomdstyle` to see the source spacing or `:set mdstyle` to restore alignment for this session. Neither command changes wrapping. The `[editor]` settings `markdown_style` and `soft_wrap` both default to `true`.

**Read** works with buffers up to 1 MiB and includes unsaved changes. It renders headings, lists, task checkboxes, quotes, emphasis, links, fenced code and tables locally. It never fetches linked content.

| Task in Read | Control |
|---|---|
| Scroll down or up | `j` / `k`, ↓ / ↑ or the mouse wheel. |
| Page down or up | `Space` or `PageDown` to advance, `PageUp` to go back. |
| Jump to the start or end | `Home` / `End`. |
| Visit the previous or next heading | `[` / `]`. |
| Edit here | `Enter` jumps to the chosen heading or, after scrolling, the top of the page. |
| Return to the original cursor | `Esc` or `F7`. |

### Navigate within a file

Use the arrows or `h j k l` to move left, down, up, and right in Normal or Visual mode. Prefix a motion with a count, for example `5j`.

| Destination | Keys |
|---|---|
| Line start, first nonblank, line end | `0`, `^`, `$`. `Home` and `End` also move within the line. |
| Word start, word end, previous word | `w`, `e`, `b`. Uppercase `W E B` uses whitespace boundaries. |
| Previous or next paragraph boundary | `{` / `}`. |
| File start, file end, numbered line | `gg`, `G`, or `:56` to visit line 56. |
| Matching bracket or symbol definition | `%` for the bracket, `gd` to look up a definition. |
| Top, middle, or bottom visible line | `H`, `M`, `L`. `Ctrl+U`/`Ctrl+D` scrolls half a page and moves the cursor. |
| Place the cursor line at top, centre, bottom | `zt`, `zz`, `zb`. |
| A character on this line | `f`/`F` then the character searches forward/back. `t`/`T` stops just before/after it. `;` repeats and `,` reverses. |
| Text in this buffer | Type `/` and the search term, then `Enter`. `Esc` cancels. `*`/`#` searches forward/back for the whole word at the cursor. `n` repeats the search and `N` reverses it. |

## Review changes, switch panes, or quit

Run `:changes` to focus Git review. With a clean working tree, the pane shows up to 24 recent commits. The ahead and behind counts compare your branch with its locally recorded upstream. Use ↑/↓, `j`/`k` or a click to select a recent commit and preview its patch. Press Enter or → to expand the patch, PageUp/PageDown to scroll and Esc or ← to return to the list.

Use `[` and `]` or the arrows around the hunk counter to move between changes. The filename stays visible as the patch scrolls. In commit history, `,` and `.` go to the previous and next file, `<` and `>` jump ten files, and `g` and `G` go to the first and last file. Use Alt+←/→ to pan long lines.

When the working tree has changes, each file row shows two Git status characters. The first describes the staged copy, the second the working copy. `MM` means a file has both staged and unstaged edits, `??` marks an untracked file, and `UU` marks a conflict where both sides modified the file. Select with `j`/`k`, Up/Down, or a click. Use `PageUp`/`PageDown` to read the patch and `Enter` to open the selected path. The pane refreshes automatically. Press `r` to refresh immediately.

Drag across a patch to select its text. Selection copies to the yank register and available system clipboard. Press `y` or Ctrl+C to copy again. Alt+←/→ pans long lines, and dragging past the edge scrolls the patch. Choose **f Follow up** or press `f` to open an unsent Agent Chat draft with the selected file or commit, hunk, and excerpt. Pasting into focused Changes adds the pasted question to that draft. The source file and Git index stay unchanged. In an active swarm, check the task shown in the composer before sending.

| Task | Control |
|---|---|
| Move focus | Click a pane or cycle with `Tab` / `Shift+Tab` outside a local input or tab selector. Directional shortcuts are `Ctrl+H/J/K/L`. `Ctrl+1/2/3` selects Editor, Agent Ops, or Agent Chat on terminals that deliver those chords. |
| Open a shell | `F4` opens the terminal popup. See [Terminal](TERMINAL.md) for toggling a pane, copying, and scrollback. |
| View help or diagnostics | `F1`, `?` in Normal mode, or `:help` for shortcuts. `Ctrl+B` toggles debug information. |
| Close a file | After a directory launch, `:q` closes the current file, then returns to another open file or the tree. `:wq` saves first. |
| Quit the station | `Ctrl+Q`, or `:q` after a file launch. Confirm with `Y` to discard unsaved changes or `N` to stay. `:wq` saves the active file and checks for other unsaved buffers. |

## Verify saved code

**Verification** opens in the lower-right pane. Use `:verification` to return. Click **Verify workspace** or press `v` with this pane focused to scan saved workspace files. Only agent work triggers automatic checks. Press `w` to inspect the latest agent or workspace scan, parser warnings, skipped files and modeled conditions. Select a run with Left/Right or click its timeline mark. Enter toggles its evidence. Scroll with the wheel, arrows or PageUp/PageDown, press `e` to export a record and `l` or Home to follow live results. [What the results cover](VERIFICATION.md#choose-what-to-verify)

## Read a built-in reference

Use `:skills` to open the **NitSkills** catalog. Choose a reference with Up/Down, `k`/`j`, a click, or the wheel over the list. Press `/` to filter by title, skill ID, group, or description. `Enter` keeps the results, and `Esc` clears the filter. The selected preview appears beside or below the list when space permits. Press `Enter` or click **Open** to read it in the full pane. Scroll the document with the wheel or, in the full reader, the arrows and `PageUp`/`PageDown`. Press `Esc`, Left, or Backspace, or click **Back**, to return to the catalog. Click **Use skill** or press `a` to add a reference to your Agent Chat draft. nit focuses the draft and preserves your text. Add your question and press Enter when you want to send it. The command at the top of each document prints the playbook in your shell.

## Work with agents

In **Agent Ops**, use Left/Right to change tabs and Up/Down or `k`/`j` to select a row. The Codex group starts expanded on a standard launch so you can select a model immediately. In **Roster**, expand a model with `l`, collapse with `h`, and choose a reasoning effort or role with `Space` or `Enter`. On a model row, `Space` toggles priority. Keys `1–3` select the lab, parallel, and bulk swarm templates. Keys `4–7` select auto, general, research, and computational research. Press `Enter` on a model to focus its chat.

- **Address someone.** Type `@` to see who’s working in this chat. Running agents come first, followed by queued and waiting work. Type part of a model, role, task title or ID to filter. Use ↑/↓ to browse, then click a row or press `Tab` or `Enter` to insert it. Check the destination and press `Enter` again to send. `Esc` closes the list and keeps your text. In a plain draft like `Check the deadline @reviewer`, choosing a recipient moves the address to the front. Use `@task ` to see tasks in the current team, or `@agent ` to narrow by owner. If an agent owns several tasks, choose the specific task. If your selection disappears, use ↑/↓ to choose again.
- **Add context.** Try `@file`, `@git`, `@verify`, `@artifact`, `@diagnostic`, `@skill` or `@mcp`. Narrow by source with `@file:main.rs`, `@tool:emit` or `@task:review`. Context items insert visible references. File suggestions come from open buffers, changes, the tree and recent searches or scans. nit does not attach file contents or run tools when you choose a suggestion.
- **Explore locally.** Type `/` for commands. `/tools` lists the built-in MCP tools. Try `/tools emit_signal` to inspect its arguments or `/skills formal-verification` to read the guide. These lookups work without sending a prompt to a model.
- **Send and revisit prompts.** `Enter` sends and `Shift+Enter` starts another line. Up/Down moves through multiline input, then through prompt history at its ends. `Ctrl+Up`/`Ctrl+Down` scrolls the conversation. While an agent is busy, the receipt shows whether it accepted your message on the current turn or queued it.
- **Answer an approval request.** With Auto off, a supported agent can pause to request access. Check the agent, folder and action. Use `PgDn` to read a long request, then click **Allow once** or press `Ctrl+Y`. **Allow for turn** covers the listed permissions until the current Codex turn ends. Click **Deny**, press `Ctrl+N` or use `Esc` to refuse. Enter leaves the request open. If your terminal cannot report key releases, press `Tab` when prompted before using `Ctrl+Y` again. [Permission settings](SECURITY.md#choose-access-in-agent-chat)
- **Follow up while an agent works.** Press Enter to send a correction to the selected conversation. With `nit --codex-runtime app-server`, a compatible Codex session can accept it on the running turn. With `NIT_CLAUDE_POOL=1`, a compatible pooled Claude session acknowledges receipt and returns an answer for that message. Other connections queue it for the next turn. Type `@queue MESSAGE` to choose the next turn yourself. Use `/followups` to check delivery and `/followups recover ID` to restore a note to the composer.
- **Follow up with a team.** Write a normal message like `Use C17` for a single writer or `Review the error handling` for the reviewer. nit shows which task gets it. If the choice is unclear, click a task above the draft or use ↑/↓ and Enter to select it. Check the recipient, then press Enter to send. Esc returns to editing. You can also use Alt+Left or Alt+Right (Option on Mac), or type `@task TASK-ID MESSAGE`. Use `/followups` for delivery receipts and `/drafts` for unsent follow-ups saved after a routing error. [Following up on a change](SWARM.md#follow-up-on-a-change)
- **Choose how a prompt runs.** `@single <prompt>` sends this message to the selected model. `@queue <prompt>` requests the next turn, `@new <prompt>` starts a fresh conversation, and `@all <prompt>` sends to several agents. For delegated tasks and review, see [Swarm](SWARM.md) and [Shadow](SHADOWS.md).
- **Read a reply.** Each active agent’s latest public update wraps beneath its name. Scroll through longer updates with the rest of the chat. Messages over 16 KiB carry a cutoff notice. The update disappears when the turn ends. A heartbeat means the runner is responding. A disk change may come from another editor. The agent's edit count comes from separate file reports. In the center chat pane, use `PageUp` and `PageDown` to read a page at a time. `Ctrl+PageDown` jumps to the latest reply. Click **team updates** to show or hide a group. `Ctrl+O` toggles the last visible group.
- **Inspect the original.** Click **Artifacts** beside the reply. In the **Artifacts** tab, click or press `Enter` to open a result. Scroll with Up/Down or `j`/`k`. Close with `Esc` or `q`.
- **Cancel work.** In Agent Chat, `/abort`, two quick presses of `Esc`, or `Ctrl+C` with empty input cancels current work. `/abort AGENT-ID` targets one agent. In the standard station, `/abort all` cancels all running swarms and queued work. The **Missions** tab also accepts `x` on an active mission. For an active Codex MCP call, nit sends a stop request for that call. The server can ignore it. Check for workspace changes before starting conflicting work.
- **Reconnect Codex.** In the **MCP** tab, `r` reconnects while retaining saved thread context, `s` starts the server, and `x` stops it and clears that context.

Press `F3` to inspect signals, file claims, and assumptions. Use `Tab` to switch tables, the wheel to scroll, and `Esc` to close. The commands `:signals`, `:claims`, and `:assumptions` open specific tables. See [Coordination records](SUBSTRATE.md).

For separate conversations in a grid, use [Multipane](MULTIPANE.md). For an enabled multiway search, `Ctrl+Shift+M` opens its graph. See [Multiway search](MULTIWAY.md).
