# How Nit will measure autonomous coding

A successful task solves the request in a clean checkout, stays within its permissions and budget, and gives a reviewer enough evidence to reject a wrong answer. The unit of measurement is a completed task. More agents, a larger diff and lower complexity earn no credit on their own.

## What works today

A fresh request can select a bounded team with one writer. Existing conversations retain context. The [source review](QUALITY.md) locates changes. An operator can require a [local proof](VERIFICATION.md) during a swarm. Multiway tries alternatives in worktrees. These capabilities have separate limits. The editor does not automatically turn arbitrary prose into a complete specification or verify every edit. Command-gate reports from models still need independent confirmation.

## Delivery order

| Milestone | Implementation | Release test |
| --- | --- | --- |
| 1. Make stop dependable | Carry cancellation through every worker, fallback and pending queue. Distinguish a stopped turn from an infrastructure failure. | Stop each stage with a delayed success and a delayed failure. No new writer or fallback may start for that request. Unrelated work must continue. |
| 2. Challenge the specification | Give each requirement a stable ID, a check, explicit assumptions, a negative control and an independent reviewer. Pin the accepted specification before editing. | A known bad implementation must violate the intended assertion. A broken build, timeout, unrelated failure or vacuous check cannot satisfy the control. |
| 3. Check the actual patch | Run approved build, test and proof commands in an isolated worktree. Supply only approved tools, files, time and network access. Bind evidence to the patch, dependencies, tool versions and exact command. | Change an input while a check runs, omit a required check, or forge a success in model text. All three must leave the task incomplete. |
| 4. Choose parallelism by measured benefit | Estimate which investigations can run independently. Keep a single integrator unless writes are isolated. Compare serial, fixed-size and adaptive plans at equal budgets. | Adopt a route only if it improves independently verified completion or lowers cost at comparable completion. No overlapping edits or additional permissions. |
| 5. Expand language coverage | Select tools by the property they can check. Start with project-aware Rust and C/C++ builds, then assess Java contracts with [OpenJML](https://www.openjml.org/tutorial/Introduction) and Go with [Gobra](https://github.com/viperproject/gobra). Keep Python symbolic exploration and JavaScript property tests separately labeled. | Publish supported features, assumptions and failure modes per adapter. Run a shared suite of valid, invalid, unsupported, stale and timed-out cases. Keep CBMC until [Boundscope meets the integration requirements](https://github.com/ArcX-Research/boundscope/issues/1). |

A reviewer should be able to read one row per requirement showing its origin, affected files, accepted assumptions, evidence, unresolved risk and the command needed to reproduce it. A check can be proved within a model, tested on selected examples, contradicted, skipped or inconclusive. Preserve these distinctions when summarizing a task.

## Benchmark before promoting a feature

1. Freeze the task mix and acceptance criteria before implementation. Hold out whole repositories and later changes. Use documented public tasks plus independently created private tasks. Include small fixes, multi-file changes, refactors, ambiguous specifications and tasks where the correct response is to stop.
2. Replay the same clean revision and tools for one agent, fixed teams and adaptive routing. Hold model, effort, permissions, time and spend constant. Randomize order, run repeated trials and retain failures and timeouts.
3. Keep hidden tests and their expected outcomes outside the writer’s reach. Run them independently. Have reviewers assess patches without knowing which route produced them. Record any leaked task or compromised test separately.
4. Report verified completion, false claims of completion, user interventions, regressions, time to first useful result, p50 and p95 end-to-end latency, and total cost per verified completion including failed attempts. Group uncertainty by repository and show paired differences. A faster workflow that loses requirements fails promotion.
5. Treat unauthorized writes, work restarted after cancellation, missing required evidence and accepted stale results as release blockers. Publish the fixtures, scripts, pilot results, known misses and changes made after seeing the data. Re-evaluate on fresh tasks after tuning.

[Source review experiments](QUALITY.md#run-the-source-analysis-examples) are an initial component-level comparison. An end-to-end advantage over other editors remains to be demonstrated.
