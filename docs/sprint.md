# Sprint

One of the two modes in which the owner works the factory by hand, with the
lanes off (SKILL.md, "Sweep and sprint"; the other is
[sweep.md](sweep.md)), or wide, as lanes that take only its units ("By
hand, or wide", below). A sprint is a **planned queue**: the owner's
decisions are settled up front, then one worker per unit carries it
through, each in a git worktree of its own, while this thread, the
**foreman**, merges their work and answers their small questions, until
the queue is done or a stop time. The owner may stay or leave.

It is for work that needs the owner's calls before it can be built: a
change of direction, shared code several groups wait on, what they found
using the result. Planning is one short exchange: one message from you,
one reply, at most one short follow-up.

It needs an origin (the tracker's state is then origin's, and a worktree
reads the same one; a bare repo on the same disk is enough,
[scaling-out.md](scaling-out.md)) and a harness that runs a subagent in a
git worktree of its own. Before the opening's gate is passed the work is
the opening's issues, and [opening.md](opening.md)'s "Running the queue"
runs them: use that.

## By hand, or wide

Steps 5 to 7 below run the queue **by hand**: a worker per unit in a
worktree, merged on your read. The same queue can run **wide**, as lanes
that take only its units, in its order: `just fleet start --units <id>…
--lanes <N>`. A lane gives each unit what a worker's doesn't get. It lands
only after `just check` passes on it merged with main, a fresh session
reviews it and the project's check before landing passes; a resource is a
lock it takes, and a heavy job waits its turn in the machine's memory; a
group's data is leased and copied by the loop; its session is on record,
and it pauses for usage. It costs less too: in one pass by hand that was
measured, a worker cost about six times a lane's session, and the foreman's
thread as much as six workers.

Run it **wide** when each unit's card, once hardened, is enough to work it
alone, as a lane works any unit. Run it **by hand** when the run needs what
a card can't carry: a brief that grows as workers hit traps, a question
answered within minutes, your read of a merge that no check proves, a queue
recut as the work shows what it is. Wide has a limit of its own: a machine
lands one unit at a time, from its check to its push, so where the
project's check is long, more lanes only wait longer to land. Start fewer
there, or lanes on more machines. A session's own run of the check isn't in
that line: where the check is heavy, see that sessions run it as a heavy
job (`just capped`, which takes its turn in the machine's heavy-job slots)
before starting many lanes.

To run it wide, do steps 1 to 4 (the lanes off, the read, the hardening,
which is what makes a card enough for a lane, and the cut), then in place
of steps 5 to 7:

1. Check the queue is whole. The lanes take its units in the order given,
   each once what it `--needs` is done. A unit that needs one outside the
   queue waits for it, so add that one, or leave the unit out.
2. `just fleet on`, then `just fleet start --units <the queue, in order>
   --lanes <N> --until <the stop time>`. N may be more than the machine's
   count in `docs/machines.md`: a lane past it takes a unit only while the
   machine's memory has room for another session, so the memory is the
   limit, not the count. Each lane stops when no unit of the queue is left.
3. Oversee them as any lanes (`just oversee-guide`): attach, wait, and tell
   the owner what landed. You merge nothing and answer no worker: a
   session's question is `just ask`, and its unit waits on the owner.
4. When the last lane has stopped, `just fleet summary` is the report, then
   the scenarios of step 7. A lane of this run that stopped early is
   started again with the same `--units`. Starting the machines' usual
   lanes again, which take any unit, is the owner's call, as in step 7.

## 1. Lanes off

`just fleet off --for "a sprint: <what>"`. It records on main that the
lanes are held off, with which were running and until when, and asks each
to stop after the unit it's on (`--now` ends their sessions). While it
holds no lane starts on any machine. Go on to step 2 while they finish.

Done when `just fleet off`, run again, exits 0 saying every lane has
stopped. No worker starts before that.

## 2. Read

- **Every item is a unit.** The units the owner named, with their cards
  (`just show <id> --full`). When the owner starts a sprint from a
  conversation, the conversation is the brief: record its decisions now
  (`just answer`, `just decide`), and file a unit for each piece of work it
  agreed on that has none (`just find <words> --open` first; `just tracker
  add-unit`, with `--needs` for what it waits on and `--uses` for every
  resource).
- `AGENTS.md`, this machine's section of `docs/machines.md`, the spec's
  loop and oracle sections, and `factory/prompt.local.md` if there is one.
- The code each unit touches, enough to know which collide, and what's in
  flight (`just status all`: in progress, merging).

Done when every item is a unit whose card you have read. The rest of the
backlog is not this step's.

## 3. Harden

While you read, a fresh subagent attacks each unit, given only its card,
the decisions that apply and `AGENTS.md`. It looks for assumptions the card
doesn't state ("the only way X happens"), vague words an agent will read
narrowly ("works", "relevant"), a check only the building agent can grade,
and a check that never exercises the change.

Fix the cards yourself (`just tracker edit <id> --detail "…"`). What turns
out to be a real decision goes in step 4's message.

Done when every unit's "done" is a check a command can decide, or says why
none can.

## 4. Cut, in one message

- **The queue**, worth-most first: which units run side by side (no shared
  files, no shared resource) and which wait on which. Record the waits as
  `--needs`, and split a unit one worker can't finish.
- **Out**, with one line of reason each. "Needs the owner" is no reason
  while the owner is here: it's a question below.
- **The stop time.** Ask whether the owner is leaving, and when the sprint
  should stop starting new units (default: when the queue is empty). The
  queue may be longer than fits, extras last. Give no size estimate.
- **The owner's decisions**: only those that change what gets built and
  have no safe default, each with its context, the options and what each
  changes, and your pick. Decide the rest yourself.
- **What they allow**, only where it applies: publishing, private data as
  test fixtures, a spend cap (you stop at 90% of it), and whether the
  lanes start again by themselves when the sprint ends.
- When the owner will pick the result up and use it, **the scenarios**:
  "what are the first three to five things you'll do with it?" Map each
  onto the queue and play the gaps back plainly; the owner says whether
  each gap is new scope or a known limit.

Done when the owner has answered or said go, and every answer is in the
tracker: `just answer` for a question it already holds, else `just decide
--title "…" --why "…" --scope <units>` (with `--until` when they name a
time).

## 5. Launch

1. If the owner is leaving: with the lanes off nothing keeps the machine
   awake, so see that it stays up; and try now, while they can fix it,
   anything a permission prompt may block (copying private data,
   publishing, a paid call).
2. Write the brief, one file outside the repo (your scratch folder) that
   every worker's task points to. Workers follow the factory's own guide,
   which `just worker-guide` prints (the worktree's setup, the claim, the
   shared resources, the finish), so the brief holds only this run: the
   owner's decisions that bind it, by title; **what the worktrees share on
   this machine**, with a rule each on who may write to it and how; what's
   off limits; what's known to fail on main today; and the queue, with
   which worker owns which files. Keep the queue's state there, changed at
   every merge, and read it again after a compaction.
3. Each worker is a subagent in a git worktree of its own, run in the
   background so that its finish wakes this thread: in T3 Code, its
   `delegate_task` tool (async, a worktree, an implementation role);
   elsewhere the harness's own (in Claude Code, the Agent tool with
   `isolation: "worktree"`, in the background). Its task: the unit's title
   and ID, the decisions that bind it, the files other workers own, and
   "Run `just worker-guide` and read `<the brief's path>` first, and follow
   both. When I say main moved, merge it into your branch."
4. **The data first.** With a store (`tracker/project.json` "store"), a
   worker writes a group's data into `work/` as a lane's session does, but
   no loop copies it to the store. So before the first worker starts, `just
   store hold <group>` for each group whose data the queue writes: it takes
   the group's lease and holds it until you give it back (no lane beats it,
   and a held lease never goes stale), copies the store's copy down unless
   the copy here is already the newest, and marks the copy as owing the
   store a copy back. Exit 1 says why it can't (another machine leases the
   group: that unit is out); exit 3 means the copy here holds work the
   store never saw: say which copy counts as it tells you, then hold again.
   A group a later unit writes is held before its worker starts.
5. Start what can run now. One worker at a time holds a resource only one
   session can drive, and memory decides how many run (`just heavy`).

Done when every group the running workers write is held, every unit that
can start has a worker, and the owner has a line per worker saying what runs and what waits on what.

## 6. Oversee

Each time a worker ends its turn, or half an hour passes, act on what
moved, then give the owner one plain sentence per running worker.

- **A question.** Answer it where a default is safe, and `just decide` it.
  A real one goes to the owner, batched, with its context and your pick.
  If they're away, `just ask` it, so it waits in the tracker, and point
  that worker at something else or stop it.
- **A finished unit.** Read its final message, then its diff, yourself:
  does it do what the card's "done" asks, does its evidence show the
  card's check ran, do its claims about what's outside the diff hold, does
  it weaken the oracle or clash with a running worker's files? Clean:
  merge it in the repo's merge style, `git pull`, `just tracker merged
  --branch <its branch>` (which turns its unit from merging to done), and
  `just capped just check` on main before starting anything that needs it.
  Tell the running workers that main moved, then start the queue's next
  unit. A conflict is yours to settle in a scratch worktree, keeping both
  sides' intent. Wrong or incomplete goes back to its worker.
- **A stall or a miss.** Read the worker's thread, then nudge it, narrow
  it, or stop it: `just note <id> "…"` with where it got to, then give its
  unit back from its worktree (`just tracker unclaim <id>` there: the
  tracker knows each worker by its worktree, and reads there what it did;
  with the worktree gone, `just reopen <id>`).
- **Past the stop time, or spend at 90% of the cap.** Start nothing new,
  and let the running workers reach a clean stop.

**What a sprint's merge has been checked by, and what it hasn't.** A lane's
branch lands only after `just check` passes on it merged with main, a fresh
session reviews it, and the project's check before landing (`ci.land`)
passes. A sprint's has the worker's `just check`, one reviewer, your read,
and your check of main. The part of a unit's check that needs a resource
the workers stayed off has not run, and no group's CI has: drills, rebuilds
and publishing wait for the lanes. Keep a list as you merge, **merged but
unproven**: each merge, what still has to prove it, and the unit or the
group's CI that will.

Done when no worker runs and nothing in the queue can start.

## 7. Finish

1. Walk each scenario from step 4 on the real build, as far as you can
   alone: works, doesn't, or can't be checked without the owner.
2. Give back what you took: each group you held (`just store give <group>`
   copies its data to the store, stamped as your session's, and lets the
   lease go; exit 1 says why not and what to run, and the hold stands
   meanwhile), build daemons, merged worktrees and branches.
3. `just fleet on`. It lets go of the hold and prints the lanes that were
   running, with the command that starts each machine's again. Run that
   command only if the owner said in step 4 that the lanes start again by
   themselves; otherwise starting them is their call. It names any group
   still held by hand: give it back first.

Done when `just status all` counts no unit as merging and `just status`
has no "Lanes: held off" line. Then one report:

- what merged: the unit in plain words, its pull request, one line;
- **merged but unproven**, from your list, and where each is filed (`just
  tracker ci` says which groups' CI is now due);
- what's left in the queue, and why;
- decisions made in the owner's place, and what waits on them (`just
  questions`);
- what you filed, any spend, and test data to delete;
- a short list of things to try, setup first;
- **the lanes are off**, which were running before, and the command that
  starts them.
