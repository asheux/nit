# How nit will check an agent’s work

We want to answer a simple question. Did the agent finish the task correctly, on time, and with only the access you gave it?

A reviewer should be able to check each requirement, see which files changed, and repeat the checks. An agent saying “done” is never enough on its own.

## What works today

You can [give a team a task](SWARM.md), [compare different solutions](MULTIWAY.md), and [review the changes](QUALITY.md). A team can share the investigation while one agent edits the files. You can also [require a check before the team finishes](VERIFICATION.md).

You still need to say what the code must do. A check can only cover the rules and cases it examines. If an agent reports that a command passed, confirm the result yourself.

## What we plan to change

The following changes are planned. Each step includes a way to tell whether it works.

### 1. Make Stop dependable

Stopping a task should also stop pending work and retries. Unrelated tasks should keep running.

Stop a task at each stage. Let a late reply report success, then repeat with a failure. Neither reply should start another agent or allow another edit for the stopped task.

### 2. Check that a test catches the right mistake

Before anyone edits a file, agree on each requirement, its assumptions, and a way to check it. Give each requirement a number so a second reviewer can follow it through the results.

Run the check on a version with a known mistake. It must fail because of that mistake. A build error, a timeout, or a test that never reaches the relevant code tells us nothing about the rule.

### 3. Tie results to the files that were checked

Run approved commands in a separate copy of the project. Record the exact changes, commands, tools, and versions of the libraries they use. Limit the files, time, and network access available to each command.

Change a file while a check runs, skip a required check, or have an agent claim success without running it. In each case the task should stay open.

### 4. Decide when extra agents help

Compare one agent, a team of a fixed size, and a team whose size depends on the task. Give each the same time and spending limits. Keep one writer unless the agents edit separate copies.

Use extra agents only if they finish more tasks correctly or lower the cost for similar results. They must stay within the same permissions and avoid overwriting each other’s changes.

### 5. Support more languages

Start with Rust, C, and C++ projects that need their own build settings. Keep using the current C and C++ checker, CBMC, until [Boundscope meets the requirements](https://github.com/ArcX-Research/boundscope/issues/1).

Then evaluate [OpenJML for Java](https://www.openjml.org/tutorial/Introduction) and [Gobra for Go](https://github.com/viperproject/gobra).

For each tool, publish what it can check and where it can fail. Try correct and incorrect examples, unsupported features, outdated results, and checks that run out of time. Label Python searches for failing inputs and JavaScript tests separately so readers know what each result means.

## What a reviewer should see

For every requirement, show who requested it, which files it affects, what the check assumes, how to repeat it, and what remains uncertain. Distinguish these outcomes.

| Result | Meaning |
| --- | --- |
| Proved within a model | The rule holds under the assumptions in the model. |
| Tested | The examples we ran passed. |
| Contradicted | We found a case that breaks the rule. |
| Skipped | The check didn't run. |
| Inconclusive | The check ran but couldn't settle the question. |

## Compare results before a release

1. **Choose tasks before changing nit.** Include small fixes, changes across files, reorganizations, unclear requests, and cases where the right action is to stop. Use both public and private tasks. Save whole repositories and later changes for a final test.
2. **Make the comparison fair.** Start each run from the same files. Keep the tools, model, effort setting, access, time, and spending limits the same. Vary the order, repeat the runs, and count failures and timeouts.
3. **Check the answers independently.** Keep the final tests and expected results out of reach of the agent writing the code. Hide which approach produced each change from reviewers. Record any cases where an agent saw the answers.
4. **Count the full cost.** Compare approaches on the same tasks and report how results vary by repository. Include the following measures.
   - Correct completions, mistaken claims of success, user interventions, and newly broken behavior.
   - Time to the first useful result, the median total time, and the time within which 95% of runs finish.
   - Cost per correct completion, including money spent on failed attempts.
5. **Stop the release for serious failures.** These include unauthorized edits, work restarting after cancellation, missing evidence, and accepting a result for an older version of the code. A faster approach must still meet every requirement.

Publish the sample tasks, scripts, early results, missed cases, and changes made after seeing the results. Repeat the comparison with fresh tasks after tuning.

The [source review experiments](QUALITY.md#run-the-source-analysis-examples) cover one part of this plan. We have yet to compare complete tasks across editors.
