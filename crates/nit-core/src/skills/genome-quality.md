# Review changed functions

Run `nit quality --json` from the checkout. Start with the functions that changed in the current task. Use explicit file arguments for a whole-file scan outside Git. Confirm that the expected files were analyzed, including any skipped files or truncated results.

1. Read the diff and the caller. Identify which inputs reach a changed branch. Check assumptions, error handling and side effects.
2. For a comparison change, exercise equality and the nearest valid inputs on either side. For an arithmetic change, check ranges, rounding and overflow. Check short-circuit behavior, side effects and error propagation when a call or logical operator changes.
3. State which observable outcome is required. Run a regression test that distinguishes the two versions. Where available, use a reviewed proof harness and report its assumptions and bounds.
4. Cite the path, lines, input and evidence. Label untested hypotheses clearly. Never request changes solely to lower a count. Preserve cohesive code and useful comments.

The genome-encoders skill covers the limits of syntax comparisons.
