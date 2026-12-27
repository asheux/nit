# Editor performance and prompt size

Use these measurements to decide what to test on your own terminal and with your own agent workload.

## How quickly does an edit appear?

| Measurement | Earlier build | Revised build |
| --- | ---: | ---: |
| One key to visible edit, median | 23.6 ms | 13.2 ms |
| Three keys to visible edit, median | 39.4 ms | 13.2 ms |
| Idle editor, percent of one CPU core | 8.2% | 1.8% |
| Eight idle local chat panes, percent of one CPU core | 14.7% | 0.3% |

**Test conditions.** The two Git revisions were `69657d0` and `ab9ab11`. Both were Rust debug builds on the same Apple M4 Max with 36 GiB RAM, macOS 26.5.2 and tmux 3.6a. Each ran in a separate 160×48 session. The editor opened a tracked UTF-8 file of 68,011 bytes with 2,001 nonempty lines.

**How to repeat the comparison.** Allow startup to settle for at least 22 seconds. Send a key through tmux and measure elapsed time until a pane capture contains the expected edit. Repeat 12 times, use the median, and verify saved file contents. Repeat with three-character bursts. For idle CPU, divide the increase in process CPU time by elapsed wall time over eight seconds for the editor or six seconds for multipane, after 35 seconds of multipane warm-up. One fully occupied core corresponds to 100%.

These are local observations. The latency includes tmux input and capture overhead. Terminal size, workload, build profile and hardware matter. On a slow remote terminal, try `NIT_TUI_FPS=30 nit .` and compare scrolling and idle CPU at the same dimensions. The default frame cap is 60 frames per second. [Configuration](ENVIRONMENT.md)

## How quickly does the first file get syntax colors?

nit loads the highlighting rules for a language when you first open it. In a release-build comparison on Apple silicon, the first highlighted Rust snapshot took a median of **7.2 ms** for the whole file and **4.6 ms** for the visible region. Loading the language rules together at startup had taken **588.6 ms** and **580.4 ms** on the same file.

The sample was `crates/nit-core/src/buffer/cursor_motion.rs` at `7715252` (584 lines, 19,149 bytes). The comparison used that revision with and without the change in `67b982e`. After one warm-up per build and mode, nine fresh processes per condition ran in alternating order. Timing started after the file was read, as the syntax manager was created, and ended when a snapshot contained a keyword on a visible line. Terminal startup, file reads and drawing the frame take additional time.

### When do the colors actually appear in the terminal?

On small Rust and Python files, the editor could have the colors ready and still wait for its next idle redraw. The following release-build measurements start at the keystroke and end at the first tmux capture with the expected token color. Each build ran in 20 fresh local-agent sessions on the same Mac, split evenly between the two languages and two ways of opening a file.

| Action | Before immediate redraw | With immediate redraw |
| --- | ---: | ---: |
| Open with `:e`, median | 266 ms | 25 ms |
| Open from NITTree, median | 275 ms | 40 ms |
| Type a character and see its syntax color, median | 264 ms | 77 ms |

On a generated 12.9 MB Rust file, an in-editor open also had to wait for the whole file to parse. With immediate redraw alone, the first screen took about 1.46 seconds to show colors in one run. After adding a preview of the opening lines, that same screen showed colors in 54, 54 and 55 ms across three opens. The full parse continues in the background. This measurement covers opening at the top of the file.

## How much text does nit add to direct chat?

nit leaves provider system prompts alone. A plain chat request reaches the runner with the original text. Optional source context and explicit skill references can still add information to a request.

We sent a 41-byte request through both dispatch paths with in-memory runners and no source context. At `d2dd879`, Codex received 577 bytes and Claude received 442 bytes. Both now receive 41 bytes. The difference includes a 401-byte coding preamble on both paths and a 135-byte skill lookup hint on Codex. Claude also previously received 134 bytes of system text at worker startup. The hint lengths depend on the local skill directory path, which was 84 bytes in this fixture. These figures measure text size before provider framing and tokenization.

## How much text do NitSkills save?

We counted four representative prompt bodies from the initial six-playbook rollout at `3b82579` against the earlier implementation at `69657d0`, using the `o200k_base` tokenizer. Those historical NitSkills counts include the Codex hint pointing to the local skills directory. The catalog now includes 17 playbooks.

| Prompt | Earlier input tokens | With NitSkills |
| --- | ---: | ---: |
| Plain turn | 210 | 117 |
| Swarm proposer | 3,249 | 1,349 |
| Swarm judge | 3,527 | 1,605 |
| Swarm integrator | 4,637 | 1,787 |

One of each totals 11,623 and 4,858 estimated input tokens respectively, a 58.2% reduction in this sample. A real mission can have different numbers of each role. Provider framing, tool definitions, replies, later skill reads and provider caching affect usage and billing. For a cost comparison, keep the model, task and verification requirements fixed and compare provider-reported usage across completed runs. [How to use NitSkills](KEYBINDINGS.md#read-a-built-in-reference)

For the 16-playbook catalog at `5c97c1c`, the `nit skills` listing is 247 tokens with the same tokenizer. A single playbook ranges from 188 to 520 tokens, with a median of 266. These counts cover the listing or the Markdown body an agent chooses to read. Attaching a skill in chat inserts a reference, so the agent can decide whether to fetch the full text.

## Agent reply latency

A background process launched by a tool can keep the CLI’s output handles open after the provider finishes its reply. In a macOS release-build terminal fixture, a cold Claude worker emitted its final result while a child kept those handles open for another 1.5 seconds. The next task received its prompt **59–61 ms** after the result across three runs, compared with 1,549 ms before the fix. Without the extra child, the same fixture took 58–60 ms across two runs. These measurements include station dispatch and fixture process startup. They exclude model generation and network time.

nit reads the Claude result, reported session ID and available token usage from the provider’s stream. Provider errors and operator cancellations remain distinct from successful replies. These changes apply to cold CLI turns; pooled Claude workers already read their results directly from the stream.

For Codex exec, nit can show a final reply as soon as the CLI emits a successful terminal event with a complete message and matching session identity. In a macOS terminal test with GPT-6.2-Astra, the gap between that event and the visible result was 2.26–3.35 seconds across three turns before the change and 34–81 ms across three turns afterward. In the latter run, each CLI launched within 27 ms of Enter and both follow-ups recalled a value from the first turn. Provider response times varied between runs.
