# nit

[![Latest release](https://img.shields.io/github/v/release/asheux/nit?label=release&color=00b9ce)](https://github.com/asheux/nit/releases/latest)
[![CI](https://github.com/asheux/nit/actions/workflows/ci.yml/badge.svg?event=pull_request)](https://github.com/asheux/nit/actions/workflows/ci.yml)
[![GPL v3 or later](https://img.shields.io/badge/license-GPLv3%2B-00b9ce)](LICENSE)

nit is a terminal editor for orchestrating AI coding agents. You can see what agents changed and catch bugs your tests might miss. It uses bounded model checking to find counterexamples, such as inputs that trigger integer overflow and Lean’s kernel to check proofs using dependent type theory.

[Documentation](https://nit.tools/docs) · [Keyboard shortcuts](docs/KEYBINDINGS.md) · [Release notes](https://github.com/asheux/nit/releases)

## Install

**macOS, Linux or WSL**

```sh
curl -fsSL https://download.nit.tools/install.sh | bash
```

**Windows PowerShell**

```powershell
irm https://download.nit.tools/install.ps1 | iex
```

**Homebrew**

```sh
brew install asheux/tap/nit
```

Open a new terminal and run `nit --version`. To upgrade, run `nit update`.

On Linux or WSL, check the [system requirements](docs/ENVIRONMENT.md#install-update-or-remove-nit) before installing.

## Open a project

From your project folder, run `nit .` and click a file to open it.

1. Press **i** to start typing. Press **Esc**, then **Ctrl+S** to save.
2. In a Git project, type `:changes` and press **Enter** to review your edits.
3. Press **F4** to open a terminal and run your tests. Press **F4** again to return.

In Markdown files, press **F7** to [switch between Read and Edit](docs/KEYBINDINGS.md#read-and-edit-markdown).

## Work with an agent

Install and sign in to Codex or Claude Code on the command line. Open your project with `nit --agents codex .` or `nit --agents claude .`.

Choose a model in **Agent Ops → Roster** and press **Enter**. Try this in **Agent Chat**.

> Review my changes. What could go wrong? Show me a test that would catch it.

You can [choose what the agent may change](docs/SECURITY.md#choose-access-in-agent-chat) or [split a task across several agents](docs/SWARM.md).

## Help and contributions

Press **F1** for help and **Ctrl+Q** to quit. Browse the [guides](docs/README.md) or [report a bug](https://github.com/asheux/nit/issues).

[@asheux](https://github.com/asheux) maintains nit with [contributors](https://github.com/asheux/nit/graphs/contributors). See [how to build and test nit](docs/REPO_HEALTH.md) before opening a pull request.

## License

nit is free software under the [GNU General Public License, version 3 or later](LICENSE).
Run `nit --license` in a build from this source tree to read the terms. Earlier releases through v0.2.27 remain under MIT. See [NOTICE](NOTICE) for details.
