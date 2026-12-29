# Compare two approaches before an agent acts

Use `@shadow` to get two independent proposals, a comparison and a review before your selected agent answers. A full review sends **five requests to the model**.

1. In **Agent Ops → Roster**, choose a Codex or Claude model and press **Enter**.
2. In **Agent Chat**, send a question about your project.

   ```text
   @shadow How should the importer report an incomplete record so a user can find the right line in the original file?
   ```

3. Watch **Proposing**, **Judging**, **Reviewing** and **Finalizing**. Open **Agent Ops → Artifacts → REPLY** for the full answer.

The two proposals can run together. A third agent compares them and a fourth checks the choice for gaps. nit requests read-only access for all four. Claude can read files and search by name or content, including built-in guides. nit omits any [external tool servers](SUBSTRATE.md#mcp-tools) you configured.

Only the selected agent replies in chat. It receives the original request and the advice, then uses its [usual permissions](SECURITY.md#choose-access-in-agent-chat). If a review step fails, the agent may receive just the original request. Check the stage messages to see what ran.

## When it starts automatically

After [team selection](SWARM.md#start-from-one-prompt), eligible single-agent requests can trigger review if they exceed 500 characters or contain `refactor`, `migrate`, `rewrite`, `implement`, `overhaul` or `restructure`.

Use `@single MESSAGE` to skip review. nit also skips review for messages to everyone, follow-ups to an active team, `@new` and `@queue`. Each agent can have one shadow review in progress. Further requests can queue.

To compare edits, [try them in separate copies of your project](MULTIWAY.md).
