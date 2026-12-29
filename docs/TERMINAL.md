# Run a shell inside nit

Press `F4` to open a terminal inside nit. Its shell, the program that runs your commands, keeps working while the terminal is hidden.

1. In a Git project, press `F4` and run `git status --short`.
2. Press `F4` again to return to your work.
3. Press `F4` to reopen the same shell. Its output and working directory are still there.

## Choose where to run a command

| Where | Open the shell | Return to your work |
| --- | --- | --- |
| Over the editor or the entire grid | `F4` or `Ctrl+Shift+T` | Press the same shortcut again. |
| In place of Agent Chat | `Ctrl+\` | Click **Agent Chat** or press `Ctrl+\`. |
| In one section of a [grid](MULTIPANE.md) | Click **TERM** or press `Ctrl+\`. | Click **NIT** or press `Ctrl+\`. |

Some terminals send `Ctrl+4` for `Ctrl+\`. Both work. You can also hide the popup by pressing `Esc` twice within half a second. The program in the shell receives both presses. Use `F4` to avoid sending it a key.

Click inside a terminal to type in it. Type `exit` at the shell prompt to end that session. Quitting nit ends all its embedded shells.

## Copy output and paste commands

- Scroll the mouse wheel over a terminal to read up to 10,000 lines of history. Typing returns you to live output.
- Drag across output with the left mouse button. Release to copy to the system clipboard. Press `Ctrl+Shift+C` to copy the selection again. Plain `Ctrl+C` goes to the running program.
- Use your terminal's paste shortcut, such as `Cmd+V` on macOS. You can also use `Ctrl+Shift+V` if your terminal passes it to nit. Programs that enable **bracketed paste** receive the text as one block of pasted input.

## Which shell runs?

On macOS and Linux, nit uses `$SHELL` or falls back to `/bin/sh`. On Windows, it uses `%COMSPEC%` or falls back to `cmd.exe`. Commands run with [your account's permissions](SECURITY.md).

In the editor, a new shell starts in your project folder. In a grid, each pane has its own shell in that pane's folder.

The grid shares one `F4` popup. Its shell starts in the active pane's folder. Switching panes leaves that shell in its current folder.
