# Verify a property with nit

Can a buffer accept a request larger than its remaining space? In the example below, nit finds inputs that make the broken function say yes. You then check the corrected function against exactly the same requirement.

A **proof harness** is a small program that calls your code and states what must hold. nit runs [CBMC](https://www.cprover.org/cbmc/) for C and C++ or [Kani](https://model-checking.github.io/kani/getting-started.html) for standalone Rust. The result covers the supplied code, properties, assumptions and bounds. For saved-source scans, state models, observations and Lean proofs, see [verification across languages](PORTABLE_VERIFICATION.md).

## Try a failing implementation first

[Install nit](../README.md#install) and open a new terminal. The release includes workspace scans and [state model checks](PORTABLE_VERIFICATION.md#one-specification-for-multiple-implementations). For code proofs, install only the checker you need. This example uses CBMC. Other guides cover [Rust with Kani](#verify-swarm-size-with-kani) and [theorems with Lean](PORTABLE_VERIFICATION.md#check-a-theorem). No agent account is required.

### Set up the checker

On macOS, run `brew install cbmc`. For other platforms, see the [CBMC 6.11.0 release](https://github.com/diffblue/cbmc/releases/tag/cbmc-6.11.0). Check both commands, then get the example files with Git. If you already have the repository, run the examples from its root and skip the clone and directory change.

```sh
nit --version
cbmc --version
git clone --depth 1 --branch v0.2.26 https://github.com/asheux/nit.git nit-examples
cd nit-examples
```

Keep the same working directory for both checks. The first file, [reserve.c](../examples/verification/reserve.c), is the harness. It checks that `fits` accepts a request exactly when the space already used plus the request is within capacity. The harness adds the values in a wider type to avoid overflow.

### Find a counterexample

[overflow.c](../examples/verification/overflow.c) computes `used + requested <= capacity` with unsigned arithmetic. Run this command on its own. A failure is expected.

```sh
nit verify examples/verification/reserve.c examples/verification/overflow.c
```

Look for **Counterexample** and exit code **1**. This line identifies the failed assertion in the harness.

```text
reserve.c:11 (main) main.assertion.1 FAILURE — accept exactly the requests that fit
```

Read the assignments just below it. In one CBMC 6.11.0 run, `used` was 2,217,501,083 and `requested` was 3,185,159,988. Their sum, 5,402,661,071, exceeded the capacity of 3,255,177,422. The 32-bit addition wrapped to 1,107,693,775, so the function returned `accepted=1`. Your checker may find different values.

### Check the fix

[fits.c](../examples/verification/fits.c) first checks `used <= capacity`. Only then does it compare `requested` with `capacity - used`. This avoids both the overflowing addition and a subtraction that could wrap.

```sh
nit verify examples/verification/reserve.c examples/verification/fits.c --json
```

Expect exit code **0**, a top-level `"verdict": "verified"` and `"status": "SUCCESS"` for `main.assertion.1`. Omit `--json` for the short **Verified** summary. Exit code **2** means the check was inconclusive. Read the reason before relying on the result.

### Try C++

With the same CBMC installation, check a C++ class.

```sh
nit verify examples/verification/index.cpp
```

### Verify swarm size with Kani

How many agents can nit start under an open-file limit? The **Swarm size** proof checks the Rust [function nit uses to set the cap](../crates/nit-tui/src/swarm/capacity.rs). On a supported macOS or Linux host, [install Kani](https://model-checking.github.io/kani/install-guide.html) and run the check from the same example directory.

```sh
cargo +stable install --locked kani-verifier --version 0.69.0
cargo kani setup
nit verify examples/verification/swarm_size.rs crates/nit-tui/src/swarm/capacity.rs
```

The [harness](../examples/verification/swarm_size.rs) checks every possible `usize` limit at the target's word size. It reserves 32 file descriptors for nit and budgets four per agent.

| Open-file limit | Expected agent cap | Why |
| --- | --- | --- |
| 35 | 1 | Below 36, nit falls back to one agent even when the budget is too small. |
| 36 | 1 | The remaining four descriptors cover one agent. |
| 40 | 2 | Eight descriptors remain. |
| 1,024 | 248 | The remaining 992 descriptors cover 248 agents. |
| 1,056 or more | 256 | nit caps the swarm at 256 agents. |

**Proof passed · Swarm size** means the function returns a value from 1 to 256, follows the fallback rule and otherwise chooses the largest count that fits up to the cap. Actual processes can use more descriptors than the model assumes. The workspace scan counts, parser warnings and state model results in the same pane are separate checks. Open **Evidence** to inspect the proof inputs and **Scan report** to investigate warnings.

nit looks for `cbmc` or `kani` on PATH. This version targets CBMC 6.x and Kani 0.69.x with export schema 0.1.0. A different output format can produce an inconclusive result.

## Challenge the harness with a known defect

Before accepting a specification, check that it distinguishes the corrected implementation from a known regression. Run the buggy example once to find the harness assertion ID in its counterexample. The following command requires the corrected candidate to pass and the overflow example to fail specifically at `main.assertion.1`.

```sh
nit verify examples/verification/reserve.c examples/verification/fits.c \
  --reject examples/verification/overflow.c --property main.assertion.1 --json
```

In the paired report, read the **top-level verdict**. A verified result requires all of the following.

- The candidate passes the normal checks including assertion coverage.
- The control fails only the named harness assertion. Its ID, source location and description match the passing assertion on the candidate. A compiler error or failure in a different assertion cannot satisfy this condition.
- Both runs use identical harness bytes, bound, logical filenames and reported CBMC version. nit checks the input digests again before returning. The version string cannot identify the checker executable by itself. Use a trusted installation.

The CLI accepts one C or C++ implementation, any shared headers and one distinct control of the same source extension. List each shared header alongside the implementation, for example `nit verify contract.c route.c route.h --reject broken.c --property main.assertion.1 --json`. The harness and header digests must match between runs. nit copies each implementation into its own temporary directory **under the candidate’s filename**. Both JSON digest maps therefore use `fits.c` for this example. Compare the values in `candidate.inputs_blake3` and `control.inputs_blake3`. The override applies only in the scratch directories. The checkout stays untouched.

The two runs share one timeout. If the initial candidate check fails or is inconclusive, nit skips the second run and the JSON control is null. Exit 0 means the paired check succeeded. Exit 1 indicates a counterexample in the candidate. A timeout, detected input change, invalid configuration or unconfirmed control leaves the pair inconclusive (exit 2). A shared timeout or input change takes precedence even if one nested report already contains a failure.

The paired check is available through the CLI and `Plan::verify_with_control`. Swarm proof gates still check only the supplied candidate. A good negative control rules out one specific blind spot. Review all other requirements independently.

## Put a proof on a swarm

Choose one requirement, review the harness and name every implementation file. A complete runnable exercise uses a scratch copy of the deliberately broken C implementation.

```sh
demo=$(mktemp -d)
cp examples/verification/reserve.c examples/verification/overflow.c "$demo/"
nit --agents codex --require-proof "$demo/reserve.c" --proof-source "$demo/overflow.c" "$demo"
```

Select a model in Agent Ops, open a fresh chat and send a single prompt.

> Fix the unsigned overflow in overflow.c so a request is accepted exactly when it fits. Preserve reserve.c and explain the boundary cases.

nit can automatically start a team on this request. [Routing rules and overrides](SWARM.md#start-from-one-prompt) explain when it stays in ordinary chat. **Only swarm missions in this single-pane session have the proof gate.** Use `@swarm` for an explicit mission. Ordinary chat, editor saves, other files and unrelated workspaces have no such guarantee. Automatic missions omit project command gates. Explicit missions may also run configured commands under the verifier agent's permissions.

1. nit records the harness digest at launch. The planner receives the requirement. Writers can change the implementation. Editing the harness makes the proof inconclusive until the operator reviews it and starts a new session.
2. After the tasks, any command gates and the planner summary succeed, the mission enters **PROOF**. nit runs the checker in the background. An agent saying it passed cannot complete this step.
3. A counterexample can go back to the existing writer, using the remaining gate retry budget up to three attempts in total. nit repeats the gates and proof after repair. A read-only plan gets no new writer. Missing evidence, a changed input or insufficient bounds block completion. Use `/abort` to cancel.
4. Inspect **DAG** and **Artifacts → VERIFY**. The mission directory under `.nit/swarm/<id>/` contains `gates/proof.json` for local evidence, `gates/report.json` for any command report and `gates/verify.md` for the summary. Review the actual diff and rerun the proof if the files have changed. These local records have no signature.

While that mission is active, nit keeps direct commands such as `@all`, `@new` and `@shadow` in the draft so they cannot start an untracked writer on the mission. Send a task follow-up during execution instead. Other missions and programs can still edit the same files. nit checks both the requested paths and file contents again before accepting a result.

## Choose what to verify

Open the workspace with `nit .`. The single-pane editor starts at **Ready**. Opening the editor and saving your own edits leave the verification engine idle. The ring moves during a check. The check mark is reserved for a local checker result. A scan uses a diamond or a warning symbol.

| Trigger | What nit checks |
| --- | --- |
| Click **Verify workspace** or press `v` in the pane | Scan saved workspace code and run the selected proof if available. Repeated clicks during a run do not launch extra workers. |
| An agent finishes a turn and reports file writes | Check the reported source files as a separate batch for that turn. A matching proof runs when a reported path is one of its inputs. |
| A saved proof input changes during single-pane direct chat outside a mission | Run the proof you selected or confirmed, even if the provider omitted the write from its report. |
| A swarm with a required proof reaches completion | Run the required proof independently of the pane. A previous result cannot authorize completion. |
| A file on disk changes | Retire affected live evidence. Keep earlier records in history. |

**What runs automatically?** Direct chat, Lab, Parallel and Bulk use the same checks for files reported by Codex and Claude. For example, if an agent edits a pump controller, nit can check supported conditions in that file. To check a repair deadline, supply a model that defines the pump states, events and goal. nit checks a reported `*.nit-model.json` file automatically. A change to the controller alone cannot tell nit which model applies. Comparing the controller’s transitions with the model and testing a stricter deadline are separate [verification steps](PORTABLE_VERIFICATION.md).

**Reading the pane.** The badge describes the latest scan. If another agent reports only a C file after a model check, the badge can say **Syntax**. **Earlier model** shows the previous result for the saved definition. Press **w** to see its reporter, paths and findings. That snapshot is no longer monitored. A new model batch or workspace scan replaces it. Separate CLI runs, including checks against observations or temporary deadline variants, stay in the terminal or agent reply.

**Direct chat proofs.** In single-pane chat outside a mission, nit compares the saved contents of your proof inputs when the provider starts and when the turn finishes, including after a provider failure. This comparison covers `--require-proof`, a remembered plan or a confirmed `:prove` session. It excludes the built-in Kani check. A changed implementation or header triggers the configured checker if those saved bytes are still current when the worker starts. An unavailable input or a changed harness leaves the proof inconclusive. Changes reverted between the two samples are invisible.

Reading unchanged files, mentioning a command or stopping the turn does not request a proof. When a difference is detected, the pane shows **Inputs changed · author unknown**. Another process can change the same files during a turn. This check leaves swarm completion requirements unchanged.

**Agent scans** use deduplicated paths from the provider’s structured write reports, including writes reported before a failure. Canceled turns submit no batch. For files beyond the selected proof inputs, nit checks only reported paths. nit checks the saved file contents when the worker runs. It cannot isolate individual hunks or detect every shell write. Some tools can report an attempted edit. Use **Verify workspace** for changes outside the reported paths. The queue holds up to 32 pending turns. Overload drops the oldest pending batch and marks the newest partial.

Press **Scan report** (`w`) for a workspace or agent scan. The report lists up to 32 reported paths for agent work and up to 32 file diagnostics. A parser warning means Tree-sitter could not parse a file. The compiler may still accept it. **Evidence** (Enter) explains the selected result. With a separate proof, press `w` then `e` to export the condition checks, or `e` from the proof to export that result.

The **Unmodeled conditions** section shows where the scanner found conditions it could not evaluate in successfully parsed files. For example, a file may contain a supported range check followed by an unsupported bit-mask test. A scan can report `checked` with one modeled condition, one unmodeled condition and zero skipped files. Only the range check receives witnesses. Use a proof harness to check the bit-mask rule.

`nit verify --workspace` shows the same distinction. With `--json`, read `coverage.guards` for modeled conditions, `coverage.unmodeled_conditions` for the separate count and `coverage.unmodeled_locations` for up to 32 workspace-relative `path:line` examples. The sample favors a first location from each file. Multiple conditions can share a line. The language breakdown includes both counts. Unmodeled conditions alone do not change the exit code or produce a branch certificate.

The manual workspace scan walks recognized code, eligible unrecognized text files and named `*.nit-model.json` models. Common data formats, binaries and output directories are excluded. It excludes hidden directories, links, `vendor`, `node_modules`, `target`, `__pycache__` and bare directory names from the root `.gitignore`. Globs, negations and nested ignore files do not affect this walk. nit reads up to 4,096 files, 512 KiB each and 64 MiB combined. Within those limits it checks every named model. The pane previews up to 32 model results, showing problems first. Run `nit verify --workspace --json` for the full list in a fresh workspace scan. A partial scan label identifies a file, byte, timeout or 512-condition limit. Individual expressions outside the supported model or its per-condition budgets receive no result. With no matching property, supported source still receives syntax checks. Unrecognized text gets conflict-marker and direction-control warnings only. Neither a clean parse nor a passing proof for one property establishes the correctness of an entire workspace. The scanner executes no project code.

nit chooses one local proof when available.

- An explicit `--require-proof` plan takes priority over the workspace's remembered plan. If a saved harness changed, nit stops and reports it. Only these plans require a separate fresh proof to finish a swarm.
- In a nit checkout, the installed Kani 0.69.0 bundle can check the swarm-sizing property with no profile. One file defines the property and the other provides the implementation. Both must match reviewed digests at discovery and on each run. Editing either invalidates the result. Use `NIT_BUILTIN_KANI=0` to skip this check.

nit reuses parsed results only for identical bytes and revalidates the inputs before displaying results. While evidence is live, nit audits proof and condition input digests every five seconds and cycles through the other analyzed files in about a minute to catch edits that preserve timestamps. A mismatch invalidates the result without starting another check. Unsaved changes are outside every result.

### Check a property without reopening nit

In a trusted project, review the harness and its implementation. Type `:prove harness.c src/game.c src/game.h` in the editor command line. Use simple workspace-relative paths without spaces. The first file defines the property. The others supply the implementation and headers. Each filename must be unique. A Rust harness uses Kani, and C or C++ uses CBMC.

Read the input list, scroll to the end if needed, and press **Ctrl+R** to run or **Esc** to cancel. nit rejects changes made during review. The checker uses an unwind bound of 16 and a 60-second limit. Press **Enter** for individual assertions and **e** for the local certificate. A proof covers the saved inputs, assumptions and bound. Check that the harness actually exercises the intended code.

This command starts a session watch in a single-pane workspace with no existing proof. Reported edits and changes detected by the direct chat comparison request a fresh check. The harness stays pinned. Restart to change the plan. Use `--require-proof` at launch when the proof must block swarm completion.

### What a branch condition result means

For example, `if x > 0 && x < 1` is always false over integers. Replacing 1 with 2 admits both outcomes. nit can show `x = 1` for true and `x = 0` for false. **CONSTANT IF** identifies a condition with only one possible outcome. **BRANCH SCAN** means the isolated expressions admit both outcomes in the model. Example values may be unreachable in the program. A constant condition may be intentional.

nit models supported conditions in Rust, C, C++, C#, Go, Java, JavaScript, TypeScript, TSX, Python, Ruby, PHP, Swift, Kotlin, Lua and Zig. For each condition, names and simple field paths represent independent, stable mathematical integers or booleans. Repeated references to the same name have the same value. Rust integer range membership assumes standard library semantics. A Python chain such as `0 <= x < 10` is the conjunction of its comparisons. A Rust match-arm guard is checked independently of the pattern and other arms.

For a single integer compared to decimal signed 32-bit literals, testing each boundary and its two integer neighbors covers each nonempty interval and both tails. When ordering comparisons link a group of *n* names, up to *n* distinct values in each interval suffice to represent every order and tie. nit tries the literal boundaries and their first *n* neighbors on both sides. With no boundaries, it uses ranks from 0 through *n* − 1. Boolean inputs take both values. A pair of witnesses suffices to show both outcomes. A constant result requires exhausting the representative assignments.

Analysis is limited to six names, 1,024 assignments and 128 syntax nodes per condition, with a cooperative 200 ms budget per file. nit never concludes a condition is constant from a partial search.

The unmodeled count covers visited `if` and `else if` conditions and Rust match-arm guards in the supported languages. Examples include a single comparison, a function call, an unresolved C header constant or an expression outside the per-condition limits. Parser failures and file timeouts discard the file’s partial results. A partial scan can miss conditions beyond its limits. The scanner never estimates unvisited conditions or counts modeled results omitted by the 512-condition cap as unmodeled.

For C and C++, the scanner skips known constants and avoids treating unresolved header names such as an enum limit as free inputs. It reads no headers to resolve a condition. Complex declarations can reduce coverage.

The workspace JSON fields `implementation_proof_run` and `observations_compared` are false even for a clean scan. Check a harness or [compare observations](PORTABLE_VERIFICATION.md) separately.

Types, conversions, overloaded operators, macros, input restrictions and prior branches can change what happens in the program. These checks cannot establish path reachability, security or correctness of a whole file. The model is independent of any agent's judgment.

### Read or export a certificate

Select a timeline mark or press Left/Right to inspect a past run. Press `l` or Home to return to live checks. The pane keeps up to 32 records during the session, preserving the current workspace result. A mission report is a separate snapshot. The outer ring pattern helps distinguish records. Evidence shows the first 12 characters of the certificate ID. To compare records, use the full `id_blake3` in the exported JSON. The export also includes a digest for each input.

Press `e` to write a new JSON file under nit's local state directory outside the workspace. The pane shows the filename. Press `p` or click **Path** to reveal or hide the full path. If the certificate exceeds 1 MiB, the evidence view explains why export is unavailable. The checker verdict still applies. The unsigned `nit.verification.v1` payload binds the checker, procedure, input digests, reported checks and witnesses, host, origin and time. Condition records use `branch_condition_partition_v1`, use the primary source filename in the harness field, and have no unwind or timeout setting. Model checker records use `local_bounded_model_checking`.

```sh
nit verify --inspect-certificate PATH --json
```

This checks the exact encoding and BLAKE3 digest offline. Compare the ID with one retained separately. Inspection neither authenticates the issuer nor checks current files or reruns the proof. [Review before sharing](SECURITY.md#automatic-proof-checks).

### Remember a custom property

Review the harness and implementation before enabling automatic compiler runs. From this repository, with CBMC installed, try a disposable workspace.

```sh
demo=$(mktemp -d)
cp examples/verification/reserve.c "$demo/"
cp examples/verification/fits.c "$demo/code.c"
nit --agents local --remember-proof \
  --require-proof "$demo/reserve.c" --proof-source "$demo/code.c" "$demo"
```

Click **Verify workspace** and wait for the proof to pass. Quit with Ctrl+Q and reopen with `nit "$demo"`. The pane stays ready. In another terminal replace `code.c` with the contents of `overflow.c` from the examples and save. Press `v` in the pane to see the counterexample. Restore `fits.c` and repeat the manual check. A missing checker, timeout or insufficient bound leaves the result **inconclusive**. Run `nit verify` on the same inputs to inspect the details.

- `--require-proof` alone with its sources applies to one session and overrides any saved choice. Add `--remember-proof` to save the choice for that exact workspace root. Use direct paths inside the workspace.
- The saved profile pins the reviewed harness by digest. Changing the harness blocks reuse. Review the replacement and save it again, or run `nit --forget-proof "$demo"` to remove the profile. The selected implementation files can change. [Review the trust implications](SECURITY.md#automatic-proof-checks) before changing branches.
- Background checks never start a writer. Each swarm in a proof-enabled session runs a separate, fresh check before completion. A passing result covers only the modeled properties of the checked inputs.

## Interpret a result

| CLI exit | JSON verdict | Meaning |
| --- | --- | --- |
| 0 | `verified` | The selected checker reported success and the evidence passed nit's checks. Review the scope before relying on the result. |
| 1 | `counterexample` | A modeled execution violated a property. CBMC reports selected assignments when available. Kani supplies failed property IDs, descriptions and locations. |
| 2 | `inconclusive` | nit could not establish the property. Inspect the reason, inputs and tool versions. Invalid CLI syntax also exits 2 with usage help. |

Use `nit verify HARNESS [SOURCE ...] --unwind 16 --timeout 60 --json` for automation. Supply up to 128 additional files and 8 MiB total. Each file needs a distinct simple basename using ASCII letters, digits, underscores, dots or hyphens, beginning with an alphanumeric character or underscore. nit copies regular files into one temporary directory. Pass C/C++ translation units and headers explicitly. Rust modules must resolve as siblings, with no Cargo build or external crate dependencies. Paths are relative to the invoking directory. In the editor, use `--proof-source` once per file and `--proof-unwind` to override the default. All editor proof files must be inside the workspace.

The bound range is 1–1024. The CLI timeout range is 1–600 seconds. The editor allows 60 seconds. nit monitors checker output against a 16 MiB limit and checks BLAKE3 digests before accepting a result. On Unix it terminates the checker process group on cancellation or timeout. Other platforms terminate the direct child.

## Review the specification

[IEEE Spectrum](https://spectrum.ieee.org/formal-verification-code) and [AlphaProof Code](https://deepmind.google/blog/introducing-alphaproof-code/) highlight the importance of reviewing what agents are asked to prove. [Vero](https://arxiv.org/abs/2608.13522) illustrates the difficulty of keeping specifications and implementations aligned across multiple modules. Start with a small property at a boundary, use an independent reviewer and keep a deliberately incorrect implementation as a negative control. Run `nit skills formal-verification` for the agent playbook.

- CBMC checks the harness with [unwinding assertions](https://diffblue.github.io/cbmc/cprover-manual/md_cbmc-unwinding.html) enabled. Success also needs an explicit harness assertion and a separate [assertion coverage pass](https://diffblue.github.io/cbmc/cprover-manual/md_test-suite.html) reaching the matching sites. A [contradictory assumption](https://diffblue.github.io/cbmc/cprover-manual/md_modeling-assumptions.html) can otherwise exclude every relevant input.
- CBMC sometimes adds parameter types to C++ helper names only during coverage. nit first matches exact sites. For a staged C++ translation unit, it can also match a simple name to one observed signature of `signed_int`, `unsigned_int` or `bool` arguments per file and name. Ambiguous overloads or other mismatched signatures remain inconclusive. Both reports must agree on the file, line, description and number of occurrences. This comparison relies on a trusted CBMC and cannot independently reconstruct a signature from a bare name.
- Kani must return a complete, unfiltered report with enabled safety and reachability checks. nit rejects empty checks, unreachable or undecided results, stubs, expected panics and unsatisfied cover goals for success. A validated Kani failure remains a counterexample even if later assertions in that failing harness are unreachable. nit checks the counts and distinct property IDs before accepting this result. Each successful row summarizes a harness. [Kani's checks](https://model-checking.github.io/kani/verification-results.html) include compiler-generated checks. A successful count alone cannot establish that you asserted the intended postcondition.
- A reachable assertion can still be too weak. Check both acceptance and rejection, arithmetic widths, actual entry points, caller preconditions and production build differences. Use tests and review for concurrency, dependencies, integration and security requirements outside the model.

**Use trusted projects and tools.** The scratch directory keeps the declared inputs together. It does not sandbox the compiler or checker. Includes, macros, external files and toolchain configuration can affect a build outside those hashes. A listed file might be unused. The checker and solver remain trusted. Use a separate isolated environment for untrusted builds. A counterexample sent for repair can include snippets and values visible to your provider. [Local records and permissions](SECURITY.md)
