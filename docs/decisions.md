# Decisions

Each entry is a choice and its reason, which nothing else in the repo records. An entry is added in the commit that first builds on it, and replaced when the choice changes.

## From scratch, in Rust, in place of wfactory 1

Chosen by the owner. wfactory 1 stores about twelve facts in about eighty places, and most of its incidents are two copies of one fact disagreeing after a crash. Removing copies from that code is harder than writing the few machines again with one owner each. It was built beside wfactory 1, in `wf2/`, until the owner retired wfactory 1; then the workspace moved to the repo's root. wfactory 1 is kept at the tag `wfactory-1`, with the lessons this file cites by number in its `docs/lessons.md`.

## One SQLite file holds the state

Over JSON files on a git branch, lock files and marker files. A transaction writes a unit's state and its history together or not at all, so the crash windows between two writes are gone, and no lock file or merge driver is needed. The cost: the state is on one machine. A second machine will reach it through the process that owns the file, never by copying it.

## A claim is fenced by its attempt number

Each claim of a unit raises its attempt number, and every later write about that claim names the attempt. A holder whose claim was expired is refused, because the unit has moved to a higher attempt. Without this a slow holder overwrites the next one's work.

## Each component's states are a table, and its diagram is generated

Over a state machine library, and over states implied by which files exist. A `Machine` is a table of rows (state, event, next state), and a pair with no row is refused. The diagram in `machines/` is generated from it and a test refuses a diagram that differs, so the owner reviews a component's states as a picture before any of it is built, and the picture cannot go stale. Guards on data stay out of the table: a pure function picks which event to send.

## Crate boundaries are the architecture

`machines` depends on nothing that does I/O, so a state machine cannot read a file or a clock. The compiler enforces the layering, so no reviewer has to.

## Logging is `tracing`, stored in SQLite

`tracing` over `log`, `slog` and `fastrace`: spans nest (lane, run, effect, tool call), so every line carries the ids of the work it belongs to without each call site passing them. The sink is our own layer writing to `log.db`. The one published SQLite sink is abandoned, and SQL can answer "what happened to unit 12" and join the log to the state. The log is a separate file from the state, so a log write never waits on a state transaction and the log can be deleted. The log is for reading. Nothing reads state back from it.

## No comments in Rust code

After Lauren Tan's talk "All Code Is Slop (Except Mine)". A comment goes stale, nothing enforces it, and agents use comments to justify the quick fix. What a comment would say goes into a name, a type, a test or an error message, where it is checked. The reason behind a choice goes here.

## Docs hold only what has no other source

A doc that repeats the code is a second copy of a fact and drifts. This file holds reasons, because a reason has no other home. `AGENTS.md` holds the working rules that no check enforces yet. The README is the repo's front page: what wfactory is, how to build it and how far along it is, for someone who has not read the code.

## A session and a check are both jobs

Each is a detached process the harness starts under a name and finds again by that name after a crash, so one machine covers both. What differs is how the end is read: a session's submitted outcome, a check's exit status. Two edges are missing on purpose. A job the OS could not be asked about stays in its state, because in wfactory 1 a stalled service manager read as "stopped" dropped running lanes. A job still launching is never taken for vanished, because a restart that polled faster than the launch recorded a live session as lost and started a second one.

## The store owns every table

One crate opens `state.db` and holds its whole schema, so the list of facts the harness stores can be read in one file, and a new copy of a fact has to be added there in plain view. The tracker and the jobs keep their rules and borrow the store. Every machine's history goes in one `transition` table through one function, which is also the one that logs it.

## The OS is asked through one trait

Carried over from wfactory 1, where it made the macOS port a second implementation. The harness says what it wants in its own words (start a job under a name, ask about it, stop it) and systemd sits behind that. Every call has a time limit, and an answer that did not come is `Unknown`, never "not running". A service systemd has loaded but not yet started (its start is queued) reads as not started, so another process looking at a job that is still launching waits out the launch timeout instead of seeing it as dead.

## Forgetting a job's service waits until systemd has unloaded it

`forget` asked for a stop without waiting, so a lane could return while a busy user manager still listed a finished job's service. Waiting in the one call that ends a service, rather than at a lane's exit, covers every caller: the lane, the lander, `job sweep`. The stop blocks, then a few short looks wait while systemd unloads the service. A finished job's service has nothing left to stop, so this takes milliseconds. A sweep logs a service it could not forget and goes on to the others.

## Forget waits as long as the job's stop timeout

Leftover processes that ignore SIGTERM are systemd's to kill at the stop timeout, so a forget that gave up at the 5 s call limit left the service failed and loaded until the next sweep. `Jobs` passes the timeout from the job's row; a service with no row is asked for its `TimeoutStopUSec`. After the first call a sweep gets no answer to, it asks the manager nothing more until the next sweep: a jammed manager would otherwise cost a full wait for every stale name.

## A job's row is written before the job is started

A crash between the two leaves a row with no process, which times out as lost. The other order leaves a process nobody knows about. The job's name carries the store's id and the row's id, so a later run or a second factory on the machine never finds it by mistake, and a job the OS has that no row accounts for can be stopped.

## A run is the unit's claim

Working a unit has no record of its own with its own state. "Who is working unit 12" is one fact: the unit is `claimed` at attempt N. Every step row and every job a step starts names that unit and attempt, and counts only while that claim is live. wfactory 1 held this fact in about twelve places, and most of its crash bugs were two of them disagreeing.

## A program is ordinary Rust, replayed from its journal

Chosen by the owner over a program built as a data tree. Each step writes a row before it starts and its result when it ends. After a crash the program runs again from the top: a finished step returns its recorded result, a step in flight is picked up where it was. The cost: no checker can read a program's worst case off its structure, and a program must take the same steps in the same order on every replay. A step whose kind or input differs from the journal stops the run.

## A step is a row, not a machine

Chosen by the owner. A step has one transition, in flight to finished, written once when its result is: a machine would add a state column holding a second copy of "is it finished" beside the result column, free to disagree with it after a crash. Who may write the step is already fenced by the unit's claim, and what a replay does with each kind of row is the journal's rule. The schema holds the rest: a step row starts with no result, ends with its result and end time together, and a finished step's result never changes.

## A job started by a step is found by its tag

The tag is the unit, attempt and step number, written with the job's row and unique. A crash between writing the step and starting its job leaves a step with no job, and the replay starts one. A crash after leaves a job the replay finds by tag. Neither path can start two.

## A session reports by running a command

The session ends by running `submit` with one of four outcomes (done, can't, needs a decision, hands back), and the harness, not the session, commits the work tree as the candidate. A command needs nothing but a shell, so any agent can be the worker. The same function sits behind the `submit` tool of a session's MCP server. A session still running a minute after it submitted is stopped, its outcome still the one it submitted: in GBAA's first batch one submitted `done`, was woken three times by its own background jobs, and ran on for ten minutes.

## Each session gets its own MCP server, scoped to its unit

The session's Claude Code starts `<factory> mcp`, which reads the same variables as `submit`: it can only submit, run the checks, start its jobs, read the inputs, and ask the owner or search past answers, for that one session. A shared server would take the unit as an argument the session could get wrong. Arguments are typed, the outcomes an enum and the checks and jobs offered by name, because toy sessions ran the tests with arguments of their own. `run_check` writes no step, so the gate stays the only judge. A session asking the owner does not wait: its unit does, below. Plain JSON-RPC over stdio, not `rmcp`: a handful of methods needs no async runtime.

## Landing is a push that must fast-forward

The work is rebased onto the remote branch, the landing checks run on that exact commit, and the commit is pushed to the remote branch. The remote refuses a push that is not a fast-forward, so a tree nobody checked cannot land even when something else moved the branch in between: the round is run again. Moving a local `main` instead would leave the owner's own checkout showing files it no longer has. With one lane this needs no lock. A second lane needs one, so the expensive check runs once per landing.

## After a lost push, the checks run again only when the rebase brought in a file they read

A landing's first rebase runs its checks. A lost push is rebased again, recording the files that came in. With scopes, only other unit scopes' files that no landing check names in its reads are known unread: a unit landing whose rebase brought in only those pushes without rerunning. One with no checks counts its first rebase too, rather than being put back whenever the branch moved. Anything else, shared code pushed by hand included, reruns them, as always in the shared lander and a factory with no scopes. Rerunning every time would make unit landers side by side pay for each other. The cost: a landed commit with no check row; the log names where they passed.

## A lane stops only by being killed

There is no graceful shutdown to get wrong. Sessions and checks are jobs of their own, so they keep running while the lane is down, and a lane that starts again replays its claim from the journal and picks them up. The recovery path is the ordinary path, run on every restart and by the crash tests at every step.

## A factory is a crate

Chosen by the owner. A factory is a small Rust program that names its kinds of unit and the function that works each, and builds its own command-line tool with every `wf` command in it. The compiler checks a factory's program, and the types carry the rule that only checked work can land. The cost: a Rust toolchain wherever a factory is built.

## A handed-off candidate is a row, and its unit says whether it is live

A lane that passed its gate hands the candidate to a lander instead of landing it. The candidate gets a row of its own (commit, base, landing checks, why it was refused, what landed) but no state: the unit is in `ready_to_land`, `landing` or `recalling` exactly when it points at one, which a CHECK holds. A second state on the candidate would be a second copy of one fact. Refusals are counted apart from attempts, because a refused landing is the lander's verdict on good work, not a failed try. Lanes stop claiming while ten units wait to land, so work does not pile up behind a slow lander.

## A hand-off is the lane's settle, and a ref pins the candidate

The lane writes `refs/wf/candidate/t<unit>.a<attempt>` at the checked commit, then one transaction moves the unit to `ready_to_land`, records the candidate with its landing checks and lets go of the claim. A crash before the transaction replays the program and writes the same ref again; a crash after it leaves nothing for the lane to resume. The ref keeps the commit alive in the checkout's object store after the lane removes its work tree, for the lander and for the next attempt. A factory that still calls `land` itself is unchanged.

## One lander lands what the lanes hand off, one at a time

Over each lane landing its own work, where two lanes racing for the branch run the expensive landing check twice. The lander takes the oldest candidate in one transaction and lands it with the lane's journaled rebase, check and push steps, under the candidate's unit and attempt, numbered after the lane's steps, fenced by "the unit is landing with this candidate". A conflict or a failed landing check is a verdict on the work: refused, back to the queue, unless the check fails at the branch's tip too. No verdict or a branch that kept moving says nothing about the work: put back and retried a few times, then stuck, never counted as a refusal.

## Tidy keeps what is newer than the units it read

Lanes and the lander tidy the same state directory side by side. A tidy that read the units before another lane claimed one would see that lane's new work tree and jobs as leftovers and remove them. So a tree or job whose attempt is newer than the one tidy read is kept, and a landing tree is kept while its unit holds a candidate at that attempt. Git commands that find a lock another git holds are retried for a moment instead of failing the step.

## Work trees are changed under one lock

A tree tidy reads as a leftover can still be in use: a hand-off ends the claim while the lane still commits what its program left and removes its tree. And a lane's `unit-1-a1` and the lander's share one name in `.git/worktrees/`. So whatever adds, removes or commits in a work tree another process may touch holds `trees.lock` in the state directory, and removing a tree takes the held lock as an argument. Without it two lanes and a lander failed one run in two, and a tidy reading a half-removed tree as changed would commit the deletions to the unit's branch.

## A step checks its claim under the trees lock before it changes its own tree

A session's commit, a check's restore and a resumed landing's reset change a tree whose claim keeps tidy away, until a lapsed lease ends that claim mid-step. So each takes `trees.lock` and then checks under it that the claim (or the landing's candidate) still holds, stopping as a lost claim when it doesn't. Tidy ends no claim and removes only trees whose claim had ended before it took the lock, so a step that passed the check commits into a whole tree, and one that failed it leaves its work for tidy to commit as left work.

## A recall stops a landing only between steps

The owner recalls a unit the lander is landing; the lander checks before each new step and stops it there, parked with its candidate kept, so unparking starts the next attempt from that work. A step already running finishes, because killing a rebase or a check halfway leaves nothing cleaner. The push is the one step that cannot be taken back: once it landed, the recall ends the unit done. A push found in flight after a crash is finished only if it already reached the remote.

## A recall after the last step wins over how that step ended

Chosen by the owner. A refusal or put-back that finds the unit recalling stops it instead, parked with its candidate and nothing counted, in the transaction that reads the state. Only a push that landed beats it. Counting the refusal first would need a row out of `recalling`, and the owner asked for the unit back, not for the lander's verdict.

## The next attempt starts from the last candidate

Chosen by the owner. A refused or recalled candidate was checked work, so the next attempt's branch starts at its commit, found in the candidate table and written into the workspace step's input, rather than whatever the unit's branch holds. The refusal and the refusal count are given to the program, so a factory can tell the session why and look harder each time. With no earlier candidate the branch is kept as before.

## The harness never deletes work it has not committed

In GBAA's first batch two sessions handed back with the code written, and the next attempts started from nothing, because the harness removed their work trees. A session that ends any way but done has its tree committed to the unit's branch, as does a tree that tidy or a new attempt removes after its claim ended, once no job of that attempt runs in it. The next attempt starts from that branch when there is no earlier candidate, and `cx.previous_attempt` tells the program how the last one ended. The cost: the landed history keeps those commits.

## A lander is its own process, one per branch and scope

`<factory> lander` runs beside the lanes and holds a file lock named after the branch it lands on, and in a factory with scopes after its `--scope` too, as a lane holds one named after itself. A second lander on the same branch would race the first for the push and run each landing check twice, which is what the lander exists to stop. Being its own process, it is killed and restarted like a lane and resumes the landing it was in.

## What a unit may change is checked at the gate, from where it meets the remote

A program can put `Check::may_change` in its gate: patterns of the files its unit may change. It runs with the other gate checks, not at landing, so the session hears what it touched outside in the same attempt, and a candidate that passed the gate passed it. A rebase at landing changes where the work sits, not which files the unit touched. The diff starts where the candidate meets the checkout's remote-tracking tip (the workspace's base when there is none), so other lanes' landings, a rebase or merge onto them, and an older starting candidate never count against a unit. The tip moves, so the step records the start it used.

## The log keeps what each session called, and a report ranks what recurs

In wfactory 1, about 700 session transcripts showed most calls finding out what is true: 54% were reads, 10% throwaway inline scripts, and a median 38% of a session's calls came before its first edit. A lookup that recurs is a missing tool or a missing input, so every tool call is logged with its session's job, a Bash command kept to 2000 characters so a script survives whole, and `report tools` groups calls by shape. It ranks by distinct sessions before calls, because one session looping inflates a count while many sessions needing the same thing is what a tool would save.

## A program gathers a session's inputs, once per attempt, into an ignored folder

A median 38% of a wfactory 1 session's calls came before its first edit, finding out what code could have handed it. `cx.gather` runs the factory's closure and records the content in the journal; a replay writes the recorded content back and never gathers again, so a session resumed after a crash reads what was recorded even if the sources moved. It is written to `.wf-gathered/` in the work tree, whose own `.gitignore` ignores everything: the session reads it at a short relative path without extra permissions, and the candidate commit, a clean-tree test and may-change never see it. A failed gather escalates, because the factory's own code or data is wrong and another attempt would fail the same way.

## A factory prepares each work tree, with a folder kept per lane

Every attempt gets a fresh work tree, missing what git does not carry: a private folder the factory links in, a build cache. `Factory::prepare` runs once a lane or landing tree is made, and a tree it cannot prepare escalates, as a failed gather does, because the next attempt would fail the same way. It is handed `kept/<lane>/`, a folder that outlives the lane's attempts, where a factory links its build output: a 14 GB Rust build started cold each attempt costs more than the session, and a variable such as `CARGO_TARGET_DIR` breaks recipes that name `target/`. One folder per lane and one for the lander, so two builds never share a lock, but for a unit that waited (below).

## A factory may run its sessions in auto mode with its own settings

The toy's sessions run only the edit tools, submit and their listed checks. A real project's session builds, runs its tools and reads git, as wfactory 1's did in Claude Code's auto mode with the factory's own list of standing approvals. The gate and the lander still judge what lands, whatever the session ran.

## Lanes and landers keep the machine awake

Leases are timed by the wall clock, which runs on through a suspend: in GBAA's first batch the laptop slept 54 minutes during a session, and on waking the lander's tidy found the lease lapsed and stopped the session and removed its work tree, though no other lane had taken the unit. A lane and a lander hold a logind inhibitor on sleep, idle and the lid switch while they run, as wfactory 1's lanes did, released when they exit or are killed. Where logind refuses one, they run without it and log `awake.not_held`. Since a live lane's claim is no longer expired (below), staying awake keeps the work moving, not the claim.

## A claim ends only by a transition, and never while its lane is alive

After the sleep above: tidy, the fences and `held_by` judged a claim by its lease, apart from the unit's state, though a lease cannot tell whether its holder lives. Now a claim is live exactly while its unit is `claimed` at that attempt, and only Expire ends it. Lanes and the lander send it once the lease lapsed and the holder's name lock is free or missing, as the kernel leaves it however a lane died; a suspended or stalled lane still holds it. The lease bounds how long a dead lane's claim waits for a restart. The cost: a hung lane keeps its units until the owner kills it, better than taking work from a lane that only slept.

## Needs are rows, and claiming skips a unit with an unmet need

A unit can need another unit done or a question resolved before it is claimed. Each need is a row, and the claim takes the oldest queued unit with none unmet: a guard on data, not a state. A `blocked` state would be a second copy of what the need rows say, free to disagree with them the moment a need is met. A lane run until empty waits while work in flight may meet a need, and stops when only the owner can.

## A question is a row, and a gate is a question with no options

What the owner is asked lives in one `question` table. A gate was the same fact, "the owner says something once and work waits on it", with nothing to choose, so it moved into this table rather than staying beside it; a third table would have followed for work the owner did by hand. A gate whose name reads as an id or a flag moved in under its id alone, since `q:42` names question 42. Like a step, a question has one transition, written once and never undone, so it is a row with triggers, not a machine. A need on a question is met by either ending, since a withdrawn question has nothing left to wait for.

## An answer stays on its question and reaches only the units that need it

wfactory 1 copied each answer into a store of decisions, with scopes, expiry and a pruning routine one factory ran 960 times. Here a program reads `cx.answers()`: the resolved questions its unit needs, read from the rows themselves, which never change once resolved, so a replay reads the same and no journal entry is needed. The cost: need rows are not frozen for an attempt, so a need changed between a crash and its replay changes what the replay hears; not so an answer `cx.wait_on` hands back, which is in its step's result. An answer that should bind all later work is put into the repo, as a check or a rule, by a unit.

## A unit that starts from a commit stores the commit, not a branch made at add

`tracker add --from` resolves the commit and stores its id on the unit, and the first workspace step makes the unit's branch there. Making the branch at add time would split one fact across two writes: a crash between inserting the unit and creating the branch leaves a unit that silently starts from the remote tip. A ref under `refs/wf/start/` keeps the commit from being collected until the unit is done or dropped. A commit missing when the workspace is made escalates by name rather than falling back to the tip, because every later attempt would miss it the same way.

## A job that names the memory it needs waits for room before it starts

In GBAA's first batch two sessions sat out their time limits in an outside runner waiting for 10 GB the laptop never had free, unseen by the harness. A need is checked at launch against available memory, less a reserve for the machine and what running jobs hold back. Waiting is not a job state: a waiter writes no row, so a crash leaves nothing to clean up, and its step in flight already says it. The cost: waiters are not queued in order, and `job list` omits them (the log and `job room` show them).

## A running job holds its declared need only until it has shown its size

A need is a guess made before the job runs. Held for the whole run, three jobs that declared 18 GB and used under 2 left 1 GB to admit into with 18 GB free. So a job holds its need for two minutes, then half again over its peak (at least 512 MiB more), never above the need. A command run before holds that over its earlier peak from the start, since what grows late is mostly a check run again; earlier peaks alone would miss commands typed once. The cost: two jobs can be promised the same memory, when a first run grows late past its headroom, or after five early failures; the reserve and `memory_max` absorb it.

## A promise is read from the running job, on every factory's jobs alike

Two factories on one machine must not both be promised the last 10 GB. A job's need and slots travel on its systemd unit with its launch time and earlier peak, and admission reads them from every wf service on the machine. A shared ledger would be a second copy, stale the moment a job dies; the running service ends its promise when it ends. A lock file in the user's runtime directory is held from reading the room to the start, so two admissions never overlap. A machine whose jobs cannot be listed admits nothing that promises. The cost: a unit from an older wf holds nothing, or its whole need when it lacks a launch time.

## A slot caps heavy jobs, set per machine

Memory admission keeps a machine out of swap, not out of a thermal shutdown: in wfactory 1 two full checks side by side took a laptop to 99.9 °C. A job may name slots such as `heavy`, and starts only while each has room, counted over every wf job on the machine. Capacities and the memory reserve are in `~/.config/wf/machine.toml`, because a machine's capacity is a fact about the machine, not about any factory on it; the factory's reserve is the fallback. A slot with no capacity admits everything. Waiting for a slot, like waiting for memory, writes no row. The cost: a session and a check it runs that take one slot of capacity 1 wait on each other.

## A check a session runs is a job, and a call waits for it only so long

A check run as a child of the session's MCP server could not outlive one tool call, was missing from `job list` and shared the session's memory cap, so sessions kept Bash background jobs alive with sleep loops. Each run is now a job of its own, tagged with its session and check. A call waits up to a budget (540 s, at most 1200), then says the check is still running; the next call attaches to that run. Claude Code aborts a stdio tool call silent for 30 minutes, and a session should get its turn back well before. Nobody may come back, so the lane stops runs past their limit and those of a session that ended.

## A unit carries its project's data as a payload, found again by a key

The harness owns the queue; each project owns its model of the work. wfactory 1's tracker grew groups, templates, host pins and rounds that every factory carried whether it used them or not, and GBAA's first factory parsed its own fields out of the unit's body. A payload is JSON the harness never reads, fixed at add like a unit's starting commit, and a program reads it typed. One that does not fit escalates, naming the field, since every attempt would fail the same way. A key lets a factory's planner find its unit again: `ensure` adds only when no unit under the key is still open. The key is not unique, because the same work comes round again.

## A label is the one way to narrow what a lane takes

wfactory 1 had groups for selection, host pins, capabilities and `--only`/`--units`, four mechanisms for one question: which units may this lane take. A lane's `--only` and `--not` answer it from a unit's labels, for claiming and resuming alike. A lane that finds only other labels queued says so, rather than reporting an empty queue, so its owner sees work waiting for a lane that does not run. A lane restarted with labels that no longer take a claim it holds hands it back before tidying: kept, it would stay claimed while the lane lives, since a live lane's claim never expires. A changed lane is not a failed attempt, so the unit is queued even on its last one.

## Claiming takes the highest priority first, then the oldest

wfactory 1's lesson "priority isn't file order": a pure first-in queue cannot put a fix ahead of the work it unblocks. A priority is an integer, 0 unless set, which the owner can change at any time; it is not a state, so it goes through no machine.

## Work with no session is a unit whose program runs commands

wfactory 1 put builds, publishing and nightly scores in a CI subsystem with eight states of its own, under the rule "publishing is CI, not a unit", because publish units starved behind other units. Priority now answers the starving, so such work is an ordinary unit whose program runs commands as steps and finishes without landing. A command run this way gets the journal, memory admission and the log that a check already has, instead of a second set of states. Its result never becomes a `Checked`, so nothing a command did can land.

## Work a program leaves is committed before its unit settles

A step that runs a command may leave files in the tree, and the lane removes the tree once the unit settles. So whatever way the program ends, a changed tree is committed to the unit's branch first; a crash between the two cannot leave a done unit whose tree tidy would remove uncommitted. A tree whose commit fails is not removed, and its unit is released, so tidy commits it later. Tidy deletes a done unit's branch only once the unit landed or the remote branch holds every commit on it, so a finished unit's work stays on its branch until the owner takes it.

## A factory's planner is plain code on two hooks, with no planner trait

The owner's rule from before the rewrite: abstract the tracker once two real ones exist, not before. One factory's model of its work is a table of characters and moves, another's a list of functions with scores. `Factory::command` adds the factory's own subcommands beside the built-in ones, and `Factory::every` runs its code on a schedule, which reads the project's state and files units by key. A `Planner` trait waits until two planners show what they share.

## A scheduled function is a row, not a machine

A schedule has one fact, when it last ran, as a step has one. Its row holds the last run's number, who took it, when it started, and when the last run ended and its error. Running is "the last run has not ended", read off the row, not a second state column. A run number fences the end, as an attempt fences a claim: the end of a run taken again is dropped.

## A lane runs a scheduled function in its own process, for at most its interval

A lane takes one due function in a transaction, between units and while idle, so two lanes never take the same one. It runs it as a child process, so a panic or hang in the factory's code never stops the lane. The child stops itself, recording why, when its lane is gone and a moment before its interval has passed since it was taken, by wall clock, which runs on through a suspend; the lane stops it at the interval as a backstop. A function is due once its interval has passed since it last started and since it last ended, so one that overruns is not run back to back.

## A session silent for half an hour is stopped, and its silence is its verdict

A session that stopped calling tools and writing sat out its whole time limit, 150 minutes in one real factory; wfactory 1 ended one after 30 minutes of silence. The lane already reads the session's stream, so it notes when the last line came and which tool calls are open. With no line for the `Ask`'s `silent_after` (30 minutes by default) and no call open, it stops the session, which ends `silent` with its work kept, and the attempt counts. An open call is not silence: a long build writes nothing until it returns, so a worker that cannot say which calls are open is never stopped. The cost: a restarted lane counts silence from its restart.

## Time limits run on a clock that stops with the machine

A limit is a budget of work, and a sleeping machine does none. `Clock::awake` does not advance through a suspend (the monotonic clock), and a `Stopwatch` on it measures time limits, the submit grace, silence and `run_check`'s wait. What is stored or compared across processes stays on the wall clock: leases, rows' times, when a scheduled function is due, a job's launch timeout. A stopwatch for a job that began before its process saw it counts that earlier time on the wall clock, so a suspend nobody watched still counts. A job is past its limit when its stop says so, not by comparing stored times, which a suspend stretches.

## A timeout counts as the limit only once the limit has passed

systemd says `timeout` both for its runtime limit and for any stop that overran its stop timeout, such as an outside `systemctl stop`. So a `timeout` counts as the job's limit only once the wall clock has passed its launch plus the limit. A suspend only lengthens wall time, so a real limit always passes this; an outside stop that timed out earlier reads as an ordinary end.

## One run row says what should run, and one keeper per factory makes it so

wfactory 1 stored "should lane N be running, and until when" in about fourteen places. A run row holds it once: lanes, labels, stop time, grace, and when it ended. `up` starts the keeper, one persistent user service per factory, which compares the row with the jobs running and starts or leaves down what differs. A service per lane was the other way: enabled services would be a second copy of the row, and the two would disagree after a crash between writing one and the other. The keeper's systemd unit is reloaded only when its text changed, since bursts of reloads jammed the user manager in wfactory 1's suites.

## The run needs no machine of its own

A run is opened once and closed once, and its lanes and lander are jobs, which have their machine. What else the keeper needs is a guard on data: a lane left down is a row with its reason, a lane past the run's lanes or stop time is not wanted, and a lane that died twice within ten minutes of starting since the last `up` is left down rather than restarted in a loop. `up` again clears what was left down, since the owner asking again is the fix being tried.

## A lane reads its run before each claim and stops itself

The stop time, the number of lanes and the labels are read live, so `up` and `down` change a running fleet by writing one row. A lane past the stop time, or numbered above the run's lanes, stops claiming and exits once it holds nothing; the keeper never kills a lane to shrink the fleet, so no claim is left to wait out its lease. A lane does not claim a unit it is not expected to finish by the stop time: the factory's `expects` for that kind, else the median of its finished attempts, else 45 minutes.

## `up` after the stop time takes `down` back

`up` changes only what it is given, so on a run still open it could not undo a `down`: the passed stop time stayed, and after `down --now` so did a grace of zero. A stop time that has passed has done its work, so `up` on such a run clears it and puts the grace back to its default, unless `--until` or `--grace` is given; lanes and labels, which `down` does not touch, are kept. `--until none` and `--only all` clear a stop time or labels before the stop time, since a flag left out means keep it, so `all` is no label name.

## An attempt called off by the harness does not count

At the stop time plus the grace period the keeper marks each attempt a lane still holds as not counted, then stops its jobs; the lane hands the unit back with its work committed, and the attempt starts no new step. A row per attempt, not a counter on the unit, keeps the reason and is written once. Attempts counted against the limit are the unit's attempt less these rows. Pausing for usage, or anything else stopping work through no fault of the unit, uses the same mark. The grace runs on a stopwatch from the stop time, so a suspend does not use it up; the stop time is a time of day, on the wall clock.

## A review is a step, and the program decides what a fix means

`cx.review` runs a second session on a candidate and returns pass, fix with findings, or no verdict. It is not a check and yields no `Checked`, so nothing a reviewer says can land work on its own; the gate still judges that. wfactory 1's review loop sent branches back from the top, and a second fix request made the unit stuck, as rules fixed in the harness. How many rounds a review gets, and who fixes, differs by kind of work, so the program says it: usually another session round with the findings.

## A reviewer only reads, with none of the owner's connectors

A reviewer gets the read tools and the session tools and nothing that writes, and Claude Code is started with `--strict-mcp-config`, so it loads the factory's session server and no other. In wfactory 1 (lesson 48) every review loaded all the owner's account connectors, hundreds of tools none of which it could call, and paid for them in every request. A worker that submits by command still needs a shell for the submit, so the harness checks the tree afterwards: a review that changed it gives no verdict and the change is undone, since what a reviewer wrote is not the unit's work, and the next session continues from the candidate it read.

## The harness names each session, and continuing one reuses its name

A session's id is made from the store's id and its step's row, so a lane that crashed after the launch knows the id without having written it anywhere first, and `Said` carries it. `Ask.continues` resumes that session (Claude Code's `--resume`), keeping its context warm for a fix instead of a new session reading everything again. Claude Code files a transcript under the directory it ran in, so a continue finds it only in the same work tree; when the transcript is gone the session starts fresh and logs `session.fresh_instead`, since a fresh session with the findings still does the work.

## Attempts that judged nothing do not count

A unit is stuck after its maximum of attempts that ended with a verdict on the work. Refusals were already counted apart from attempts because a refusal is not a failed try; the same holds the other way, and a try that never judged the work is not a failure of it. Such tries get the mark the stop time uses: a session the usage limit ended, and a claim whose lane was gone when its lease lapsed. There is no memory wait that times out to mark: a launch waits for room with its lease kept. A lane that keeps crashing is left down by the keeper.

## Three lapsed attempts in a row park the unit

Chosen by the owner. An uncounted lapse must still stop somewhere, as wfactory 1 found: a unit whose own session or check ends its lane each time would be retried without end. Three attempts that lapsed with their lane gone, with no judged attempt between, park the unit with a note naming each lease. Other uncounted attempts neither break the row nor add to it, and an unpark or requeue starts it again. Parked, not stuck: the owner has to look at the work, not grant more tries.

## The lander keeps the usage promise lanes keep

Chosen by the owner. A landing in which the usage limit ended a session or review is put back with nothing counted, whatever the program then said, and the lander pauses at the lanes' threshold before it takes a candidate. A landing under way finishes first, as a lane finishes a unit it holds.

## A session the usage limit ended ends the attempt, whatever its program does next

The limit is read from Claude Code's own lines only (an error result, an API error message, a 429 retry, a refused rate-limit event), never the session's text, since a unit about rate limits must not stop lanes. The session is recorded as lost and its work committed to the unit's branch, and the step returns "called off" instead of handing the program a lost session, so no program gives up on a unit because the plan ran out. The limit ended real sessions within a second, so three on one unit would otherwise use up its attempts unseen.

## Lanes pause on the 5-hour window only, from one reading per machine

The plan belongs to the account, so every factory on a machine shares one file, where each window keeps its newest reading (an event can name one window only). A lane pauses before a claim until the reset when too little of the 5-hour window is left, reading again each minute so a fresher reading can end it early. The week does not pause lanes: wfactory 1 took out a weekly floor and then a pacing line (lessons 39 and 40) because the owner wanted the week spent. A window the plan refused pauses lanes until it resets, week included (every session would end at once); a limit no reading explains pauses them 30 minutes.

## A unit's state is the latest verdict of its checks on the branch, read when wanted

Nothing stays done. wfactory 1 kept CI's states (stale, due, broken, known failing), computed units and a nightly score, and each was a copy of the latest verdict of a named check at a commit, kept by hand until it drifted. Here every check step records its check, commit, tree and verdict, a measuring unit runs checks on the branch itself, and a factory files work from what the query reads. A measurement returns verdicts and never a `Checked`, so measuring cannot land anything. A check that gave no verdict says nothing about the code, so the query passes over it to an older run.

## Check runs are a view over the step rows

A results table beside the step rows would be a second copy of each verdict. The check's name and tree are added to a check step's result, not its input: replay compares a step's input with the journal, so a changed input would stop every unit whose journal was written before.

## A failed landing check is asked of the branch before the work is refused

A refusal is the lander's verdict on good work and must never be spent on a fault in the branch (wfactory 1, lesson 45). So the lander reads that check at the tip the candidate was rebased onto, by name and command or by key, running it there, builds first, when no verdict exists. Passing there, the work is refused. Failing there, the candidate is put back marked with that tip, counted nowhere, not even toward the queue cap, so the fix is still claimed; it waits until the tip moves. The mark is a column, not a state: whether the tip moved is read from the remote. Both answers are journaled, so a crash replays to the same decision.

## A unit of work has jobs; systemd's unit is a service

Two layers, because one unit has many jobs, at once and one after another. "Unit", because "task" read as a second word for job, and it is wfactory 1's word for the same thing. Not "process" for the lower layer: that is the operating system's, and would meet real pids wherever a job is started or logged. Outside `crates/os`, systemd's unit is a service, so a bare "unit" always means work.

## A store and a checkout from before the rename are read, not lost

Version 12 renames the table, columns, indexes, triggers, views, the default `task` kind (and so a factory's own program by that name) and the `task` machine in history. Stored step results never change; none has a key spelling the word, so only a replayed workspace step reads old tree and branch names as new ones. The log is never migrated: `log --unit` and `report` read a `task` field or machine as the unit's. Git cannot be migrated from SQL, so a lane and a lander refuse to start while the checkout holds `wf/task-N` branches or `task-N-aM` trees, and print the commands that rename them. Tags and refs keep their `t` prefix, which spells no word.

## A unit waits mid-run in a state of its own, and lets go of its lane

A claimed unit whose program waits is suspended: `waiting`, with no holder or lease, at the same attempt. A queued unit with an unmet need has no state, because its need rows already say nobody may claim it yet. A waiting unit has a journal and a work tree at a fixed attempt and must be resumed at that attempt, never claimed afresh, which no other row says. wfactory 1 designed this state and dropped it (lesson 14: a session held a lane for 580 minutes) because who works a unit lived in about twelve places; here it is the unit's state and attempt, so letting go of the lane is one transition.

## A suspend commits nothing and removes nothing

Once the suspend is written, another lane may already be running the unit, so the lane that suspended it writes nothing more about it and leaves its tree alone. Tidy treats a waiting unit's attempt as live, keeping its tree and jobs until the owner parks or drops it. A resumed claim whose lane dies is expired like any other, and its next attempt starts afresh without the wait. Writes are fenced by unit and attempt, not by holder: the run records its own suspend, so no later step or settle of it writes whatever the program returns, and a session's tools write only while its session step runs.

## A resumed unit keeps the folder its tree was prepared with

`prepare` is not run again on a resume, so a unit resumed by another lane builds in the folder kept for the lane that made its tree, and may wait on that lane's lock while the lane builds its next unit. Accepted: preparing again would rebuild from cold, and a factory that ties to a lane something two units cannot share gives it a slot.

## A wait wakes on the first thing to end

A program whose child failed or whose build broke should hear of it then, and may want to stop the rest. Waiting for all is a loop over waking on the first (`cx.wait_for_all`, each round its own step on what is still going); the other way round cannot be built.

## A stalled unit wakes a wait only when the program asks

A stuck or parked unit has not ended. By default a parent keeps waiting while the owner fixes a stuck child and carries on where it was once the child is done; a parent that gave up would start a new attempt and run its earlier steps again. Waiting again on a unit still stalled with the flag set wakes at once, so a program passes it only while it means to act. The owner will usually not be looking, so `tracker list` names on one line what only the owner can move for a waiting unit: an open question or a stalled unit and why.

## What a unit waits on is read from its wait step's row

Need rows written for a wait would be a second copy of the step's input, free to disagree with it after the owner removed a need or an attempt ended; check runs are read from their step rows for the same reason. One function reads the unfinished wait step of a unit's current attempt, naming questions by id, and says where each thing stands; the step, the resume, a lane deciding whether anything can still end without the owner, and `tracker show` all call it. A wait or a need that would close a circle is refused by one walk over need rows and what waiting units wait on.

## Any lane may resume a waiting unit

Chosen by the owner. The lanes share one machine, and holding a ready unit for the lane that suspended it would leave it behind that lane's current unit while another lane is idle. A lane resumes before it claims, highest priority then oldest, in one transaction, so of two lanes racing one wins. The stop time and a usage pause hold a resume as they hold a claim; the queue cap and the fit before the stop time do not, since the unit was let in when first claimed. The time a unit waited is left out of its attempt's length, which the fit reads.

## Everything a program waits on is an `On`

A unit, a question and a job are one thing to a waiting program: something started that ends once and hands back a result. Each is started by its own step and waited on by this one, so a new kind of thing adds a variant and how to tell it has ended, and the machine, the journal, the lane and the owner's view of what waits on what do not change. A need before a claim keeps its narrower rule and refuses a job, which only the unit that started it waits on.

## Work nests by child unit, never by helpers inside a session

Chosen by the owner. A helper a session starts shares the session's tree and claim, and the harness sees neither it nor what it touched; in wfactory 1 such helpers, each rebuilding the same installed copy of what they were all changing, undid one another's work. A child is a unit like any other: its own tree, attempts, gate and landing, shown in the tracker and retried alone. A program files one with `cx.add_unit` and waits on it as on anything else.

## Filing a child is one transaction with its step

The step's row, the child's row and the step's result commit together, so no crash leaves a child its parent does not know, and a replay hands back the recorded id. Other steps write their row and their result in two transactions with the work between them, since their work is outside the store; a step whose whole work is rows needs no window.

## Which unit filed which is a view over the step rows

The step that filed a child already records both ids. A parent column would be a second copy, as a results table beside the step rows would have been for check runs. The walk that refuses circles follows it as it follows needs and waits: a parent waits on what it filed, so a child, or anything else, that needs the unit that filed it could never start.

## A child is found again by its key under its parent, across the parent's attempts

A parent's new attempt runs its program from the top with an empty journal; without this, every retry would file its children again beside the ones already landed. Only the kind and the payload are compared: the same key with other work stops the parent and names the key, since different work wants a new key. The key lives in the parent's step row only, so a planner's `ensure` never takes a child for its own unit.

## Children land on their own

Chosen by the owner. Each child passed its own gate and the lander's checks, so it needs nothing from its siblings to land. A branch per parent, where children gather before one landing, waits for a case whose children cannot land alone. Their labels and priority are what the program gives them; nothing is inherited.

## Nothing cascades from a parent to its children

Dropping work is the owner's call, unit by unit: a parent dropped by mistake must not take children an hour from landing with it. `tracker park` and `tracker drop` name the children left open instead.

## A program that measures the tip asks for a tree at the tip

A unit's work tree starts from its branch, which a later attempt finds again, so a measurement made in it reads the commit the first attempt started from. `cx.workspace_at_tip` makes a detached tree at the branch's tip as the step runs, keeping whatever an earlier tree left first, so a parent that measures after its children landed, and a measuring unit's second attempt, read the tip as it is then.

## The toy files one measuring unit per tip

The toy's measuring unit names the tip it was filed for, and the toy files none for a tip some measuring unit already named, whatever that unit ended in. A suite that can't run gives no verdict, and filing on "no verdict at the tip" alone filed a new unit every time the scheduled function ran.

## A program starts a job and comes back for it, and the job belongs to the unit

`cx.start` launches a job as a journaled step and returns once it is launched; the program waits on it with `cx.wait_on` like anything else it waits on. wfactory 1's builds, test sweeps and nightly scores were polled by a session that held its lane the whole time (lesson 14 again): a lane never holds a wait and a session never sleeps on one, so a job that outlives the step that started it belongs to the unit, tagged by its attempt and step and found again by that tag on a replay. A job still running when its program ends is stopped before the unit settles, since nobody may come back for it.

## A job a unit waits on still keeps its time limit

Nobody may come back for a job past its limit, so its own limit ends it and the wait is over by that ending. Each lane's and the lander's tidy stops a started job past its limit, timed as check runs are: on the wall clock until a lane first sees it, then on a clock that stops with the machine. The stop records the limit on the job's stop transition, so whoever reads the ending, after a crash too, reads it as timed out and never as lost.

## The stop time leaves a waited-on job running

Stopping it would throw away hours of a score or a build to save nothing: a waiting unit holds no lane and runs no session, and its job has a limit of its own. `down` and the grace running out reach only the attempts lanes hold; the owner who wants a waited-on job gone stops it or parks its unit. The limit goes to systemd as `RuntimeMaxSec`, so it holds once the run has closed and while a lane sits in a long session, and systemd's timeout reads back as stopped past its limit. systemd times it on the monotonic clock, which stops with the machine as wf's limits do.

## A started job builds in the folder kept for its lane, with no folder of its own

A folder per started job would start each long build cold, which is what the kept folder exists to stop. So a started job runs in its unit's tree while its lane works on other units, and may build beside that lane's next unit; two builds in one folder wait on each other's lock, and a factory whose started jobs must not run beside its sessions or checks gives them a slot.

## A unit can need or wait on a probe or a time

The last two kinds of wait. With them, "blocked" in a factory always names something the harness can check or the owner can answer, never a line of prose. A probe is a named function of one argument the factory registers, and a time is compared with now, so neither needs anyone to act; a unit that needs either is not waiting on the owner, and a lane run until empty keeps polling for it. The cost: a probe that never says met keeps that lane polling, so a wait on one usually gives up after a while.

## What a probe said is a row of the probe's own, kept once met

A wait still keeps no row of its own: what a unit waits on is its step's input. What a probe said belongs to the probe, as an answer belongs to its question, so every need and wait naming one name and argument reads one row. A met probe stays met, by trigger: a wait resolves once and the probe is never asked again. A time needs no row. An error is never met, and its text stays on the row for `tracker show`.

## Probes run in a built-in scheduled function, and a polling lane runs those

So a probe gets what a scheduled function has: one lane at a time, its own process, stopped past its interval, so a probe that hangs holds no lane. It runs at the shortest probe's interval and asks each probe no more often than its own, least recently asked first. A probe is marked as being asked before it is, so one stopped mid-answer shows that in `tracker show` and waits its interval instead of starving the probes after it. A lane polling a queue that only a probe or a time can move would never reach the loop that runs scheduled functions, so a lane runs whatever is due between polls.

## A session that asks the owner ends, and its unit waits for the answer

A session held open for a day would hold a lane all that time and lose its place when the machine restarted. So `ask_owner` files the question and answers at once; the session finishes what does not depend on the answer and submits `needs`, and the program waits on the question as on anything else. The next session starts from the same tree with the answer in its prompt. Its context starts cold; a later change that continues an earlier session can warm it. A program that returns `needs` without waiting leaves its unit stuck, as before, and answering the question names that unit to requeue.

## A session looks before it asks, and a question is asked once

wfactory 1 had one question asked many times over, waking the overseer once for each lane that asked. So a session can search what the owner has already answered or withdrawn, by words in the title, detail and note, and a question whose title matches an open one, ignoring case, spacing and the closing mark, is not asked again: the session waits on the open one.

## Which questions a session asked is a row per question, written as it asks

The ids must reach the lane from the session's own server, a separate process that may restart, and a session that is told a question is already open asked nothing new, so the question's asker cannot say it. One `asked` row joins the session's step to each question, written in the transaction that files or finds it; the session's `needs` waits on exactly those rows. Every `needs` is a question: one submitted with nothing asked, as the command line's submit has no way to ask, files its report as a question with no options, so one path reads them all.

## A session that waits on a job ends, and its unit waits instead

wfactory 1's sessions started builds of 20 to 30 minutes and sweeps of up to 45 and polled them, holding a lane the whole time and paying for every turn they woke to look. Here a session starts a job with `start_job` and, when nothing is left to do until it ends, submits `waits` naming it. The session ends, the job passes to the unit and follows a started job's rules, and the unit waits holding nothing. The next session continues the one that waited, so it comes back with its context and is told how the job ended and where its output is.

## The job a session waits on is named on its submission row

The lane decides which of a session's jobs to keep the moment the session ends, before its step has a result, and tidy decides it again after a crash. Both already read how a session ended from its submission row, so the job is a column there (version 16) that only `waits` fills, and no table is added. A session's jobs are tagged with its step, as its check runs are, so every other one is stopped with it as before.

## One helper runs a session through its waits

`needs` and `waits` both mean: wait, then run the session again. With a loop for each, a program offering both would pick one that gives up on the other's outcome, so `session_until_answered` became `session_until_settled`, and each wait counts toward the rounds the program names. After an answer the next session starts cold, as before, and is still told how each earlier job ended; after a job it continues the session that waited.

## A job still running is not started again under its name

A job takes no arguments, so a second run beside the first would be the same command twice in one tree, each writing over the other. A session that lost track of its job gets the running one's id back instead.

## A unit can land through a GitHub pull request, and waits inside its claim for the merge

Designed with the owner. GitHub's CI is the landing check and its merge the push, so these units need no lander and neither the unit's machine nor the lander changed. A failed check or a requested change is fixed by another session, and sessions run only inside a claim, so the unit waits, not a landing. It waits on a probe whose argument is the number and the head commit: a met probe stays met, so every push waits on a new row. It lands with the commit GitHub reports, never by `merge-base`: a squash is not the commit pushed. A fix starts from the branch as pushed, keeping an owner's commits. GitHub only, until a second forge.

## `gh` runs as git does, and a probe's check is a closure

A subprocess with a time limit, faked in tests by a script holding the pull request's state, so no test calls GitHub. The harness's probe must carry which `gh` to run and in which checkout, which a plain function pointer could not.

## Who merges is the probe's name, and an `owner-` probe waits on the owner

The probe is `pr` when the factory merges and `owner-pr` when the owner does. A probe only the owner can move is like an open question: a lane run until empty stops when only such waits are left, and `tracker list` shows them. The rule stays generic and needs no column, since what a unit waits on is still its wait step's input alone. Before a lane run until empty stops on the owner, it runs what is due until nothing is, so a merge made while no lane ran is read on the next run. The unit ends only on "merged": the factory's merge step counts one someone merged first as landed.

## A pull request's conflict is merged, not rebased

The branch is shared with the owner, who may push to it. A rebase needs a force push that can drop their commit; merging the branch it lands on keeps every push a fast-forward, as a landing's is, and a squash merge flattens the history anyway. A merge that conflicts is left in the tree with its markers for a session to resolve.

## Only a branch an open pull request uses is shared

Every attempt pushes its unit's branch, under the one name it has everywhere. While a pull request is open on it, the owner may have pushed there, so each push merges what is there first and must fast-forward. With none open, what is there is a closed pull request's or an earlier attempt's work, which the owner turned down or nobody is reviewing, so the push replaces it, leased on what was fetched.

## A factory merges only once a check has passed, and a merge GitHub queues is waited for as the owner's

An empty list of checks is what GitHub shows before CI starts, not a pass, so a factory-merged pull request with no check never merges. A merge accepted but not yet made is GitHub's to finish, waited for like the owner's until the next push. A refused one leaves the unit stuck with GitHub's reason; a fix that changes nothing too, since GitHub would say the same again. A cancelled check is not a failure: a newer run usually replaced it.

## A program sets its unit aside by letting go of its claim and parking it, in one transaction

A closed pull request is the owner putting the work aside, and the unit should wait for them, not be retried or reported stuck. The machine has no edge from claimed to parked, and adding one would be a second way to say what release then park already say: `Outcome::SetAside` writes both transitions together, so no crash leaves the unit queued between them. Setting aside a unit that holds a GitHub issue also forgets its pull request in that transaction, so an owner who unparks it gets a new draft rather than the closed one setting it aside again.

## Units waiting on an open pull request count toward the cap of ten waiting to land

They are work waiting to land, as a handed-off candidate is, and the cap exists so that work does not pile up behind a slow landing: an owner slow to merge is one. A lane run until empty whose queue is full only of pull requests the owner is to merge stops, as it does on an open question; a lane whose queue is full runs what is due between polls, so the probes that will empty it are asked.

## A factory names its kinds of lane, and each says in code what it takes next

Designed with the owner. Which tracker a lane works from is the factory's habit, not wf's. wf promises only that no two lanes work one item and nothing runs outside a claim, so a kind of lane is a name and a take function the factory writes, which starts work only through `Take`'s two fenced claims: `queued` for the store's queue, `claim_first` for items listed from anywhere else. Resume, tidy, the stop time and the usage pause are unchanged, and any lane still resumes any waiting unit. A factory that names no kind has one, `queue`, which is today's lane. The function is a closure, so it can capture what the factory set up.

## A claim on an outside item is a unit added and claimed in one transaction, under the item's key

So attempts, waits and landing work on it unchanged, and no crash leaves a row unclaimed. An item gets a row only once claimed; nothing reads an outside tracker between runs. A queued unit under the key (an attempt handed it back) is claimed again as that unit. Any other unit holds the key until dropped, done included: a take function that still lists an item after its unit finished, because telling the tracker failed, would otherwise start a session on it at every take. The cost: a reopened item needs a key that changes on reopening. A new unit the lane's own labels refuse stops the lane naming the fix, since the lane would hand it straight back.

## A kind of lane narrows the store's queue by labels, added to the lane's own

"A label is the one way to narrow what a lane takes" still holds; a kind just adds its own labels in code. Two lists of labels to take narrow to the labels both name, and when they share none the lane takes nothing from the store and says it found only other labels, rather than taking everything.

## A run names each lane's kind, read before each claim

`up --kind grind=2 --kind issues=1` writes one kind name per seat in the run row (version 17), and a lane reads its kind there before each claim as it already reads its labels and stop time, so `up` changes a running fleet by writing one row. `--lanes` alone keeps the kinds, and a seat the row names no kind for takes the factory's first kind, so a run from before kinds is unchanged.

## A tracker that cannot be read takes nothing this round; a store that cannot is an error

A take function's own error (GitHub unreachable) is logged as `lane.take_failed` and counts as nothing to take: a polling lane tries again after its idle, a lane run until empty stops. Stopping the lane would let one tracker's outage stop lanes that could still resume or tidy. An error from the store's claim still stops the lane, as it did before kinds, so a broken store never reads as an empty queue.

## The stop-time fit counts every kind the factory has a program for

It read only the kinds queued in the store, and an outside item has no row until it is claimed, so a long kind from outside would always have fit.

## GitHub issues ship as a library, and a program tells an issue in its own journaled steps

With no tracker trait (see the planner entry above), `Issues` speaks GitHub's terms through `gh`: list by GitHub's own search, view, comment, close. Each call that tells GitHub something has a step form for `cx.run`, so a replay never comments twice. wf reads an item only at the take; a program reads it again where it chooses, and a closed issue sets the unit aside, as a closed pull request does. So the example's issue kind takes its own handed-back units first, which reads each again before working it. Taking is one call, `take_first`, below, and its draft replaces the example's comment. A pull request whose body says `Closes OWNER/REPO#N` gets the close for free.

## The default state directory is beside the main checkout, from any of its worktrees

The owner often works in a git worktree outside the main checkout, as T3 Code makes one per thread. A state directory at that worktree's top would be a new, empty store, so a command run there would see no units and no answers. `git rev-parse --git-common-dir` names the main checkout's `.git` from any of its worktrees, so the default is `.wf` beside it. The lanes, the lander and the keeper work that main checkout too, since they work its store: started from a worktree, one working the worktree would have put another branch in the factory's queue.

## A session the owner started gets the server, through the `.mcp.json` wf writes

An owner's session in the repo gets what a lane's session gets, where it makes sense. Headless Claude Code and a new T3 Code thread start a project `.mcp.json` server with no prompt. With none of `WF_UNIT`, `WF_ATTEMPT` and `WF_EFFECT` set, the server serves the owner; with only some it refuses. Left to each factory, the file went unwritten, so `mcp --install` writes the `wf` entry, and `status` says when it is missing or differs. The entry and the `install` shim both `cargo run` the factory's manifest from the checkout they run in, so nothing goes stale and no machine's path is committed. It is named `wf`, so tools keep a lane's names within the name limit.

## An owner's session is told only what wf promises, from the binary

The guidance comes in `instructions`, so it matches the installed version and nothing is generated into `AGENTS.md`, which people edit by hand. wf's lines say only what it promises: leave the lanes' work trees, the state directory and `refs/wf/` alone, start a heavy command as a job, and find the factory's commands under `--help`. The factory's `ground_rules` follow. Every session in the repo pays for them, so they stay few. No status and no open questions are pushed: an agent told of every open question brings each one up.

## A tool's function says whether it needs a unit

`ToolFn::OnUnit` is handed the unit and attempt, `ToolFn::Anywhere` only a `Checkout`, so a tool that needs a unit cannot be served to a session with none. `ask_owner` is not offered to the owner, who is in the session, and the owner's tracker actions stay on the command line.

## An owner's jobs are named by the factory and end with the session

A lane's session gets its heavy commands from its unit's program; an owner's has no unit, so the factory names them with `owner_job`, the same `Run`, served through `start_job` and `job`, and the machine's memory and slots hold for everyone. The tag `o<server>.j<offered>.r<run>` is never read as a unit's. No lane watches these jobs, so the server stops its own when its stdin closes or a signal ends it, as Claude Code ends its servers. A server killed outright leaves them, and the next owner's server stops any past the limit written in its tag. The limit is all it has to go on, since it cannot tell a dead session from a quiet one.

## An owner's session takes a unit, and the unit's program runs in its server

The owner works some units by hand, and the factory's checks, landing and log should hold for them as for a lane's. So `take` claims a unit for the session, and the server runs the unit's own program on a thread of its own, with its own store. Only the session step differs: it hands its prompt to `take` and `submit` and waits for the submission row, checking its claim as it waits. The tools stay on the main thread, so the log is flushed when the server ends. A killed server leaves the journal, and the session's next server replays to the same step. There are no `waits`: a session's jobs end with its part.

## A session is named by its T3 Code thread, else its Claude Code session

The holder must outlive a restart of the server. `T3CODE_THREAD_ID` names a T3 Code thread across restarts and resumes, so it wins; `CLAUDE_CODE_SESSION_ID` survives `claude --resume` outside T3 Code. Both reach an MCP server. The thread's id also reaches a `claude -p` started inside it, which then holds as its thread does. With neither, `take` refuses. A session holder has no lock file, so a lapsed claim counts as gone. Every call renews the claim for a week (`Factory::owner_lease`), since a thread can sit open for days; a lapsed one is expired by the next call, and the tools say the unit moved on.

## An owner's session gets one fixed list of tools

The list a client reads at the start must hold whatever the unit taken later needs, and not every client rereads a changed list. So a factory with programs serves every tool to the owner's session, with free-string names, and a tool that needs a unit refuses until one is taken. `submit` there offers done, cant and hands_back. A done is refused while the tree has changes not committed, since the head is what is judged. A hands_back is marked not counted, since it says nothing about the work. `needs` and `ask_owner` are left out because the owner is in the session.

## A session's part is done in the session's own checkout, and a lane takes it over after

The owner's checkout is where the session works. It must share the factory's git objects, so a worktree of the main checkout works, and its branch is the unit's branch: a pull request opens from it, and a landing rebases it. `prepare` runs on it, so it must be safe to run on a tree that has run it before. The workspace records which session held it. A later step that runs elsewhere, such as a lane's fix session after the claim moved, makes a tree of its own at the last commit a session handed in, on the same branch, rather than touching the owner's checkout.

## One server per session runs programs, and one open unit per session branch

A `claude -p` started inside a T3 Code thread inherits the thread's id, and its own server would replay the same claim beside the thread's. So the server that runs a session's programs holds a lock under `sessions/` in the state directory, and a second server for that session refuses `take` and names the first. A checkout on the factory's own branch has no branch of its own, so its pull request opens from the unit's branch, never force-pushing the factory's branch, and it must not be ahead of the remote's. An issue's unit is switched onto its branch. A branch another unit worked on and is not done with is refused, so one pull request never carries two units.

## A T3 Code thread's calls are read from T3 Code's store when it submits

An owner's session is not wf's job, so wf reads its calls afterwards from the app that ran it, with no hook in the repo. T3 Code's CLI gives messages but not calls, and its MCP tools are for agents, so wf reads its store read-only. The calls taken are those started between the step's start and the submission, which leaves out `take` waiting and survives a restarted server; items T3 Code made itself are not calls. They are copied at submit as a lane's `session.tool` events, under Claude Code's names, so the report needs no second path. The format can change with any release, so a missing or unreadable store logs `session.calls_not_copied` and the unit goes on.

## A GitHub issue is claimed by creating its branch, and the draft pull request is the sign

Designed with the owner, after two machines worked one issue. The store's claim fences one machine's lanes only; GitHub has no lock, but it refuses the second of two pushes that create one branch. One call, `Issues::take_first`, looks for an open pull request that closes the issue (a lane skips it, an owner's session is refused with the pull request and its age), claims the unit with its fence row in one transaction, pushes the unit's branch create-only, and opens a draft pull request with `Closes OWNER/REPO#N`. A hand-run session reads that draft and opens one too, so each side sees the other. Lanes and sessions both go through the call, since the harness keeps the promise, not each program.

## A take that loses its push drops its unit

Letting go of the claim and dropping the unit go in one transaction, as setting aside writes release and park together, so the `unit` machine gets no new state, and dropping frees the key for a later take. Lowest-numbered pull request wins was left out: it settles only a hand-run session opening its pull request in the same seconds, and that side looks first too.

## The claim commit is recorded with the unit, and every run holds the fence again first

A crash can fall between any two steps. The claim commit is written in the claim's transaction, and a branch is held by the unit whose claim is the newest in its tip's history, so the push is safe to run again. Every run of a fenced unit holds the fence before its program: a resumed claim pushes and opens what is missing, a branch another machine took meanwhile drops the unit before any step, and a draft the owner closed sets it aside, since closing is how the owner lets an issue go. A lease that runs out was left out: it would expire in exactly the slow cases.

## A claim commit names its taker and a nonce, and is dated by the taker's clock

Two machines taking one issue in the same second made the same empty commit, byte for byte, and each read the other's branch as its own. A `Wf-Claimed-By` trailer with the holder and a fresh id makes each claim its own commit. The date is the take's clock, so a test's clock and the young rule below read one time.

## A lease is pushed without `+`

A `+` on the refspec forces the push whatever the lease says, so two takers of a closed branch both landed. The lease alone forces only when the branch is still at the tip that was read.

## A branch with no open pull request is taken over, unless its claim is young and never had one

Closing the draft leaves the branch, so a branch with no open pull request is taken over by a push leased on the tip that was read, which fences two takers the same way. A holder between its push and its draft has no pull request either, so a claim younger than `YOUNG_CLAIM` (15 minutes) that never had one is left alone. The gap is normally seconds; 15 minutes covers a restart after a crash there without holding a dead claim long. Past it a takeover is still safe: the crashed holder finds its claim no longer the newest and drops its unit. "Never had one" compares GitHub's times with the taker's clock, which ordinary drift does not upset.

## A takeover dates its claim again

A claim pushed again in a takeover kept the date of its take, so it had no young-claim grace before its draft opened. It is made again at the takeover, with the same parent and message, and recorded before the push. The store lets a fence's claim change only while it has no pull request.

## An owner's session is switched onto the unit's branch, and comes off it when it lets go

The claim commit goes on top of the session's tree as it is, and the tree is switched onto the unit's branch tracking the remote's, keeping earlier commits under the claim commit; a `t3/` branch never reaches the remote. A tree on the factory's branch with unpushed commits is refused, as before. Git lets one work tree hold a branch, so when the session lets go of the unit, however it ends, its tree is detached at the same commit, changing no file, and a lane's tree can take the branch. A lane finding another tree on the branch, say from a dead server, detaches it the same way: only its own trees are its to remove.

## A unit ends its draft: it lands through it, or closes it

The draft is the pull request the unit lands through: landing marks it ready and gives it the program's title and body, keeping the `Closes` line. A unit that lands by a push, finishes without landing, is set aside, or is dropped by the owner closes its draft, if it still holds the branch, since a draft left open would hold the issue for good. Landing after the owner closed the draft mid-run sets the unit aside and opens nothing in its place. Closing is best effort after the unit is done, logged as `fence.not_closed` when GitHub refuses.

## A push landing leaves the claim commit on the issue's branch

The empty claim commit says who held the issue, which the factory's branch has no use for, and a squash merge leaves it out. A push landing splices it out of what it pushes: each later commit keeps its tree, message, author and dates, and only its parent changes, so nothing is merged again and nothing can conflict. A landing whose tree did not change counts as unmoved, so dropping the claim needs no landing check.

## A fenced unit lands by a splice, not a rebase

Its history can hold merges, such as local work kept only in history because it conflicted with the claim's branch. A rebase flattens them and replays that work, refusing the landing every round. The splice instead attaches the factory's new tip once: at the unit's newest merge of the factory branch, or under its oldest commit. Each commit above takes its tree from merging itself with that tip, so what it already held of the factory is not counted as its own and no merge is done again, which `--rebase-merges` would do. A spliced commit is its original object with new tree and parent lines and no signature, so its message and author come through byte for byte.

## The look reads whether the issue is still open

An issue listed open may be closed by the time it is taken, by the machine that just worked it. The look's one `gh issue view` reads the state with the closing pull requests, so such an issue is skipped, or refused to an owner's session with the fix, rather than worked again.

## A factory names its `gh` once

The take, the fence a run holds and the pull request probes all ask GitHub, and they must ask the same program, or a test's fake would be bypassed by one of them. `Factory::gh` sets it, and the probes `pull_requests` asks for are built when the factory starts, so the order of the calls does not matter.

## A unit has one branch name, made once, from its outside key or its store

Settled with the owner. A unit claimed from an outside tracker is named from its key, which every machine shares: `wf/` and the key, lowercased, each run of characters outside `A-Za-z0-9._-` made one dash, trimmed so git takes it. Any other unit is `wf/unit-<tag>-N`, the tag made once per store: numbers, and other keys (a child's, an ensured one's), are unique only within one store. The name is written as the unit is added and read wherever a branch is used; a lint refuses names built elsewhere. A key named `unit-…` gets `key-` in front. Keys that differ only in case or punctuation (`a-b/c`, `a/b-c`) share a branch and read as held: the safe way to be wrong.

## A unit pushes only its own name, and claims match without case

A unit worked in an owner's tree on another branch pushes under its own name, never the tree's: nothing pushes one name under another. `Wf-Claim` trailers are matched without case, as branch names are, so a key spelled in other case sees the claim already on its branch.

## A store's branch tag is six hex digits

Short enough to read in a branch list, and two stores collide only by chance: among ten stores of one factory, about three in a million. The tag is random, not cut from the store's id, whose leading digits are a time.

## Units from before branch tags keep `wf/unit-N`

Their branches, work trees and open pull requests already carry that name, and renaming a pushed branch closes its pull request. So the migration writes each existing unit's old name with it, and only units added after it get new names. Two machines may still share such a name, as they did before; it ends as those units do.

## An issue's unit with no fence gets one when it is taken again

A unit from before fences, or added by `ensure`, has no claim yet. When `take_first` takes it again, its own open pull request (from its branch, closing its issue, with no claim on it) counts as its own, and the claim goes on top of the branch's tip, leased on it. A branch with any other open pull request is someone else's work, so the unit is passed over or refused, never dropped. Taken back by `queued`, such a unit goes through the same take and is fenced before it runs, or passed over. One that cannot be fenced is escalated, and one whose issue closed is set aside, so neither holds up the queue.

## The newest claim is the one furthest down the history

Commit dates come from each machine's clock, so claims are read by the history's shape: first along the branch's first parents, where a takeover and a claim built on another land, then, if none is there, everywhere in topological order. A merge keeping work left on an older claim puts that claim on its second parent, where it does not outrank the unit's own.

## Holding a branch is having the newest claim in its history

A claim in the history is not enough: another claim can be built on it, and a takeover can land between a run's start and its push. So holding is checked at each step that acts on the branch: a run's start, every push of it, a push landing (pushed atomically with a lease on the branch at the tip checked), adopting or opening the draft, and closing it. A unit that no longer holds ends as fence lost, dropped with nothing pushed; one the lander was landing is put back, and its next run drops it. The atomic lease is checked against the refs the remote advertised, so a takeover in the moment between is not refused.

## A unit whose pull request merged holds, whatever its branch says

GitHub or the owner may delete a merged branch, and a missing branch reads as lost. Asked first, the pull request's state keeps a unit that landed from being dropped and its issue taken again.

## The branch is read before a unit is added

A take whose push loses adds and drops a unit, so a lane polling a held issue did so on every poll, for good when the look could not see the holder's draft. Before claiming, the take reads the branch: an open pull request on it that is not this unit's, or a young claim that is not, passes the issue over with no unit added. GitHub lists closing pull requests only for those into the default branch, so on a factory whose branch is not the default the look sees only pull requests on the issue's branch, not a hand-run session's.

## A unit's local work its new start lacks is merged in

A fenced unit's branch starts where its claim is. A local branch holding commits that start lacks, such as a handed-back attempt's unpushed work, is merged into it with a commit that says so, since the harness never deletes work it has not committed; one that conflicts is kept in the history only. A unit's `starts_from` is merged in the same way, and a unit from before fences is claimed on top of it. A `starts_from` missing from the checkout escalates that one unit at the take, naming the fix, and the take goes on to later candidates, as it did at run time before.

## A take in a tree still holding another unit's claim is refused

A tree that took one issue is left at that unit's tip, and a second take would carry the first unit's work into the second's pull request. A take is refused while the tree's history since the factory's branch holds a claim on another key, naming the command that puts the tree at the branch's tip. Work committed before any take is still kept under the claim.

## A reviewer's tool calls are logged apart from a session's

A review step logs its reviewer's calls as `review.tool`, with the fields of `session.tool`, inside the step's span, and `review.ended` carries the work tree, submit command and transcript totals `session.ended` does. `wf report tools` counts a reviewer as a session of its own but lists the reviews of a kind apart from its sessions: a reviewer only reads, so counted with them it would make every session look slower to its first edit.

## A session's submit is final once the lane has acted on it

A session may submit again while the lane has not looked, and the new row replaces the old. Once the lane stops the session at the end of the submit grace, or reads the row as the step's result, it marks the row acted on, and a later submit is refused naming the first outcome. Otherwise the lane would act on one outcome while the step recorded another: a late `waits` naming a job the grace had already stopped, or an outcome that landed after the step read the row and was lost. A trigger keeps a marked row as it is.

## News is read from the state, not the log

`news` reads the transition table, questions, runs, lanes left down, attempts not counted and the lander's journal and check verdicts, and only rows that do not change once written, so reading again after the same cursor tells the same news unless the state moved. The log is for reading and can be deleted, and wfactory 1, which unparked units from log lines, parked a unit again when a merge dropped one.

## A question is told once, however many units wait on it

Its one item says how many units wait on it, counted up to the top. In wfactory 1 (lesson 36) one question woke the overseer once per lane that met it.

## The news cursor carries a transition id, a question id and a time

The design asked for a transition id alone. But questions, a run's end and a lane left down are written outside the transition table, and no transition follows a run's close, so a transition id alone tells their news every read or never. So the cursor also holds the newest question id, and a time: rows stamped with a time are told once five seconds old. Such a row is stamped inside the transaction that writes it; a stamp taken earlier would commit late, behind a cursor already past it. What also ends in a transition, such as a session the usage limit ended, is told at that transition.

## Status leads with what needs the owner, down to who waits on it

A parent keeps waiting while a child of its is stuck, so fixing the child is the only fix needed. That works only if someone sees the stuck child, and the reader is most often an overseeing agent, not the owner. So status puts open questions and stuck units first, each with why it waits and every unit waiting on it through needs and session waits, up to the top.

## A session or review the lander runs is fenced by the landing's candidate

Chosen by the owner. A session's tools fenced it by its claim, so one run while landing could not submit, and a lander review could never give a verdict. Refusing `cx.session` and `cx.review` in a landing would have said so, but a review before landing is a check a factory wants. So a session's tools hold while the unit is claimed at that attempt or is landing that attempt's candidate, and work in the landing tree (`Cx::workspace_to_land`), which no lane's tidy removes. A recall ends them, as it ends the landing's new steps.

## What a lane waits for is a row, opened and ended once, with no machine of its own

A launch waiting for memory or a slot, and a lane paused for usage, lived only in the lane's loop and the log, where status and news cannot see. Each is a row opened once and ended once, as a run is, so it needs no machine. A lane ends its own rows when it stops and any left open when it starts, and the keeper ends a dead lane's, so status shows no wait of a lane the keeper knows is gone. An owner's session writes none: its server can be killed with no keeper to end the row. A pause whose end moves is a new row, and news tells each pause once, from its start.

## Scopes are the factory's, and the harness never guesses one

A scope is a name, the files its units may change and the checks that cover them, and one is `shared`. In one factory scopes follow folders; in another, crates and what depends on them. So the factory defines them and names each unit's with `scope_of`, and wf only asks. A name no scope has stops the unit and lists the scopes, rather than falling back to `shared`: a guessed scope would land under checks nobody chose. A factory that defines none has one scope and works as before, so the journals of its running units replay.

## What a scope may change is refused at hand-off, not only at the gate

A scope's promise is that its landing reads only its own files and shared code, so other scopes' landers can skip their checks. A program's gate can hold `cx.scope_gate()`, so the session hears in the same attempt, but a gate is the program's to leave out. So `cx.hand_off` itself checks what changed, as a journaled step, before it records the candidate, and a change outside is handed back saying it belongs in a unit of the shared scope. Under a claim in such a factory, `cx.land` and `cx.land_by_pull_request` are refused, since landing there would skip the check.

## The branch is shared through a first-come queue of tickets, not a bare read/write lock

Unit scopes' landers may land side by side, and the shared lander lands alone. A read/write lock on a file would hold that, but it keeps no order: unit landings that overlap could keep the shared lander waiting forever, and a steady stream of shared landings could do the same to the units. So each lander asks for a ticket, and tickets go in the order asked: a unit scope's once no ticket alone is ahead of it, one alone once nothing is ahead of it. A ticket that arrives behind one alone waits for it, so neither side starves the other.

## A ticket has no state of its own and is cleared through its lander's lock file

Whether a ticket may go is read from the order alone, and once true it stays true until the ticket is removed, so a column saying so would be a second copy that could disagree. A file lock lets go when its process dies, and a row does not. So a ticket whose lander's lock file is free belongs to a dead lander and is removed by whoever waits behind it, and a lander that starts removes its own, left by an earlier life that was killed or could not give it back, since none of its landings is under way yet.

## The shared lander takes candidates whose scope the factory no longer names

A candidate records the scope it was checked under, and a factory may rename or drop a scope while candidates of it wait. No lander would take them, and they would wait forever. So the shared lander takes candidates of the shared scope, those with no scope, and those whose scope the factory no longer names, and lands them under its checks, which are every scope's. Refusing them would throw away work that passed its checks, for a change the owner made.

## Each scope has its own lander, and a landing holds its turn from its first rebase to its end

One lander for every scope would land them one at a time, and a unit's landing would wait behind checks it does not need. So each scope's lander takes only its own candidates and runs its scope's checks, then those the program handed off; the shared lander runs every scope's. A landing asks for its turn when it reaches `cx.land` and gives it back however the landing ends, so a review before landing does not hold the branch. A program landing under its claim asks for none: a factory with no scopes has nobody to share the branch with.

## A landing's machine state is kept in memory and walked again on restart

A landing's state changes only through the landing machine, logged with each move. A column would be a second copy of what the journal already holds: every rebase, check and push is a step. So a lander that starts again walks the machine from `taken`, asks for its turn anew, and the journal replays the steps it took, landing where it was.

## A unit scope's lander runs only while its scope has work

A factory with one scope per character would keep dozens of landers polling an empty queue all night. So the keeper starts a unit scope's lander only while its scope has a candidate on its way to the branch, with `--until-empty`, and the lander exits once its scope is quiet. An exit with nothing left is not a death, so it never counts toward leaving a lander down. The shared lander is kept as the one lander always was. What it costs: a scope's first landing waits up to one look of the keeper, a couple of seconds, for its lander to start.

## A unit's change to shared code becomes a child in the shared scope, and the unit rebases onto it

Chosen by the owner. A unit's candidate never carries shared code: its lander runs only its own scope's checks, on code every scope reads. The shared part becomes a child in the shared scope, landed under every scope's checks, and the unit waits on it. The toy files it when its gate refuses only files under the shared patterns, not on `submit --outcome needs`, which asks the owner. Once the child lands, the unit's next session rebases onto the tip, as after a conflict: no harness step brings a claimed tree to the tip, and the rebase drops the shared part the tip already holds.

## A check that names what it reads is keyed by those files, and runs in a tree that holds only them

Factories that cached their own checks went stale whenever a step read something its key missed. So the step sees only what it declares, in a tree made fresh for each run outside the unit's work tree, and an undeclared read fails on the first run instead of going stale later. The key covers the command, the selected files and the environment, so a commit alone gives it. Files get their blobs' own bytes, because the checkout's attributes and filters are not in the key. The job keeps a digest of its environment, so a resumed step keys what really ran, its builds included, and the store holds no value. Cost: a factory widens `reads` by those failures.

## A keyed check is told nothing of the unit, and a pass under its key is reused by any unit

A verdict that could read which unit asked is not a function of its key, so a keyed check gets only the passed environment. A pass under the key is taken, naming its step; a fail runs again so a flaky one does not stick, and no verdict is never reused. This pays at landing: a rebase that moved nothing the check reads runs nothing. The lander's question of whether the branch's tip fails a check is answered by the latest pass or fail under the key from any unit, because the same key is the same inputs.

## A keyed tree keeps its path per holder, and a file keeps its time while its content does

Cargo and make rebuild by path and time, so a new folder or new times would make every keyed build start cold. Unchanged content gets its time back; changed content, or a file that left the commit and came back, gets a newer one, so nothing built from the old file or without it is taken for fresh. The times belong to the kept folder, where a build's output lives, one record for every tree handed it. No times are given while an unfinished job can write the folder, lest an overlapping run build newer content under an old time: a lane waits, a session asks again. Cost: two holders build one tree at two paths.

## What `prepare` links into a keyed tree is the factory's word, outside the key

`prepare` runs on a keyed tree with the holder's kept folder, as on a work tree, because a build cache linked there is what makes a keyed build fast. wf does not see what is linked, so it is not in the key: a factory that links something a verdict depends on has made that verdict depend on more than its key, and answers for it.

## A keyed step runs inside a fence, and a machine without one gives no verdict

A declaration is trusted only because the step sees nothing else: tools search the folders above a tree, and a home folder holds caches no key covers. So the home folder, every checkout, the state folder, the user's runtime folder and `/dev/shm` are hidden, with the tree and kept folder bound back writable, what the step `sees` read-only, its own `/tmp` and IPC, no network and only the passed environment. The system outside the home folder stays, by choice: the compilers live there. A machine that cannot fence gives no verdict, since an unfenced pass would be reused as a fenced one; so does a command that itself exits 200 to 245, systemd's setup codes.

## A fenced command gets only the passed environment, through `env -i`

A user unit inherits its manager's whole environment, dozens of variables the key's digest never covered. So the command runs under `env -i` with exactly the passed variables, which is what the digest covers; listing the manager's variables to unset them would race a change to them. wf's promise variables stay on the unit, where `promised` reads them, and the command never sees them: a fenced job whose passed environment names one is refused. A program whose name holds `=` is refused too, since `env` would take it for a variable.

## A fence hides the user's runtime folder and shared memory

The runtime folder holds the user's service manager, session bus and agent sockets, and from those a job could start anything outside the fence; `/dev/shm` and System V IPC are shared state no key covers. So both folders are hidden like the home folder, and the job gets its own IPC namespace.

## A fenced job that systemd left in wf's network runs nothing

systemd 259 skips `PrivateNetwork` with only a notice when it cannot make a network namespace, even for a user unit, whose `PrivateUsers` would otherwise make one possible. So the command is started behind a `sh` guard that compares its network namespace with the one wf runs in and exits 225, a setup code, when they match. It also exits 225 when it can list any network interface but the loopback, so a wf that runs in a namespace of its own is covered too. `PrivateIPC` is skipped the same way, unguarded.

## A keyed tree is written from the index its key was made from, with replace refs off

The key and the written files must be one set. A malformed commit can list a link and a folder of one name: the index keeps only one, and writing from the raw listing would make the link and write through it, outside the tree. So the files come from listing that index, a file is never written through anything but a real folder of the tree, and every git call of the keyed code that reads objects sets `GIT_NO_REPLACE_OBJECTS`, since `cat-file` follows replace refs and `write-tree` does not.

## The fence hides every checkout of the repo and the real place of each hidden folder

A lane starts from its checkout and a session from its work tree, and with a linked worktree as the checkout each saw a different "checkout", leaving the other readable. So one function lists them for both: the work trees git knows, the common git folder and its parent. A folder reached through a link is hidden at the path given and at its real place, since hiding only the link leaves the real one in view.

## A path a keyed step sees may not show what the fence hides

Where a bound path and a hidden one meet, the bind wins, so seeing `~/` showed the whole home folder. A seen path that is, holds or lies inside the state folder, a checkout, the user's runtime folder, shared memory or a shared temporary folder is refused by name, by a lane and by a session alike. Inside the home folder is allowed, as the reason `sees` exists, and so is the home folder itself when no checkout or state folder lies in it.

## A process whose store moved under it ends at its next touch of it

The schema version was checked once, at open, so after a new wf build migrated `state.db` every older lane, lander, keeper and server went on with old SQL. Now `change()` reads the version inside its transaction and `sql()` before handing out the connection, and on a mismatch the process logs both versions and exits 75, which the keeper's unit restarts and the keeper does not count as a death. An error would ask every handler between the store and `main` to be right about it; ending is the path a kill takes, which the crash tests cover. A test's store reports the move as an error instead. `process::exit` runs no destructors, so the log is flushed by a hook first.

## A wf build with a migration cannot be taken back

The older wf build refuses the store a newer one migrated. A wf build without one can be: its processes see the version they understand. The first wf build with the store's gate has none in the processes it replaces, so that once the lanes are stopped by hand before the install. An old process's log lines after the log's own schema moved are dropped, as any failed log write is.

## A session's server answers a call before it ends for a moved store

Before each `tools/call` the server asks the store whether it moved, and if so refuses that call, saying nothing was done and to make it again, then exits 75. Claude Code starts a stdio server again on the next call, by path, so that call reaches the new wf build: on 2.1.346 a server that exits after each answer was started fresh for each of three calls, and all three succeeded. An owner's server ended this way leaves its jobs running, as a kill does. The cost: the server that replaces it has a fresh id and cannot reach them, so they end at the limit in their tag (`stop_overrun`), and its answer says so.

## A settle that was not written removes nothing

`run()` removed the unit's work tree whenever the claim was not lost, even when the release or finish failed to write and the unit was still claimed, so a session still working in the tree lost it. The lander did the same with a landing's trees and refs while the candidate was still landing, and the landing that resumes it works in them. Both now remove only once the settle is written, whatever the store error was; tidy finds a tree left this way once the claim lapses.

## A wf build is the hash of the running image

A step row names the wf build that began it, so a replay can tell the program's fault from a program that changed. The wf build is the SHA-256 of the file behind `/proc/self/exe`, which is the image that runs even after the file at its path was replaced; without `/proc`, the executable's path read once. It covers the harness, the factory's own code and every dependency, and an identical rebuild is the same wf build. A keeper, lane, lander, owner's server, `up` and `status` work it out once; a session's server never does. It is shown by its first 12 digits. A row from before wf builds were named counts as another wf build.

## A step's input is compared for equality, and a new field is left out at its default

Within a wf build and across wf builds alike. A subset rule, letting a newer wf build ask for keys the journal lacks, was dropped: with `skip_serializing_if` an absent key means "the default", so it could not tell an added field from a changed value. A new field left out at its default keeps the journaled JSON byte for byte, so an attempt in flight replays; a program that sets it is handed back. Tests pin the long steps' input (session, review, check, job or run) and a wait's: every lane's resume reads a waiting row before any replay, so one it cannot read stops resume until it is readable. Other changed inputs hand back the attempts at that step.

## What another wf build cannot replay is handed back, not escalated

A waiting unit meets many wf builds before it resumes. A row from another wf build whose kind differs, whose input does not match, or whose result this wf build cannot read ends the run with `Stop::FromAnotherBuild`, whatever the program does. At the settle the attempt is marked not counted, naming the wf build that handed it back, and the unit released; a landing is put back uncounted and its next take starts a fresh run of steps. The costs: an attempt handed back runs its session again from the kept work; a wf build that changes a step every program takes hands back every unit in flight or waiting at once; an edited prompt is a changed input.

## A wf build that meets a unit it handed back escalates it

With one wf build in charge a hand-back cannot repeat: the next attempt's rows are that wf build's. With lanes on two wf builds it can, for ever, a session each round. So a wf build about to hand back an attempt whose previous attempt it handed back itself escalates instead, naming both: another wf build wrote the newer attempt, which only a mixed fleet does. Two rollouts in a row hand back through different wf builds and are left alone. A landing cannot bounce: one lander holds a branch, a put-back's next landing is that lander's own rows, and it never replays a lane's.

## A run that stops ends every job of its attempt before its tree goes

`run()` stopped only jobs a program or session started, not the job of a step in flight, so a diverged session went on in a tree being committed and removed. Now a run ending in a stop other than a wait stops every job tagged with its attempt and waits; the lander does so before clearing a landing's trees and before a fresh take lands in that tree. A job that will not end changes nothing about the settle and leaves the tree; a released unit's next attempt may take that tree while the job still runs, a known gap. A run that ends with an outcome stops only started jobs: a handed-off attempt's tag is the lander's too.

## A run names the wf build in charge, and its keeper writes it

Every start of the fleet goes through the keeper. So a keeper that finds another wf build on its run, or none, writes its own and the time (`run.build`, `run.build_at`), stops each lane and lander launched before then, and starts each again. A stop is not a death, and quick deaths count from the later of the last `up` and the move. The lane that comes back holds the same name and replays what the old one held, so sessions run on. A run from before this names no wf build, so its first keeper moves everything once. The cost: a keeper started again after an install, by a crash, reboot or lane death, moves the fleet without `up`.

## `up` restarts the keeper when its wf build is not the run's

Installing a wf build replaces the file at the path the keeper's unit names, so the unit's text does not change, and restarting only on changed text left the keeper on its old wf build. `up` compares its own wf build with the run's and restarts the keeper when they differ; from the run's wf build it restarts nothing. The cost: a new wf build whose lanes die at start is left down after two deaths, as any lane is, and the sessions run on to their limits, watched by nobody.

## A keeper never starts a member from another wf build than its own

Before starting a lane or the lander the keeper hashes the file it would start. If that is not its wf build, another file was installed and no `up` followed, and starting it would put two wf builds on one store. The keeper ends with 75 instead; the one systemd starts in its place is the installed wf build, and moves the fleet. So a lane that dies after an install moves the fleet. A file installed between the hash and the start runs unhashed, until the next start or `up` corrects it. A file it cannot read leaves that member down, saying why. Lanes started by hand are the owner's to keep on one wf build.

## The executable's path is read once, at the process's start

On Linux, `current_exe()` after the file was replaced ends in ` (deleted)`, and an owner's session server asked at each take, so a take after an install named a `submit` that was gone. `os::executable()` reads the path once, as a command begins, and clippy refuses `current_exe` anywhere else.

## Status leads with a run on another wf build than the installed one

Between an install and the keeper moving the fleet, lanes and lander run the wf build before, which nothing else shows. `status` compares its own wf build, the installed one, with the run's, and leads with it, as with what needs the owner. A run that names no wf build is about to get one from its keeper, so it gets no line, and neither does a status that cannot read its own wf build.

## A build's key is a check's key and its `keeps`, under an encoding tag of its own

A build is keyed like a keyed check so a commit alone gives its key and no output bytes enter it: an exporter that writes different bytes each run cannot make anything after it run again. `keeps` is in the key because two builds of one command that keep different files are different entries. The tag differs so a build's key never equals a check's and a pass is never read as an entry. The names and keys of used builds join as one more field, left out when empty, so adding them moves no key that exists.

## A build entry's state is a row per key, changed only through the entry machine

Two lanes must not both claim a key, and a claim is a test and a write that one store transaction makes atomic; read from the folder and the job, it would need a lock and a second copy of who builds. So `build_entry` holds the state and the builder's step, and the transition table logs each change. The folder holds only content: an entry is put together beside the store and moved into place by one rename inside the transaction that publishes it, under the key's lock, so a folder in place is whole. One left by a builder that died first is cleared by whoever claims next.

## A step waits for another's build as a lane waits for room, and a builder is lost only when its step cannot come back

A lane that wants a key being built polls, renewing its claim, stops on a recall or a lost claim, and never stops the builder's job. The builder is lost once its job has ended or never started and its step cannot resume: it has a result, or its attempt is no longer claimed, waiting or landing. A builder whose lane died is waited for until its lease lapses, because its replay publishes or fails; the waiter runs the lanes' expiry, since nothing else would. A landing has no lease, so a landing's build is waited for until its scope's lander is back. A builder that returns to a key taken over has lost its claim.

## A build keeps copies, read-only, of what it wrote inside its tree

The spike that hard-linked entries had most stages write through into the store, so entries are copied in and out with `std::fs::copy`, whose `copy_file_range` btrfs and XFS serve by sharing extents, a reflink, and other filesystems by copying. Stored files are read-only and their modes are kept in a manifest. The tree is walked without following links, so what `prepare` linked to the kept folder is never kept: that folder is the factory's word and outside the key. A build that keeps nothing fails and says why, since an empty entry would be reused as an empty output. The store lives in the state folder, which the fence hides.

## A kept link must name another kept file, inside the tree

A link is stored with its target as written and placed the same way, so a link that is absolute or climbs out of the tree, once placed, reads whatever lies there in the consumer's tree or on the machine, which can change after the entry was published. Only a relative target that resolves to another kept path is the entry's own; anything else fails the build by name. A target that names a folder and then climbs out of it is refused too, since that folder may be a link in the consumer's tree.

## An entry unused for 14 days is pruned by tidy, never while a step copies from it

Entries pile up as commits move on, and one no step has built or taken for a while is unlikely to be wanted. Fourteen days covers a branch left over a holiday; `Factory::builds_kept_unused` changes it. A step copying out holds the key's lock shared and tidy tries it exclusively, so a copy in progress is skipped, never waited on or cut short, and pruned at a later tidy.

## A step that uses builds takes each missing one first as a step of its own, unless a pass under its key is reused

A check's key holds the names and keys of its builds, so a pass is found with nothing built, and a reused pass builds nothing. Otherwise each used build is a `"build"` step, a hit included, before the check's own, and one that fails or gives no verdict is the check's verdict, named, journaled as its check step under its key so check runs show it. Whether a replay builds or reuses is read from its journal, never asked again, because a pass or an entry another lane wrote since would change the steps taken. A cycle, or two builds of one name, is refused when the `Keyed` is made and when it runs.

## A used build's files are copied in beside the selected files, and a path both hold is refused

Only the builds a step names are placed: a build's own inputs are what it was keyed on, not what the step reads. Copies land after the selected files and before `prepare`, so `prepare` sees the tree the command sees. A kept path that a selected file or another build's kept file holds gives no verdict and names both, since overwriting either would run on inputs the key does not describe. Placed files take their times from the kept folder's record with the build's key standing for their content, so they keep a time while the key does.

## `cx.place` copies a built entry into a work tree, and refuses a path git tracks or a file holds

A program places a base commit's outputs so a session starts warm, without building them itself. The copies are a step of their own, so a replay neither copies twice nor reports a refusal its first run did not give: a file identical to the stored one counts as placed when the step resumes. A tracked or present path is refused, named, rather than overwritten, because what is there is the work's or the session's. Placed paths should be ignored by git, or a session that commits all it changed carries them into its candidate.

## A session's `run_check` builds what its check uses and publishes it, with the session's step as builder

A key is of content, so a build from uncommitted files is the gate's build once committed. The session's step claims the key as a lane's step would, so one builder per key holds between them; its job, found by a tag naming the key, stops with its attempt's other jobs. A call whose budget ends mid-build answers as for a running check, and the next attaches. Whoever first sees the job ended, the session or a lane waiting on it, publishes its tree under the key's lock; a session that moves to other files first lets go of a key it no longer wants. Cost: a lane can wait out a session's step whose job never started.

## An entry is put together only from a tree still marked as made for the run that built it

A holder's tree is made again for each run, so a build whose job ended can find its tree holding another run's files, perhaps mid-build, by the time anyone publishes it. Ordering the runs cannot rule that out across lanes, sessions and crashes, so beside the tree, where the job cannot write, wf records the tag of the job it was made for, and a publisher checks it under the tree's lock: a mismatch fails the entry. A session also settles its ended builds before it makes its tree again, so the usual case publishes rather than fails.

## A lane waiting for another step's build writes a wait row, as one waiting for room does

A lane that waits on a key another step builds holds its claim and does nothing else, which status must show or the lane looks stuck. The row is a third kind of the lane's wait, opened at its first poll and ended when the lane has the entry or claims the key, so it needs no state of its own. Its reason names the build, the key's start and the job building it. A session that waits writes none, as for room.

## wf's messages call the binary a wf build, and a kept build is the only build they name

Since steps named the binary that began them and lanes began keeping builds, "build" meant both in what wf says to a person: "another build" could be the binary or a kept output. Chosen by the owner: the kept build keeps the plain word, because a factory's author declares and names it, and the binary is always "wf build" in status, `up`, the keeper's reasons, tool answers, hand-backs and errors. A message about a kept build names it, "the build out", so neither reading is left to guess. Identifiers, columns and log event names keep `build` for both.
