# Review source changes

Run `nit quality` to find lines worth reviewing before you commit. For example, changing `<=` to `<` can reject a request that used to fit exactly. The command points to the change so you can decide which behavior you want.

## Try it on your project

1. Save your edits. In a Git project you trust, run the following command from the directory you want to review.

   ```sh
   nit quality
   ```

2. Open one of the suggested files at the line shown. Check which inputs take each path through the function.
3. Run the relevant tests or [check a rule directly](VERIFICATION.md). The report can miss mistakes, and a suggested change can be correct.

nit compares saved files with the last commit. It includes staged and unstaged edits, new files that Git doesn't ignore, and the code around deleted lines. It reads the source without building your project, running a proof, or contacting an AI model.

### See what a changed comparison looks like

In a spare copy of the nit repository, open [fits.c](../examples/verification/fits.c). On line 2, change `requested <= capacity - used` to `requested < capacity - used`. Save and run `nit quality` from the repository root.

Look for this line in the output.

```text
L2  comparison  <= → <
```

Suppose a buffer holds 10 bytes and already contains 6. The old code accepts 4 more bytes. The new code rejects them. Both have the same number of checks.

Run the [same check](VERIFICATION.md#try-a-failing-implementation-first) on both versions to see which one meets the rule.

### Review one file or save a report

To review an entire file, give its path. This also works outside Git. The example uses a file in the nit repository.

```sh
nit quality examples/verification/fits.c
```

To get the top five suggestions as structured data, run this command in a Git project.

```sh
nit quality --limit 5 --json
```

## How nit sorts the results

nit lists functions with certain small changes first. Then it lists the functions with more decisions nested inside each other.

| In the report | How to read it |
| --- | --- |
| Changed comparison or operation | Look at the line shown. Try an input on the boundary or check whether a different function now runs. |
| `weighted flow` | Each decision counts once, plus one for each surrounding decision in the same function. A check inside a loop adds more than the same check on its own. |
| `control nodes` | The count before adding extra weight for nesting. nit uses this to break ties. Each language has its own rules for what counts. |

Some languages count returns or nested functions. Others have no function names nit can match. Use the numbers to choose what to read first. There is no score that means a change is safe.

### What the report can miss

nit compares functions by name and ignores comments and spacing. It shows symbols like `<=`, omitting nearby values and function names. It may flag a simple rename and miss a larger rewrite, a deletion, new code, or two values swapping places.

For new files and paths you name, nit reviews the whole file. To compare versions, save your changes and run `nit quality` without a path.

The editor reads one version of each file at a time. **Stats** shows up to three sections. **Files** shows the top section in each file.

### Check what nit skipped

The JSON report lists skipped files and comparisons in `skipped`, `comparison_skipped`, `files_over_limit`, and `non_utf8_paths`. Check those fields even if the suggestions list is empty.

| What nit reads or shows | Limit |
| --- | --- |
| Suggestions | 10 by default. Set `--limit` to a number from 1 to 100. |
| Changed operations per section | Up to 8, plus a count of those left out |
| Files | Up to 64. Likely source files come before deletions and known generated files. |
| File size | 1 MiB per file |
| Total source size | 16 MiB for current files and another 16 MiB for the previous versions |
| Other output from Git | 8 MiB each time nit runs Git |

## Why nit retired simulation scores

An older version of nit assigned a score by simulating how the code might behave. The score category changed for only **1 of 16** edits that broke a checked result. nit removed the scoring code and ignores old scores. If your team still requires a `genome` check, [choose a supported check](SWARM.md#verification-gates).

The simulation also took time. At Git revision `2e46add`, reviewing three Rust files on an Apple silicon Mac took a median of **4.09 ms**. Including the simulation took **116.72 ms**. Both versions found the same 34 function-like sections and returned the same counts.

We used a release build, kept the source in memory, and alternated the two approaches for seven batches after warm-up. We excluded disk access, Git, startup, and drawing the results.

### What changed in the Rust examples

We compiled four Rust files and their edited versions, then checked selected outputs. Each number below counts how many pairs changed a measurement or triggered a suggestion. A passing result only covers the inputs we tried.

| Edit | Pairs | Code symbols changed | Structure changed | Simulation length changed | Score category changed | Suggested for review |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Identical repeat | 4 | 0 | 0 | 0 | 0 | 0 |
| Formatting, comment, or rename | 12 | 4 | 0 | 0 | 0 | 1 |
| Rewrite with the same checked outputs | 4 | 4 | 1 | 1 | 0 | 2 |
| Broken output | 16 | 16 | 2 | 2 | 1 | 13 |

The first set of rules caught 10 of 16 broken edits. After examining the misses, we added checks for changes to bit operations and function calls. That brought the count to 13, with three suggestions on passing edits. Swapping two values and deleting code in two cases still went unnoticed.

Comparing the sequence of code symbols caught all 16 broken edits. It also flagged eight passing edits.

### Check fixes from other projects

[QuixBugs](https://github.com/jkoppel/QuixBugs/tree/4257f44b0ff1181dedaedee6a447e133219fcebf) provides broken and corrected versions of 40 algorithms in each language. We compared the source files without running them.

| Language | Structure changed | Extra pairs found by checking operations | Pairs with two simulation scores | Higher, lower, or tied after repair |
| --- | ---: | ---: | ---: | ---: |
| Python | 25/40 | 6 | 2 | 0, 0, 2 |
| Java | 27/40 | 8 | 17 | 1, 1, 15 |

We also added a comment to each program. Checking for changed operations ignored all 40 comments in each language. Comparing words separated by spaces flagged every repair and every comment.

Many programs were too small to score. Some repairs also changed package names, imports, or documentation. Both languages used the same algorithms, and we saw examples while developing the checks. These counts describe which edits we noticed. They cannot predict how often nit will find a bug in your project.

## Run the source analysis examples

Follow the [build instructions](REPO_HEALTH.md#build-the-editor-you-will-test) to get a copy of nit and set up Rust. Run these examples from the top level of the project.

1. Build the examples.

   ```sh
   cargo build -p nit-core --release --locked --examples
   ```

2. Measure how long it takes to read three files. The program repeats the analysis seven times after warm-up.

   ```sh
   target/release/examples/quality_bench crates/nit/src/verify.rs crates/nit-verify/src/cbmc.rs crates/nit-verify/src/kani.rs
   ```

3. Compile and run the Rust comparisons.

   ```sh
   target/release/examples/quality_edits
   ```

   The example checks 27 pairs across three remaining parts of nit. The fourth was removed with the visualizer. Look for changes in structure, suggested operations, and code symbols. The current examples omit the old simulation scores. Results can change as the files evolve.

To repeat the Python and Java comparison, run these commands in a shell with Git and `mktemp`. They download a specific version of QuixBugs to a temporary directory. The last two commands read the files and print JSON without running the downloaded programs.

```sh
Q=$(mktemp -d)
git clone https://github.com/jkoppel/QuixBugs.git "$Q"
git -C "$Q" checkout --detach 4257f44b0ff1181dedaedee6a447e133219fcebf
target/release/examples/quality_pairs "$Q/python_programs" "$Q/correct_python_programs"
target/release/examples/quality_pairs "$Q/java_programs" "$Q/correct_java_programs"
```

## Further reading

- [Muñoz Barón and colleagues](https://arxiv.org/abs/2007.12520) found that code complexity was more closely related to how long people took to understand code and how difficult they found it than to whether it worked.
- [Kamei and colleagues](https://das.encs.concordia.ca/pdf/Kamei_TSE2013.pdf) studied which changes to review first.
- [Google’s work on mutation testing](https://research.google/pubs/state-of-mutation-testing-at-google/) describes introducing small mistakes to see whether tests catch them.

These studies don’t measure nit. Before using suggestions to block a change, [test them on new projects](ROADMAP.md).

Compare nit with simply reviewing changed lines, changed symbols, or complex functions. Give each approach the same review time. Record issues found, misses, false alarms, skipped cases, and running time for each project and language.
