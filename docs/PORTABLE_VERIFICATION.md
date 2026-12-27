# Verification across languages

Press `v` in Verification for saved sources, then `w` for per-language counts, model results and warnings. In automation use `nit verify --workspace --json` from the project directory. The command shares the editor's source scanner. It never launches a project, invokes a compiler or runs a Lean file. The editor can independently run a configured proof. After agent work the automatic batch is limited to reported files. No scanner or prover runs just because you opened the editor.

## Read the scope first

| Evidence | What it establishes | Limits |
| --- | --- | --- |
| Text warnings | Detects likely conflict markers and Unicode direction overrides, embeddings and isolates in eligible UTF-8 text | Intentional examples may trigger. Unknown grammars get text checks only. |
| Tree-sitter | A parser accepted the saved source or reported an error | Parser acceptance says nothing about type checking or behavior. |
| Condition witnesses | Possible Boolean outcomes under an independent [integer and Boolean model](VERIFICATION.md#what-a-branch-condition-result-means) | A branch can be unreachable in the enclosing program even with a witness. |
| State model | No forbidden state is reachable from the initial state by any finite event sequence, or a shortest counterexample | The implementation and choice of state abstraction remain separate obligations. |
| Observation comparison | Supplied transitions match the model across the whole declared domain | The monitor, provenance, and all unobserved effects are outside the check. |
| Lean theorem | The named declaration passes the checks below | A theorem applies to its stated model and assumptions. |
| CBMC / Kani | Properties of the supplied code and harness, under the recorded assumptions and bounds | No inference about unrelated files. |

A workspace exit of 0 means the scanner finished with no findings in its scope. Exit 1 means review the findings. Exit 2 means incomplete or unavailable. A parser warning alone is incomplete coverage. Its location marks the first point where the parser needed to recover. Code that needs preprocessing can compile even when this happens. nit never runs the project preprocessor during the scan. If findings and gaps coexist, inspect the counts and partial flag even on exit 1. A clean text-only scan is possible. Read `coverage.languages`, `text_only`, `text_warnings`, `models`, `skipped` and `truncated`. `branch_certificate` covers only recorded conditions. Named models share [the workspace file and byte limits](VERIFICATION.md) with source files. The JSON report includes every model checked. The editor previews up to 32 results, prioritizing problems. Use the dedicated command for a model larger than the workspace per-file limit.

For Lean, the [syntax grammar](../vendor/tree-sitter-lean4/README.md) covers the bundled proof files. A successful parse does not resolve imports, execute `#eval`, or check a proof. A parser warning still means incomplete syntax coverage, even if Lean accepts that file. Only use the separate Lean proof check on trusted sources.

For a byte-exact branch certificate, redirect stdout into a fresh file **outside** the scanned project. The scan still returns 1 for findings or 2 for gaps. Without a certificate, stdout stays empty and the command returns 2. The certificate only covers the modeled conditions. The human report and the JSON report include the rest of the scan.

```sh
evidence=$(mktemp)
nit verify --workspace --branch-certificate > "$evidence"
nit verify --inspect-certificate "$evidence" --json
```

Use the original bytes. Reformatting the nested JSON report, reordering fields or adding a newline can invalidate the encoding. Inspection confirms encoding and digest only. It does not authenticate the source, read current files or validate the verdict again.

## One specification for multiple implementations

Use [the installed nit command](../README.md#install) from the root of the [example checkout](VERIFICATION.md#set-up-the-checker). The model check runs in nit without any extra proof tools. Python 3 is needed only to generate the observations in this example.

The [order example](../examples/verification/portable/README.md) models an order that may ship only once and only after payment. The Python, JavaScript and Go handlers independently report effects to a small monitor. nit compares each supplied table against the same contract. Add an adapter for another language by emitting JSON from a trusted test environment.

```sh
cd examples/verification/portable
nit verify --model order.nit-model.json
python3 order.py --buggy > observed.json
nit verify --model order.nit-model.json --observations observed.json --json
```

The second check should exit 1. The model is safe and the observation diverges after `pay → ship → ship`. Inspect `model_verdict`, `observations_verdict`, `mismatch` and `witness` separately. A complete implementation table that agrees with the model only shows agreement on the supplied transitions. A single observation per input cannot establish determinism.

A version 1 model is a JSON object with integer `version` equal to 1, lists of distinct string labels `states`, `events` and `forbidden`, one `initial` state and a `transitions` array. Every pair of state and event needs exactly one object with `from`, `event`, `to`, even unreachable states. Use self-loops to express ignored events. Initial, forbidden and transition references must be declared. Version 1 observation files contain only `version` and `transitions`. Version 2 also requires `initial`. Version 3 additionally requires a public view, described below. Empty sets, missing rows, duplicate keys, unknown fields and unsupported versions are inconclusive. Each label is at most 128 UTF-8 bytes. The standalone checker accepts at most 16,384 states, 1,024 events, 131,072 transitions and 8 MiB per file. File names ending in `.nit-model.json` opt into discovery for saved-source scans. Observation tables are compared explicitly, never silently reused.

Breadth-first search starts at the initial state and visits each reachable state once. If a forbidden state is reachable, the first visit has a shortest event sequence. If the queue empties without a violation, the visited set contains the initial state, is closed under every event, and excludes the forbidden states. Induction on sequence length gives safety for this model. This says nothing about eventual progress, fairness, real time or hidden state. The traversal uses a dense transition table and predecessor links. Its work after indexing is linear in states plus transitions.

The workspace summary uses `initial state` for a trace with no events. An event named `"initial state"` appears in quotes. Labels containing spaces or separators are quoted so a single event such as `"read → post"` stays distinct from two events. nit shows spaces in public output values and in labels with wide characters or leading, trailing or repeated spaces as `\x20` so they stay visible at line breaks. An ellipsis outside quotes marks omitted evidence. Use `nit verify --model FILE --json` to replay the full trace with the original labels.

### Check the actual starting state

Two implementations can have identical transition tables and start in different states. Emit **version 2 observations** whenever the implementation exposes its starting state. Keep the model at version 1. For example, this is the complete observation document for a one-state, one-event system.

```json
{"version":2,"initial":"idle","transitions":[{"from":"idle","event":"wait","to":"idle"}]}
```

Read the start from a fresh implementation instance. Copying the expected state from the model would hide an initialization defect. A known but different start is a counterexample before the first event, including when every supplied row agrees. The JSON report keeps the model's `initial`, the actual `observed_initial` and any row mismatch separate. A mismatch prefix still describes a path from the **model** start. Missing, null, duplicate or unknown starts in version 2 make the observation check inconclusive. nit validates the entire table before comparing either the start or the rows.

Version 1 observations retain their row-only meaning. Consumers requiring startup evidence should require `observations_verdict == "verified"` and a string `observed_initial` equal to `initial`. Check the overall verdict as well. A previous snapshot pin also detects removal of startup information.

A row mismatch shows a shortest prefix **from the model start** to the source of that row. If the observed start differs, the implementation may never reach that source. Diagnose the initial state first. An adapter should reject conflicting outcomes for the same state and event before deduplicating rows. nit cannot detect an outcome that the adapter silently discarded.

### Can the supplied rows actually reach a forbidden state?

With a complete version 2 or 3 observation table, read `observed_safety`. nit starts at `observed_initial` and follows the supplied transitions. It reports the number of states reached and a shortest `witness` to a state in the model’s forbidden set. The witness has zero events if the supplied start is itself forbidden. A null witness means that no forbidden state is reachable in that table. nit omits this check when it has no supplied start or cannot complete the comparison, including when a snapshot pin is stale.

In the order example the first mismatched row says `ship` from `shipped` has a different effect. The observed witness gives a replay from a fresh instance, `pay → ship → ship`. In general a row mismatch and an unsafe trace can involve different events. The top-level `witness` still follows the reference model. `observations_verdict` still measures agreement. An unsafe model can agree exactly with unsafe rows.

nit reuses the safety result when the starts and all transitions match. Otherwise it runs a separate breadth-first traversal of the supplied table and checks the visited states against the forbidden set. This check covers forbidden states only. It trusts the supplied monitor’s labels. To catch a clock that is consistently wrong, include an independent clock in the monitored state. A monitor that reads the same incorrect clock as the implementation can miss the violation.

### Can the supplied rows serve once and then stall?

For each goal in the model, nit replays that requirement from the supplied start using the supplied rows. The same validation and snapshot rules as for `observed_safety` apply. Missing goals have no corresponding result.

| Requirement | Reference | Supplied table | Evidence |
|---|---|---|---|
| `recover_to` | `recovery` | `observed_recovery` | Count of reachable states with a path back and a shortest trace to any loss of recovery |
| `must_reach` | `progress` | `observed_progress` | Tight first-visit bound and attaining trace, or an infinite avoidance |
| `must_recur` | `recurrence` | `observed_recurrence` | First visit and tight return bounds, or a prefix and a repeatable cycle that avoids the goal |

For example, take a queue with one event, `tick`. The model goes from `queue` to `served`, then alternates between `waiting` and `served`. If the supplied table instead stays at `waiting`, both tables serve once within a tick. The model returns within two ticks. In the supplied table, two ticks lead to `waiting` and every subsequent tick keeps it there. The recurrence witness gives that two-event prefix and one-event cycle.

These results describe the supplied data. nit reuses the reference search when the start and transitions agree, even if a public output differs. The comparison verdict still measures agreement. Two identical tables can share the same service failure.

### Detect stale observations on replay

An unchanged set of rows can still agree after a source edit. To guard a replay, generate the rows and capture a reference from the **same stable checkout**. Include the emitter, its implementation and any local dependencies that affect the rows. In the order example one file contains both the emitter and the implementation.

```sh
python3 order.py > observed.json
nit verify --model order.nit-model.json --observations observed.json \
  --observation-input order.py --json > reference.json || exit $?
pin=$(python3 -c 'import json; print(json.load(open("reference.json"))["snapshot"]["blake3"])')
nit verify --model order.nit-model.json --observations observed.json \
  --observation-input order.py --expect-snapshot-blake3 "$pin"
```

Keep the reference digest with the reviewer. The first command with `--observation-input` captures a digest and reports `snapshot.pin_checked=false`. Requiring the saved digest on replay reports `true` on a match. Any change to model bytes, row bytes, input names or input contents invalidates the pin, even whitespace. If the observation file is unreadable, malformed or bound to a stale pin, the combined request is incomplete. nit exits 2 and reports zero rows compared. This includes stale pins on failing models, which previously returned 1. Inspect `model_verdict` and the individual witnesses for independent model failures. A complete comparison with a counterexample exits 1. Only a complete passing check exits 0. Regenerate and review changed inputs before replacing a pin.

Repeat `--observation-input` for up to 128 regular files totaling at most 8 MiB. Use workspace-relative UTF-8 names without parent traversal, links, colons or control characters. Path components are joined with a forward slash. Argument order does not matter. Input names come only from the operator. nit never executes an emitter.

Reads are sequential. A digest cannot establish who generated the rows, ensure stable inputs during capture, cover omitted files or detect behavior outside the model. For example, a dispatcher may pass every signal transition while its UI routes a cancellation to the wrong train. Test the actual controls separately.

### Can every reachable state recover?

Add `"recover_to": "free"` to a version 1 model to ask whether some finite sequence of events can return every reachable state to `free`. Use a declared state name. Omitting this field keeps the original safety check. A null or unknown goal makes the check inconclusive. For example, a train can hold a track forever if its release operation stops working. Such a system might never collide. Recovery finds the stuck reservation.

nit traverses the reversed transitions once and validates the resulting distances against the original edges. Only the goal has rank zero. Every positive rank needs an edge to a rank one smaller. States with no rank must be closed under every event. The [Lean proof](../crates/nit-verify/proofs/Recovery.lean) shows these conditions characterize exactly the states with a route to the goal. The forward search checks states reachable from the initial state. The entire check after indexing takes linear time and space in the graph size. It makes no fairness assumption. An environment that always chooses to wait might never finish.

Inspect `recovery.recoverable_states` and `recovery.witness` for a shortest trace to a state that has no path back. `witness` at the top level concerns only forbidden states. The property applies to the submitted model. To check against a program, supply its complete transition table. `mismatched_rows` counts differing transitions, including unreachable ones. A missing `mismatch.model_prefix` (JSON null) indicates an unreachable source state. The comparison cannot see effects that the table omits.

### Can the operator recover in time?

Add `"recover_within": 3` alongside `"recover_to": "free"` to require a repair of at most three events from **every reachable state**. The limit must be an unsigned 32-bit integer. Zero allows only the goal itself to be reachable. A missing goal or an explicit null makes the input invalid. Omitting the limit preserves the unbounded check.

For example, a dispatcher might need to clear a fault, confirm the track is empty and release the reservation. A two-event limit fails if that is the shortest sequence available. The check assumes the operator can choose the repair events. Use universal progress for an adversarial event stream. Events have no wall-clock duration.

When every reachable state has a repair, `recovery.budget.worst` gives the state requiring the most steps, a shortest `prefix` to reach it and a shortest repair in `events`. Ties prefer shorter prefixes, then declared event order. A route over the limit is a counterexample even if safety passes. When some state cannot recover at all, `worst` is null and `recovery.witness` identifies a stuck state. Version 2 and 3 observations get the same check from their own start under `observed_recovery`.

To establish minimality, the checker also requires that no edge between finite ranks drops by more than one. The theorem `Recovery.bounded` proves the equivalence between meeting a rank limit and having a path within that limit under the certificate assumptions.

### Does every possible schedule reach the goal?

Add `"must_reach": "free"` to a version 1 model. From the initial state, **every infinite event stream** must visit the named state at least once. The initial state counts as a visit at step zero. Repeating an event that leaves the state unchanged can prevent progress forever. nit assumes no fairness. Missing, unknown or null values in a supplied field are invalid. Omit the field to skip this check.

For example, suppose a held track accepts either `release` or `wait`. A release always frees it. If waiting keeps the track held, recovery can pass while progress fails. If the third consecutive wait forces release, every stream reaches the free state in at most three events.

nit assigns the goal rank zero, then assigns a rank to a state once **all** its successors have ranks. Each new rank is one plus the largest successor rank. This gives a tight first-arrival bound and needs linear time and space after indexing. A remaining state always has an edge to another remaining state. Following such edges produces a loop.

- On success, `progress.max_steps` is the tight bound and `progress.longest` is an event sequence attaining it.
- On failure, follow `progress.witness.prefix` once to `progress.witness.state`, then repeat its nonempty `cycle` forever. This trace need not be shortest.
- Safety and recovery still cover reachable states **after** a first visit. The three properties can fail independently. Workspace JSON lists all failing properties in `failed_properties`. Run `nit verify --model FILE --json` to see complete traces.

The guarantee covers the submitted transitions. It says nothing about elapsed wall time or whether a program supplies events.

### Will the service complete another cycle?

Add `"must_recur": "free"` to a version 1 model to require infinitely many visits to `free` on **every** event stream. The first visit can happen at step zero. Each return needs at least one event. A self-loop on `free` counts as a return. Specify a short-lived completion state if a permanently idle system should fail this check.

For example, a track can start free and then stay occupied forever if a release never comes. In that case `must_reach` passes at step zero. Even `recover_to` can pass if a release is always possible. The recurrence check finds the occupation event and a loop that never frees the track.

nit checks the initial arrival, then considers every outgoing event at the target and uses the same ranks to bound the next visit. Because each visit begins the next segment at the same state, this covers all later visits. No scheduler fairness or wall-clock deadline is assumed.

- `recurrence.first_max_steps` and `first_longest` give the tight first bound and a trace from the initial state.
- `recurrence.return_max_steps` and `return_longest` give the tight positive return bound and a trace starting at the target. They are null if either guarantee fails.
- On failure, follow `recurrence.witness.prefix` from the initial state and repeat the nonempty `cycle` forever. The prefix includes a visit to the target if only the return failed.
- The optional properties are independent. A workspace scan lists `recurrence` in `failed_properties` even if a separate first-arrival check passed.

When both checks name the same goal, nit computes the ranks and first trace once. Each check still has its own verdict and witness. [Progress.lean](../crates/nit-verify/proofs/Progress.lean) proves that valid ranks bound the first visit tightly and that a closed set avoiding the goal permits an infinite stall. If the first bound is A and the positive return bound is R, every window of `max(A, R - 1) + 1` consecutive states contains a visit. The theorem `Renewal.ofRanks` derives this from the rank conditions. These are proofs about certificates under their stated assumptions. The Rust code that reads the model and validates them is tested separately.

### Can a public signal reveal a private choice?

[Visible.lean](../crates/nit-verify/proofs/Visible.lean) formalizes why comparing each state to a representative suffices. If their outputs agree and each event leads to states with the same representative, then starting states in the same class produce identical public traces. A differing observation after one shared sequence rules out such a certificate.

Use `visibility` to compare two distinct starting states in a deterministic version 1 model. nit checks the output before any event, then after every prefix of every sequence of shared events. Choose starts that differ only in the fact intended to stay private. Describe everything an observer can see in the output labels.

For example, both people see a waiting screen. Pressing `issue` should show the same receipt regardless of whether private assistance was requested.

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

Run `nit verify --model receipt.nit-model.json --json`. Change the second receipt value to `receipt-with-dot` and rerun. The shortest difference is now one event, `issue`. See `visibility.witness` for the events, both states and both outputs. An empty event list means the initial outputs differ. Safety, progress and recovery still use the original initial state. Repeat those checks with the other initial state if required.

Every state needs exactly one named output, including states unreachable from either start. Output labels may repeat. They use the same length and control-character restrictions as the state names. Equality is exact. To compare implementation data, supply **version 3 observations** containing only `version`, `initial`, `transitions` and `visibility` with the same two nested fields. nit compares both starts, every transition and every output, including unreachable entries. Check `output_comparison` separately from the transition counts. A missing output, duplicate row, null field or older observation format makes this comparison inconclusive. Version 3 requires a model with a public view.

For complete version 3 data with two distinct starts, `observed_visibility` checks the supplied pair against the supplied transitions and outputs. Its `witness` gives a shortest shared sequence distinguishing those starts, or null for agreement on every sequence. The reference result remains in `visibility`. A difference on an unreachable label may fail the row comparison without distinguishing the starts. A changed transition from the alternate alone can reveal a difference even when the primary avoids all forbidden states. When the supplied starts coincide nit reports a start mismatch and omits `observed_visibility`. It also omits that field for invalid or stale comparisons.

The search follows pairs of states in breadth-first order. It keeps a pair when it joins two previously separate classes. If a skipped pair could be distinguished by a suffix, that suffix would distinguish some earlier neighboring pair on the path connecting them. At most one fewer pairs than states need expansion. Before accepting equality, nit checks that the starts are related and every class agrees on its output and successor classes.

This checks a **single pair of starts** and the declared public labels. Unmodeled timing, logs and other channels remain outside the claim. The check is related to [secure information flow by self-composition](https://www-sop.inria.fr/everest/Tamara.Rezk/publication/Barthe-DArgenio-Rezk.pdf).

## Check a theorem

In Lean 4’s [dependent type theory](https://lean-lang.org/theorem_proving_in_lean4/Dependent-Type-Theory/), a proposition is a type that can depend on values such as the current claim store. Lean’s kernel checks that the proof has the type stated by the theorem.

Install the optional release once with `elan toolchain install leanprover/lean4:v4.36.0`. nit invokes this installed toolchain directly. It does not install dependencies or consult a project toolchain. The default time budget is 60 seconds.

```sh
nit verify --claim-policy --json
nit verify --trusted-lean crates/nit-verify/proofs/Claims.lean --theorem Claims.singleWriter --json
```

**Only pass Lean files and toolchains you trust.** Lean elaboration can execute code with your permissions. A temporary working directory and a cleared environment provide no sandbox. nit stages one source file with the installed standard library. It compiles with warnings treated as errors and uses a separate process to inspect the requested theorem in the compiled module. It rejects missing declarations, definitions, imported theorems and axioms outside `propext`, `Quot.sound`, `Classical.choice`, including dependencies on `sorryAx`. Review the statement and any assumptions explicitly. Read [Lean's guidance on proof validation](https://lean-lang.org/doc/reference/latest/ValidatingProofs/) for the trust boundary.

The built-in claim check uses [the model compiled into nit](../crates/nit-verify/proofs/Claims.lean). It proves that in a single serialized store starting empty, overlapping live exclusive claims always have the same owner. It also proves exclusion of another owner's region by a live exclusive file claim. Generations advance monotonically. Owner/path equality and deadlines are inputs. The check compares all 128 combinations of two claim kinds, owner equality, target overlap and expiry with the conflict predicate in the **running binary**. It does not prove path normalization, expiry arithmetic, caller behavior, reconciliation of separate stores, filesystem enforcement or the Rust compiler. Rebuild nit before checking a change to that code.

### Pin a reviewed Lean source file

A theorem can keep its name and printed statement when a definition it uses changes. For repeatable checks, review the entire trusted file and its imports. Record the reviewed file's BLAKE3 digest separately in a trusted location. You can use the `source_blake3` field from a reviewed run. Supply that saved digest on subsequent runs. Computing the expected digest from the current file each time would silently approve edits.

For example, the following command checks the LF-encoded `Claims.lean` revision reviewed here.

```sh
nit verify --trusted-lean crates/nit-verify/proofs/Claims.lean \
  --theorem Claims.singleWriter \
  --expect-source-blake3 ef95a4390a5d41309ee0d40138f437e1f82eff3e5786bfe4ffda7144ec24422b \
  --json
```

The optional flag takes exactly 64 hexadecimal digits in either case. It requires both `--trusted-lean` and `--theorem`. Invalid arguments exit 2. A mismatch also exits 2 and reports `inconclusive` before nit starts Lean. nit hashes the same bytes it stages for compilation, including proof text, comments and line endings. Review any changed file before approving a new pin. The pin covers only this source file. You still trust the toolchain, imports, selected theorem and expected digest. Lean can still run arbitrary code.

## Evidence and reproducibility

Build with `cargo build --locked -p nit -p nit-mcp` and use the binaries under `target/debug`. Run the following commands from the repository root.

```sh
cargo test --locked -p nit-verify --lib model::tests
cargo test --locked -p nit --test workspace_verification
python3 scripts/bench_verify_languages.py
python3 scripts/bench_verify_languages.py --quixbugs /path/to/QuixBugs
cargo test --locked --release -p nit-tui --lib saved_scan_benchmark -- --ignored --nocapture
python3 crates/nit/tests/agent_verification.py target/debug/nit
```

The last test uses pyte 0.8.2 on Unix with a local Codex protocol fixture. It exercises the actual terminal, not a hosted model. The full [proof workflow](../.github/workflows/proofs.yml) also runs real CBMC, Kani and Lean plus the order adapters and a deliberate regression.

In one local run the 16-grammar corpus classified all 192 supported conditions and abstained on the 48 unsupported ones. The independent finite oracle checks the chosen expressions, not all legal syntax. The checker also agreed with direct enumeration on all 729 total three-state, two-event transition tables in the test family. These are focused checks. On [QuixBugs at 4257f44](https://github.com/jkoppel/QuixBugs/tree/4257f44b0ff1181dedaedee6a447e133219fcebf) it parsed all 160 Java and Python files across defective and corrected versions. Only two of the 80 defective files had a modeled condition, and no constant-branch findings distinguished the defects. This test did not run the benchmark's programs.

On an Apple M4 Max with Rust 1.88.0, release optimizations, debug information and LTO disabled, median times over seven runs were 40.10 ms with an empty analysis cache, 33.26 ms warm, 60 µs for a one-file agent edit and 33.55 ms for a full scan after agent work. The synthetic project had 1,000 small files, 37,250 bytes and 500 guards across five languages. This includes discovery for full scans, reading, hashing, reporting and revalidation. It excludes editor startup, model latency and UI delivery. The OS file cache was uncontrolled. These numbers are a local reference, not a speed guarantee.

## Design references

- [Why3](https://www.why3.org/) and [Viper](https://viper.ethz.ch/) separate language front ends from proof infrastructure. nit currently shares a small condition model and a separate state-table format. A translation must preserve source semantics before a theorem can be attributed to the implementation.
- [TLC](https://lamport.azurewebsites.net/tla/tools.html) and [Apalache](https://apalache-mc.org/docs/apalache/index.html) illustrate explicit and symbolic checking. Explicit exploration is sufficient for the limited state tables here.
- [Tree-sitter](https://tree-sitter.github.io/tree-sitter/) and [Boogie's work on caching verification results](https://www.microsoft.com/en-us/research/publication/fine-grained-caching-verification-results/) motivate reuse. nit keeps separate bounded caches for full scans and agent turns, revalidating content digests. It makes no cross-file dependency inference.
- [Unicode source handling](https://www.unicode.org/reports/tr55/) and [Semgrep's generic matching limitations](https://semgrep.dev/docs/writing-rules/generic-pattern-matching) inform text-only warnings. [SV-COMP](https://sv-comp.sosy-lab.org/2026/rules.php) motivates separate attention to correctness, witnesses and resource use. These results do not constitute competition participation.

## Reproduce the checker tests

From the repository root with nit built and the optional Lean toolchain installed, run the following commands.

```sh
target/debug/nit verify --trusted-lean crates/nit-verify/proofs/GuardDomain.lean --theorem GuardDomain.representatives
target/debug/nit verify --trusted-lean crates/nit-verify/proofs/Recovery.lean --theorem Recovery.safeRecovery
target/debug/nit verify --trusted-lean crates/nit-verify/proofs/Recovery.lean --theorem Recovery.bounded
python3 scripts/check_guard_domains.py target/debug/nit --native
python3 crates/nit/tests/agent_verification.py target/debug/nit --cbmc "$(command -v cbmc)"
```

The [integer-domain theorem](../crates/nit-verify/proofs/GuardDomain.lean) covers one group of integer variables. For any assignment, finite representatives preserve strict order in both directions and fix every literal. Ties are therefore preserved too. The theorem does not check parsing, grouping, witness formatting, the Rust compiler or arithmetic in the original program. nit abstains when the solver budget would be exceeded.

The deterministic test generates Boolean and integer expressions for Python and C and checks witnesses against independent enumeration. `--native` requires a C11 compiler and also compiles the generated C formulas. Only formulas constructed by this script run. No scanned project code is executed. Check the reported counts and require zero discrepancies. The terminal test requires Python 3.9+, pyte 0.8.2 and a trusted CBMC. It uses a local protocol fixture for agent writes, including a boundary error, its repair and a shared header change. It checks that unrelated edits and reads do not rerun the proof.

## Run a regression suite of models

Use a directory of finite-state models for an explicit batch. This command leaves the editor’s automatic and workspace limits unchanged.

```sh
nit verify --model-dir models --model-dir regression/cases --json > suite.json
```

nit lists direct entries ending in `.nit-model.json` in each named directory. It preserves directory argument order and sorts paths within each directory. Nested directories are outside the selection. Supply each directory explicitly. Choose stable, trusted directories. nit rejects a link as the final directory or model entry. A batch reads files over time and is not an atomic snapshot.

The command retains the file list and checks each model independently, one at a time. The 8 MiB per-file limit still applies. There is no shared source-scan byte budget. The command never runs project code. For comparisons with observations, use the individual `--model` command.

Each entry of `models` in a completed JSON report contains `path` and either the full `report`, including the input digest and any witnesses, or a read `error`. The summary counts verified, counterexample and inconclusive results. Exit 0 means every selected model verified. Exit 1 means at least one counterexample and no inconclusive inputs. Exit 2 means the batch was incomplete, including any empty or repeated directory, unreadable model or invalid document. A selection failure returns an inconclusive verdict and reason before checking any models. Read the exit status and the complete document before accepting a batch.
