# Verify a property with nit

Use `nit verify` to find an input that breaks a rule, then check the fix. Here you’ll catch a C function accepting a request too large for a buffer. You need no agent account.

A **property** is a rule your code should follow. A **proof harness** is a small program that calls your code. An **assertion** in that program states the rule. nit uses [CBMC](https://www.cprover.org/cbmc/) for C or C++ and [Kani](https://model-checking.github.io/kani/getting-started.html) for standalone Rust. A pass covers the rules, inputs and limits you supplied.

For a saved-file scan without extra tools, run `nit verify --workspace`. See [scan results and state models](PORTABLE_VERIFICATION.md#read-the-scope-first) or [check a Lean theorem](PORTABLE_VERIFICATION.md#check-a-theorem).

## Try a failing implementation first

If you already have nit, CBMC and a copy of the repository, [find a counterexample](#find-a-counterexample) from the repository root. For Rust, skip to [verify swarm size with Kani](#verify-swarm-size-with-kani).

### Set up the checker

1. [Install nit](../README.md#install) and open a new terminal. Get the example files if you need a checkout.

   ```sh
   git clone --depth 1 --branch v0.2.28 https://github.com/asheux/nit.git nit-examples
   cd nit-examples
   ```

   Run the examples from this directory. The files are under [examples/verification](../examples/verification).

2. For C or C++, install CBMC with `brew install cbmc` on macOS or use the [CBMC 6.11.0 release](https://github.com/diffblue/cbmc/releases/tag/cbmc-6.11.0). Check both commands.

   ```sh
   nit --version
   cbmc --version
   ```

   Both commands should print a version. Use CBMC 6.x. If nit cannot find `cbmc`, check your shell’s `PATH`.

Use trusted source files and tools. The checker runs with your permissions. The temporary folder that holds the inputs cannot isolate the checker from your computer.

### Find a counterexample

1. Review [reserve.c](../examples/verification/reserve.c). It tries arbitrary unsigned values for space used, space requested and capacity. The assertion uses a larger number type so the sum always fits.
2. Check [overflow.c](../examples/verification/overflow.c), which adds the values in the original unsigned type.

   ```sh
   nit verify examples/verification/reserve.c examples/verification/overflow.c
   ```

   Expect **Counterexample** and exit code **1**. A **counterexample** shows how the code can break your rule. Find the failed assertion in the output.

   ```text
   reserve.c:11 (main) main.assertion.1 FAILURE — accept exactly the requests that fit
   ```

3. Read the values below the assertion. One run used 2,217,501,083 and requested 3,185,159,988. Their sum exceeded the capacity of 3,255,177,422. Only the low 32 bits fit, leaving 1,107,693,775, so the function accepted the request. Your values may differ.

### Check the fix

Keep `reserve.c` and try [fits.c](../examples/verification/fits.c). It checks `used <= capacity` before comparing the request with `capacity - used`. Both steps avoid overflow.

```sh
nit verify examples/verification/reserve.c examples/verification/fits.c --json
```

Expect exit code **0**, a top-level `"verdict": "verified"` and `"status": "SUCCESS"` for `main.assertion.1`. Omit `--json` for the short **Verified** summary. If you get exit code **2**, [check the reason](#interpret-a-result) before relying on the result.

### Try C++

Use the same CBMC installation to check [a class that keeps array indexes in range](../examples/verification/index.cpp).

```sh
nit verify examples/verification/index.cpp
```

Expect **Verified**. The class keeps valid indexes unchanged and limits every result to 15 or less.

### Verify swarm size with Kani

The [Rust example](../examples/verification/swarm_size.rs) checks [how many agent turns can run at once](../crates/nit-tui/src/swarm/capacity.rs) for every open-file limit the computer can store as a Rust `usize`.

1. On a [supported macOS or Linux host](https://model-checking.github.io/kani/install-guide.html), install Kani. You can skip the CBMC installation.

   ```sh
   cargo +stable install --locked kani-verifier --version 0.69.0
   cargo kani setup
   ```

2. From the [example checkout](#set-up-the-checker), run the proof.

   ```sh
   nit verify examples/verification/swarm_size.rs crates/nit-tui/src/swarm/capacity.rs
   ```

   Expect **Verified**. If nit reports an incompatible format, check the `kani` executable on `PATH`. nit reads Kani 0.69.x reports in format 0.1.0.

The roster has no fixed size. When more agents are ready than can run at once, the others wait for a free slot. The calculation reserves 32 open files and connections, called **file descriptors**, for nit. Each active turn needs four more in this model.

| Open-file limit | Active turns | Calculation |
| --- | --- | --- |
| 35 | 1 | Below 36, the fallback applies even if the budget is too small. |
| 36 | 1 | Four descriptors remain. |
| 40 | 2 | Eight descriptors remain. |
| 1,024 | 248 | 992 descriptors remain. |
| 1,056 | 256 | 1,024 descriptors remain. |
| 4,096 | 1,016 | 4,064 descriptors remain. |
| 16,416 | 4,096 | 16,384 descriptors remain. |

In the editor, **Proof passed · Swarm size** confirms the arithmetic. From 36 descriptors up, the estimated turns fit and fewer than four descriptors remain unused. Below 36, nit still tries one turn. Open **Evidence** for proof inputs or **Scan report** for separate findings.

The proof covers the calculation alone. Other open files, memory and provider limits can affect how many agents actually start. When the system reports no finite open-file limit, nit estimates one turn per available CPU.

## Interpret a result

Read the top-level verdict first. These codes apply to code proofs. [Workspace scans](PORTABLE_VERIFICATION.md#read-the-scope-first) report a separate `status`.

| Exit | JSON verdict | What to do |
| --- | --- | --- |
| 0 | `verified` | Review which rules, files and allowed inputs the checker covered. |
| 1 | `counterexample` | Find the failed rule. CBMC can show input values. Kani lists each failure by ID, description and location. |
| 2 | `inconclusive` | Read `reason`. Check the tool version, inputs, time limit and loop bound. Invalid arguments also exit 2 with usage help. |

### Set bounds and supply files

The **unwind bound** limits how many times the checker follows a loop or a function that calls itself. If the checker needs more steps, increase the bound and retry. This command shows the default settings.

```sh
nit verify examples/verification/reserve.c examples/verification/fits.c \
  --unwind 16 --timeout 60 --json
```

| Setting | Limit |
| --- | --- |
| `--unwind` | 1 to 1,024. Use `--proof-unwind` at editor launch. |
| `--timeout` | 1 to 600 seconds for the whole check. The editor allows 60 seconds. |
| Inputs | One harness and up to 128 additional regular files, 8 MiB total. |
| Checker output | 16 MiB. On cancellation or timeout, nit ends the process group on Unix and the direct child elsewhere. |

List the harness first and use paths from your working folder. nit copies everything into one temporary folder. Use unique filenames even when ignoring case. Start with an ASCII letter, digit or underscore. Later characters can also include dots and hyphens.

- **C and C++** — List each implementation and shared header. Supported extensions are `.c`, `.cpp`, `.cc`, `.cxx`, `.h`, `.hpp`, `.hh` and `.hxx`. Use a source file as the harness.
- **Rust** — Supply `.rs` files that work side by side in one folder, without a Cargo build or external libraries.
- **Editor** — Keep all inputs inside the workspace. Repeat `--proof-source` for each file after the harness.

## Challenge the harness with a known defect

Use a version you know is broken as a **negative control**. If it passes, your rule may miss the bug.

1. [Run the broken example](#find-a-counterexample) and copy its failed assertion ID.
2. Require the fixed version to pass and the broken version to fail that assertion.

   ```sh
   nit verify examples/verification/reserve.c examples/verification/fits.c \
     --reject examples/verification/overflow.c --property main.assertion.1 --json
   ```

   Expect `verified` for the pair, `verified` for the fix (`candidate`) and `counterexample` for the broken file (`control`). The control must fail only the named harness assertion. Its ID, location and description must match the passing assertion. A compiler error cannot satisfy this check.

3. Compare `candidate.inputs_blake3` and `control.inputs_blake3`. Each **digest** identifies one file’s exact contents. Only the digest for `fits.c` should differ. Both runs use that name in separate temporary folders. Your files stay unchanged.

Supply two different C or C++ files with the same extension and list any shared headers. nit checks that the harness, headers, filenames, bound and reported CBMC version match. Use a trusted copy of CBMC. A version alone cannot identify the executable.

When the fix fails, `control` is null. A counterexample in the fix exits 1. Invalid or incomplete checks exit 2. Both runs share one time limit. Expiry or a changed input takes priority and exits 2.

The command and `Plan::verify_with_control` support paired checks. A team of agents, called a **swarm**, checks only the proposed fix.

## Choose what to verify

1. Open a workspace with `nit .`. In a single editor pane, the check starts at **Ready**. Opening a project or saving your own edits leaves the checker idle.
2. Select **Verify workspace** or press `v` in **Verification**. nit scans saved files and runs the selected proof, if any. Clicking again during a check leaves the current run in progress.
3. Press `w` for **Scan report** or **Enter** for **Evidence**. A moving ring indicates work in progress. A check mark identifies a local proof result. A diamond or warning identifies a scan.

| When this happens | What nit checks |
| --- | --- |
| An agent reports changed files | The files reported in this reply. If the list includes a proof input, nit also runs the proof. |
| A proof input changes on disk during direct chat in one pane | Your chosen proof, even if the agent omitted the change from its report. |
| A swarm reaches its required proof | A fresh proof, even if an earlier one passed. |
| A file on disk changes | nit moves any affected result to history. |

### Select a proof

An explicit `--require-proof` plan overrides a [remembered plan](#remember-a-custom-property). Only these plans require a swarm to pass a proof before it can finish. If the saved rule file changes, review it before using the plan again.

In a copy of the nit repository with no custom plan, nit can use Kani 0.69.0 to check the agent limit. It checks both files against the reviewed copies when it finds them and on each run. Set `NIT_BUILTIN_KANI=0` to skip this check.

### Check a property without reopening nit

Use this command in a trusted workspace with a single pane and no existing proof.

1. Review the files. Enter workspace-relative paths without spaces in the editor command line, starting with the harness. Try this in the example checkout.

   ```text
   :prove examples/verification/reserve.c examples/verification/fits.c
   ```

2. Review the full input list. Scroll to the end if needed. Press **Ctrl+R** to run or **Esc** to cancel. nit rejects changes made during review.
3. Expect the corrected example to pass with a bound of 16 and a 60-second limit. Press **Enter** for assertions or `e` to export the certificate.

nit remembers the reviewed rule file and watches the selected files until you quit. Reported edits and direct chat changes can trigger a fresh proof. Restart to change the plan. To require a passing proof for a swarm, [configure it at launch](#put-a-proof-on-a-swarm).

### Check what an agent changed

Direct chat, Lab, Parallel and Bulk check saved files Codex and Claude report changing. nit removes duplicates, includes reports before failures and skips canceled requests. Reports can include attempted edits or miss shell commands. Run **Verify workspace** for wider coverage.

Up to 32 reports can wait for a scan. When another arrives, nit drops the oldest waiting report and marks the newest partial. **Scan report** shows up to 32 reported paths and 32 file diagnostics.

In single-pane chat outside missions, nit compares proof files before and after each request, even if the agent fails. This covers launch, saved and `:prove` plans. It excludes the built-in Kani check.

- **Inputs changed · author unknown** means the saved files changed. Another process may have edited the files. nit runs the checker if the new implementation or headers still match when the check starts.
- A changed rule file or unavailable input leaves the proof inconclusive. nit misses changes undone before the second check. Reading a file, mentioning a command or stopping a turn alone triggers no proof.

The badge shows the latest scan. **Earlier model** keeps a previous result until a new model or workspace scan replaces it. Press `w` for the agent, paths and findings. Automatic checks require a reported `*.nit-model.json` file. [Compare observations](PORTABLE_VERIFICATION.md#one-specification-for-multiple-implementations) separately.

### Check scan coverage

The workspace scan reads recognized source, eligible text and files ending in `.nit-model.json`. It executes no project code. [Read the scan status](PORTABLE_VERIFICATION.md#read-the-scope-first) before interpreting the counts.

| Scope | Limits |
| --- | --- |
| Saved files | 4,096 files, 512 KiB each, 64 MiB total |
| Conditions | 512 modeled conditions per scan. The report flags partial scans due to file, byte, time or condition limits. |
| Models | All eligible models within the scan limits. The editor previews 32, showing problems first. Use `nit verify --workspace --json` for the full list. |
| Exclusions | Common data formats, binaries, output directories, hidden directories, links, `vendor`, `node_modules`, `target` and `__pycache__` |
| Ignore rules | Only plain folder names in the project’s top-level `.gitignore` apply. nit ignores wildcards, rules beginning with `!` and ignore files in subfolders. |

nit rechecks contents before showing results, then every five seconds for proof and condition inputs and about once a minute for other files. It reuses identical contents only. Changes invalidate results even if timestamps stay the same. This alone starts no new check. Save edits first.

### What a branch condition result means

Over integers, `x > 0 && x < 1` is always false. Change 1 to 2 and both outcomes become possible. A **witness** is a value that demonstrates an outcome, such as `x = 1` for true or `x = 0` for false.

- **CONSTANT IF** means the condition has one possible outcome in the model. This can be intentional.
- **BRANCH SCAN** means each condition can be true or false when considered on its own. Earlier decisions, input restrictions and the way your language handles types and operators can change which inputs reach it.
- **Unmodeled conditions** shows how many conditions nit saw but could not check. A file with a range check and an unsupported function call may show one modeled condition, one unmodeled condition and zero skipped files.

In workspace JSON, compare `coverage.guards` with `coverage.unmodeled_conditions`. Find up to 32 `path:line` examples in `coverage.unmodeled_locations`. The sample favors one location per file. Several conditions can share a line. Unmodeled conditions alone leave the exit code unchanged and produce no certificate.

#### Check which expressions qualify

nit visits `if` and `else if` conditions in Rust, C, C++, C#, Go, Java, JavaScript, TypeScript, TSX, Python, Ruby, PHP, Swift, Kotlin, Lua and Zig. It checks Rust match guards independently of patterns and other arms.

Names and fields such as `order.count` represent independent integers or true-or-false values. Repeated names keep their values. nit assumes standard Rust ranges and checks both parts of Python chains such as `0 <= x < 10`.

For C and C++, nit skips known constants, reads no headers and avoids guessing what header names mean.

nit may skip lone comparisons, calls and complex declarations. It allows six names, 1,024 value combinations and 128 parts per parsed expression. It checks a 200 ms file limit as it works.

Syntax errors and timeouts discard partial results for that file. Unvisited conditions and results beyond the 512-condition cap stay outside the unmodeled count.

#### Understand how nit rules out an outcome

For one integer, nit tries each decimal number in the condition and its two neighbors. Numbers in the source must fit a signed 32-bit integer.

For *n* names, nit tries *n* neighbors on each side to cover every ordering and tie. Without fixed numbers, it uses 0 through *n* − 1. It tries both true and false where appropriate.

One example of each outcome is enough to show both are possible. nit reports a constant outcome only after trying the complete set. [The checker tests](PORTABLE_VERIFICATION.md#reproduce-the-checker-tests) explain the scope of this reasoning.

### Read or export a certificate

A **certificate** is a JSON record of what nit checked and the results it received.

1. Select a timeline mark or use **Left** and **Right**. Press `l` or **Home** to return to live results. The pane retains up to 32 records, including the current workspace check. Mission reports stay separate.
2. Press `e` to export the proof, or `w` then `e` for conditions. nit saves a new JSON file outside the workspace. Press `p` or select **Path** for its location. The 1 MiB export limit leaves the verdict unchanged.
3. Replace `PATH` with that filename and inspect the original bytes offline.

   ```sh
   nit verify --inspect-certificate PATH --json
   ```

   Expect `"integrity": "match"`. Compare the full `id_blake3` against a separately retained ID. **Evidence** displays only the first 12 characters.

The unsigned `nit.verification.v1` record identifies the tool, method, files, checks, example values, computer, source and time. Code proofs use `local_bounded_model_checking`. Condition records use `branch_condition_partition_v1`, put the primary source filename in the harness field and omit unwind and timeout settings.

Inspection checks the file format and digest. It cannot verify who created the file, check current inputs or repeat the proof. [Review certificates before sharing](SECURITY.md#automatic-proof-checks).

### Remember a custom property

To reuse a reviewed property each time you open a workspace, save its proof plan. Try this in a disposable directory with CBMC installed.

1. From the repository root, make a copy of the corrected example and save a plan for that workspace.

   ```sh
   demo=$(mktemp -d)
   cp examples/verification/reserve.c "$demo/"
   cp examples/verification/fits.c "$demo/code.c"
   nit --agents local --remember-proof \
     --require-proof "$demo/reserve.c" --proof-source "$demo/code.c" "$demo"
   ```

2. Select **Verify workspace**. Expect a passing proof. Quit with **Ctrl+Q**.
3. From the same shell, replace the implementation and reopen the workspace.

   ```sh
   cp examples/verification/overflow.c "$demo/code.c"
   nit "$demo"
   ```

   The pane starts at **Ready**. Press `v` to see the counterexample. Quit, restore `fits.c` as `code.c` and repeat the check to confirm the fix.

The saved plan uses direct paths inside this workspace. Implementations can change. If the rule file changes, review it and save the plan again.

Quit and run `nit --forget-proof "$demo"` to remove the plan. [Review automatic checks](SECURITY.md#automatic-proof-checks) before changing branches.

## Put a proof on a swarm

Launch nit with `--require-proof` to require a fresh proof before a swarm can finish. This applies only to swarm missions in this single-pane session. Ordinary chat and editor saves remain independent.

1. With CBMC and your Codex agent configured, start nit on a scratch copy of the broken implementation.

   ```sh
   demo=$(mktemp -d)
   cp examples/verification/reserve.c examples/verification/overflow.c "$demo/"
   nit --agents codex --require-proof "$demo/reserve.c" \
     --proof-source "$demo/overflow.c" "$demo"
   ```

2. Select a model in **Agent Ops**. Open a fresh chat and request an explicit swarm.

   ```text
   @swarm Fix the unsigned overflow in overflow.c so a request is accepted exactly when it fits. Preserve reserve.c and explain the boundary cases.
   ```

   The agent checking your work can also run configured project commands. [Automatically selected swarms](SWARM.md#start-from-one-prompt) skip those commands. Both require the local proof.

3. Watch the task diagram in **DAG**. After tasks, required commands and the planner’s summary succeed, **PROOF** begins. nit checks the saved files itself.
4. Open **Artifacts → VERIFY**. Review the changed code and the assertion results. Under `.nit/swarm/<id>/gates/`, inspect `proof.json` for local evidence, `report.json` for any command report and `verify.md` for the summary. These records are unsigned. Rerun the proof if the files change.

### Resolve a blocked mission

- **Counterexample** — nit can send the failure to an agent already editing the files, then rerun the commands and proof. It allows up to three attempts in total. A read-only mission stays read-only. Your agent provider may receive code and input values for the repair.
- **Changed harness** — nit records the digest of the rule file at launch. Review the change and start a new session. Missing evidence, changed inputs or insufficient bounds also block completion.
- **Additional work** — Send a task follow-up. During the mission, nit keeps `@all`, `@new` and `@shadow` in the draft. Other programs and missions can still edit files. nit rechecks paths and contents before accepting the result. Use `/abort` to cancel.

## Review the specification

Ask someone else to check the rule. Does the harness call the function users rely on? Does it test acceptance and rejection? Review number sizes, caller requirements and build differences. Keep a [broken example](#challenge-the-harness-with-a-known-defect). Test integrations and simultaneous requests separately.

### Check what the proof tool established

- **CBMC** checks that the [loop limit is sufficient](https://diffblue.github.io/cbmc/cprover-manual/md_cbmc-unwinding.html). The harness must state at least one assertion. A separate [coverage check](https://diffblue.github.io/cbmc/cprover-manual/md_test-suite.html) confirms the program can reach the assertions. Otherwise, [conflicting assumptions](https://diffblue.github.io/cbmc/cprover-manual/md_modeling-assumptions.html) could rule out every relevant input.
- **C++** reports can add argument types to function names. nit matches exact locations first. It can match a plain name to one version per file with `signed_int`, `unsigned_int` or `bool` arguments. File, line, description and count must agree. Ambiguous names leave the check inconclusive.
- **Kani** checks safety and whether each rule can be reached. Missing, undecided or unreachable checks, substitute functions, expected crashes and unmet coverage goals prevent success. nit validates counts and IDs. A confirmed failure still counts if later checks become unreachable.

Each passing Kani row summarizes one harness and can include [checks added by the compiler](https://model-checking.github.io/kani/verification-results.html).

### Review what lies outside the proof

The build might ignore a listed file or use settings, macros and files beyond the recorded inputs. You still rely on the compiler and the tools it uses to check the proof. Run untrusted builds in an isolated environment. See [local records and permissions](SECURITY.md).

For instructions that agents can follow, run `nit skills formal-verification`. [IEEE Spectrum](https://spectrum.ieee.org/formal-verification-code) and [AlphaProof Code](https://deepmind.google/blog/introducing-alphaproof-code/) discuss specification review. [Vero](https://arxiv.org/abs/2608.13522) examines how specifications and implementations can drift across modules.
