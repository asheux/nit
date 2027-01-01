# How nit chooses who works next

Imagine a game with three timing bugs. The planner gives three independent
traces to one worker. Two other workers are free. They can take one trace
each while the original worker keeps the first. All three still send results
to the same judge. The writer waits for that decision.

On the [local board](SUBSTRATE_TESTING.md#watch-a-swarm-on-the-local-board),
open **Tasks** and choose **Reassigned**. Select a task to see who was
originally assigned, who received it, the reason and how many steps remain
on its longest path. Search by either worker's name. The record also lives
in `tasks[].schedule` in `.nit/swarm/<mission-id>/run.json`. Old reports
without a record still open.

## Choose roles by the result

A worker can do different jobs at different steps. Start with the output
you need. Each step should have a result that someone will use.

| When you need to… | Role | Example |
| --- | --- | --- |
| Understand the inputs | `analyze` | Find the dates and decisions in meeting notes. |
| Produce content in a reply | `draft` | Translate a letter or write two exhibit labels. |
| Compare a result with a rule | `check` | Check prices against a catalog and flag missing items. |
| Explore alternatives | `propose` | Suggest a different route for a trip. |
| Choose between options | `judge` | Compare routes for cost and travel time. |
| Find outside evidence | `research` | Find sources for claims in a report. |
| Run a reproducible experiment | `computational-research` | Measure how long a process takes with different inputs. |
| Combine work and save requested changes | `integrate` | Save the agreed edits to the requested local file. |
| Look for problems | `review` | Find missing steps in the saved guide. |
| Run executable checks | `test` | Replay the game and check its final score. |

The first three roles return text. They cannot write files. For experiments
use [a computational research mission](SWARM.md#research-missions). The
planner writes the final answer. A simple question can use a single worker.

For example, try this with a catalog in your working folder.

```text
@swarm 8 No edits. Use catalog.md to write two museum labels for visitors aged 12 and up. Extract the facts once, draft each label separately and have a different worker check names, dates and the 25–45 word limit. Return both labels in chat.
```

One worker can extract the facts. Two can draft at the same time.
One can check both labels together. Including the planner, that uses five
of eight places. The remaining three can take other work. Ten facts in
a catalog can belong to one label. Give the team a list headed `Tickets:`
only when you intend separate assignments.

### Split a large review

Give each worker a question that can be answered on its own. Say what
evidence to return and what the reviewer should check. For example,
try this in a folder with a catalog.

```text
@swarm 100 No edits. Check the dates in catalog.md. Group the entries by decade. Check each decade independently and cite the lines for each discrepancy. Have a separate reviewer check the findings against the catalog. Report missing dates, disagreements and corrections in chat.
```

For read-only work, the planner can give nit a shared instruction and a
list of independent questions. nit removes blank entries and exact repeats
within that list. It distributes the questions as workers become available.
For a long list, separate workers combine small groups of results before
one worker compares the groups. The reviewer receives that comparison.
Open the individual tasks on the board to check the original evidence.

This works best when each part has its own evidence. If every step depends
on the previous one, extra workers may stay idle. A large team can also
repeat the same mistake. Ask for sources and specify a way to check them.

### Check who reviewed the work

For a `check`, nit follows the inputs back through earlier tasks. If a
worker wrote a draft and someone else summarized it, both contributed to
the summary. nit looks for a third worker to check it. A worker who
contributed can still check their own work if pinned or if no eligible
peer is free. The board flags this as **Self-check**, including for
reviews and tests. Different workers can use the same model.

If the work stays in chat, a worker who was suggested for file edits can
check a draft instead. A writer you chose stays reserved. The checker gets
the draft text, even when its author also sent a summary. Any limits you
set on the amount of text still apply.

If two reviewers each have a specific file to review in a parallel plan,
each gets results from their assigned writer. A reviewer with no writer
assigned waits for all the writers. Your workspace can override this
behavior with its own role dependencies.

## Send a follow-up to the right person

During a mission, try “Drafter, shorten the French label” or “Ask the
analyst to compare prices.” nit uses the role and task titles to narrow
the list. “Drafter, shorten the Pier 2 notice” can pick out one of two
notices. If a message could go to several workers, or the matching task
has finished, nit keeps your draft so you can pick the recipient. Use
`@task t2 Shorten the French label` to name the exact task.

For a live task, nit sends your message and attachments to the assigned
worker. It marks the worker’s updated result for the next workers and
the planner writing the final answer. A delivery receipt confirms the
turn finished. Check the final wording to see what changed.

If you send a second correction, nit includes your earlier guidance for
that task. If the worker fails after receiving a correction, nit stops
the tasks that needed its result. Open `/followups` and check for partial
edits before sending the request again.

If you follow up on a finished writer while other tasks are still running,
nit can create a new task for that writer. A separate reviewer also gets
your request text to check the result. The confirmation names the reviewer.

When you resume a mission, the planner can use the earlier results. nit
keeps task instructions and the contents of `/drafts` and `/followups`
out of the conversation it sends to the planner. Include any new instructions
for the whole team in your next message.

A reply-only draft in a code project can skip tests inferred from the
folder when the work consists of analysis, drafting and checking. Explicit
project checks and required proofs still apply. Ask for “No edits” when
you want to keep the files unchanged.

## Offer to take the next task

A worker that already knows the inputs can volunteer for a direct
successor. For example, if the instructions name a dependent task `timers`,
the worker can finish its response like this.

```text
@timers note: Start with a lane that becomes available on this turn.
@timers offer: context
<SWARM_TASK_COMPLETE>
```

Only the sender can volunteer. An offer must reach the named task through
[task mail](SWARM.md#send-a-note-to-the-next-task). It gives nit a preference
when it needs a replacement. It cannot create a new task, request a write,
name a third worker or interrupt a turn. The planned worker still gets
first choice when idle. A worker cannot volunteer to check its own work.

## What can move

- nit considers **ready, unopened, read-only** analysis, drafts, checks,
  proposals and research. It considers only idle members of that mission in
  the same working folder. A worker with queued work cannot take extra work.
- Writers keep their files. Lab and bulk still run a single writer at a time.
  Parallel writers keep their existing assignments. Judges, reviewers,
  testers and custom roles stay with their assigned workers.
- nit checks each task against roles you set in the roster. If a plan puts
  a new draft on a worker you assigned to checking, nit looks for another
  writer for that reply. If nobody qualifies and nothing else can proceed,
  nit reports the conflict and skips the tasks that depend on the draft.
- Operator follow-ups and retries stay with their owners. A stopped
  worker cannot pick up someone else's work. A failed turn does not
  discard unrelated prompts on the same worker.
- Once nit sends a request, it stays put. A provider can still queue it.
  The worker count on the board can exceed the number of simultaneous
  model calls.

Workers supply information independently. One scheduler inside nit commits
the assignments together. This keeps two workers from starting the same
task. Nothing here depends on a particular model being the best writer.

## How nit breaks ties

1. Wait for dependencies. Keep the existing writer order. For read-only
   tasks, address conflicting checks, failures and checks on changed files
   before routine work.
2. Protect work tied to one owner. Prefer a longer chain of dependent tasks,
   then tasks with fewer options. Count the task itself as one step. Ties
   keep plan order.
3. Try an idle owner first. For substitutes, prefer workers without another
   ready assignment, then volunteers, matching roles and previous successful
   deliveries. The last tie follows team order. A busy owner can keep work
   in its usual queue when there is no idle replacement.
4. Before sending anything, try to fit every remaining task. If a worker is
   taken, look for a sequence of tentative assignments that can move to
   free a place. Keep every previously matched task in that round.

Past deliveries count only in the same working folder during this session.
Clones share their base worker's record for that role. A delivery counts
when the task finished successfully with the expected results present.
nit adds one success and one failure to the counts so a single attempt
has less influence. This measures delivery reliability. Use the tests,
review and proof reports to judge correctness.

## Why match a whole group

Suppose A can use workers 1 or 2, and both B and C can use 1 or 3.
Taking the first available worker gives A to 1 and B to 3. C waits while
worker 2 sits idle. Moving A to 2 frees 1 for C. This works even when all
three tasks have the same number of choices.

nit maximizes the number of matched tasks among the permitted choices in
this round. It preserves earlier tasks when demand exceeds capacity. It
doesn't try to maximize the sum of everyone's preferences or predict the
shortest possible mission time. A task taking ten minutes and one taking
ten seconds each count as one step.

### Ideas behind the design

The right amount of parallel work depends on the job. In
[Towards a Science of Scaling Agent Systems](https://arxiv.org/abs/2512.08296),
adding agents helped some tasks that could run in parallel and hurt some
that required sequential decisions. [Anthropic’s research workflow](https://www.anthropic.com/research/multi-agent-research-system)
also highlights the cost of agents duplicating a search. In nit, split the
two labels because each has a different object. Read their shared source once.

Two other ideas shape large reviews. [Dean and Ghemawat's MapReduce](https://research.google/pubs/mapreduce-simplified-data-processing-on-large-clusters/)
separates work on individual inputs from combining their results.
[Timothy Gowers's account of Polymath](https://gowers.wordpress.com/2009/03/24/can-polymath-be-scaled-up/)
explains how much shared understanding even a small contribution can require.
Each worker gets the original question alongside its own assignment.

- **Use scarce options first.** Donald Knuth, *The Art of Computer
  Programming*, Vol. 4B, §7.2.2.1, Algorithm X, step X3 and exercises 9–10,
  discusses choosing the item with fewest options. That helps order work.
  The example above shows why ordering alone can waste capacity.
- **Reconsider tentative choices.** Vol. 4B, Appendix D, “Matching” and
  “Assignment problem”, distinguishes filling slots from maximizing their
  value. nit uses [alternating paths](https://www.cs.cornell.edu/courses/cs6820/2018fa/handouts/matchings.pdf)
  to fill slots. It searches the shortest way to free a worker and updates
  only the affected assignments. There is no need to enumerate full plans.
- **Ask workers, decide late.** The [Contract Net protocol](https://jmvidal.cse.sc.edu/lib/smith81.html)
  lets agents bid on work. [Sparrow, §3.5](https://people.eecs.berkeley.edu/~matei/papers/2013/sosp_sparrow.pdf#page=5)
  delays placement until workers can report availability. nit carries a
  single offer in a reply it already needs and checks availability again
  before dispatch. There is no extra negotiation turn.
- **Move only unstarted work.** [Work stealing](https://sites.cs.ucsb.edu/~cappello/190B/papers/CilkJACMp720-blumofe.pdf)
  puts idle workers to use. Its guarantees for structured computations do
  not predict model latency. [Dask](https://distributed.dask.org/en/stable/work-stealing.html)
  checks whether a worker has started before moving work. nit stops earlier,
  at dispatch, because a provider may already have accepted the request.
- **Look ahead.** [HEFT](https://disco.ethz.ch/courses/fs14/seminar/paper/Jochen/4.pdf)
  uses estimated compute and communication costs to order dependent work.
  nit counts remaining steps until it has reliable timing information.
- **Test every small case.** Vol. 4A, §7.2.1.1, Algorithm G, visits binary
  choices while changing just one bit at a time. nit uses this order to
  flip one permitted task–worker pair per case. The test checks all 65,536
  four-by-four graphs against an independent exhaustive search, including
  graphs where some tasks must wait. A separate test follows a chain of
  257 workers.

## Try it locally

Run the Rust checks from a checkout of nit.

```sh
cargo test --locked -p nit-tui --lib swarm::scheduler
cargo test --locked -p nit-tui --lib swarm::tests::scheduling
```

On macOS or Linux, install `pyte==0.8.2` in a Python virtual environment.
Use a fresh save directory for each run.

```sh
cargo build --locked -p nit
python3 -B scripts/test_swarm_scheduling.py target/debug/nit --agents 160 --save runs/games/timers
python3 -B scripts/agent_board/serve.py --mission "Timers=runs/games/timers/.nit/swarm/mis-001/run.json"
```

Try the same setup for a writing task with more workers than jobs.

```sh
python3 -B scripts/test_swarm_scheduling.py target/debug/nit --scenario museum --agents 16 --save runs/games/museum
python3 -B scripts/agent_board/serve.py --mission "Museum=runs/games/museum/.nit/swarm/mis-001/run.json"
```

This version asks to save a file. The team extracts the facts, drafts two
labels, checks both, saves the file and reviews it. One worker offers to
take a draft. Look for **Agent request** on the board.

Each test opens the real terminal editor with local scripts standing in for
both providers. The timer test deliberately gives one worker all 156 checks, waits
80 ms in each check and verifies the prompts, message recipients, dependency
order, assignment history and writer. To compare a binary built before
this change, pass its path and add `--baseline`. That older fixture used
the proposal role for each timer.

To test a long queue, give 64 agents 1,024 checks. To test a large roster,
give 2,048 agents 2,044 checks. The scripts run local processes and report
the peak number of checks running together.

```sh
python3 -B scripts/test_swarm_scheduling.py target/debug/nit --agents 64 --checks 1024
python3 -B scripts/test_swarm_scheduling.py target/debug/nit --agents 2048 --checks 2044
```

If a worker fails after all retries, nit skips tasks that need the missing
result. Independent work can continue. A reviewer can still inspect files
a writer changed before the failure.

If an assigned worker disappears, an eligible teammate can take an unopened
task that allows reassignment. If the task must stay with its original
worker, nit reports the failure. Check the roster and reconnect the
provider before retrying. If the planner could not accept the request,
nit stops before starting any writers.

This exercise measures how well nit distributes uneven work. Hosted models
can have different runtimes, queue delays and approval requirements.
