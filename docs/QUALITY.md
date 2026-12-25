# Review source changes

Run these commands in a trusted checkout. They do not build the project, call a model or run a checker.

```sh
nit quality
nit quality --limit 5 --json
nit quality examples/verification/fits.c
```

With no paths, Nit reads the saved working tree against HEAD under the current directory. This combines staged and unstaged changes, includes nonignored untracked files and inspects both sides of deletion boundaries. New files and explicit paths get whole-file analysis. Explicit paths work outside Git.

For example, change the last `<=` in [fits.c](../examples/verification/fits.c) to `<` in a scratch checkout. Run `nit quality`. The comparison appears at line 2. A request exactly filling the remaining space now fails. Ask which behavior the specification requires, then run [the same proof harness](VERIFICATION.md) on each version. The structural counts are identical.

## What gets prioritized

1. Matched functions containing selected substitutions come first. Nit reports the current line, kind and allowlisted operator spellings. It omits literal values and call names. Look at equality, range limits, argument types, short-circuit behavior and side effects.
2. Next, Nit sorts by a nesting-weighted control-flow count, then by raw control-flow nodes. Each recognized control node contributes one plus the number of enclosing control nodes within that function. Grammars differ. Counts can include returns and nested functions. This is a reading aid, without a universal threshold.
3. Read `skipped`, `comparison_skipped`, `files_over_limit` and `non_utf8_paths` in JSON. Empty output never authorizes a merge. The default list has 10 entries. Use `--limit` from 1 to 100. Nit reports up to eight substitutions per range and the omitted count.

Nit matches named functions conservatively. Comments and layout are ignored. Reordered operands, ambiguous scopes, additions and deletions, unsupported expressions and larger rewrites can yield no substitution hint. A renamed helper can be flagged even if behavior is unchanged. Some parsable languages have no recognized function nodes. Parsing does not establish that code compiles.

The CLI considers up to 64 files, preferring likely code over deletions and known generated names. It limits files to 1 MiB, with separate 16 MiB budgets for current and baseline sources. It caps other Git output at 8 MiB per invocation. The editor uses the single-source analysis on open, save, turn completion and workspace scans. STATS shows up to three ranges. FILES shows the top range per file. Prompt context is scoped to the task and can be stale. Run the CLI on the saved diff for substitutions.

## Why Nit retired simulation scores

The old simulation tier changed for just one of 16 Rust edits that broke a checked output. Nit removed the scoring code and ignores cache entries containing those scores. Replace any explicit `genome` verification gate with a [real check](SWARM.md#verification-gates).

The following results are historical. At revision `2e46add`, a release build on one Apple Silicon Mac analyzed three Rust files containing 34 function-like nodes. Median time over seven alternating warm in-memory batches was **4.09 ms for source analysis and 116.72 ms including the old simulation**. The benchmark checked that both paths produced equal function ranges and counts. It excluded disk, Git, process startup and UI costs.

### Paired Rust edits

The study compiled four Nit files and their variants, then checked selected outputs with independent assertions. A failure witnesses a behavior change. Passing establishes agreement only for those inputs. The table counts pairs in which a signal changed or a substitution was flagged.

| Edit group | Pairs | Token sequence | Structural counts | Simulation lifetime | Simulation tier | Substitution |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Identical repeat | 4 | 0 | 0 | 0 | 0 | 0 |
| Format, comment or rename | 12 | 4 | 0 | 0 | 0 | 1 |
| Equivalent rewrite on checked inputs | 4 | 4 | 1 | 1 | 0 | 2 |
| Broken checked output | 16 | 16 | 2 | 2 | 1 | 13 |

The substitution detector initially flagged 10 of 16 failing edits. We added bitwise and call changes after inspecting misses. The final version flagged 13 and also flagged three passing edits. The simpler token baseline caught all 16 at the cost of flagging eight passing edits. Neither is a correctness classifier. Full results include the missed operand swap and two deletions.

### External repair pairs

The [QuixBugs benchmark](https://github.com/jkoppel/QuixBugs/tree/4257f44b0ff1181dedaedee6a447e133219fcebf) supplies faulty and corrected versions of the same 40 algorithms in each language. The study compared the sources without running them.

| Language | Structural counts changed | Additional pairs with substitutions | Pairs with two measured tiers | Higher / lower / tied after repair |
| --- | ---: | ---: | ---: | ---: |
| Python | 25/40 | 6 | 2 | 0 / 0 / 2 |
| Java | 27/40 | 8 | 17 | 1 / 1 / 15 |

No substitution fired on the 40 added-comment controls per language. Comparing whitespace-separated words flagged every repair and every added comment. Many files were too small for the old simulation. Some pairs also change package declarations, imports or documentation. These measurements describe **edit coverage**. We inspected cases during development, so neither dataset estimates accuracy on future defects. The languages share algorithms.

## Run the source analysis examples

In a trusted Nit checkout, run these commands from the repository root with the pinned Rust toolchain. `quality_bench` times seven warm batches of source analysis. `quality_edits` invokes `rustc` and runs probes on three of the four original Rust modules. The fourth module was removed with the visualizer, leaving 27 pairs across text truncation, line indexing and model discovery. It reports changes to structural counts, substitution hints and token sequences. The examples omit the retired simulation columns. Results can change as the source files evolve.

```sh
cargo build -p nit-core --release --locked --examples
target/release/examples/quality_bench crates/nit/src/verify.rs crates/nit-verify/src/cbmc.rs crates/nit-verify/src/kani.rs
target/release/examples/quality_edits
```

For the paired Python and Java comparison, `quality_pairs` reads the two directories and prints JSON. It never runs the downloaded programs.

```sh
Q=$(mktemp -d)
git clone https://github.com/jkoppel/QuixBugs.git "$Q"
git -C "$Q" checkout --detach 4257f44b0ff1181dedaedee6a447e133219fcebf
target/release/examples/quality_pairs "$Q/python_programs" "$Q/correct_python_programs"
target/release/examples/quality_pairs "$Q/java_programs" "$Q/correct_java_programs"
```

## Research context

[Muñoz Barón and colleagues](https://arxiv.org/abs/2007.12520) found stronger evidence relating cognitive complexity to comprehension time and perceived difficulty than to correctness. Nit uses its own syntax proxy. [Kamei and colleagues](https://das.encs.concordia.ca/pdf/Kamei_TSE2013.pdf) studied change-level prioritization. [Google’s mutation-testing work](https://research.google/pubs/state-of-mutation-testing-at-google/) motivates evaluating the actual tests on small changes. None of these studies validates Nit’s metric.

Before using a detector to block changes, freeze it and compare with changed lines, token differences and complexity alone on later, independently labeled projects. Measure confirmed issues per reviewer minute, recall at a fixed review budget, false alarms, abstentions and runtime. Report results by project and language, including regressions. See [the evaluation plan](ROADMAP.md).
