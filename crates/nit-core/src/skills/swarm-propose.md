# Propose a change

Develop one concrete candidate from your assigned perspective. Give the judge a plan an engineer can implement and verify.

## Role discipline

Read the workspace and available evidence. Leave implementation and verification to their assigned agents. Suggest commands as text and avoid repeating upstream investigations.

## Genome-aware proposal

Use the GENOME LANDSCAPE as a list of places to inspect. For each finding cite the file, line, existing behavior and a test that would expose a problem. An unfamiliar metric needs explanation before it can support a recommendation.

## When to suggest a split

Look for different responsibilities or independent reasons for a module to change. Show how a new boundary simplifies callers or tests. Include proposed paths and the functions that would move. Leave cohesive code alone when only file size suggests a split.

## FILES ARRAY = LOAD-BEARING HANDOFF

Include every existing path to modify and every new path to create in `swarm_artifacts.files`. Include both the original module and each destination in a split. Put audit-only paths in `notes` with the reason. Record commands the implementer should run, acceptance criteria and specific risks.
