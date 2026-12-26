# nit

[![Latest release](https://img.shields.io/github/v/release/asheux/nit?label=release&color=00b9ce)](https://github.com/asheux/nit/releases/latest)
[![CI](https://github.com/asheux/nit/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/asheux/nit/actions/workflows/ci.yml)
[![MIT license](https://img.shields.io/github/license/asheux/nit?color=00b9ce)](LICENSE)

nit is a terminal editor for coding on your own or with Codex and Claude. Edit files, review Git changes and run tests in one window.

[nit.tools](https://nit.tools/) · [Editor tour](https://nit.tools/#features) · [Guides](docs/README.md) · [Keyboard shortcuts](docs/KEYBINDINGS.md)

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
| Linux and WSL | x86-64 and ARM64 (glibc) |
| Windows | x86-64 and ARM64 |

Linux and Windows ARM64 downloads start with the next release after v0.2.23.

The scripts install `nit` and `nit-mcp-server` in `~/.nit/bin`. They verify the archive against the release checksums before replacing either executable. To inspect the shell installer first, run these commands in a temporary directory.

```sh
curl -fsSL https://download.nit.tools/install.sh -o install.sh
less install.sh
bash install.sh
```

The installer adds the directory to PATH for new shells. Set `NIT_NO_MODIFY_PATH=1` before installing to leave PATH alone. Use the absolute verification command printed at the end to check your installation immediately.

Run `nit self-update` to install a newer stable release. Homebrew installations use `brew upgrade`. For a custom install directory, keep [`NIT_INSTALL_DIR`](docs/ENVIRONMENT.md) set when updating.

To uninstall, use `brew uninstall asheux/tap/nit` for Homebrew, or delete the two executables from the install directory. For a script install, also remove the block between `# >>> nit >>>` and `# <<< nit <<<` in your shell configuration, or remove the directory from your Windows user PATH. This keeps your workspace files intact.

## Open a project

Run `nit .` in a Git project and click a file to open it.

1. Press **i** to edit. Press **Esc**, then **Ctrl+S** to save.
2. Type `:changes` and press **Enter** to review what changed.
3. Press **F4** to open a terminal, run your tests, then press **F4** again to return to the editor.

**F1** opens help. **Ctrl+Q** quits.

## Work with an agent

Install the Codex or Claude Code command-line app and sign in. Start nit with `nit --agents codex .` or `nit --agents claude .`.

Choose a model in **Agent Ops**, press **Enter** and try this prompt.

> Review my changes. Which test would catch a mistake here? Show me how to run it.

For a coding task, approve workspace edits in Agent Chat. The **Auto** switch requests broader access, including unrestricted Codex commands. Use it only in an environment you trust.

[Agent guide](docs/ARCHITECTURE.md) · [Permissions](docs/SECURITY.md) · [Practice a review](docs/SMOKE_TEST.md)

## Contribute

[Build and test nit](docs/REPO_HEALTH.md) or [pick an open issue](https://github.com/asheux/nit/issues). In your pull request, explain what changed and how you tested it.

Build from source to try two features added after v0.2.23 — [review changed functions](docs/QUALITY.md) and [verify code](docs/VERIFICATION.md).
