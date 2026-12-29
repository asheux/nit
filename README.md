# nit

[![Latest release](https://img.shields.io/github/v/release/asheux/nit?label=release&color=00b9ce)](https://github.com/asheux/nit/releases/latest)
[![CI](https://github.com/asheux/nit/actions/workflows/ci.yml/badge.svg?event=pull_request)](https://github.com/asheux/nit/actions/workflows/ci.yml)
[![MIT license](https://img.shields.io/github/license/asheux/nit?color=00b9ce)](LICENSE)

nit is a terminal editor with formal verification for coding agents. Work on your own or with Codex and Claude. State a rule your code must satisfy, inspect a failing input and check the fix locally.

[nit.tools](https://nit.tools/) · [Verification](https://nit.tools/#features) · [Guides](docs/README.md) · [Keyboard shortcuts](docs/KEYBINDINGS.md)

## Try formal verification

Use v0.2.24 or later, or a [source build](docs/REPO_HEALTH.md#build-the-editor-you-will-test), for verification. No agent account is required.

- [Check a buffer reservation](docs/VERIFICATION.md#try-a-failing-implementation-first). Run the same assertion against a broken C function and its fix. CBMC checks C and C++. Kani checks Rust.
- [Check an order model](docs/PORTABLE_VERIFICATION.md#one-specification-for-multiple-implementations). Compare recorded behavior against a state model and see where a duplicate shipment occurs.
- [Require a proof before a swarm finishes](docs/VERIFICATION.md#put-a-proof-on-a-swarm). nit checks the selected files locally and can send a counterexample back for repair.

A proof covers the named property under its assumptions and bounds. The verification pane reports source scans separately.

## Install

| Install with | Command |
| --- | --- |
| Homebrew | `brew install asheux/tap/nit` |
| Shell on macOS, Linux or WSL | `curl -fsSL https://download.nit.tools/install.sh \| bash` |
| Windows PowerShell | `irm https://download.nit.tools/install.ps1 \| iex` |

### Supported platforms

| Platform | Prebuilt binaries |
| --- | --- |
| macOS | Apple silicon and Intel in one universal download |
| Linux and WSL | x86-64 and ARM64 with glibc 2.36 or newer (Debian 12 or equivalent) |
| Windows | x86-64 and ARM64 |

On Linux or WSL, run `getconf GNU_LIBC_VERSION` to check compatibility. For an older distribution, [build from source](docs/REPO_HEALTH.md#build-the-editor-you-will-test).

The scripts install `nit` and `nit-mcp-server` in `~/.nit/bin`. Starting with v0.2.24, the scripts require a matching release checksum before replacing either executable. With v0.2.23, check the output for warnings about skipped verification. To inspect the shell installer first, run these commands in a temporary directory.

```sh
curl -fsSL https://download.nit.tools/install.sh -o install.sh
less install.sh
bash install.sh
```

The v0.2.23 shell installer prints instructions for adding the directory to PATH. Starting with v0.2.24, the installer adds it for new shells. Set `NIT_NO_MODIFY_PATH=1` before installing to leave PATH alone. Use the absolute verification command printed at the end to check your installation immediately.

Run `nit update` to install a newer stable release. Starting with v0.2.24, `nit self-update` also works. Homebrew installations use `brew upgrade`. For a custom install directory, keep [`NIT_INSTALL_DIR`](docs/ENVIRONMENT.md) set when updating.

To uninstall, use `brew uninstall asheux/tap/nit` for Homebrew, or delete the two executables from the install directory. For a script install, also remove the block between `# >>> nit >>>` and `# <<< nit <<<` in your shell configuration, or remove the directory from your Windows user PATH. This keeps your workspace files intact.

## Open a project

Run `nit .` in a Git project and click a file to open it.

1. Press **i** to edit. Press **Esc**, then **Ctrl+S** to save.
2. Type `:changes` and press **Enter** to review what changed.
3. Press **F4** to open a terminal, run your tests, then press **F4** again to return to the editor.

**F1** opens help. **Ctrl+Q** quits.

## Read and edit Markdown

Run `nit README.md` to try it. Files ending in `.md` or `.markdown` open in **Edit**, where nit aligns table columns and wraps long cells without changing the source. Press **F7** or click **Read** in the editor header to preview your unsaved changes.

Use `[` and `]` to jump between headings. Press **Enter** to edit the section you’re reading or **Esc** to return to your original cursor. See [Markdown controls](docs/KEYBINDINGS.md#read-and-edit-markdown).

## Work with an agent

Install the Codex or Claude Code command-line app and sign in. Start nit with `nit --agents codex .` or `nit --agents claude .`.

Choose a model in **Agent Ops**, press **Enter** and try this prompt.

> Review my changes. Which test would catch a mistake here? Show me how to run it.

For a coding task, approve workspace edits in Agent Chat. The **Auto** switch requests broader access, including unrestricted Codex commands. Use it only in an environment you trust.

[Agent guide](docs/ARCHITECTURE.md) · [Permissions](docs/SECURITY.md) · [Practice a review](docs/SMOKE_TEST.md)

## What's new in v0.2.26

Press **F7** in a Markdown file to read it with formatted headings, task lists, quotes, links, code blocks and tables. Changes appear in Read even before you save. Use `[` and `]` to find a section and **Enter** to edit it.

In Edit, long table cells wrap within their columns. To see the original spacing while keeping prose wrapped, use `:set nomdstyle`. Restore alignment with `:set mdstyle`.

### Previously in v0.2.25

Long lines now wrap to fit the editor as you resize it. Markdown lists and quotes keep their indentation, and long links break at punctuation when possible. The underlying file and its line numbers stay the same.

Use `j` and `k` or the arrow keys to move through screen rows. For wide tables or code, use `:set nowrap` to scroll horizontally and `:set wrap` to turn wrapping back on. Both commands apply to the current session. See [editor shortcuts](docs/KEYBINDINGS.md#navigate-within-a-file).

### Previously in v0.2.24

- **Find a change.** Press `/` in NITTree to search inside collapsed folders. In **Changes**, scroll the file list and the patch independently.
- **Review the diff.** Run [`nit quality`](docs/QUALITY.md) to find changed functions and spot edits such as `<=` becoming `<`.
- **Direct the work.** Agent Chat can [start a team](docs/SWARM.md) for a multi-step request. Use `@single` to keep it with one model, or set `NIT_AUTO_SWARM=0` to disable automatic teams. Approve Codex and Claude requests in chat.
- **Check the result.** The editor scans files agents report editing. Run [`nit verify --workspace`](docs/PORTABLE_VERIFICATION.md) to scan saved sources and check state models. For a specific property, [run a separate proof](docs/VERIFICATION.md) with a local checker.

**Upgrading from v0.2.23?** Version 0.2.24 removed Games and simulation scores. If you selected the `genome` gate, replace it with a [supported verification command or bundle](docs/SWARM.md#verification-gates).

## Contribute

[Build and test nit](docs/REPO_HEALTH.md) or [pick an open issue](https://github.com/asheux/nit/issues). In your pull request, explain what changed and how you tested it.
