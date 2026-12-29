# Verification across languages

To check saved files in any project, [install nit](../README.md#install), open a terminal in the project folder and run this command.

```sh
nit verify --workspace
```

The first line gives the result. The rest lists languages, checks and problems. Add `--json` to use the report in a script. The command runs without a compiler and never runs project code.

To check a rule across different languages, [try the order example](#one-specification-for-multiple-implementations). To check code directly, [use C, C++ or Rust](VERIFICATION.md). For a mathematical proof, [check a Lean theorem](#check-a-theorem).

## Read the scope first

A scan covers only the files and conditions listed in the report. Check the exit code and the JSON `status` together.

| Exit | Status | What to do |
| --- | --- | --- |
| 0 | `checked` | Read the coverage counts. A scan of text alone can pass. |
| 1 | `findings` | Review text warnings, conditions with only one possible outcome and failed models. Check for gaps too. |
| 2 | `incomplete` or an error | Check for skipped files, unreadable or empty input, parser warnings and limits. Resolve the problem and retry. |

In the editor, press `v` in **Verification**, then `w` for **Scan report**. The editor can also [run a proof](VERIFICATION.md#choose-what-to-verify). Opening the editor starts no check. Automatic scans cover the files each agent reports.

### Find out what the scan covered

Read the fields inside `coverage` in `nit verify --workspace --json`.

| Field | What to look for |
| --- | --- |
| `languages`, `parsed`, `errors` | Tree-sitter reads the structure of source code. A warning marks the first place it had to recover from a syntax problem. A compiler may still accept the file, especially when the compiler changes the text before reading it. |
| `text_only`, `text_warnings` | Text checks look for unresolved merge markers and hidden characters that can change reading direction. Examples in documentation can trigger warnings. |
| `guards`, `constant`, `unmodeled_conditions` | See [what a branch condition result means](VERIFICATION.md#what-a-branch-condition-result-means). A value that satisfies an isolated condition may never occur in the program. |
| `models` | Results for saved `*.nit-model.json` files. The editor previews up to 32, with problems first. JSON includes every model checked. |
| `skipped`, `truncated`, `issues` | Look for gaps even when nit found a problem. See [file and scan limits](VERIFICATION.md#check-scan-coverage). |

Syntax checks leave type errors and behavior unchecked. The [Lean grammar](../vendor/tree-sitter-lean4/README.md) reads syntax without loading imports, running `#eval` or checking proofs. The workspace fields `implementation_proof_run` and `observations_compared` are always false.

### Save the condition checks

A **certificate** records the inputs and results for the conditions nit could check. The rest of the scan stays in the human or JSON report.

1. Save the certificate to a fresh file outside the project. The example uses your system's temporary folder.

   ```sh
   evidence=$(mktemp)
   nit verify --workspace --branch-certificate > "$evidence"
   ```

   The scan exit code still applies. If nit cannot produce a certificate, it writes nothing and exits 2.

2. If the file contains data, check it offline.

   ```sh
   nit verify --inspect-certificate "$evidence" --json
   ```

   Expect `"integrity": "match"`. Compare `id_blake3` with a separately saved ID. Inspection checks only the format and contents against the stored ID. It cannot identify the sender, check current files or repeat the proof.

Keep the original bytes. Copying `branch_certificate` from the JSON report, reordering fields or adding a newline can change the file. You can also [export evidence from the editor](VERIFICATION.md#read-or-export-a-certificate).

## One specification for multiple implementations

An order may ship only once and only after payment. A **model** lists each situation the order can be in, called a *state*, and what should happen after each *event*. An **observation** records what a program actually did.

Use the [example checkout](VERIFICATION.md#set-up-the-checker). The first check needs only nit. The second uses Python 3. The [same example in JavaScript and Go](../examples/verification/portable/README.md) uses the same model.

1. From the repository root, check the order rules.

   ```sh
   cd examples/verification/portable
   nit verify --model order.nit-model.json --json
   ```

   Expect `"model_verdict": "verified"`. Three of the four states are reachable. No sequence of `pay` and `ship` reaches the forbidden state `breach`. The top-level `witness` is null. A **witness** is a sequence of events that demonstrates a result.

2. Run the deliberately broken handler and compare its observations with the model.

   ```sh
   python3 order.py --buggy > observed.json
   nit verify --model order.nit-model.json --observations observed.json --json
   ```

   Expect exit code **1**. The model still passes, but `observations_verdict` is `counterexample`. The `mismatch` shows that another `ship` from `shipped` caused a second dispatch. Follow `observed_safety.witness.events` to reproduce it with `pay → ship → ship`.

3. Generate a fresh table from the corrected handler and repeat the check.

   ```sh
   python3 order.py > observed.json
   nit verify --model order.nit-model.json --observations observed.json --json
   ```

   Expect exit code **0**, eight compared rows and no mismatches. This result covers the supplied observations. One result per input cannot establish that a program always behaves the same way.

### Write a model

Start with [order.nit-model.json](../examples/verification/portable/order.nit-model.json). Files ending in `.nit-model.json` appear in workspace scans. Use `nit verify --model FILE --json` for full results or larger files.

| Field | What to supply |
| --- | --- |
| `version` | The integer `1`. Observation files have their own versions. |
| `states`, `events`, `forbidden` | Nonempty lists of distinct names. Each forbidden state must appear in `states`. |
| `initial` | One declared state where the model starts. |
| `transitions` | One row for every state and event pair, including unreachable states. A row gives the state before the event, the event and the state afterward. |

For example, `{"from":"paid","event":"ship","to":"shipped"}` records a shipment. If an event has no effect, use the same state for `from` and `to`.

Use nonblank names of up to 128 UTF-8 bytes without control characters. The model command allows 16,384 states, 1,024 events, 131,072 rows and 8 MiB per file. Missing rows, repeated keys, unknown names or fields and unsupported versions make the check inconclusive.

### Record what your program does

For each state and event, reset a test instance, run the real code and record its effects. Count actual dispatches. A status of `shipped` can hide a second shipment. Reject conflicting outcomes for the same input before saving the rows.

Choose a file format based on what you can observe. Include exactly the listed fields.

| Observation version | Fields | What nit compares |
| --- | --- | --- |
| 1 | `version`, `transitions` | Every row, including those the model cannot reach |
| 2 | Version 1 fields plus `initial` | Every row and the actual starting state |
| 3 | Version 2 fields plus `visibility` | Every row, both starts and every public output. Use only with a [model that defines public outputs](#can-a-public-signal-reveal-a-private-choice). |

nit validates the whole table before comparing it. Supply observations explicitly with `--observations` on each run. nit reads the files you name and never runs the program that produced them.

### Check the actual starting state

Two programs can have the same rules and start in different states. Read the start from a fresh instance. Copying it from the model would hide a startup error.

This complete version 2 observation file describes one state and one event.

```json
{"version":2,"initial":"idle","transitions":[{"from":"idle","event":"wait","to":"idle"}]}
```

1. Compare `observed_initial` with `initial`. A different declared start is a counterexample before any event. A missing, null, repeated or unknown start in version 2 or 3 makes the comparison inconclusive.
2. Check `mismatched_rows`. The field `mismatch.model_prefix` gives a shortest route from the **model's start** to the state where the rows differ. A null route means the model cannot reach that state. A program with a different start may take a different route.
3. For automated checks that require startup evidence, require an overall `verified` verdict, `observations_verdict` equal to `verified` and a string `observed_initial` equal to `initial`.

### Can the supplied rows actually reach a forbidden state?

Read `observed_safety` for a complete version 2 or 3 table. nit follows the supplied rows from `observed_initial`. Compare its `witness` with the top-level `witness`, which follows the model.

| Result | Meaning |
| --- | --- |
| A list of events in the witness | A shortest route to a forbidden state. An empty list means the start itself is forbidden. |
| A null witness | No forbidden state is reachable in that table. |
| No `observed_safety` field | nit lacks a supplied start or a complete, current comparison. |

Agreement and safety answer different questions. Two identical tables can both reach a forbidden state. A mismatch can also occur far from the events that cause a failure. Use independent measurements for any effects the program could report incorrectly.

#### How to read a route

nit checks the start, then states one event away, then two, and so on. Visiting each state once gives a shortest route to a forbidden state. If none exists, every next event stays within the safe states visited.

The work grows in proportion to the states and rows after setup. nit reuses the result if both starts and all rows agree. Check progress, elapsed time and hidden state separately.

In the summary, `initial state` means no events occurred. A quoted `"initial state"` names an event. Quotes distinguish `"read → post"` from two events.

nit may show spaces as `\x20` in public outputs and wide or unusually spaced names. An ellipsis marks omitted detail. Use `--json` for complete routes and original names.

### Can the supplied rows serve once and then stall?

A queue can serve once and then stall. Add goals to check repeat service. nit checks each goal on complete version 2 or 3 observations from their own start. Missing goals and stale or unavailable comparisons get no result.

| Question | Model result | Observed result |
| --- | --- | --- |
| [Can someone get back to the goal?](#can-every-reachable-state-recover) | `recovery` | `observed_recovery` |
| [Will every sequence get there once?](#does-every-possible-schedule-reach-the-goal) | `progress` | `observed_progress` |
| [Will every sequence keep returning?](#will-the-service-complete-another-cycle) | `recurrence` | `observed_recurrence` |

Suppose each `tick` moves the queue from `queue` to `served`, then alternates between `waiting` and `served`. If the observed table stays at `waiting`, the first service still succeeds. The failure shows two ticks to reach `waiting` and one tick to repeat forever.

nit reuses the model search if the start and rows agree, even when a public output differs. Check the comparison verdict separately.

### Detect stale observations on replay

A saved table can still pass after the code changes. To detect this, keep a **digest**, a value calculated from the exact files you reviewed. Use the same unchanged checkout while generating the observations and saving the digest.

1. From `examples/verification/portable`, record the working example and name the program that produced the rows.

   ```sh
   python3 order.py > observed.json
   nit verify --model order.nit-model.json --observations observed.json \
     --observation-input order.py --json > reference.json
   ```

   Check for exit code **0**. Read `reference.json`. The first run sets `snapshot.pin_checked` to false because you have no previous digest yet.

2. Save the reviewed `snapshot.blake3` value separately. In this example, keep it in the shell variable `pin`.

   ```sh
   pin=$(python3 -c 'import json; print(json.load(open("reference.json"))["snapshot"]["blake3"])')
   ```

3. When you check again, use the saved value.

   ```sh
   nit verify --model order.nit-model.json --observations observed.json \
     --observation-input order.py --expect-snapshot-blake3 "$pin" --json
   ```

   An exact match sets `snapshot.pin_checked` to true. A change to the model, observations, input names or file contents, even whitespace, invalidates the saved value. Generate new observations and review the changes before saving a replacement.

Repeat `--observation-input` for the program, recorder and local files that affect the rows. Supply up to 128 regular files totaling 8 MiB. Use distinct UTF-8 paths relative to the workspace. Avoid `..`, symbolic links, backslashes, colons and control characters. nit joins path components with `/`. Argument order has no effect.

A stale digest or unreadable or invalid observations give exit **2** and zero rows compared, even if the model fails. Check `model_verdict` and its witnesses separately. A complete check exits **1** for a counterexample or **0** for success.

nit reads the files one at a time. The digest cannot establish who produced the rows, whether files changed during capture or what happened outside the recorded inputs.

## Choose what the model must guarantee

Add these optional fields to a version 1 model. Use declared state names. Omit fields you do not need. Explicit nulls and unknown goals are invalid. Run `nit verify --model FILE --json` after each change. A workspace scan lists each failing property in `failed_properties`.

### Can every reachable state recover?

Add `"recover_to": "free"` to ask whether **some** sequence of events can return a track to `free` from every reachable state. A track can avoid collisions but stay reserved forever when release stops working.

Read `recovery.recoverable_states` and `recovery.witness`. A failure gives a shortest route to a state with no way back. Success means a route exists. Someone still has to choose it.

nit works backward from the goal and assigns each state a distance, called its *rank*. Only the goal has rank zero. Each positive rank needs a step to the next lower rank. From an unranked state, all events must lead to unranked states. See the [recovery proof](../crates/nit-verify/proofs/Recovery.lean).

### Can the operator recover in time?

Add `"recover_within": 3` alongside `"recover_to": "free"` to allow three events for a repair from any reachable state. Events have no fixed duration. The limit ranges from 0 to 4,294,967,295. Zero allows only the goal to be reachable.

If the fastest repair requires clearing a fault, confirming the track is empty and releasing the reservation, a two-event limit fails.

- If all states can recover, `recovery.budget.worst` identifies the state with the longest minimum repair. Read `prefix` to reach it and `events` to repair it. Ties favor shorter routes to the state, then declared event order.
- If any reachable state cannot recover, `worst` is null. Follow `recovery.witness` to the stuck state.

nit checks that no transition between states with ranks reduces the rank by more than one. The theorem `Recovery.bounded` explains why these distances give the shortest repairs. The check assumes the operator can choose the events.

### Does every possible schedule reach the goal?

Add `"must_reach": "free"` to require **every** endless sequence of events to visit `free` at least once. Starting there counts as a visit at step zero.

If a track accepts `release` and `wait`, an operator may always be able to release it. But repeatedly choosing `wait` could keep the track occupied forever. Forcing release on the third consecutive wait guarantees arrival within three events.

- On success, `progress.max_steps` gives the longest possible wait. `progress.longest` shows a sequence that takes all those steps.
- On failure, follow `progress.witness.prefix` once to `progress.witness.state`, then repeat `cycle` forever. This route may have a shorter alternative.

nit gives the goal rank zero. Once every possible next state has a rank, the current state gets one plus their largest rank. Any state left without a rank has a route to another such state. Following these routes eventually produces a loop.

Once nit organizes the rows, doubling the states and rows roughly doubles the work and memory needed. nit assumes no event gets a turn unless the rules require it. Checks for safety and recovery continue beyond the first visit.

### Will the service complete another cycle?

Add `"must_recur": "free"` to require repeated visits on every endless sequence. A track that starts free and stays occupied after its first use passes the first-visit check and fails this one.

Each return requires at least one event. An event that leaves the track free counts as a return. Choose a brief completion state if staying idle should count as failure.

- `recurrence.first_max_steps` and `first_longest` give the longest wait and an example from the start.
- `recurrence.return_max_steps` and `return_longest` give the longest wait and an example from the goal. They are null if either guarantee fails.
- On failure, follow `recurrence.witness.prefix` once, then repeat `cycle` forever. If only the return failed, the first part includes a visit to the goal.

nit checks every event that can leave the goal and reuses the first-visit ranks to check the next return. Each visit starts the same calculation again. Goals shared with `must_reach` share the search but keep separate results.

[Progress.lean](../crates/nit-verify/proofs/Progress.lean) proves the bounds under the rank assumptions. If the first bound is A and the return bound is R, every group of `max(A, R - 1) + 1` consecutive states includes a visit. See `Renewal.ofRanks` for the proof. Separate tests cover the Rust model reader and checker.

### Can a public signal reveal a private choice?

Use `visibility` to compare two starting states that differ only in the fact you want to keep private. List everything an observer can see. nit checks the public output at the start and after every possible sequence of events applied to both states.

Suppose a kiosk should issue the same receipt whether or not someone requested assistance. Save this example as `receipt.nit-model.json`.

```json
{
  "version": 1,
  "states": ["a", "b", "printedA", "printedB", "error"],
  "initial": "a",
  "events": ["issue"],
  "forbidden": ["error"],
  "visibility": {
    "alternate": "b",
    "outputs": [
      {"state":"a", "value":"waiting"},
      {"state":"b", "value":"waiting"},
      {"state":"printedA", "value":"receipt"},
      {"state":"printedB", "value":"receipt"},
      {"state":"error", "value":"unavailable"}
    ]
  },
  "transitions": [
    {"from":"a", "event":"issue", "to":"printedA"},
    {"from":"b", "event":"issue", "to":"printedB"},
    {"from":"printedA", "event":"issue", "to":"printedA"},
    {"from":"printedB", "event":"issue", "to":"printedB"},
    {"from":"error", "event":"issue", "to":"error"}
  ]
}
```

1. Check the two starts.

   ```sh
   nit verify --model receipt.nit-model.json --json
   ```

   Expect `visibility.witness` to be null. Both starts show `waiting`, then `receipt` after every `issue`.

2. Change the output for `printedB` to `receipt-with-dot` and repeat the command. Expect exit **1**. The shortest difference takes one event, `issue`. The witness shows the events, states and outputs. An empty event list means the starting outputs already differ.

Give each state one output, including unreachable states. Outputs can repeat and follow the state naming rules. nit compares them exactly.

This check covers one pair of starts and the outputs you name. Include timing or logs if observers can see them. Other checks use the original start. Repeat with the alternate start if needed.

#### Compare recorded outputs

Use version 3 observations with `initial`, `transitions` and the same two fields inside `visibility`, `alternate` and `outputs`. Older versions, missing or repeated outputs and null fields make this comparison inconclusive.

- `output_comparison` compares both tables' outputs, including those on unreachable states. A changed unreachable output can fail this comparison even if both starts look identical.
- `observed_visibility` gives a shortest sequence distinguishing the supplied starts, or a null witness if none exists. nit omits this result for invalid or stale data and identical starts. Identical starts also cause a start mismatch.
- `visibility` keeps the result for the model.

#### How nit checks every sequence

nit groups states that should look alike. It explores pairs in order of the number of events needed to reach them. It expands a pair only if it joins two previously separate groups. With *n* states, at most *n* − 1 pairs need expansion.

Before accepting a match, nit checks that both starts share a group, every member shows the same output and each event takes all members to the same next group. [Visible.lean](../crates/nit-verify/proofs/Visible.lean) explains why comparing each member to one representative is enough. See also [comparing two runs for information leaks](https://www-sop.inria.fr/everest/Tamara.Rezk/publication/Barthe-DArgenio-Rezk.pdf).

## Run a regression suite of models

Check a folder of models after changing a rule. From the repository root, try the bundled example.

```sh
nit verify --model-dir examples/verification/portable --json
```

Expect one verified model. To add more folders, repeat `--model-dir` with each path. nit checks direct entries ending in `.nit-model.json`, in folder argument order and then sorted path order. List nested folders explicitly.

| Exit | What happened |
| --- | --- |
| 0 | Every selected model passed. |
| 1 | At least one model failed and all checks finished. |
| 2 | The check was incomplete. Look for repeated folders, folders without models, unreadable files or invalid documents. |

Read `verified`, `counterexamples` and `inconclusive` for totals. Each item in `models` contains a `path` and a full `report` or read `error`. If nit cannot select the files, it reports the reason before checking any models.

Use stable folders. nit rejects symbolic links as the final folder or file entry. It lists the files first, then reads one at a time. Each file can be up to 8 MiB. There is no combined workspace scan limit. Use `--model` on an individual file to compare observations.

## Check a theorem

Lean checks a mathematical statement, called a **theorem**, against its proof. Only use trusted files and tools. Lean can run code with your permissions even in a temporary directory with a cleared environment.

1. Use `elan`, the Lean version manager, to install the version nit uses.

   ```sh
   elan toolchain install leanprover/lean4:v4.36.0
   ```

   nit uses this installed copy directly. It ignores a project's version settings and installs no dependencies. The default time limit is 60 seconds.

2. Check how the running copy of nit handles two agents asking to use the same file.

   ```sh
   nit verify --claim-policy --json
   ```

   Expect `compared_rows` to be 128 and `mismatches` to be 0. nit compares every combination of two claim types, shared ownership, overlap and expiry with the decision made by the running program.

3. From the repository root, check a named theorem in [Claims.lean](../crates/nit-verify/proofs/Claims.lean).

   ```sh
   nit verify --trusted-lean crates/nit-verify/proofs/Claims.lean \
     --theorem Claims.singleWriter --json
   ```

   Expect `verified`. Read `statement` and `axioms`. An axiom is a starting assumption the proof can use without proving it.

### Understand what the claim check covers

A **claim** records an agent’s right to work on a file or part of one. The model starts with one empty store and processes changes one at a time.

Overlapping active claims for exclusive access must have the same owner. An exclusive file claim excludes another owner’s claim on part of that file. Update numbers never decrease.

The model takes owner and path comparisons and deadlines as inputs. It leaves path handling, time calculations, caller behavior, coordination between stores and filesystem enforcement outside the proof. Rebuild nit before checking a change to the running code.

nit compiles one source file of up to 8 MiB with the installed standard library. Warnings count as errors. A separate Lean process checks the named theorem.

nit rejects missing declarations, definitions, imported theorems and assumptions beyond `propext`, `Quot.sound` and `Classical.choice`. This excludes unfinished proofs that use `sorryAx`.

See [how Lean represents a proof](https://lean-lang.org/theorem_proving_in_lean4/Dependent-Type-Theory/) and [how to validate a proof](https://lean-lang.org/doc/reference/latest/ValidatingProofs/).

### Pin a reviewed Lean source file

A theorem's name and printed statement can stay the same after a definition changes. **Pinning** tells nit to check only the exact file you reviewed.

1. Review the entire source and its imports. Save the `source_blake3` digest from the reviewed run separately.
2. On later runs, pass the saved digest. This example uses the reviewed `Claims.lean` with LF line endings.

   ```sh
   nit verify --trusted-lean crates/nit-verify/proofs/Claims.lean \
     --theorem Claims.singleWriter \
     --expect-source-blake3 ef95a4390a5d41309ee0d40138f437e1f82eff3e5786bfe4ffda7144ec24422b \
     --json
   ```

   A change to any byte, including comments or line endings, gives `inconclusive` and exit **2** before Lean starts. Review the change before saving another digest.

The option requires `--trusted-lean`, `--theorem` and 64 hexadecimal digits in either case. Invalid arguments exit 2. The digest covers only the file. Review the installed tools, imported files and saved value separately.

## Reproduce the checker tests

Run these checks from the repository root. The [proof workflow](../.github/workflows/proofs.yml) lists the tools for the full set, including CBMC, Kani and Lean.

1. Build the local commands, then run the model and workspace tests.

   ```sh
   cargo build --locked -p nit -p nit-mcp
   cargo test --locked -p nit-verify --lib model::tests
   cargo test --locked -p nit --test workspace_verification
   python3 scripts/bench_verify_languages.py
   ```

   Expect passing tests and no differences between the generated examples and the independently calculated results.

2. With the [Lean version above](#check-a-theorem), check the reasoning behind the integer and recovery checks.

   ```sh
   target/debug/nit verify --trusted-lean crates/nit-verify/proofs/GuardDomain.lean --theorem GuardDomain.representatives
   target/debug/nit verify --trusted-lean crates/nit-verify/proofs/Recovery.lean --theorem Recovery.safeRecovery
   target/debug/nit verify --trusted-lean crates/nit-verify/proofs/Recovery.lean --theorem Recovery.bounded
   ```

   Expect each command to report **Proved**. The [integer proof](../crates/nit-verify/proofs/GuardDomain.lean) shows how a finite sample preserves order, ties and fixed numbers in one group of comparisons. It leaves parsing, grouping, reporting, compilation and the program's arithmetic outside the claim.

3. With a C11 compiler, check generated Python and C conditions against every input in the test range.

   ```sh
   python3 scripts/check_guard_domains.py target/debug/nit --native
   ```

   Expect zero differences. The script runs only formulas it generates.

4. On Unix with Python 3.9 or later, pyte 0.8.2 and trusted CBMC, check how the editor responds to agent edits.

   ```sh
   python3 crates/nit/tests/agent_verification.py target/debug/nit --cbmc "$(command -v cbmc)"
   ```

   The test uses a local stand-in for Codex. It checks a boundary error, its repair and a shared header change. Reads and unrelated edits should leave the proof idle. Omit `--cbmc` and its value to run only the checks that need no compiler.

## Evidence and reproducibility

Use these optional commands to compare scan coverage and timing. Replace `/path/to/QuixBugs` with a local copy of [the tested revision](https://github.com/jkoppel/QuixBugs/tree/4257f44b0ff1181dedaedee6a447e133219fcebf).

```sh
python3 scripts/bench_verify_languages.py --quixbugs /path/to/QuixBugs
cargo test --locked --release -p nit-tui --lib saved_scan_benchmark -- --ignored --nocapture
```

| Previous local check | Result |
| --- | --- |
| 16 languages | nit classified 192 supported conditions and skipped 48 unsupported ones. |
| Three states and two events | All 729 possible complete tables agreed with a separate calculation. |
| QuixBugs | All 160 Java and Python files parsed. Only two of 80 defective files had a modeled condition. No constant condition distinguished the defects. The scan ran none of those programs. |

The timing test used 1,000 files, 37,250 bytes and 500 conditions in five languages. It ran on an Apple M4 Max with Rust 1.88.0 and release optimizations, without debug information or link-time optimization.

| Operation | Median of seven runs |
| --- | --- |
| First scan | 40.10 ms |
| Scan with previous results available | 33.26 ms |
| One agent edit | 60 µs |
| Full scan after agent work | 33.55 ms |

The measurements include reading, hashing, reporting, rechecking inputs and finding files on full scans. They exclude editor startup, model response time and screen updates. The operating system could reuse files in memory. Your times may differ.

## Design references

- [Why3](https://www.why3.org/) and [Viper](https://viper.ethz.ch/) show how different languages can share proof tools. A model still needs to describe what the program does.
- [TLC](https://lamport.azurewebsites.net/tla/tools.html) and [Apalache](https://apalache-mc.org/docs/apalache/index.html) describe ways to check state models. nit follows the events in the supplied table.
- [Tree-sitter](https://tree-sitter.github.io/tree-sitter/) and [Boogie](https://www.microsoft.com/en-us/research/publication/fine-grained-caching-verification-results/) explain ways to reuse earlier work. nit keeps separate saved results for full scans and agent turns. It checks file contents again and makes no assumptions about dependencies between files.
- [Unicode source handling](https://www.unicode.org/reports/tr55/) and [Semgrep's matching limits](https://semgrep.dev/docs/writing-rules/generic-pattern-matching) explain why text warnings need review. [SV-COMP](https://sv-comp.sosy-lab.org/2026/rules.php) gives background on measuring results, examples and resource use. The figures above come from local tests.
