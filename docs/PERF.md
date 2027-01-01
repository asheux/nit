# Editor speed and agent response times

If scrolling feels slow over a remote connection, try lowering the number of times nit redraws the screen each second. The default limit is 60. To try 30 for one session, run this in a macOS or Linux shell.

```sh
NIT_TUI_FPS=30 nit .
```

Compare scrolling and CPU use with the same file and terminal size. See [environment settings](ENVIRONMENT.md) for PowerShell instructions and other options.

## Typing and scrolling

nit compares the screen with the last frame. On ANSI terminals it sends just the changed cells and skips output entirely if the cells and cursor are unchanged. A cursor move still reaches the terminal when the text stays the same. Long runs of plain spaces use [Erase Character](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html) on supported terminals. Multiplexers and unrecognized terminals get literal spaces.

Quiet chat and shell panes refresh background readings every quarter second. Input, new shell output and live work can request earlier frames. In development builds Cargo optimizes Ratatui's screen comparison and buffer resets while keeping nit's own code unoptimized for debugging.

## Project search

**Files** and **Content** share the project file list. When you change the query, nit cancels outdated work and checks for changed files before reusing text. **F5** rebuilds the list and clears saved previews. The content search cache holds up to 16 MiB of text or 8,192 files and is released when you leave content search.

To time search on macOS or Linux, run these commands from the repository root.

```sh
cargo build --release --locked -p nit
python3 -B crates/nit/tests/terminal_search.py target/release/nit --samples 30
```

The test creates 1,000 small files in a temporary Git project. It alternates between two queries in a 176×54 pseudoterminal and checks for text that appears only in the expected preview. The median and 95th percentile measure the time from a keystroke to receipt of the complete frame after warmup. Initial indexing and the terminal emulator’s display time are excluded. Omit `--samples` to run just the correctness checks.

## Resizing the window

The editor and Multipane keep the last complete screen visible while preparing the next one. On Windows, macOS and Linux, nit checks the dimensions again before sending a frame. If the window changed during drawing, nit prepares a fresh frame at the next opportunity. A window reporting zero rows or columns receives no new image until it has space again.

Two details matter when resizing quickly.

- [Crossterm can report a batch of resizes](https://docs.rs/crossterm/0.27.0/crossterm/event/enum.Event.html#variant.Resize). A window can shrink and return to its original size between frames. The terminal may have discarded cells in the meantime. Like [tmux](https://github.com/tmux/tmux/blob/master/server-client.c#L2469-L2505), nit treats this as a reason to repaint the whole screen.
- [Ratatui clears the screen during resize](https://github.com/ratatui/ratatui/blob/v0.26.3/src/terminal/terminal.rs#L200-L234). On ANSI terminals, nit buffers that clear together with the replacement text, borders and cursor, then sends them in a synchronized update. [Helix](https://github.com/helix-editor/helix/blob/master/helix-tui/src/terminal.rs#L249-L257) also defers the clear, and [Neovim](https://github.com/neovim/neovim/blob/master/src/nvim/tui/tui.c#L2641-L2665) synchronizes output. Legacy Windows consoles keep their native drawing order.

The terminal still controls when pixels appear. For example, [iTerm2 can reflow the alternate screen](https://github.com/gnachman/iTerm2/blob/v3.6.10/sources/VT100ScreenMutableState%2BResizing.m#L1226-L1245) before nit learns the new dimensions. You may briefly see the old layout during a drag.

To check both layouts on macOS or Linux, build with `cargo build --locked -p nit` and run `python3 crates/nit/tests/terminal_resize.py target/debug/nit`. The test checks recovery after a rapid shrink and restore, then verifies that nit exits when the pseudoterminal closes. A zero-size window stays open. On Unix, nit checks for a terminal hangup even when the host sends no signal.

To measure your machine, add `--samples 100`. The test alternates between 142×44 and 220×72, then reports the median and 95th percentile from the resize request to receipt of the complete frame. It excludes the terminal emulator's display time. To measure a release build, use `cargo build --release --locked -p nit` and pass `target/release/nit` to the same test.

## Earlier measurements

The results below come from earlier versions of nit on specific machines. Your results will depend on your computer, terminal, files, and tasks.

## How quickly does an edit appear?

The typical wait for a typed character fell from 23.6 milliseconds to 13.2 milliseconds. The table reports the median, the middle of the measured times.

| Measurement | Earlier version `69657d0` | Later version `ab9ab11` |
| --- | ---: | ---: |
| One key to visible edit, median | 23.6 ms | 13.2 ms |
| Three keys to visible edit, median | 39.4 ms | 13.2 ms |
| Idle editor, share of one CPU core | 8.2% | 1.8% |
| Eight idle local chat panes, share of one CPU core | 14.7% | 0.3% |

### Repeat the comparison

Both versions used Rust debug builds on the same Apple M4 Max with 36 GiB of memory, macOS 26.5.2, and tmux 3.6a. We used tmux to send keystrokes and capture the text on screen. The times include that extra work.

1. Open each version in its own tmux session, 160 columns wide and 48 rows tall. Use the same file in each. The original test used a UTF-8 file tracked in Git with 68,011 bytes and 2,001 nonempty lines.
2. Wait at least 22 seconds after startup. Send one key and time how long it takes for a screen capture to show the edit.
3. Repeat 12 times and take the median. Repeat with three keys at a time. Save the file and check that the text matches what you typed.
4. To measure idle CPU use, leave the editor alone for eight seconds. Divide the CPU time the process used by the elapsed time and multiply by 100. A value of 100% means one fully busy core.
5. For the eight chat panes, wait 35 seconds after startup, then measure idle CPU use over six seconds.

## How quickly do syntax colors appear?

nit loads a language’s coloring rules when you first open a file in that language. We measured two delays separately. The first is how long it takes to choose the colors. The second is how long you wait to see them.

### Choosing the colors

| Text to color | Load all rules at startup | Load rules when needed |
| --- | ---: | ---: |
| Whole Rust file | 588.6 ms | 7.2 ms |
| Visible lines | 580.4 ms | 4.6 ms |

These are median times from release builds on Apple silicon. We used `crates/nit-core/src/buffer/cursor_motion.rs` at Git revision `7715252` (584 lines, 19,149 bytes) with and without the change in `67b982e`.

We ran each setup once to warm it up, then alternated between setups with nine fresh processes per setup. Timing began after nit read the file and ended when it assigned a color to a visible keyword. This excludes terminal startup, reading the file, and drawing the screen.

### Showing the colors

Even when nit had chosen the colors, it sometimes waited for the next screen refresh. We measured the time from a keystroke to the first tmux capture showing the expected color.

| Action | Earlier median | Median with immediate redraw |
| --- | ---: | ---: |
| Open a file with `:e` | 266 ms | 25 ms |
| Open a file from the file tree | 275 ms | 40 ms |
| Type a character | 264 ms | 77 ms |

Each release build ran in 20 fresh sessions on the same Mac with local agents. We split the sessions evenly between small Rust and Python files and the two ways of opening them.

For a generated 12.9 MB Rust file, the first screen took about 1.46 seconds to show colors in one run. When nit colored the first few lines and handled the rest in the background, the same screen took 54, 54, and 55 ms in three runs. This test covered only the top of the file.

## How much text does nit add to direct chat?

We sent a 41-byte message without extra context through both chat paths using stand-ins for the providers. At `d2dd879`, the request was 577 bytes for Codex and 442 for Claude. Both now receive the original 41 bytes. The old Codex hint included a local directory path, so its length varied. These sizes measure text before the provider processes it.

Selected guides and [local file hints](INTAKE.md) can add context. nit leaves the provider’s own system instructions in place.

## How much text do agent guides save?

nit sends the instructions an agent needs for the task and lets it read [built-in guides](KEYBINDINGS.md#read-a-built-in-reference) as needed. The editor calls these guides **NitSkills**.

Models count text in small pieces called *tokens*. We counted the tokens in four sample requests before and after the first six guides were introduced.

| Request | Earlier version `69657d0` | With guides `3b82579` |
| --- | ---: | ---: |
| Answer a single request | 210 | 117 |
| Propose a solution | 3,249 | 1,349 |
| Compare proposals | 3,527 | 1,605 |
| Combine the work | 4,637 | 1,787 |
| **Total** | **11,623** | **4,858** |

The sample used **58.2% fewer input tokens**. We used the `o200k_base` counting method and included the note that tells Codex where to find the guides.

At revision `5c97c1c`, listing 16 guides with `nit skills` took 247 tokens. Reading one guide took 188 to 520 tokens, with a median of 266. Attaching a guide to a chat adds a reference so the agent can decide whether to read it.

To compare costs, use the same model, task, and required checks. Compare the usage your provider reports for completed work. The number of agents, tool descriptions, replies, later guide reads, and reuse of earlier requests all affect the bill.

## How long after an agent finishes does nit respond?

These tests start when the provider reports a result. They exclude the time the model spends answering.

### Claude Code

A tool can leave a background program running after Claude replies. In a macOS test, that program kept the output stream open for another 1.5 seconds. We timed how long it took for the next task to receive its instructions.

| Test | Delay |
| --- | ---: |
| Wait for the background program to close the stream | 1,549 ms |
| Read the final reply as soon as it arrives, three runs | 59–61 ms |
| No background program, two runs | 58–60 ms |

The test started a fresh copy of Claude. Times include starting the test program and sending the task. nit reads the result, session ID, and usage counts as they arrive. It records errors and cancellations separately. This was already how nit handled a running copy of Claude.

### Codex

With `codex exec`, nit can display a complete reply as soon as Codex reports success for the matching session. In a macOS test with GPT-6.2-Astra, the delay between that report and the visible reply fell from 2.26–3.35 seconds to 34–81 ms across three requests per version.

In the later test, each Codex process started within 27 ms of pressing **Enter**. Both follow-up replies remembered a value from the first request. The time Codex took to answer varied between runs.
