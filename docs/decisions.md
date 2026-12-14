# Decisions

Each entry is a choice and its reason, which nothing else in the repo records. An entry is added in the commit that first builds on it, and replaced when the choice changes. How a thing works is not a reason: the code, its tests and `--help` say that, and an entry that says only that is dropped.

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

A doc that repeats the code is a second copy of a fact and drifts. This file holds reasons, because a reason has no other home. `AGENTS.md` holds the working rules that no check enforces yet. The README is the repo's front page, for someone who has not read the code. `docs/harness.md` is for an agent starting or working in a harness: the model in a page, what wf promises, the order to build in, and where an owner's session gets less than a lane's, none of which one file of code says.

## A session and a check are both jobs

Each is a detached process the harness starts under a name and finds again by that name after a crash, so one machine covers both. What differs is how the end is read: a session's submitted outcome, a check's exit status. Two edges are missing on purpose. A job the OS could not be asked about stays in its state, because in wfactory 1 a stalled service manager read as "stopped" dropped running lanes. A job still launching is never taken for vanished, because a restart that polled faster than the launch recorded a live session as lost and started a second one.

## The store owns every table

One crate opens `state.db` and holds its whole schema, so the list of facts the harness stores can be read in one file, and a new copy of a fact has to be added there in plain view. The tracker and the jobs keep their rules and borrow the store. Every machine's history goes in one `transition` table through one function, which is also the one that logs it.

## The OS is asked through one trait

Carried over from wfactory 1, where it made the macOS port a second implementation. The harness says what it wants in its own words (start a job under a name, ask about it, stop it) and systemd sits behind that. Every call has a time limit, and an answer that did not come is `Unknown`, never "not running". A service systemd has loaded but not yet started (its start is queued) reads as not started, so another process looking at a job that is still launching waits out the launch timeout instead of seeing it as dead.

## A job's row is written before the job is started

A crash between the two leaves a row with no process, which times out as lost. The other order leaves a process nobody knows about. The job's name carries the store's id and the row's id, so a later run or a second factory on the machine never finds it by mistake, and a job the OS has that no row accounts for can be stopped.

## A run is the unit's claim

Working a unit has no record of its own with its own state. "Who is working unit 12" is one fact: the unit is `claimed` at attempt N. Every step row and every job a step starts names that unit and attempt, and counts only while that claim is live. wfactory 1 held this fact in about twelve places, and most of its crash bugs were two of them disagreeing.

## A program is ordinary Rust, replayed from its journal

Chosen by the owner over a program built as a data tree. Each step writes a row before it starts and its result when it ends. After a crash the program runs again from the top: a finished step returns its recorded result, a step in flight is picked up where it was. The cost: no checker can read a program's worst case off its structure, and a program must take the same steps in the same order on every replay. A step whose kind or input differs from the journal stops the run.

## A step is a row, not a machine

Chosen by the owner. A step has one transition, in flight to finished, written once when its result is: a machine would add a state column holding a second copy of "is it finished" beside the result column, free to disagree with it after a crash. Who may write the step is already fenced by the unit's claim, and what a replay does with each kind of row is the journal's rule. The schema holds the rest: a step row starts with no result, ends with its result and end time together, and a finished step's result never changes.

## A session reports by running a command

The session ends by running `submit` with one of four outcomes (done, can't, needs a decision, hands back), and the harness, not the session, commits the work tree as the candidate. A command needs nothing but a shell, so any agent can be the worker. The same function sits behind the `submit` tool of a session's MCP server. A session still running a minute after it submitted is stopped, its outcome still the one it submitted: in GBAA's first batch one submitted `done`, was woken three times by its own background jobs, and ran on for ten minutes.

## Each session gets its own MCP server, scoped to its unit

The session's Claude Code starts `<factory> mcp`, which reads the same variables as `submit`: it can only submit, run the checks, start its jobs, read the inputs, and ask the owner or search past answers, for that one session. A shared server would take the unit as an argument the session could get wrong. Arguments are typed, the outcomes an enum and the checks and jobs offered by name, because toy sessions ran the tests with arguments of their own. `run_check` writes no step, so the gate stays the only judge. A session asking the owner does not wait: its unit does, below. Plain JSON-RPC over stdio, not `rmcp`: a handful of methods needs no async runtime.

## Landing is a push that must fast-forward

The work is rebased onto the remote branch, the landing checks run on that exact commit, and the commit is pushed to the remote branch. The remote refuses a push that is not a fast-forward, so a tree nobody checked cannot land even when something else moved the branch in between: the round is run again. Moving a local `main` instead would leave the owner's own checkout showing files it no longer has. With one lane this needs no lock. A second lane needs one, so the expensive check runs once per landing.

## A lane stops only by being killed

There is no graceful shutdown to get wrong. Sessions and checks are jobs of their own, so they keep running while the lane is down, and a lane that starts again replays its claim from the journal and picks them up. The recovery path is the ordinary path, run on every restart and by the crash tests at every step.

## A factory is a crate

Chosen by the owner. A factory is a small Rust program that names its kinds of unit and the function that works each, and builds its own command-line tool with every `wf` command in it. The compiler checks a factory's program, and the types carry the rule that only checked work can land. The cost: a Rust toolchain wherever a factory is built.

## A handed-off candidate is a row, and its unit says whether it is live

A lane that passed its gate hands the candidate to a lander instead of landing it. The candidate gets a row of its own (commit, base, landing checks, why it was refused, what landed) but no state: the unit is in `ready_to_land`, `landing` or `recalling` exactly when it points at one, which a CHECK holds. A second state on the candidate would be a second copy of one fact. Refusals are counted apart from attempts, because a refused landing is the lander's verdict on good work, not a failed try. Lanes stop claiming while ten units wait to land, so work does not pile up behind a slow lander.

## One lander lands what the lanes hand off, one at a time

Over each lane landing its own work, where two lanes racing for the branch run the expensive landing check twice. The lander takes the oldest candidate in one transaction and lands it with the lane's journaled rebase, check and push steps, under the candidate's unit and attempt, numbered after the lane's steps, fenced by "the unit is landing with this candidate". A conflict or a failed landing check is a verdict on the work: refused, back to the queue, unless the check fails at the branch's tip too. No verdict or a branch that kept moving says nothing about the work: put back and retried a few times, then stuck, never counted as a refusal.

## A recall after the last step wins over how that step ended

Chosen by the owner. A refusal or put-back that finds the unit recalling stops it instead, parked with its candidate and nothing counted, in the transaction that reads the state. Only a push that landed beats it. Counting the refusal first would need a row out of `recalling`, and the owner asked for the unit back, not for the lander's verdict.

## The next attempt starts from the last candidate

Chosen by the owner. A refused or recalled candidate was checked work, so the next attempt's branch starts at its commit, found in the candidate table and written into the workspace step's input, rather than whatever the unit's branch holds. The refusal and the refusal count are given to the program, so a factory can tell the session why and look harder each time. With no earlier candidate the branch is kept as before.

## The harness never deletes work it has not committed

In GBAA's first batch two sessions handed back with the code written, and the next attempts started from nothing, because the harness removed their work trees. A session that ends any way but done has its tree committed to the unit's branch, as does a tree that tidy or a new attempt removes after its claim ended, once no job of that attempt runs in it. The next attempt starts from that branch when there is no earlier candidate, and `cx.previous_attempt` tells the program how the last one ended. The cost: the landed history keeps those commits.

## What a unit may change is checked at the gate, from where it meets the remote

A program can put `Check::may_change` in its gate: patterns of the files its unit may change. It runs with the other gate checks, not at landing, so the session hears what it touched outside in the same attempt, and a candidate that passed the gate passed it. A rebase at landing changes where the work sits, not which files the unit touched. The diff starts where the candidate meets the checkout's remote-tracking tip (the workspace's base when there is none), so other lanes' landings, a rebase or merge onto them, and an older starting candidate never count against a unit. The tip moves, so the step records the start it used.

## The log keeps what each session called, and a report ranks what recurs

In wfactory 1, about 700 session transcripts showed most calls finding out what is true: 54% were reads, 10% throwaway inline scripts, and a median 38% of a session's calls came before its first edit. A lookup that recurs is a missing tool or a missing input, so every tool call is logged with its session's job, a Bash command kept to 2000 characters so a script survives whole, and `report tools` groups calls by shape. It ranks by distinct sessions before calls, because one session looping inflates a count while many sessions needing the same thing is what a tool would save.

## A program gathers a session's inputs, once per attempt, into an ignored folder

A median 38% of a wfactory 1 session's calls came before its first edit, finding out what code could have handed it. `cx.gather` runs the factory's closure and records the content in the journal; a replay writes the recorded content back and never gathers again, so a session resumed after a crash reads what was recorded even if the sources moved. It is written to `.wf-gathered/` in the work tree, whose own `.gitignore` ignores everything: the session reads it at a short relative path without extra permissions, and the candidate commit, a clean-tree test and may-change never see it. A failed gather escalates, because the factory's own code or data is wrong and another attempt would fail the same way.

## A factory prepares each work tree, with a folder kept per lane

Every attempt gets a fresh work tree, missing what git does not carry: a private folder the factory links in, a build cache. `Factory::prepare` runs once a lane or landing tree is made, and a tree it cannot prepare escalates, as a failed gather does, because the next attempt would fail the same way. It is handed `kept/<lane>/`, a folder that outlives the lane's attempts, where a factory links its build output: a 14 GB Rust build started cold each attempt costs more than the session, and a variable such as `CARGO_TARGET_DIR` breaks recipes that name `target/`. One folder per lane and one for the lander, so two builds never share a lock, but for a unit that waited.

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

## A factory's planner is plain code on two hooks, with no planner trait

The owner's rule from before the rewrite: abstract the tracker once two real ones exist, not before. One factory's model of its work is a table of characters and moves, another's a list of functions with scores. `Factory::command` adds the factory's own subcommands beside the built-in ones, and `Factory::every` runs its code on a schedule, which reads the project's state and files units by key. A `Planner` trait waits until two planners show what they share.

## A session silent for half an hour is stopped, and its silence is its verdict

A session that stopped calling tools and writing sat out its whole time limit, 150 minutes in one real factory; wfactory 1 ended one after 30 minutes of silence. The lane already reads the session's stream, so it notes when the last line came and which tool calls are open. With no line for the `Ask`'s `silent_after` (30 minutes by default) and no call open, it stops the session, which ends `silent` with its work kept, and the attempt counts. An open call is not silence: a long build writes nothing until it returns, so a worker that cannot say which calls are open is never stopped. The cost: a restarted lane counts silence from its restart.

## Time limits run on a clock that stops with the machine

A limit is a budget of work, and a sleeping machine does none. `Clock::awake` does not advance through a suspend (the monotonic clock), and a `Stopwatch` on it measures time limits, the submit grace, silence and `run_check`'s wait. What is stored or compared across processes stays on the wall clock: leases, rows' times, when a scheduled function is due, a job's launch timeout. A stopwatch for a job that began before its process saw it counts that earlier time on the wall clock, so a suspend nobody watched still counts. A job is past its limit when its stop says so, not by comparing stored times, which a suspend stretches.

## One run row says what should run, and one keeper per factory makes it so

wfactory 1 stored "should lane N be running, and until when" in about fourteen places. A run row holds it once: lanes, labels, stop time, grace, and when it ended. `up` starts the keeper, one persistent user service per factory, which compares the row with the jobs running and starts or leaves down what differs. A service per lane was the other way: enabled services would be a second copy of the row, and the two would disagree after a crash between writing one and the other. The keeper's systemd unit is reloaded only when its text changed, since bursts of reloads jammed the user manager in wfactory 1's suites.

## An attempt called off by the harness does not count

At the stop time plus the grace period the keeper marks each attempt a lane still holds as not counted, then stops its jobs; the lane hands the unit back with its work committed, and the attempt starts no new step. A row per attempt, not a counter on the unit, keeps the reason and is written once. Attempts counted against the limit are the unit's attempt less these rows. Pausing for usage, or anything else stopping work through no fault of the unit, uses the same mark. The grace runs on a stopwatch from the stop time, so a suspend does not use it up; the stop time is a time of day, on the wall clock.

## A review is a step, and the program decides what a fix means

`cx.review` runs a second session on a candidate and returns pass, fix with findings, or no verdict. It is not a check and yields no `Checked`, so nothing a reviewer says can land work on its own; the gate still judges that. wfactory 1's review loop sent branches back from the top, and a second fix request made the unit stuck, as rules fixed in the harness. How many rounds a review gets, and who fixes, differs by kind of work, so the program says it: usually another session round with the findings.

## A reviewer only reads, with none of the owner's connectors

A reviewer gets the read tools and the session tools and nothing that writes, and Claude Code is started with `--strict-mcp-config`, so it loads the factory's session server and no other. In wfactory 1 (lesson 48) every review loaded all the owner's account connectors, hundreds of tools none of which it could call, and paid for them in every request. A worker that submits by command still needs a shell for the submit, so the harness checks the tree afterwards: a review that changed it gives no verdict and the change is undone, since what a reviewer wrote is not the unit's work, and the next session continues from the candidate it read.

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

## A failed landing check is asked of the branch before the work is refused

A refusal is the lander's verdict on good work and must never be spent on a fault in the branch (wfactory 1, lesson 45). So the lander reads that check at the tip the candidate was rebased onto, by name and command or by key, running it there, builds first, when no verdict exists. Passing there, the work is refused. Failing there, the candidate is put back marked with that tip, counted nowhere, not even toward the queue cap, so the fix is still claimed; it waits until the tip moves. The mark is a column, not a state: whether the tip moved is read from the remote. Both answers are journaled, so a crash replays to the same decision.

## A unit of work has jobs; systemd's unit is a service

Two layers, because one unit has many jobs, at once and one after another. "Unit", because "task" read as a second word for job, and it is wfactory 1's word for the same thing. Not "process" for the lower layer: that is the operating system's, and would meet real pids wherever a job is started or logged. Outside `crates/os`, systemd's unit is a service, so a bare "unit" always means work.

## A unit waits mid-run in a state of its own, and lets go of its lane

A claimed unit whose program waits is suspended: `waiting`, with no holder or lease, at the same attempt. A queued unit with an unmet need has no state, because its need rows already say nobody may claim it yet. A waiting unit has a journal and a work tree at a fixed attempt and must be resumed at that attempt, never claimed afresh, which no other row says. wfactory 1 designed this state and dropped it (lesson 14: a session held a lane for 580 minutes) because who works a unit lived in about twelve places; here it is the unit's state and attempt, so letting go of the lane is one transition.

## A wait wakes on the first thing to end

A program whose child failed or whose build broke should hear of it then, and may want to stop the rest. Waiting for all is a loop over waking on the first (`cx.wait_for_all`, each round its own step on what is still going); the other way round cannot be built.

## Any lane may resume a waiting unit

Chosen by the owner. The lanes share one machine, and holding a ready unit for the lane that suspended it would leave it behind that lane's current unit while another lane is idle. A lane resumes before it claims, highest priority then oldest, in one transaction, so of two lanes racing one wins. The stop time and a usage pause hold a resume as they hold a claim; the queue cap and the fit before the stop time do not, since the unit was let in when first claimed. The time a unit waited is left out of its attempt's length, which the fit reads.

## Everything a program waits on is an `On`

A unit, a question and a job are one thing to a waiting program: something started that ends once and hands back a result. Each is started by its own step and waited on by this one, so a new kind of thing adds a variant and how to tell it has ended, and the machine, the journal, the lane and the owner's view of what waits on what do not change. A need before a claim keeps its narrower rule and refuses a job, which only the unit that started it waits on.

## Work nests by child unit, never by helpers inside a session

Chosen by the owner. A helper a session starts shares the session's tree and claim, and the harness sees neither it nor what it touched; in wfactory 1 such helpers, each rebuilding the same installed copy of what they were all changing, undid one another's work. A child is a unit like any other: its own tree, attempts, gate and landing, shown in the tracker and retried alone. A program files one with `cx.add_unit` and waits on it as on anything else.

## Children land on their own

Chosen by the owner. Each child passed its own gate and the lander's checks, so it needs nothing from its siblings to land. A branch per parent, where children gather before one landing, waits for a case whose children cannot land alone. Their labels and priority are what the program gives them; nothing is inherited.

## Nothing cascades from a parent to its children

Dropping work is the owner's call, unit by unit: a parent dropped by mistake must not take children an hour from landing with it. `tracker park` and `tracker drop` name the children left open instead.

## A program starts a job and comes back for it, and the job belongs to the unit

`cx.start` launches a job as a journaled step and returns once it is launched; the program waits on it with `cx.wait_on` like anything else it waits on. wfactory 1's builds, test sweeps and nightly scores were polled by a session that held its lane the whole time (lesson 14 again): a lane never holds a wait and a session never sleeps on one, so a job that outlives the step that started it belongs to the unit, tagged by its attempt and step and found again by that tag on a replay. A job still running when its program ends is stopped before the unit settles, since nobody may come back for it.

## A unit can need or wait on a probe or a time

The last two kinds of wait. With them, "blocked" in a factory always names something the harness can check or the owner can answer, never a line of prose. A probe is a named function of one argument the factory registers, and a time is compared with now, so neither needs anyone to act; a unit that needs either is not waiting on the owner, and a lane run until empty keeps polling for it. The cost: a probe that never says met keeps that lane polling, so a wait on one usually gives up after a while.

## A session that asks the owner ends, and its unit waits for the answer

A session held open for a day would hold a lane all that time and lose its place when the machine restarted. So `ask_owner` files the question and answers at once; the session finishes what does not depend on the answer and submits `needs`, and the program waits on the question as on anything else. The next session starts from the same tree with the answer in its prompt. Its context starts cold; a later change that continues an earlier session can warm it. A program that returns `needs` without waiting leaves its unit stuck, as before, and answering the question names that unit to requeue.

## A session looks before it asks, and a question is asked once

wfactory 1 had one question asked many times over, waking the overseer once for each lane that asked. So a session can search what the owner has already answered or withdrawn, by words in the title, detail and note, and a question whose title matches an open one, ignoring case, spacing and the closing mark, is not asked again: the session waits on the open one.

## A session that waits on a job ends, and its unit waits instead

wfactory 1's sessions started builds of 20 to 30 minutes and sweeps of up to 45 and polled them, holding a lane the whole time and paying for every turn they woke to look. Here a session starts a job with `start_job` and, when nothing is left to do until it ends, submits `waits` naming it. The session ends, the job passes to the unit and follows a started job's rules, and the unit waits holding nothing. The next session continues the one that waited, so it comes back with its context and is told how the job ended and where its output is.

## A unit can land through a GitHub pull request, and waits inside its claim for the merge

Designed with the owner. GitHub's CI is the landing check and its merge the push, so these units need no lander and neither the unit's machine nor the lander changed. A failed check or a requested change is fixed by another session, and sessions run only inside a claim, so the unit waits, not a landing. It waits on a probe whose argument is the number and the head commit: a met probe stays met, so every push waits on a new row. It lands with the commit GitHub reports, never by `merge-base`: a squash is not the commit pushed. A fix starts from the branch as pushed, keeping an owner's commits. GitHub only, until a second forge.

## A pull request's conflict is merged, not rebased

The branch is shared with the owner, who may push to it. A rebase needs a force push that can drop their commit; merging the branch it lands on keeps every push a fast-forward, as a landing's is, and a squash merge flattens the history anyway. A merge that conflicts is left in the tree with its markers for a session to resolve.

## A factory names its kinds of lane, and each says in code what it takes next

Designed with the owner. Which tracker a lane works from is the factory's habit, not wf's. wf promises only that no two lanes work one item and nothing runs outside a claim, so a kind of lane is a name and a take function the factory writes, which starts work only through `Take`'s two fenced claims: `queued` for the store's queue, `claim_first` for items listed from anywhere else. Resume, tidy, the stop time and the usage pause are unchanged, and any lane still resumes any waiting unit. A factory that names no kind has one, `queue`, which is today's lane. The function is a closure, so it can capture what the factory set up.

## A claim on an outside item is a unit added and claimed in one transaction, under the item's key

So attempts, waits and landing work on it unchanged, and no crash leaves a row unclaimed. An item gets a row only once claimed; nothing reads an outside tracker between runs. A queued unit under the key (an attempt handed it back) is claimed again as that unit. Any other unit holds the key until dropped, done included: a take function that still lists an item after its unit finished, because telling the tracker failed, would otherwise start a session on it at every take. The cost: a reopened item needs a key that changes on reopening. A new unit the lane's own labels refuse stops the lane naming the fix, since the lane would hand it straight back.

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

## A T3 Code thread's calls are read from T3 Code's store when it submits

An owner's session is not wf's job, so wf reads its calls afterwards from the app that ran it, with no hook in the repo. T3 Code's CLI gives messages but not calls, and its MCP tools are for agents, so wf reads its store read-only. The calls taken are those started between the step's start and the submission, which leaves out `take` waiting and survives a restarted server; items T3 Code made itself are not calls. They are copied at submit as a lane's `session.tool` events, under Claude Code's names, so the report needs no second path. The format can change with any release, so a missing or unreadable store logs `session.calls_not_copied` and the unit goes on.

## A GitHub issue is claimed by creating its branch, and the draft pull request is the sign

Designed with the owner, after two machines worked one issue. The store's claim fences one machine's lanes only; GitHub has no lock, but it refuses the second of two pushes that create one branch. One call, `Issues::take_first`, looks for an open pull request that closes the issue (a lane skips it, an owner's session is refused with the pull request and its age), claims the unit with its fence row in one transaction, pushes the unit's branch create-only, and opens a draft pull request with `Closes OWNER/REPO#N`. A hand-run session reads that draft and opens one too, so each side sees the other. Lanes and sessions both go through the call, since the harness keeps the promise, not each program.

## A fenced unit lands by a splice, not a rebase

Its history can hold merges, such as local work kept only in history because it conflicted with the claim's branch. A rebase flattens them and replays that work, refusing the landing every round. The splice instead attaches the factory's new tip once: at the unit's newest merge of the factory branch, or under its oldest commit. Each commit above takes its tree from merging itself with that tip, so what it already held of the factory is not counted as its own and no merge is done again, which `--rebase-merges` would do. A spliced commit is its original object with new tree and parent lines and no signature, so its message and author come through byte for byte.

## A unit has one branch name, made once, from its outside key or its store

Settled with the owner. A unit claimed from an outside tracker is named from its key, which every machine shares: `wf/` and the key, lowercased, each run of characters outside `A-Za-z0-9._-` made one dash, trimmed so git takes it. Any other unit is `wf/unit-<tag>-N`, the tag made once per store: numbers, and other keys (a child's, an ensured one's), are unique only within one store. The name is written as the unit is added and read wherever a branch is used; a lint refuses names built elsewhere. A key named `unit-…` gets `key-` in front. Keys that differ only in case or punctuation (`a-b/c`, `a/b-c`) share a branch and read as held: the safe way to be wrong.

## News is read from the state, not the log

`news` reads the transition table, questions, runs, lanes left down, attempts not counted and the lander's journal and check verdicts, and only rows that do not change once written, so reading again after the same cursor tells the same news unless the state moved. The log is for reading and can be deleted, and wfactory 1, which unparked units from log lines, parked a unit again when a merge dropped one.

## Status leads with what needs the owner, down to who waits on it

A parent keeps waiting while a child of its is stuck, so fixing the child is the only fix needed. That works only if someone sees the stuck child, and the reader is most often an overseeing agent, not the owner. So status puts open questions and stuck units first, each with why it waits and every unit waiting on it through needs and session waits, up to the top.

## A session or review the lander runs is fenced by the landing's candidate

Chosen by the owner. A session's tools fenced it by its claim, so one run while landing could not submit, and a lander review could never give a verdict. Refusing `cx.session` and `cx.review` in a landing would have said so, but a review before landing is a check a factory wants. So a session's tools hold while the unit is claimed at that attempt or is landing that attempt's candidate, and work in the landing tree (`Cx::workspace_to_land`), which no lane's tidy removes. A recall ends them, as it ends the landing's new steps.

## Scopes are the factory's, and the harness never guesses one

A scope is a name, the files its units may change and the checks that cover them, and one is `shared`. In one factory scopes follow folders; in another, crates and what depends on them. So the factory defines them and names each unit's with `scope_of`, and wf only asks. A name no scope has stops the unit and lists the scopes, rather than falling back to `shared`: a guessed scope would land under checks nobody chose. A factory that defines none has one scope and works as before, so the journals of its running units replay.

## What a scope may change is refused at hand-off, not only at the gate

A scope's promise is that its landing reads only its own files and shared code, so other scopes' landers can skip their checks. A program's gate can hold `cx.scope_gate()`, so the session hears in the same attempt, but a gate is the program's to leave out. So `cx.hand_off` itself checks what changed, as a journaled step, before it records the candidate, and a change outside is handed back saying it belongs in a unit of the shared scope. Under a claim in such a factory, `cx.land` and `cx.land_by_pull_request` are refused, since landing there would skip the check.

## The branch is shared through a first-come queue of tickets, not a bare read/write lock

Unit scopes' landers may land side by side, and the shared lander lands alone. A read/write lock on a file would hold that, but it keeps no order: unit landings that overlap could keep the shared lander waiting forever, and a steady stream of shared landings could do the same to the units. So each lander asks for a ticket, and tickets go in the order asked: a unit scope's once no ticket alone is ahead of it, one alone once nothing is ahead of it. A ticket that arrives behind one alone waits for it, so neither side starves the other.

## Each scope has its own lander, and a landing holds its turn from its first rebase to its end

One lander for every scope would land them one at a time, and a unit's landing would wait behind checks it does not need. So each scope's lander takes only its own candidates and runs its scope's checks, then those the program handed off; the shared lander runs every scope's. A landing asks for its turn when it reaches `cx.land` and gives it back however the landing ends, so a review before landing does not hold the branch. A program landing under its claim asks for none: a factory with no scopes has nobody to share the branch with.

## A unit's change to shared code becomes a child in the shared scope, and the unit rebases onto it

Chosen by the owner. A unit's candidate never carries shared code: its lander runs only its own scope's checks, on code every scope reads. The shared part becomes a child in the shared scope, landed under every scope's checks, and the unit waits on it. The toy files it when its gate refuses only files under the shared patterns, not on `submit --outcome needs`, which asks the owner. Once the child lands, the unit's next session rebases onto the tip, as after a conflict: no harness step brings a claimed tree to the tip, and the rebase drops the shared part the tip already holds.

## A check that names what it reads is keyed by those files, and runs in a tree that holds only them

Factories that cached their own checks went stale whenever a step read something its key missed. So the step sees only what it declares, in a tree made fresh for each run outside the unit's work tree, and an undeclared read fails on the first run instead of going stale later. The key covers the command, the selected files and the environment, so a commit alone gives it. Files get their blobs' own bytes, because the checkout's attributes and filters are not in the key. The job keeps a digest of its environment, so a resumed step keys what really ran, its builds included, and the store holds no value. Cost: a factory widens `reads` by those failures.

## A keyed check is told nothing of the unit, and a pass under its key is reused by any unit

A verdict that could read which unit asked is not a function of its key, so a keyed check gets only the passed environment. A pass under the key is taken, naming its step; a fail runs again so a flaky one does not stick, and no verdict is never reused. This pays at landing: a rebase that moved nothing the check reads runs nothing. The lander's question of whether the branch's tip fails a check is answered by the latest pass or fail under the key from any unit, because the same key is the same inputs.

## A keyed step runs inside a fence, and a machine without one gives no verdict

A declaration is trusted only because the step sees nothing else: tools search the folders above a tree, and a home folder holds caches no key covers. So the home folder, every checkout, the state folder, the user's runtime folder and `/dev/shm` are hidden, with the tree and kept folder bound back writable, what the step `sees` read-only, its own `/tmp` and IPC, no network and only the passed environment. The system outside the home folder stays, by choice: the compilers live there. A machine that cannot fence gives no verdict, since an unfenced pass would be reused as a fenced one; so does a command that itself exits 200 to 245, systemd's setup codes.

## A fenced job that systemd left in wf's network runs nothing

systemd 259 skips `PrivateNetwork` with only a notice when it cannot make a network namespace, even for a user unit, whose `PrivateUsers` would otherwise make one possible. So the command is started behind a `sh` guard that compares its network namespace with the one wf runs in and exits 225, a setup code, when they match. It also exits 225 when it can list any network interface but the loopback, so a wf that runs in a namespace of its own is covered too. `PrivateIPC` is skipped the same way, unguarded.

## A process whose store moved under it ends at its next touch of it

The schema version was checked once, at open, so after a new wf build migrated `state.db` every older lane, lander, keeper and server went on with old SQL. Now `change()` reads the version inside its transaction and `sql()` before handing out the connection, and on a mismatch the process logs both versions and exits 75, which the keeper's unit restarts and the keeper does not count as a death. An error would ask every handler between the store and `main` to be right about it; ending is the path a kill takes, which the crash tests cover. A test's store reports the move as an error instead. `process::exit` runs no destructors, so the log is flushed by a hook first.

## A wf build with a migration cannot be taken back

The older wf build refuses the store a newer one migrated. A wf build without one can be: its processes see the version they understand. The first wf build with the store's gate has none in the processes it replaces, so that once the lanes are stopped by hand before the install. An old process's log lines after the log's own schema moved are dropped, as any failed log write is.

## A wf build is the hash of the running image

A step row names the wf build that began it, so a replay can tell the program's fault from a program that changed. The wf build is the SHA-256 of the file behind `/proc/self/exe`, which is the image that runs even after the file at its path was replaced; without `/proc`, the executable's path read once. It covers the harness, the factory's own code and every dependency, and an identical rebuild is the same wf build. A keeper, lane, lander, owner's server, `up` and `status` work it out once; a session's server never does. It is shown by its first 12 digits. A row from before wf builds were named counts as another wf build.

## A step's input is compared for equality, and a new field is left out at its default

Within a wf build and across wf builds alike. A subset rule, letting a newer wf build ask for keys the journal lacks, was dropped: with `skip_serializing_if` an absent key means "the default", so it could not tell an added field from a changed value. A new field left out at its default keeps the journaled JSON byte for byte, so an attempt in flight replays; a program that sets it is handed back. Tests pin the long steps' input (session, review, check, job or run) and a wait's: every lane's resume reads a waiting row before any replay, so one it cannot read stops resume until it is readable. Other changed inputs hand back the attempts at that step.

## What another wf build cannot replay is handed back, not escalated

A waiting unit meets many wf builds before it resumes. A row from another wf build whose kind differs, whose input does not match, or whose result this wf build cannot read ends the run with `Stop::FromAnotherBuild`, whatever the program does. At the settle the attempt is marked not counted, naming the wf build that handed it back, and the unit released; a landing is put back uncounted and its next take starts a fresh run of steps. The costs: an attempt handed back runs its session again from the kept work; a wf build that changes a step every program takes hands back every unit in flight or waiting at once; an edited prompt is a changed input.

## A run names the wf build in charge, and its keeper writes it

Every start of the fleet goes through the keeper. So a keeper that finds another wf build on its run, or none, writes its own and the time (`run.build`, `run.build_at`), stops each lane and lander launched before then, and starts each again. A stop is not a death, and quick deaths count from the later of the last `up` and the move. The lane that comes back holds the same name and replays what the old one held, so sessions run on. A run from before this names no wf build, so its first keeper moves everything once. The cost: a keeper started again after an install, by a crash, reboot or lane death, moves the fleet without `up`.

## A build's key is a check's key and its `keeps`, under an encoding tag of its own

A build is keyed like a keyed check so a commit alone gives its key and no output bytes enter it: an exporter that writes different bytes each run cannot make anything after it run again. `keeps` is in the key because two builds of one command that keep different files are different entries. The tag differs so a build's key never equals a check's and a pass is never read as an entry. The names and keys of used builds join as one more field, left out when empty, so adding them moves no key that exists.

## A build keeps copies, read-only, of what it wrote inside its tree

The spike that hard-linked entries had most stages write through into the store, so entries are copied in and out with `std::fs::copy`, whose `copy_file_range` btrfs and XFS serve by sharing extents, a reflink, and other filesystems by copying. Stored files are read-only and their modes are kept in a manifest. The tree is walked without following links, so what `prepare` linked to the kept folder is never kept: that folder is the factory's word and outside the key. A build that keeps nothing fails and says why, since an empty entry would be reused as an empty output. The store lives in the state folder, which the fence hides.

## wf's messages call the binary a wf build, and a kept build is the only build they name

Since steps named the binary that began them and lanes began keeping builds, "build" meant both in what wf says to a person: "another build" could be the binary or a kept output. Chosen by the owner: the kept build keeps the plain word, because a factory's author declares and names it, and the binary is always "wf build" in status, `up`, the keeper's reasons, tool answers, hand-backs and errors. A message about a kept build names it, "the build out", so neither reading is left to guess. Identifiers, columns and log event names keep `build` for both.
