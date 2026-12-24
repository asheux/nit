# Compare source revisions

Nit reports function ranges and counts from a syntax tree. Its weighted flow adds one plus the surrounding control-flow depth for each recognized control-flow node. Counts may include returns and nested functions, depending on the grammar. They help locate code that takes effort to read. A lower count cannot establish better behavior.

For tracked changes, Nit compares the saved source to HEAD. It flags selected operator, literal and call substitutions in matched functions when other body tokens align. It leaves literal and call names out of the report. A helper rename can still trigger a call change. Unmatched functions, reordered variables and larger rewrites may produce no substitution hints.

Check the original source. Run relevant tests even when a comparison is empty. Use the genome-quality skill for review steps.
