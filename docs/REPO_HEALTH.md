# Build and test nit

To try a change before it ships, build your own copy of nit. You need Git and Rust. The Rust installer `rustup` uses [the version this project needs](../rust-toolchain.toml).

## Build the editor you will test

1. If you already have the source code, open the project folder and skip to step 2. Otherwise, download it with Git.

   ```sh
   git clone https://github.com/asheux/nit.git
   cd nit
   ```

2. In the `nit` folder, build the editor and its companion program.

   ```sh
   cargo build --locked -p nit -p nit-mcp
   ```

3. Use the path below to start the copy you just built. This also works if you already have nit installed.

   ```sh
   ./target/debug/nit --version
   ./target/debug/nit --agents local .
   ```

   The first command prints the version. The second opens the project without starting external agents. On Windows, use `.\target\debug\nit.exe`.

4. Press **Ctrl+Q** to quit. To try edits or agent tasks, follow the [practice review](SMOKE_TEST.md) in a temporary repository. Use the full path to the program you built in step 2.

## Check a change before sharing it

In the `nit` folder, run the checks that apply to your change.

| What to check | Command |
| --- | --- |
| Formatting | `cargo fmt --all -- --check` |
| Rust warnings with all features turned on | `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` |
| Tests and documentation examples | `cargo test --locked --workspace --no-fail-fast` |
| Known issues, licenses, and sources of the libraries nit uses | `cargo deny check` |

If you have `just` and `cargo-deny` installed, `just ci` runs all four types of checks.

## When you update a dependency

Run `python3 scripts/third_party.py` from the root of the project. Review
and commit the updated `THIRD-PARTY.txt` with `Cargo.lock`. If a package
omits its license file, add its original notice and a link to the upstream
source under “Additional notices from upstream projects”. Use a line such as
`Upstream: package-name-1.2.3` to identify the exact version.

Run `python3 scripts/third_party.py --check` to confirm the notices match
the dependencies. The release archives and both executables include them.

## Test a pull request on Apple silicon

GitHub runs the macOS tests on Intel and builds the test programs for Apple silicon. To run them on your own Apple silicon Mac, review the changes first. Build scripts and tests run with your account’s permissions.

From your trusted copy of nit, replace `123` with the number of an open pull request on `origin`.

```sh
./scripts/test_macos_arm64.sh 123
```

Check that the **Head** commit matches the one you reviewed. Type its first eight characters to start. The script tests the proposed merge in a temporary folder and removes it afterward. Your branch and edits stay in place.

To test your current commit without including unsaved or uncommitted changes, run `./scripts/test_macos_arm64.sh HEAD`.

## Report a problem

[Open an issue](https://github.com/asheux/nit/issues) with the version of the code you tested (`git rev-parse HEAD`), your operating system, and the shortest steps that reproduce the problem.

- For a test failure, include the command, test name, and relevant output.
- For an editor issue, include the pane, keys you pressed, what you expected, and what happened. Replace private filenames and data in screenshots with sample text.
