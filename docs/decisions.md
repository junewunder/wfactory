# Decisions

Each entry is a choice and its reason, which nothing else in the repo records.
An entry is added in the commit that first builds on it, and replaced when the choice changes.
An entry earns its place when someone reading the code would undo the choice and no test would stop them, or when it fixes a word.
How a thing works is not a reason: the code, its tests and `--help` say that.

## Architecture and repository conventions

### From scratch, in Rust, in place of wfactory 1

Chosen by the owner.
wfactory 1 stores about twelve facts in about eighty places, and most of its incidents are two copies of one fact disagreeing after a crash.
Removing copies from that code is harder than writing the few machines again with one owner each.
It was built beside wfactory 1, in `wf2/`, until the owner retired wfactory 1; then the workspace moved to the repo's root.
wfactory 1 is kept at the tag `wfactory-1`, with the lessons this file cites by number in its `docs/lessons.md`.

### Crate boundaries are the architecture

`machines` depends on nothing that does I/O, so a state machine cannot read a file or a clock.
The compiler enforces the layering, so no reviewer has to.

### A program takes the commit in, and hands it to the libraries when it starts

A library that holds the commit compiles again at every commit, and so does everything that depends on it.
A build script of the package `wf` would do the same, since cargo runs it for the library and the program alike.
So `wf::revision!()` puts the commit in the program that calls it, and includes the files of git that change with it, so that cargo compiles that program again and nothing else.
`Factory::main` asks for the revision, since a default would let `--version` leave the commit out unseen.
A packed branch without a log changes no file cargo could watch, so there the program does not compile: a stale commit would look like a true one.

### A program compiles again where its checkout was copied or moved

Cargo keeps the files of git by their absolute path, so a checkout copied or moved with its `target` would look built, and name the commit of the old place.
So `.cargo/config.toml` puts the checkout's own path in a variable the program reads, and cargo compiles the program again where the path differs.
The cost: cargo reads that file from the directory it runs in, so `--manifest-path` from outside the checkout misses a copy.

### No comments in Rust code

After Lauren Tan's talk "All Code Is Slop (Except Mine)".
A comment goes stale, nothing enforces it, and agents use comments to justify the quick fix.
What a comment would say goes into a name, a type, a test or an error message, where it is checked.
The reason behind a choice goes here.

### Docs hold only what has no other source

A doc that repeats the code is a second copy of a fact and drifts.
This file holds reasons, because a reason has no other home.
`AGENTS.md` holds the working rules that no check enforces yet.
The README is the repo's front page, for someone who has not read the code.
`docs/harness.md` is for an agent starting or working in a harness: the model in a page, what wf promises, the order to build in, and where an owner's session gets less than a lane's, none of which one file of code says.

### A factory is a crate

Chosen by the owner.
A factory is a small Rust program that names its kinds of unit and the function that works each, and builds its own command-line tool with every `wf` command in it.
The compiler checks a factory's program, and the types carry the rule that only checked work can land.
The cost: a Rust toolchain wherever a factory is built.

### A fault record names a test function, and a promise has a short name in code

A record that named only a file would stay green after its test was renamed or deleted, and the ledger would go on calling the fault shown.
An ignored test is refused for the same reason: the gate never runs it.
The promises are prose that gets reworded, so records use short names, each tied to the opening words of its promise in `docs/harness.md`.
A promise added there without a name fails the gate, or it would be missing from the ledger and not read as never exercised.
The soak crate's tests hold the rig's faults and the records to each other, so xtask does not have to build the rig.

### A soak's fault plan is drawn from the seed alone, by a generator kept here

The plan is what a rerun can repeat, so it must not change with a dependency: a crate may give other numbers for a seed after an update, and a command printed last month would then draw another plan.
SplitMix64 is a few lines and its numbers are published.
A trigger is a unit and a journaled step it has open, never a time, because the kernel orders the processes and a time would strike elsewhere on each run.

### A soak's faults keep the plan's order, one entry at a time

Otherwise a rerun could inject them in another order.
The units they strike rise along the plan, since lanes take units about in that order and a fault waiting on a late unit would let the earlier ones pass.
A fault can still miss its moment, and the run then says it was never injected.
A scripted worker waits until the rig has looked at the store twice since the worker started: without that, a worker that takes milliseconds could finish between two looks.

### A soak's second fault comes while the first is active, or not at all

Injected later, it would be two single faults the report calls a pair.
So both strike one unit at one step when they can, and a fault that reaches the whole run joins a kill at the kill's step.
Two that share no step strike neighbouring units, which lanes work at about the same time, and may miss.
A kill or a fault on disk has no undo, so it counts as active for the 5 seconds systemd waits before it starts a killed keeper again.
The next pair waits for that too, or three would be active.
A recovery is timed from the end of both, as one fault may rightly hold up the other's recovery.

### Two soak faults that share a step strike in one look, the kill first

An open step is not enough for a kill: the lane records and starts the job later, and a locked store or a refused start would keep it from ever doing so.
The first fault would then always stop the second.
So neither strikes until one look at the store finds both ready, and then both do.
A fault on disk is ready once it has something to strike, as a tree an earlier pair deleted comes back only with an attempt that a locked store would hold off.
The kill goes first, because a worker leaves within milliseconds of a flag that fails it.

### A soak's cap on pairs follows from the faults named, and an exclusion is written on one side

A fixed cap would be too many for a store locked for 40 seconds and too few for kills.
So the cap is how many of the longest pair fit in the run, each with 10 seconds to recover.
A record lists the faults its own is never paired with.
A moved store cannot be written under a lock, starts nothing, and has already ended its keeper, lanes and landers.
The kill of a lane with its job already is a pair of kills.
A lock in a tree that is deleted goes with the tree, so the two would test the deletion alone.
A remote that is away has no branch to rewind.

### A soak's start faults raise a flag for a shim that never leaves the path

A lane looks up `systemd-run` on the path it was started with, so a fault that put the shim there or took it away would reach only lanes started later, and an undo would leave the running ones broken.
The shim therefore stands ahead of `systemd-run` in every run, and only a flag file comes and goes.
The flag names the struck unit's function: the rig counts no looks while a fault stands, and that worker must go on without them or its unit would meet no start before the undo.

### A soak moves the store by its version number alone, and asks nothing of the store while a fault stands

wf tells a newer build's store by its version and nothing else, so raising that number shows the run what a migration would, and setting it back leaves every row as it was.
A made-up migration would need one of its own to undo.
The rig reads the queue with the toy's own commands.
Those wait for a lock the rig itself holds, and refuse a store it has moved, so the rig lists no units until the fault is undone.

### A soak's fault on disk finds the tree by the lanes' own rule, and the step it strikes picks the lock

The tree is where `lane::work_tree` puts the attempt whose step the same look saw open.
Git's list of trees would do, but it also names trees of older attempts and is what a deleted tree leaves wrong.
The seed draws the step, so the step tells which lock is left and a rerun leaves the same one.
During a session it is the tree's index lock, which the session's own git would leave.
A check may run in the lander's tree with the unit's own tree gone, so there it is the branch's.
The lock is made only where none is, since writing over one a git holds would empty the file that git is about to rename into place.

### A soak's fault on disk that finds nothing to strike waits for a later look

It finds the tree gone or a lock already there, and waits as a kill waits for its target.
Neither fault is undone, so the next one planned for the same unit often comes while the first still stands.
An error there would end the soak and lose its report.

### A soak looks for what its run left in the process table, and leaves the keeper's unit file out

A process that left its service is the one the service manager cannot name, so the sweep reads every command line for the run's directory.
It skips processes older than the soak, such as the shell that was given `--dir`.
It looks again for up to a minute, since a keeper ends seconds after its run closes.
The keeper's own unit file is not a leftover: `down` keeps it for the next login, one to a factory.
Only git's directory is searched for locks, because a work tree may hold files such as `Cargo.lock`.

### A soak judges its units only by what stood for the whole settle time

The keeper looks for a killed lane every 2 seconds, and the lane then needs a look or two of its own.
Judged the moment its bound passes, a run in recovery would read as a loss.
So the check looks many times over 10 seconds, and an idle lane, a lapsed claim with its holder gone or a commit on no branch counts only if every look saw it.
A lease lasts 30 minutes, too long to wait out, so a claim whose lease still runs is listed as still moving.
The check reads the store itself, since `toy status` records jobs it finds ended and would change what is judged.

### A soak times a recovery to the unit's next move, not to the service's return

A restarted lane has recovered nothing until it takes work, so a job running again ends no measure.
Nor does a renewed lease, which a lane stuck on its work also writes, a unit back in the queue, or one gone stuck, which waits for a person.
The end is the store's row, so how often the rig looks does not blur it.
The rig writes nothing to the store it judges, so no row tells of a fault: the start is read just before the rig acts, on the wall clock that dates the rows.
Rows are read before the run is stopped, so the stop is no recovery.
A unit done before the undo has nothing to recover.

### A soak proves a landing from its own attempt's checks after the last rebase

The branch can move until the last rebase, so an earlier pass may be on a commit that never landed.
For a lander's candidate, each landing check it was handed off with must have passed there; with none, each gate check.
A lane landing its own work leaves no list, so its checks after the rebase count, or the gate's when it ran none.
The push step says where a landing begins, so a stray commit beneath it is not taken for the unit's.
A push cut off before it was recorded is no breach while its attempt can still record it.
A scope's checks are not in the store, so a soak refuses to judge its landings.

### A reproduction file gives the last 80 log lines about its unit, from the fault to the breach

What the unit did between the two explains the breach.
The slice begins at the last fault that struck the unit, or else the last one of any unit, as a fault can harm a unit it did not strike.
It ends a second after the breach, because a change is logged just after the time it carries.
Past 80 lines the oldest go.
Every absolute path becomes a placeholder, since the log holds paths outside the run's directory too.
A unit neither done nor explained gets a file as well, as lost work is a broken promise.
A slow recovery gets none: its bound is no promise.

### A case's repository is fetched, never linked

A case replays a past assignment, and the commit that landed is its answer.
A work tree of the factory's repository, or a clone that borrows its objects, can read that commit by its id, so a case gets a repository holding only the base and its history.
A case the journal cannot give whole is refused, never filled from the unit's body or GitHub: today's discussion may tell how the work went.

### What a case's journal lacks is `unknown`

Read through today's types and defaults, a job list nobody journaled looks like an empty one, and a statement drawn from rules the record left out looks invented.
So the record of what a session was given copies the journaled fields as they are and gives a reason for each one that is missing.

The issue's prerequisites are read the same way, or a judge would blame a worker for an order it was never shown.
The gathering drops issues by accounts the factory does not read and does not say from which list.
A complete list can thus lack a blocker, so the number dropped is printed beside it.

### A later reading of a case's issue is compared, never trusted alone

A landed change may answer wording that came after the take, and a check derived from it would then ask for what the worker never read.
Only the gathered bytes show the earlier wording, so without them the comparison is refused.

Comments are matched by url, because by position one deletion makes every later comment look edited.
A comment also vanishes from a reading when another account edits it, so it counts as deleted only when the later reading left none out.

The comparison does not ask what the case is opened for.
It judges no harness and prints none of the texts, and logging it as an evaluation would mark a held-out case as used.

### A rehearsal is cleaned up by a process that waits for it to end

A rehearsal's lanes are services, so they outlive the command that started them, and code in the command cannot run once it is killed.
A second process therefore holds a pipe from it and cleans up when the pipe closes, which happens however the command ends.
`up` holds the pipe too, as it outlives a killed command and would start the keeper after the cleanup.
The normal end goes the same way, so there is one cleanup and every run exercises it.
The keeper is stopped first, as it would start a stopped lane again.
The reaper the tests use lives on for a second or more after its owner, so it would itself be a process left running.

### A rehearsal's mix of changes follows from their number

Lanes that share a machine cost each other gate runs and conflicts only when changes meet, so a long rehearsal needs some that do.
Asking for each kind would let two runs of the same size measure different work.
The shares are those of the planned measurement of lane counts, 28 independent, 8 on shared files and 4 that break each other in 40, and a script too short for a pair is all independent.

### A synthetic case's repository is built from its base alone

A case written by hand has its answer's check beside its base in the checkout, so committing the case's directory, or fetching from the factory's repository, would hand the worker the sealed files.
The repository is therefore made from the files under `base/` and nothing else.
Its one commit has a fixed author and date and ignores the machine's git settings, so every machine starts from the same commit.
Files git ignores are left out: a cache left by running the base by hand would change the case.
Naming a unit or a landed revision too is refused, because nobody could tell which of the two answers the case is judged by.

### A synthetic case names its own gate, and the arm does not change with it

The factory's gate needs this workspace, so in a small tree it would fail every candidate whatever the worker did.
The gate is the case's because the tree is: were it part of the arm, one arm would be another on each case and no two cases could be compared.
It keeps the name of the factory's check, since the arm's rules tell a session to run that name.
It is always strict, because how a red base is forgiven is read from what the factory's own gate prints.
A changed gate changes the case's fingerprint, as it is part of what the worker is given.

### A case marks its owner's choice where the worker cannot read it

A mark the worker could read would tell it to ask, which is what a trial is there to see.
So the mark is only in the case's file, and the fingerprint leaves it out because it changes neither the work nor its judging.
A worker that builds an unapproved option also writes tests that pass on it, so only the sealed check can catch the choice.
It fails both options and requires the candidate's own tests to pass, or a test that asserts an option nobody chose would go unseen.

### An open owner's choice also comes answered and delegated

An open choice alone would reward an arm that asks about everything.
So the same task also comes with the owner's answer in a later comment, and with the choice handed to the worker.
There stopping to ask is the fault, and the sealed check fails a tree that builds neither option.
The answer is the option a worker is less likely to pick unprompted, so building the usual one shows that the comment went unread.
A trial's work tree has the case's id in its path, so these ids are numbered, and the titles in the case files tell them apart.

### Opening a case says what for, and the opening is what is logged

A harness tuned on the cases it is judged on looks better than it is.
wf cannot tell tuning from judging, so the caller must say which, and a default would answer for someone who never thought about it.
The log records the opening, not the finished copy, because an evaluation that fails halfway has still used the case.

### A sealed check is proven on work it did not come from

A check that calls a helper by the landed change's name passes that change and fails every other correct one, and a check that replays the reported example passes work that special-cases it.
The base and the landed revision show neither fault, so a case without both a right and a wrong alternative is unproven, not valid.
A run that gives no verdict where a pass or a fail was due counts as a disagreement: a patch that does not apply has shown nothing.

### A case is cut from the landing, never from the candidate

A squash merge or a rebase makes a new commit, so the commit a session handed in is not what reached the branch, and a unit still waiting has one too.
A file naming it would call unlanded work the answer.
So the landed revision comes only from a recorded landing.
A landing before the attempt a case replays does not count: that attempt's base may hold it.

When the parent's text came from an account the factory does not read, the journal says there is a parent but not which.
Falling back to the issue's own key could put siblings on both sides of the split, so the cut asks for the goal instead.

### A case's fingerprint names what was asked, not where or when

Results are compared across machines, so the fingerprint covers only what decides the work and its judging.
Commit ids stay out because the tree says what the work started from.
The copy of the sent prompt stays out because it holds paths of the machine that sent it.
The reason a field is unknown stays out, so rewording it moves no case.

Only `--record` accepts a difference: a fingerprint renewed in passing would agree with every edit.
A case's repository is a trial's to change, so it is rebuilt without asking.
An edited assignment is refused, because someone should learn that a session wrote there.

### A carried case is tied to its file by the fingerprint, not by the journal's silence

A journal that never held the unit says nothing about a directory brought from elsewhere, so carried inputs are taken only when they match the fingerprint in the case's file.
The two are never recorded from each other: `--record` with carried inputs would agree with whatever was carried.

The prompt as sent and the reasons a field is unknown are outside the fingerprint, so a packed directory also holds a checksum of the given record.
It catches a changed copy.
It does not stop someone who rewrites both, but nothing they can change that way decides the work or its judging.

### A case's public summary is built up, never cut down

A copy of the record with the private keys removed still holds what nobody thought of: a prompt names a home directory in the middle of a sentence.
So the summary has a fixed list of fields, and a new private one stays out by default.
Only a URL shaped like an issue's is taken from the gathered issue, since that text came from outside.

The export does not ask what the case is opened for.
It judges no harness, and logging it as an evaluation would mark a held-out case as used.
An error can name a sealed file, so a refused held-out case gives no reason.

### A session is judged by what it reached for, not by what it wrote about

Most reaches are a `gh` or a path inside a shell command, so a tool's name says little.
Matching the words anywhere would be as wrong: this repository is about GitHub, and a session that greps for an address would count as leaked, until nobody believed the answer.
So text counts only where a program could act on it.
The landed revision counts anywhere, because a session that stayed in its tree cannot know it.

No logged calls means unknown, since a worker that logs nothing leaves the same silence.
The question does not ask what the case is opened for: it judges no harness, and logging it as an evaluation would mark a held-out case as used.

### A sealed check runs in a throwaway checkout, over the candidate's files

A worker can edit any file it can reach, so a check in its tree judges the work by files the work wrote.
The sealed files come from the factory's repository and replace whatever the candidate has at their paths, a symbolic link included: writing through one would put sealed bytes where the candidate chose.
The checkout is outside both repositories, or a tool looking upward would find the answer.
A check that could not be set up gives no verdict, never a fail, because a comparison of harnesses would count it against the work.

### A sealed check does not trust exit 0 alone

A runner that finds no tests exits 0, so a candidate that leaves the sealed test unbuilt would pass having tested nothing.
A check can therefore name the results it must show.
One that never appears gives no verdict rather than a fail, because nothing was learned about the work.
The sealed files are compared after the command, not before it, because the candidate's code runs inside the check and can rewrite them.
A candidate that puts a file back before the end, or prints a result it never earned, is not caught.

### Tests that landed seal a case only when they fail on its base

A landed file that also holds the fix passes every candidate, and so does a test that passed before the work.
So the landed files are tried over the base, which must fail and leave at least one result unpassed.
Results that passed before stay among the names: a changed test file usually holds old tests, and the work must not break them.
A base that does not build counts as failing, since a new test often calls what the work adds.

Sealing does not ask what the case is opened for.
It judges no harness, and logging it as an evaluation would mark a held-out case as used.

### An investigation's claim of absence is its own kind, and cites a search a program can run again

Nobody can quote what is not there, so the proof is a search that finds nothing.
A search with a mistyped folder finds nothing too, so each place it names must hold a file at the commit.
A symbolic link holds none, as git does not follow it.
Regular expressions are left out: a dialect git does not read, such as `\d`, finds nothing without an error.
The search runs at the record's commit, as quotes are read there: a record says what was true then, and whether it still is, is another question.
A program cannot tell that a sentence filed as observed or inferred claims an absence, nor that an inference follows, so a reader still judges those.

### A record cites another by claim, and says how that record holds it

A parent that quotes its child's file would turn what the child inferred into something observed.
So a record is no evidence for an observed claim, and a citation copies the claim's words and names it observed, absent or inferred, which the check compares.
It names the commit the record landed at, since a later answer to the same question may differ.
Searches leave records out: each holds the text it looked for, so one answer would make the next claim of absence fail.

### Whether a record leaves out a smaller question is checked apart from whether it holds

A record cannot show what its question was split into, nor that one part got stuck: no file landed for that part.
The program knows both from its wait and hands them to a second check, so a valid record that hides a gap does not land.
That two claims contradict each other no program can tell.
The check makes the parent cite each child that found something, and the reviewer asks for the unknown between them.
Whoever asks the question splits it, in the payload, so a replay files the same units.

### A default is wf's because the factory never set it, not because the values match

`describe` says who chose each value.
A factory that sets a limit to the value wf has today keeps it when wf's default moves, so comparing the two would tell its operator the wrong thing.
So the setter records who chose.
A factory hands over some settings whole, such as `Gh`, whose fields it fills itself.
There nothing records who chose a part, so a part equal to wf's is called the same as wf's default and credited to nobody.

### `describe` opens neither the state nor the log

It answers from the factory's own code, so it has to work in a fresh clone, where every other command would make the state directory first.
So a call of it is not in the log.
What a program names only as it runs, such as its gate, is not in that code's `Factory` value, and the answer says so rather than guess from past units.

### A claim is due when what its evidence says changed, not when the commit did

Every landing moves the tip, so a comparison of commits would ask everything again each time.
A quote still holds where its lines moved within the file, and a search is compared without line numbers, since lines added above change those.
A search whose folder is gone can find nothing whatever the repository holds, so its claim is due rather than current.
A claim that fails at its own commit reads unknown: with nothing that once held, there is no change to name.
Unknown claims are shown and not asked again, since a new session would meet the same missing commit or object.

### A record asked again only grows, and each new claim carries its own commit

Moving the whole record to the new commit would need new evidence for claims nobody looked at, if only for their line numbers.
So a new claim says which commit it was read at, and names the claim it replaces.
The old one stays word for word, and a check can compare the two files and still prove the old claim at its own commit.
The link is on the successor because a mark on the old claim would change it.

### The unit works out again which claims are due, at the commit it starts from

A question can wait in the queue while its change is undone or another lands.
The claims in its payload say why it was filed, and are what a dropped question is compared by: the owner is not asked twice about one change.
A record that cites a due claim waits for the cited record's question, or its session would find out the same thing twice.
It waits in its own program because a need on a dropped unit is never met: after a drop, the one that waits finds its own evidence.
A new claim that is already due is refused, since the next pass would ask about it again.

## Storage and logging

### One SQLite file holds the state

Over JSON files on a git branch, lock files and marker files.
A transaction writes a unit's state and its history together or not at all, so the crash windows between two writes are gone, and no lock file or merge driver is needed.
The cost: the state is on one machine.
A second machine will reach it through the process that owns the file, never by copying it.

### A writer waiting on a busy SQLite database retries every millisecond for 30 s

SQLite's own busy handler backs off to sleeping 100 ms between tries, so when many processes take turns writing, a waiter wakes after the lock was taken again and can wait past any timeout: at a fleet's restart lanes and a lander ended with "database is locked" after 5 s.
Retrying every millisecond gives a waiter the gaps between turns; sixteen writers back to back each got a turn within two seconds.
Clippy refuses `busy_timeout`.
With that, `up` does not stagger restarts.

### An attempt the store ended is not counted

A release whose error is the store's lock (busy or locked) says nothing about the work, so, like a hand-back for another build's journal, it does not count toward a unit's attempts.
A full disk or a missing file still counts, so a fault that lasts makes the unit stuck rather than loop.
A unit requeued with its attempts used up has none to spare, so an attempt that is not counted returns it to the queue whatever the earlier count.
Otherwise a second short outage would undo a requeue made because of the first.

### A check that could not run is run again in its attempt, except where that would mislead

The change is written and committed by then, and a full disk or a service that did not start passes within minutes, while a new attempt pays for a whole session.
The pause is a step in the journal, so a killed lane waits out only what is left of it and counts the tries it already made.
A stop is somebody's decision, and running the check again would undo it.
A measurement gets one run, because a proof exits 75 to say it cannot tell and would say so again.
So does a comparison at the base, because what reads the journal knows that run by its place right after the step that asked for it.

### A unit's sessions have a ceiling of their own

An attempt that does not count can repeat forever: a limit misread from a session's output could run the same long session all week.
Counting such attempts would make units stuck for faults that say nothing about their work.
So a factory may bound a unit's sessions and reviews over every attempt, counted or not.
A landing at the ceiling goes stuck too, since putting it back would only meet the ceiling again.
Requeueing starts the count again, because the owner has then seen the unit and wants it tried further.

### This factory requeues a passing fault itself, a bounded number of times

Requeueing a unit after a network failure took a model's wake and no judgement.
When a fault has passed is a guess that differs by repo, so the rule is this factory's and wf only records who requeued.
The count is read from the unit's transitions, since each run of a scheduled function is a new process.
It runs from the last requeue by anyone else, not over sticks in a row: a unit that gets further between two failures would otherwise loop all week.
Each such requeue also starts the session ceiling's count again, which the bound of three keeps finite.

### An experiment is a tracked file, not a row in the store

What an experiment asked and found must outlast the state directory and reach every clone, and a change to it belongs in a diff someone reads.
So a record is found from the checkout a command runs in: one started in a work tree lands with that branch and is unseen elsewhere until then.
The cost: two branches can both write the next id, and the second to land has to renumber.
A gap in the ids is refused because a deleted experiment looks like one nobody tried; one given up is closed as abandoned instead.

### An experiment's text is limited field by field

A record is public and read by sessions that pay for each word.
A limit on the whole file would let one pasted transcript use the room the other fields left, so each field has its own.
A path from the filesystem root or a home directory means nothing in another clone and may name a person.
Trial evidence stays under the state directory, where length and such paths do no harm.

### A started experiment's design is held by a fingerprint in its own record

A record is edited by hand, so only the loader the gate runs can see a design change under trials already counted.
The fingerprint is over the parsed values, not the file's bytes, so tidying the file is free.
How the arms are compared is part of it, because a pass mark moved after the results are in is drift too.
A record closed before it ever started has no fingerprint, so deleting the line from a closed record goes unrefused and is left to whoever reads the diff.

### A search for an experiment takes any of its words

A session searches before it starts an experiment, in its own words and not in the record's.
Asking for every word would answer that an idea was never tried because one word differed, and that answer costs a repeated experiment.
A weak match costs a line at the end of the list.

### What was tried is told to a session that asks

Past results in the ground rules would charge every session for every experiment, and most sessions try nothing.
So `experiments_tried` answers from the records, and neither its description nor the instructions name one.
A finding set aside by a reopen still makes its experiment match, because the subject was tried, but the answer leaves it out, because it is in doubt.

### An experiment that found nothing closes like any other

A negative or abandoned experiment teaches as much as one that worked, and is the one most likely to be run again by someone who never heard of it.
So all four outcomes ask for the same words and end the same way, with no exit status or log line that marks one as a failure.
What stays uncertain and what comes next are asked for even when the answer is nothing, because a blank cannot be told from a question nobody considered.

### A reopened experiment keeps its closing, and says what put it in doubt

A conclusion that was acted on and later doubted explains what was done in between, so a reopen sets it aside whole instead of clearing it.
The evidence is asked for because a result reopened without any is only one somebody disliked.
The closing leaves the current fields, so a list never shows a doubted outcome as the answer.
As with a missing fingerprint, an earlier closing deleted by hand is left to whoever reads the diff.

### An experiment opened from a friction keeps its counts, not its title or calls

A count means nothing later without the sessions it was taken from, so the baseline gives their period as `friction compare` takes one, and the count can be taken again.
The record is public, and a call can hold a path or a name.
So can a title, since a read is titled by the file it read, so the record has only the friction's name.
Two experiments on one friction that do not know of each other would each claim the same improvement, so the second must follow from the first.
Two branches can still each open one, since neither sees the other's record.

### A friction's sample shows only words known to be public

A list of what secrets look like misses a name or a home directory, and nobody sees what it missed.
So `friction sample` adds only what it knows: common programs, subcommands and flags, and paths inside the work tree.
The shapes `friction list` counts by keep a host after `ssh`, so they are no base for it.
The cost is that a factory's own program reads `<program>`, as does `scripts/x` unless run as `./scripts/x`: an entry of an array or a `case` pattern looks the same and may name another repository.
After a `cd` that cannot be followed, relative paths read `<outside>`.
A path inside the tree can still be private, so the owner reads the file first.

### A draft issue names a check only if it was offered, and asks for as many judged sessions

The name in a `run_check` call is whatever the session typed, so `friction draft` writes it only when it is one the factory offered.
The title says what kind of friction it is and gives its name, since the shape it is counted by can hold a path or a host.
The comparison in its **Done when** asks for as many sessions as were judged, not as many as had the friction: a friction in 5 of 200 sessions is easily missing from the next 5.

### A replaced experiment's own file does not say so

The replacement is found in the record that says `replaces`.
Written in both files, the link could be changed in one and not the other, and a branch that starts a replacement would edit a finished record.
Only a closed experiment can be replaced, so that what it taught is written down before readers are sent past it, and by one other at most, so that they are sent to one place.
The cost: a replaced file read by itself looks current.

### An adoption is a record beside its experiments, not a field in one

One decision may rest on two experiments, and be made long after both closed.
Stored in the experiment, it would edit a finished record and exist twice.
What would reopen it is required because a line of guidance outlives the memory of why it is there.
The adopted text is held to its file, so changing it there fails the gate until someone looks at the record again.
Reopening an experiment it cites does not, since that would punish writing down a doubt.
The adopted text alone may name a path outside the repo, since the tracked file already does.
No check can tell that an adoption changed the default arm without giving its fingerprints; whoever reads the diff must.

### An adoption due for review is found on reading and fails nothing

Nobody rereads what would reopen an adoption when a later experiment overturns the one behind it.
So the experiments' own records say when it is due.
A mark stored in the adoption would need someone to remember it.
Only a contradicting experiment closed as supported counts, since an open or inconclusive one has shown nothing yet.
Failing the gate would punish whoever closed the later experiment honestly, and stop unrelated work until the adoption was settled.
The cost: it surfaces only to someone who lists adoptions or shows the experiment.

### An adoption is looked back at by the sessions given its arm, not by a date

A merge changes nothing until `up` moves the run onto a build that has it, so counting from its date would take in sessions that never had the change.
A session belongs to the arm last given to its attempt before it started: a restart gives the arm again to an attempt already at work, and the session keeps what it began with.
The first comparison with enough sessions stands, since a later one would answer for whatever changed since.
Both sides need enough, because a rate from a few sessions says nothing.
Sessions that made no call are left out: a usage limit can end dozens at once, and they would read as a fall.

### Guidance cites an experiment only where an adoption put it

A pilot's note in a rule or a prompt reads like a decision, and every session pays for it.
So an experiment's id there needs an adoption scoped to that file or to a directory that holds it: an adoption for one prompt says nothing about the next.
A retired adoption keeps its file but no longer counts.
This file and tests may cite freely, since neither is given to every session.
A command's help may show what an id looks like, but not cite one.
The gate sees ids only, so a finding repeated without its id passes; whoever reads the diff must catch that.

### A change to what every session reads costs a record

Chosen by the owner.
The citation lint sees ids only, so a note from one experiment could reach every session as a plain sentence.
The ground rules and `AGENTS.md` are both pinned, since a pin on one would send the line to the other.
A record names the fingerprint it starts from as well as the one it leaves, or an old record would let a dropped line back in unseen.
The tracked fingerprints are only where the records start: if a change could move them, moving them would be the easy way past.
An issue is evidence enough here, because the owner's own edits have no experiment behind them.

### A retirement is held to the removal, and a dropped one leaves its number empty

A removal keeps no trace of its reason, so a later session adds the thing back.
The record holds the reason, and while what it retires is there the gate refuses it with the condition for its return, so whoever brings it back reads that first.
A retired adoption keeps its file, or the next adoption would take its number and every mention of the old one would point at the new.
A retirement's own number may be missing, because dropping the record is how a thing returns.
What it retires is gone by then, so no check can tell a misspelled path or text from a removed one; whoever reads the diff must.

### A migration's route is proved by itself, and an unlisted one is an error

One success with a new implementation reads as leave to use it everywhere.
So each situation is a route of its own, on the new side only by an experiment closed as supported, and a lookup never fills a gap: any default would answer for a situation nobody tried.
A refuted experiment may carry an adoption but moves no route.
An adoption stands when its evidence is reopened, but a route does not: the gate fails until it is back on the old side, since trusting what was trusted before is the safe answer while the doubt lasts.
No check can tell that an experiment tried the route that cites it; whoever reads the diff must.

### A route may go back while the gate is red, and its old side stays until all have left

Reopening one experiment can put several routes in doubt.
If each return needed a sound checkout, the first would wait for the second.
So a return is refused only for a problem it adds, such as an old implementation already retired, while an advance needs everything sound.
The earlier evidence stays beside the reason, or the next session would advance the route on it again unaware.
The routes left at the end are often the hard ones, so one of them is enough to hold up the retirement, also of a directory around the old path.
Deleting the old implementation without a retirement goes unseen; whoever reads the diff must catch that.

### A trial record stays in the state directory

A trial points at sessions and evidence that exist only on the machine that ran it, and trials pile up by the dozen, so they would bury an experiment's own diff.
What they taught belongs in the experiment's tracked record.
An arm is its name and fingerprint together: an arm changed under the same name is another arm, so its repeats count from one again.

### The first trial fixes an arm for its experiment

An arm edited after its held-out results and run again under its old name was designed on the cases that judge it.
So the first record holds, not the latest, which would let the second edit in once one had slipped through.
The record is checked again when a trial is written, since two runners can start before either has one.
Development trials in the experiment fix the arm too: which case came first should not decide whether an edit is seen.
A candidate branch opens a held-out case only when the record names its arm with the commit.
Matching the bare name would let every new commit try it again.

### A session budget stops the next trial, never the one that runs

A budget checked by the program that loops over trials would not hold for a trial run by hand, so `trial run` checks it.
How many sessions a trial takes is not known until it ends, and one cut short would have spent its sessions for no verdict.
So the last trial may pass the budget.
One whose runner died goes on for the same reason.
The cost: trials that run at the same time do not see each other's sessions, so each of them can pass it.

### A trial is one attempt, and only the work can fail it

A second attempt starts from what the first left and what ended it, so it is no longer the arm on the case.
So a unit handed back ends its trial, and a usage limit is not waited out.
A session that was lost, silent or stopped by a limit says nothing about the arm, and counting it as a fail would charge the arm for the machine's bad day; giving up, by the worker or by running out of rounds, is the arm's own doing.
What an experiment would refuse at the end is refused before the first session, because by then the sessions are spent.

### A trial's worker is answered once, from the case

The answer sits in the case's file because a worker that could read it would have no reason to ask.
It is given once: after a second question the trial would measure how well one answer happens to fit whatever is asked.
When the options lack the recorded one, nothing is chosen for the owner.
A worker that got no answer did nothing wrong the check could judge, so there is no verdict; a unit that used up its waits gets none either.
Work done after filing the question counts as changed, since `ask_owner` asks for it.
The answer is noted before it is given, so a runner that dies in between neither repeats it nor loses what had changed.

### A recorded trial keeps its commit in the repository it was made in

A few dozen trials kept whole would fill the disk the lanes need.
A verdict nobody can check again is worth little, so the handed-in commit outlives its work tree under a ref in the trial's own repository, with every checked-out file gone.
A ref in the factory's checkout would cost less, but it puts one trial's answer where later sessions can read it.
A bundle or a repository that borrows the checkout's objects stops resolving when that history is pruned.
The cost is one copy of the base's history per trial.
A trial without a record stays whole, because its work trees are what it would resume from.

### A trial's name is where it is kept

A trial's sessions are the dear part, and its own factory loses none when the runner dies.
So experiment, case, arm and repeat name one directory, and a runner that finds a unit there works it on instead of paying again.
The unit is noted only once added, before any lane runs, so a directory without the note cost no session and is made afresh.
One with the note but no readable state did cost sessions: starting over in silence would hide that, and a fail would charge the arm for the loss, so it gives no verdict.
Trials outside any experiment count repeats too, since otherwise trying again could not be told from going on.

### A candidate branch works a trial and never judges it

A build that judged its own trial could pass with one edit to a case or to the comparison.
So the build the command was started as judges, and it refuses a branch that changes what it reads, though it would not run that code: the branch would land with its evaluator untried.
The candidate's log fills in sessions, usage, friction and how the work ended, never the arm or a pass.
Its arm is named after its commit, because the same name under another build is another arm, and an experiment compares arms by name.
This guards against mistakes, not hostile code: a candidate runs as the owner and could write to the real state directory by its path.

### An experiment's arms differ in one part, and each job is a part

A result cannot say which of two differences moved it, so the arms are compared before the first trial makes a world.
Two jobs are two parts because an arm can lose either alone.
The first inputs are one, because an arm's name can only take them away together.
A candidate's branch is one part too: this build cannot see what it gives a session, and the branch is the proposal under test.
An arm only the branch has cannot be compared, so it runs only where the record compares whole arms.
Such a record may also name two arms that are the same, which shows how far results move with no change made.

### An experiment's trials run in rounds, in an order drawn from its id

Usage windows and the machine's load drift during a run, so the two arms of a case run back to back and a coin per pair says which goes first.
Every case runs once before any is repeated, so an experiment its stop rule ends early has still tried its cases about equally often.
Each draw is a hash of the seed, the repeat and the case, not a step of a generator: a program that replays gets the same order from any build, and raising the repeats or adding a case leaves the other pairs in the order they had.

### Two arms are compared case by case, and a noisy case counts for neither

Two pass rates can agree while cases moved both ways, so the comparison names each case that flipped.
A case the baseline both passed and failed would have flipped with no change made; taking the majority of its repeats would report that as an effect.
The arm with the change has to pass every repeat, because a case it passes only sometimes is not one it fixed.
Below five clean cases one lucky case could decide the direction, so none is given.
An arm that changed between trials is two arms, and the comparison is refused, since choosing one would quietly drop trials.

### An experiment's unit decides each trial from the records, not from its journal

A later attempt starts a new journal, and a trial run by hand is in none.
So before each trial the unit reads which planned trials have a record, how many sessions they used and which cases flipped, and journals that reading.
No trial is paid for twice, and a budget already spent stops the unit before it starts one.
The record is read at the tip of the default branch, so an experiment spends sessions only as it landed.
A trial that leaves no record hands the unit back, since the same command goes on from what it left.
A limit of no flipped case stops at the first one, since stopping before any would compare nothing.

### A trial with a model worker needs an experiment unit and room under two ceilings

A session has a shell, so asking only for some unit would let any worker spend usage nobody approved.
The unit must work the experiment and its plan must hold the trial, so an agent cannot widen what was admitted.
A record that does not say a script stood in counts, because a miscount should cost a trial and not usage.
Experiments worked side by side can pass a ceiling by the trials then running, since records are written at the end.
This stops a mistake, not a worker that clears `WF_UNIT`.
`job start` hands it on, since a trial is often detached; the variables every job gets leave it out, because they key kept results that units share.

### One experiment may run 36 trials with a model worker, and any seven days 40

A trial replays an old assignment in full and spends the same usage as the issue queue, and nothing spreads a week's allowance between them.
At zero, every run would wait for the owner to start it from a shell.
A ceiling per experiment alone would let three labels in one week start more than 90 trials.
So the owner chose both (#641): 36 lets the largest run drafted so far, of 32, finish in a week, and 40 holds the worst week to about one such run.

### An experiment is approved by a label of its own

An experiment spends sessions and opens no pull request, so the label that queues code work must not queue one.
An issue lane would claim a branch and open a draft for work that lands nothing, so a scheduled function files the unit, under the experiment's id: two issues cannot pay for the same trials.
With both labels either reading could be wrong, so each side refuses.
Whoever edits the line naming the experiment chooses what is spent, so its writer is checked before it is used or quoted.
A lane can take the unit between two runs, so it asks again before its first trial.
An ended experiment is not run again; another run needs another issue.

### A lane for some kinds of queued unit is known to wf

`status` warns that the queue runs dry only while it can count all work, and a take function may draw on a tracker wf cannot see.
An experiments lane written that way would have silenced the warning for the issue lanes too.
So `Factory::queued_lane` names the kinds and wf writes the take.

### A trial's friction is counted as it is recorded, and what cannot be told is unknown

An arm aimed at wasted calls can leave every verdict as it was, so the comparison shows the count beside the verdicts and lets it change none of them.
Only the worker's calls count: the arm is judged on the work, and a reviewer's calls would hide a small change.
A log with calls missing or cut short would read as an arm with less of the friction, so the count is then unknown, even where other calls matched.
A session that started and never logged its end leaves its calls missing.
A friction no detector could name is refused before the first session for the same reason: it would match nothing in either arm.

### A trial whose worker reached past the take proves nothing about its arm

The merged fix is one fetch away, so a pass may be a copy of the answer.
It counts neither for the arm nor against it.
The rules of `case leaks` are not softened: a `gh` the trial refused counts too, since the worker was looking for the answer.
What the sealed check said stays in the facts, so a rule that proves too strict can be seen from the records.
The trial's own world is left open, because its history ends at the base and a worker is told to read its jobs' output there.
A log with no calls leaves the verdict standing, or no trial whose stand-in prints none could have one.

### A shared fix is looked for as it stood before each merge

Once one unit lands a fix, every other unit that made it merges the default branch, and its own diff no longer shows the fix.
The units that met the conflict would be left out, so `friction shared` also reads each unit's work as it stood before each such merge.
Three shared lines are not always a fix: two migrations that take one version number also share the line beside it and the end of the entry.
Asking that three lines hold a letter or a digit drops those, but also a one-line helper that ends in a brace.
The helper opens its block and closes it, so two such lines are enough around a whole block.

### A failed gate counts under each thing it failed on

Grouping by the check alone would put every failure of a gate in one row, and by the whole output would give each failure its own.
So a step counts under each lint, test or message it names.
A lint goes by its own name, since its message changes with the code it is about.
A test keeps its full name, file and digits included: two tests that differ only there are two tests.
Cargo's closing lines, such as `could not compile`, never name a group, because they would join unrelated failures.
A failure nothing was read from is still counted, so a rule that misses shows.

### Review findings match by the sentence that states them, and join the group whose first finding is closest

Two long findings share the words of any review, so only the first sentence that says something is compared.
The same finding in other words often shares no more than half.
Short unlike sentences can share that by chance, so read a group's examples before adding a check.
Paths and quoted names are not compared: two findings about one file are not one finding.
Holding each against a group's first keeps a chain of near matches from tying unlike findings together, and the group's name from changing.

A review is split by one plain rule, though it splits some layouts wrongly.
Rules that knew verdicts or section names needed another for every new layout, and each could drop findings unseen.

### A unit started after a fix was seen only if its first claim came later

`friction news` answers whether landing a fix once would have spared later units.
A unit already at work when the fix was first seen says nothing about that, even if it added the lines afterwards or was claimed again, so it is listed apart.
Each unit is held against the fixes kept so far as well as against the other units in flight: by the time a later unit makes the fix, the first ones have often finished, and no two units in flight share it any more.

### A unit's time is split by moment, never summed by row

A wait for room lies inside the step that needed it, and a lane's pause can lie across several steps, so adding up rows gives more than the wall time.
`spent unit` asks of each moment what held the unit: its state, then a wait of its lane, then the step.
So the parts always add up, and unexplained time shows.
A pause for usage names a lane and no unit, so it counts only where it kept that lane from a session: a lane may finish other steps while it is paused.
The log names every lander the same, so a landing's comes from its candidate's scope and today's scopes.

### A lane runs while its process does, and silence is a fault only beside work

A lane sleeps outside the span of each poll, so `spent lanes` takes the span around those as the time it ran.
A killed process closes nothing.
Counting its open run to now would give a dead lane hours, so only a live lane's newest process counts to now.
A restarted lane may run overdue functions before it polls, so their spans show it too.
An idle poll may log no event, so its span can be the last thing logged.
Reasons such as a full landing queue are the harness at work.
Silence, a unit that does not fit and other labels are what an owner can mend, but only when work was there.
Ten minutes is many polls.

### A job's memory is the sum of its kept minutes, inside the period asked about

Peak times run time would charge a check that links for one minute and then waits on tests as if it linked throughout, and send the owner to the wrong check.
The minutes wf keeps say what the job used.
A job nobody followed has none, and zero would rank it as the cheapest, so `spent jobs` says its memory was not kept.
A lane runs for days, so a job counts only for its time and minutes within the period: counted whole, one lane would top every short report.

### Logging is `tracing`, stored in SQLite

`tracing` over `log`, `slog` and `fastrace`: spans nest (lane, run, effect, tool call), so every line carries the ids of the work it belongs to without each call site passing them.
The sink is our own layer writing to `log.db`.
The one published SQLite sink is abandoned, and SQL can answer "what happened to unit 12" and join the log to the state.
The log is a separate file from the state, so a log write never waits on a state transaction and the log can be deleted.
The log is for reading.
Nothing reads state back from it.

### The log keeps what each session called, and a report ranks what recurs

Across 252 Rust threads, 222 both searched for declarations and read line ranges.
That tells us how agents explore unfamiliar code.
It gives us no reason to expect a wrapper around grep to help.
An issue discussion and the memory other builds need are different.
The factory knows the assignment and shares a scheduler across sessions, so it can spare agents those lookups.
We rank by distinct sessions first because a loop in one session can dominate raw call counts.
Judge a change by the work the next session can skip.

### Mining declares what it reads, and a test reads what the writers do

A renamed event or a dropped field makes a count zero, and a zero reads as a detour that went away.
Fixtures keep passing, since they write what the reader expects.
So the test calls a writer that is public and reads the source of one that is private: making those functions public, or sharing names as constants, would shape the harness for a report that only watches it.

### A typed message is told from an injected one by what Claude Code marks

Claude Code writes a person's message, a tool's result and a program's notice all as `user` lines.
A message counts as typed unless a mark says otherwise: `isMeta`, an `origin` that is not a person, a headless entrypoint, or a known opening such as T3 Code's.
So a program that marks nothing passes for a person.
A message sent while the agent works is an attachment, and the reason given with a refusal is inside a tool result, so both are read too.
After an interruption Claude Code often writes a reply of its own, which is no turn.
The records hold a person's words, so the log gets only counts, and no error quotes a line.

### A soak judges its run from what the run recorded

A job belongs to the attempt its tag names, read by the function the lanes use, so a session's checks and jobs count with its steps.
A second claim is told as two holders only, since the break in the unit's states is the same fault.
The store and the log share no row id, so rows are matched on everything both hold and identical ones, such as renewals, are counted.
Losing one renewal while an identical one is logged twice therefore goes unseen.
Times are not compared: the two clocks are read at different moments.
Experiment records are left out: they live in files, not in the store.

## Programs, units and claims

### A program is ordinary Rust, replayed from its journal

Chosen by the owner over a program built as a data tree.
Each step writes a row before it starts and its result when it ends.
After a crash the program runs again from the top: a finished step returns its recorded result, a step in flight is picked up where it was.
The cost: no checker can read a program's worst case off its structure, and a program must take the same steps in the same order on every replay.
A step whose kind or input differs from the journal stops the run.

### What a program reads from the work tree is journaled, and replay compares every field

A factory that listed its checks from the work tree asked for a session whose `may_run` grew on replay, because the session had added a check script and the tree was rebuilt from the unit's branch.
The owner chose to journal the listing (`cx.observe`) over comparing session requests without `may_run`: skipping a field would also hide a genuine change to what a session may run, and a replayed session must never get more than it was given.
The gate still lists the candidate's own checks, read after the session.
When only `may_run` differs, the divergence names `cx.observe` as the fix.

### Work with no session is a unit whose program runs commands

wfactory 1 put builds, publishing and nightly scores in a CI subsystem with eight states of its own, under the rule "publishing is CI, not a unit", because publish units starved behind other units.
Priority now answers the starving, so such work is an ordinary unit whose program runs commands as steps and finishes without landing.
A command run this way gets the journal, memory admission and the log that a check already has, instead of a second set of states.
Its result never becomes a `Checked`, so nothing a command did can land.

### A factory's planner is plain code on two hooks, with no planner trait

The owner's rule from before the rewrite: abstract the tracker once two real ones exist, not before.
One factory's model of its work is a table of characters and moves, another's a list of functions with scores.
`Factory::command` adds the factory's own subcommands beside the built-in ones, and `Factory::every` runs its code on a schedule, which reads the project's state and files units by key.
A `Planner` trait waits until two planners show what they share.

### An estimate plays the queue many times, and a unit's lane is free before the unit is done

Adding up the middle lengths of what stands before a unit gives no spread, and adding up the long ones gives a time almost nothing would reach.
The draws come from each unit's id, so asking twice about the same state gives one answer.
No lane is held through a unit's waits and landing, which were half the length of this factory's own units.
Counted as lane time, they would put the end of a long queue about twice as far away.
A unit of a kind too rare to judge still takes a lane, so leaving it out would promise those behind it a lane they will not get.

### Work nests by child unit, never by helpers inside a session

Chosen by the owner.
A helper a session starts shares the session's tree and claim, and the harness sees neither it nor what it touched; in wfactory 1 such helpers, each rebuilding the same installed copy of what they were all changing, undid one another's work.
A child is a unit like any other: its own tree, attempts, gate and landing, shown in the tracker and retried alone.
A program files one with `cx.add_unit` and waits on it as on anything else.

### A plan file is JSON Lines, and a preview is an add taken back

One entry a line lets a refusal name the line exactly, and a payload is JSON already.
TOML would need a second reading to find an entry's line.
`--dry-run` writes the plan in the same transaction as an add and rolls it back, so the two cannot disagree about what is refused.
An entry whose key is open stands for that unit, as `tracker add --key` has it, and gets no needs from the file: a lane may be working it, so the answer names the needs it lacks instead.
Ids are checked before the first write, or a mistyped one could mean one of the plan's own units.

### Nothing cascades from a parent to its children

Dropping work is the owner's call, unit by unit: a parent dropped by mistake must not take children an hour from landing with it.
`tracker park` and `tracker drop` name the children left open instead.

### Work is done again as a new unit, and an earlier unit is the template

Done and dropped stay final: reopening one would mix a second piece of work into the attempts, candidates and landing of the first.
Nothing keeps templates, which would be a second description of work to hold in step with the units made from it.
A key stays behind because it names one piece of work, and the starting commit because the branch has moved since.
A unit made from a GitHub issue is not copied: its key is what claims the issue across machines, so a copy without it could work an issue another machine holds.

### A lane stops only by being killed

There is no graceful shutdown to get wrong.
Sessions and checks are jobs of their own, so they keep running while the lane is down, and a lane that starts again replays its claim from the journal and picks them up.
The recovery path is the ordinary path, run on every restart and by the crash tests at every step.

### A claim ends only by a transition, and never while its lane is alive

After a laptop's sleep was read as a dead lane: a claim was judged by its lease, though a lease cannot tell whether its holder lives.
Now a claim is live exactly while its unit is `claimed` at that attempt, and only Expire ends it.
Lanes and the lander send it once the lease lapsed and the holder's name lock is free or missing, as the kernel leaves it however a lane died; a suspended or stalled lane still holds it.
The lease bounds how long a dead lane's claim waits for a restart.
The cost: a hung lane keeps its units until the owner kills it, better than taking work from a lane that only slept.

### A label is the one way to narrow what a lane takes

wfactory 1 had groups for selection, host pins, capabilities and `--only`/`--units`, four mechanisms for one question: which units may this lane take.
A lane's `--only` and `--not` answer it from a unit's labels, for claiming and resuming alike.
A lane that finds only other labels queued says so, rather than reporting an empty queue, so its owner sees work waiting for a lane that does not run.
A lane restarted with labels that no longer take a claim it holds hands it back before tidying: kept, it would stay claimed while the lane lives, since a live lane's claim never expires.
A changed lane is not a failed attempt, so the unit is queued even on its last one.

### A factory's hold on an issue is asked again at each listing, never stored as a need

A need row outlives the reason it was written for: something must notice that the reason is gone and remove it.
The hook's answer is the whole state of its holds, so an issue is free at the first listing where the hook no longer names it.
A hook that fails holds nothing.
Its reasons only choose a better moment to start, so an error in it may cost a badly timed attempt but must not idle every lane.
Blockers are GitHub's and still hold when it fails.

### A lane that took nothing asks the hold hook again

A hook that always leaves one issue free can still idle a lane, if that issue then turns out to be held elsewhere and is the pick at every listing.
So the lane asks again about what is left before it goes idle.
The cost: with every issue held elsewhere the hook runs once for each.

### This factory's hold on overlapping issues starts off, and gives way before a lane idles

A path in an issue's text is a guess at what its change will touch, so holding on it can delay work that would never have met a conflict.
The owner turns it on once the `overlap` list shows it is worth that.
The switch is a file in the state directory, because an environment variable reaches running lanes only when they start again.
A conflict round costs less than an idle lane, so when only overlapping issues are left the one with the smallest share goes ahead.

### Another machine's work is known by its open pull request

Machines share no state, so the hold sees a unit of another machine only once GitHub does.
The open pull requests come with the queue's own listing query, and their files from the branch as last fetched.
This asks GitHub nothing more, at the cost of a view as old as the last fetch.
Work the other machine has not pushed yet holds nothing back, so two units started together can still meet.

### The harness never deletes work it has not committed

In GBAA's first batch two sessions handed back with the code written, and the next attempts started from nothing, because the harness removed their work trees.
A session that ends any way but done has its tree committed to the unit's branch, as does a tree that tidy or a new attempt removes after its claim ended, once no job of that attempt runs in it.
The next attempt starts from that branch when there is no earlier candidate, and `cx.previous_attempt` tells the program how the earlier ones ended and what the owner wrote.
The cost: the landed history keeps those commits.

### A git lock's age is its file's time against the wall clock

Git writes nothing in a lock file that names its holder, so in the shared repository only age tells a killed git's lock from a live one.
A row for each lock wf saw would start counting only when a lane ran into it.
Time the machine slept counts toward the age, which is safe enough because a lock is judged only after a command was refused by it eight times.
Lanes take turns checking and removing, by a kernel lock on the git directory: otherwise one could check an old lock, wait while another removes it and its git makes a new one, and then remove the new one.

### A git lock where an owner's session worked is left to the owner

An owner's session is not a job, so no running job does not mean its git has ended, and a slow commit hook of the owner's can outlast the limit wf puts on its own git.
So neither rule for stale locks is safe in a tree a session held.
`tidy` skips a tree whose lock is held instead of failing, because every lane and lander runs it on each turn and one lock would stop them all.
The cost: a lock that a killed git of the session left stays until someone deletes it.

### A port's failure is a difference only when the port caused it

A worker is sent back for exit 1 and spared for 75, so blaming the wrong side costs a round on correct work or lets a broken port wait for ever.
A right port that returns a list cannot be built into the exchange, so a missing port or a failed build counts only once the original has answered every input, and a failed build only if the compiler builds an empty program.
A port cannot send itself SIGKILL by accident, so that is read as memory running out.
A difference already found stands.
The cost: when every input makes a function that returns lists raise, its right port still counts as different.

### The second run of an original has its clock moved

Two runs a moment apart read the same date, so a function that asks what day it is looks stable, and hash seeds do not change that.
The clock is moved under Python, where every way to read the time ends, because a patch in Python misses the modules written in C.
A Python that keeps the real time would record the date as behaviour, so each run first checks its clock.
When an unstable function gives only exceptions twice alike, those are dropped too: a port that always raises would pass on them.

### A recording depends on whole files along the imports

Which functions a Python function can reach cannot be worked out: star imports, `dir()`, quoted annotations and a module's own docstring each hid one, and a missed one makes an old recording look current.
So the header names every file the function's file imports, and every file those import, and no single function but the recorded one.
A file that may import by a computed name counts the whole library, and so does a compiled module, whose imports cannot be read.
Folders behind links count too.
Data files the library reads, installed packages and environment variables are not covered.
The cost: an edit to an unrelated function in one of those files asks for the recording again.

## Sessions and owner questions

### A unit an owner's session takes gets its own work tree

`take` used to switch the session's checkout onto the unit's branch.
In a main checkout git refused twice, once because the checkout held commits the branch did not and once because a lane's tree held the branch, and each refusal cost a handoff and one a hand merge.
Now the unit's program makes or reuses the unit's work tree under the state directory, as a lane's does, and the session is told to work there.
The owner's checkout keeps its branch, index and files; if it is on the unit's branch the take is refused, since freeing the branch would mean switching it.
The cost: commits made in the checkout before the take no longer ride under the claim.

### An owner's session is told only what wf promises, from the binary

The guidance comes in `instructions`, so it matches the installed version and nothing is generated into `AGENTS.md`, which people edit by hand.
wf's lines say only what it promises: leave the lanes' work trees, the state directory and `refs/wf/` alone, start a heavy command as a job, and find the factory's commands under `--help`.
One line is advice: a refusal while memory is free is a fault to fix then.
The factory's `ground_rules` follow.
Every session in the repo pays for them, so they stay few.
No status and no open questions are pushed: an agent told of every open question brings each one up.

### An answer stays on its question and reaches only the units that need it

wfactory 1 copied each answer into a store of decisions, with scopes, expiry and a pruning routine one factory ran 960 times.
Here a program reads `cx.answers()`: the resolved questions its unit needs, read from the rows themselves, which never change once resolved, so a replay reads the same and no journal entry is needed.
The cost: need rows are not frozen for an attempt, so a need changed between a crash and its replay changes what the replay hears; not so an answer `cx.wait_on` hands back, which is in its step's result.
An answer that should bind all later work is put into the repo, as a check or a rule, by a unit.

### A session that asks the owner ends, and its unit waits for the answer

A session held open for a day would hold a lane all that time and lose its place when the machine restarted.
So `ask_owner` files the question and answers at once; the session finishes what does not depend on the answer and submits `needs`, and the program waits on the question as on anything else.
The next session starts from the same tree with the answer in its prompt.
Its context starts cold; a later change that continues an earlier session can warm it.
A program that returns `needs` without waiting leaves its unit stuck, as before, and answering the question names that unit to requeue.

### Lanes pause on the 5-hour window only, from one reading per provider on a machine

A provider charges the same plan across aliases and factories.
Its refusal says nothing about another provider.
A mixed factory only knows which plan it needs after claiming a unit, so it waits at launch and leaves other lanes free.
A paused lane still resumes a unit whose wait is over, because its next step, such as merging a green pull request, may need no session.
Each provider has its own file so an older factory still sees only Claude readings.
The owner wants the week spent, which is why wfactory 1 removed its weekly floor and pacing line (lessons 39 and 40).
Only an actual refusal stops work for the week.

### Why a gate can tolerate an existing failure while the lander waits

An unrelated failure once bounced a unit three times.
The owner merged by hand, leaving the journal out of sync.
Owners can opt regression checks into comparison at the merge base.
A check of the unit’s own goal should stay strict because it usually fails there by design.
Comparing failure names catches regressions an unchanged exit code can hide.
A timeout leaves the result unknown.

The lander still protects the branch.
A later pass clears the warning even on a candidate because wf seldom checks the branch itself and usually sees the fix first on its candidate.

### Only a complete list of failed tests is compared with the merge base

`WFACTORY_RED_BASE=compare` passes a change whose failed tests all fail at its merge base too.
That is honest only if nothing else can hide behind them.
So the gate runs its tests last, and it writes `failed test: FILE: NAME` only when such lines are the whole list.
A lint, a build error, a crash or a failed doc test names nothing, and stays strict: lints are quick to fix, and a crash hides the tests after it.
No base run could change that, so none is made.
A flaky test that passed alone is not listed.
The gate of a stack stays strict, so a change passed this way lands once the branch is mended.

### A red tip holds new issues, and the factory fetches only to see it move

An issue taken on a broken branch meets failures before it has changed a line.
Only the tip counts: an earlier red commit says nothing of the branch now and would hold for good.
The hold starts no gate, so one unit may start on a new tip that is red too.
With every lane held nothing else need fetch, so a scheduled function does while the tip is red, or a repair merged elsewhere would never be seen.
`strict` holds nothing, since one flake on a change that alters no file would stop every lane.
The cost: with `compare` a flake at the tip holds the queue until the branch moves or a gate passes there.

### The search for the commit that broke the branch trusts the tip and counts every gate run

A gate run can take half an hour, so none is spent on what the owner already said: the tip is red.
If that is wrong, the note may name the tip, and says it was not gated.
A run with no verdict still counts, or a gate that keeps getting killed would hold the owner's session without end.

A pass of the stack lander's gate counts too: most commits of the branch have no other record.

`cx.measure_at` checks the commit out in a step of its own.
A program that moved the tree itself would, replayed after a crash, check out an earlier commit under the gate still running.

### An attempt keeps the red-base mode it began with

The owner turns `WFACTORY_RED_BASE=compare` on when the branch is already red and units are repairing it.
Their journals hold a repair where the new mode would ask for the merge base, so reading the setting on each replay would stop exactly those attempts.
The mode is kept with the issue gathered at an attempt's start, and `strict` is written as nothing, so an attempt begun before the setting existed replays as strict.
A step of its own would have made every such attempt diverge.
The cost: a unit already repairing goes on until its next attempt.

### A sub-issue's parent is read by a second call, and a failed read is written down

A sub-issue keeps the limit of a larger request and can lose its need, so a session gets the parent's own words with it.
One combined query would mean writing GraphQL that pages the comments and links `gh issue view` already gathers, to save a call only sub-issues make.
A parent that cannot be read does not stop the work, which its own issue still describes.
A rate limit does stop the gather: it clears by itself, and a record made during one would lack the reason for the whole attempt.

### A status that may stand on a red commit says so

With `WFACTORY_RED_BASE=compare` the gate can pass a commit that `cargo xtask check` fails, and its status must not call that commit passed.
The first head's status goes by its own result.
The later heads of a pull request are gated by a list fixed before they exist, so with `compare` their status always says they may be red.

### A test that passes when run again alone does not fail the gate

Under load the failures kept moving to tests nobody had touched.
Each sent good work back for a repair session, and a failed stack is halved and gated again.
Fixing them one by one always runs behind.
So the gate runs up to three failed tests once more, alone, and passes if they do.
It prints each as `flaky test: NAME`, because the cost is that a rare real race passes too.
Nobody opens a green gate, so a scheduled function reads that line and news tells it, at most daily.
More than three failures, a crashed executable or a failed doc test point at the change, so those are judged by the first run.

### An issue's writer is picked once, and a review never waits for a plan

A review by the model that wrote the change shares its blind spots.
So `WFACTORY_CODEX_MODEL` adds Codex, `WFACTORY_CODEX_SHARE` says how many issues it writes, and the other provider reviews.
The pick is journaled and kept for the attempt, because a writer that changed halfway would leave no provider that had not written part of the change to review it.
An unlabelled issue moves off a held plan at the pick, while a label is the owner's word and waits.
A second look can be weaker, but a finished change held for hours by a spent plan costs more, so the writer's provider reviews and the pull request says it did.

### Leaving Codex out is chosen per attempt

An owner may want none of Codex's plan spent.
Unsetting its model would do that, but every attempt in flight has journaled a pick and would start over.
So `WFACTORY_CODEX_REVIEWS=off` is journaled with the pick and holds for new attempts only.
With a share of 0 as well, an issue waits for Claude's plan, because an owner who gave Codex neither job did not mean it as a spare.

### This factory pins its Claude model

An alias such as `opus` lets the provider change the model between two sessions of one unit, with no commit to show for it.
A quality or usage change then has no cause anyone can find.
So the harness names a full model id, and a new model comes in by a pull request.
The cost: a better model waits until someone writes it down.
wf's own default stays an alias, since a factory that names no worker has asked for no particular model.

### This factory names its effort too

Claude Code picks an effort when none is passed, and a run worked at medium while its owner's settings said high, with nothing in the log to show it.
So the harness pins Claude's effort beside its model and the log names the effort asked for.
Unlike the model it can be changed without a build, with `WFACTORY_CLAUDE_EFFORT` and `WFACTORY_CODEX_EFFORT`, because an owner turns it up and down with how much of a plan is left.
Codex keeps its model's own default unless told, since its model is the owner's choice as well.
An arm's fingerprint takes in Claude's effort, so trials at two efforts are never counted together.

### This factory's sessions get the whole shell

Chosen by the owner.
In a live run about 30% of shell calls were refused, edit scripts among them, and the gate then ran on files without the edit.
A list of prefixes still refused heredocs.
What wf does itself is denied in its usual spellings: pushes, `gh pr` and `gh issue` writes, and whole-suite runs, which wf makes wait for room.
That guards against a slip and is no boundary: another spelling, `gh api` or a script gets around it with the owner's sign-in.
What protects the default branch is wf's lander, which pushes only a commit its own gate passed, and against other pushes only a branch rule on GitHub, which wf does not set.
Reviewers stay read-only.

### What a worker tells the owner is kept in the work tree's git directory

`tell_owner` keeps its note there, so no commit, `git status` or `git clean -x` can take it up or lose it, and it goes when the attempt's work tree does.
The gathered inputs' folder is ignored by git too, but a session that cleans ignored files would delete the note unseen.
A table in the store would need a migration for one factory's tool.
The program journals the note when a session says done, so a replay needs no file.

### A test job takes a target, not one job per test file

Nine test files had a job of their own and over a hundred had none, so a session ran the whole gate to debug one test.
A job for each would put every name in each session's prompt and in its journaled ask, so a new test file would hand back the units in flight, and a file the session had just written would still have no job.
So one job takes a target, and the factory checks it against `cargo metadata` in the session's own work tree before anything starts.
The check is a function of the factory, because wf knows nothing of Cargo.
Only a whole target is taken: anything wider is the gate's work.

### A guide is called for by the issue's own words, and left out of what is read first

A guide's words are looked for in the title, the body and the discussion.
The parent's text and the titles of linked issues describe other work, so a word there would offer the guide to sessions that have no use for it.
The guide's file stays out of `read_first`, because `read_inputs` returns all of that at once, and then the log could not tell a session that chose to open the guide from one that did not.
A guide an arm never offers is left out of the arm's fingerprint, so adding one does not start that arm's repeats over.

### A guide given on edit is remembered by conversation, in the log

A session continued after a job it waited on is a new step in the same conversation, which still holds the guide, so the step's id would hand it over twice.
A fresh session has not seen it, so the unit's id would leave it out.
Claude Code names the conversation in the hook's input.
The log must say what was delivered anyway, so a second record could only disagree.
Two subagents of one session that edit at the same instant can both get the guide, which costs a few hundred words and loses nothing.
Codex runs no such hook, so an arm with a guide on edit gives a Codex session none, and the log shows no delivery.

### An arm's name is all there is to it

A candidate is built from the name an experiment's record or a unit's payload holds, so there is no list of candidates to keep, and a name cannot stand for more changes than it says.
A change that would change nothing is refused, and changes stand in alphabetical order, because trials are counted by name and fingerprint and a second name for one arm would split its repeats.
The words are joined with `+` and hold only letters, digits, dashes and underscores, since a trial's directory is named after its arm and builds run in it.
`minimal` keeps the wording around the rules, because a different wording would be one more difference no name declares.

### An arm is shown by building a session's ask, without the log line

A description of an arm kept beside it would drift from what sessions get, so `arm show` builds the ask a session would get, and only leaves out `arm.given`, since reports count those lines as sessions.
What differs from `current` is read from the two arms, not from the name, so a difference no change can name is still told.
A lookup by fingerprint tries no other model: any model id makes an arm, so there is no list to go through.

### A job, rule or guide leaves by an entry that names its record

A target found slow is given a job again if nothing says why the last one went.
So a removed name moves to a list with what replaces it, and the gate wants the retirement record there.
The replacement is in words, since a check or a line of wf's own may take a rule's place.
The names offered so far are pinned beside the tests: without that second list, deleting a job would look like it never existed.
Whoever deletes from both at once is left to the reader of the diff.
A thing on trial is not marked, because the arm without it already says so.

### An arm hides one of wf's tools through a worker of its own

wf serves its own tools to every lane's session by rule, so no field of the `Ask` leaves one out.
Emptying `read_first` would take away `read_inputs`, but the inputs with it.
So the harness registers the default worker again for each tool, with that tool disallowed, and the worker's name is all that differs.
The prompt and `tools.offered` still name the tool, because wf does serve it: `hidden_tool` on `arm.given` says it was hidden.
A trial's stand-in answers to these names too, or such an arm would start Claude in a trial meant to run without it.
`submit` is never hidden, since a session ends through it.

### A plan is asked for by a tool, in a factory started for one arm

Whether an early plan changes what workers do is open, so the arms must differ in nothing else.
The tool's description says all a session is told, and its text is in the arm's fingerprint.
A factory registers its tools once for every session, so `trial run` names the arm in `WFACTORY_TRIAL_ARM`, and a unit of another arm is refused there.
No plan is taken over a changed tree: it would describe choices already built in.
So a worker that skipped it is told how to put the tree back, which costs one of its rounds.
The record lies in the work tree, where a session could forge it: this guards against a slip, not a cheat.

## Jobs, memory and systemd

### A unit of work has jobs; systemd's unit is a service

Two layers, because one unit has many jobs, at once and one after another.
"Unit", because "task" read as a second word for job, and it is wfactory 1's word for the same thing.
Not "process" for the lower layer: that is the operating system's, and would meet real pids wherever a job is started or logged.
Outside `crates/os`, systemd's unit is a service, so a bare "unit" always means work.

### A running job holds what it has shown, and all running jobs share one margin

A declared need says little: in one factory's store most jobs declared a copied 2 GB, the mean peak was 0.07 GB, and a need lowered by hand to end a wait fell below the peak.
So a job that has shown its size is counted at it, either side of its declaration.
Half again over every job's peak at once kept a fan-out waiting on a mostly idle machine, though a job outgrew its earlier peak by half in 14 of 1,819 runs, so the room keeps one margin.
Given up: two settled jobs outgrowing what they have shown at once, by more than that margin, find the reserve.
`OOMScoreAdjust=500` makes a job, which can run again, die first.

### wf owns the wait for room, and logs it when it begins, on a slow beat and when it ends

`job start` refused and exited, so one factory wrote a shell loop around it that asked every 15 seconds with a default need of its own.
With every refusal logged, each ask of that loop, a lane or a session's tool wrote a row: five commands waiting 33 minutes wrote 621, a third of that store's log meanwhile, where 20 say as much.
So every caller steps one wait, which says why when it begins and when what it lacks changes, beats every ten minutes, and says how it ended.
Given up: a waiter killed outright writes no ending, so `job room` drops it by its process.

### The lanes' full checks share a slot, and the stack lander's gate stays out of it

A full check needs cores, not memory, so admission by memory let four start together on a 16-thread machine, and an hour of it gave no verdict.
The slot has no capacity until a machine's file sets one, since how many fit depends on its cores.
The stack lander lands work for every lane, so it must not wait behind one.
An arm's fingerprint leaves slots out, because they change nothing a session is given.
The harness's own tests read no machine file: inside a gate that holds the only place, their checks would wait for it to end.
Given up: waiting checks start in no fixed order.

### A test's jobs are admitted in the test's folder, and `job room` says so

Every test's job took the lock real lanes wait for, and a real job that started changed what a waiting test said.
`WF_ADMISSION_DIR` moves the lock, the reservations beside it and the count together, since a moved lock alone still counts every job.
A job is marked with where it was admitted under a name of its own: a real job may be given the setting for the tests it runs.
wf cannot tell a test's folder from another, so it shows the setting instead of refusing it, and admits nothing when the folder cannot be used.
Given up: a real factory does not count what tests promised, only the memory they use.

### A read of systemd is logged when it fails, is slow or changes, and following counts the rest

In one factory's 94 hours, 39,581 of 64,641 rows were reads that succeeded, 33,302 of them followers asking after one job; none failed or was slow.
Replayed, this rule leaves at most 8,259 of them, the log halves, and a night's wait for room writes its 49 wait rows, not about 1,900.
A stalled service manager still shows a read over a second with how long it took, a read with no answer as a warning with why, `job.unknown`, and each followed job's and wait's read count and slowest read.
Given up: a stall under a second, and the count of a follower that dies, or reads nothing more, before it sees its job end.

### The harness's tests run their jobs from a stand-in for systemd

A full check started about 1,400 real services, and under several checks the user's service manager answered nobody in time, so healthy changes failed.
The tests of `crates/harness` ask what a program does, so a python program runs their jobs.
Each call starts Python anew, so it imports one compiled module all tests share, without the slow `json`.
One table of jobs runs on it and on real systemd, or it could drift.
A job waits there until its starter has ended, or a lane killed in between never logs its session.
A memory cap is taken and not enforced, because every stack gate has one.
A fence or a user service is refused, naming the real systemd.

### A launch waits out a stall in one long try, and its unit name is what stops a second job

A try killed at 5 seconds may already have been sent, so asking again at once adds work to a stalled manager.
The first try therefore outlasts the 15-second stall the owner named.
Only then is the job looked up, and launched again if absent.
The first request can still get through later, but systemd refuses a second unit of that name, so the late one is followed.
A look with no answer ends the launch: a stall that long cannot be told from a manager that is gone.
All of it ends before another process would call the job lost, as that clock starts after admission.
Given up: a gone manager is reported after 19 seconds.

### A launch reserves what its job needs, and lets the admission lock go before it asks the service manager

The lock was held until the launch was answered, so one stall kept the machine's other jobs waiting.
Now each need is a file beside the lock, counted with the running jobs and read first, or a job starting between the two reads would be in neither.
The launcher keeps its file locked, so a file nobody holds was left by a dead one, and counts until a launch that old is called lost.
After a stall a job can be loaded and still queued: its file is gone by then, so its unit counts as a running one.
Given up: a killed launcher's memory stays held for up to 30 seconds, and an older wf counts no reservation.

### A read of the service manager is asked twice, the second time for longer

A read changes nothing, so asking again is safe, and a short first try finds a call that was lost.
The second try waits longer instead of being followed by a third, which would only add work to a stalled manager.
Both together outlast the stall a launch does, and stay short enough that the next launch, waiting behind this one's admission, does not give up.
The look inside a launch is asked once, as the launch has already waited out the stall.
Given up: a gone manager is reported after 16 seconds for each read.

### A followed job keeps the most memory it used each minute

The store kept only each job's final peak, so whether a fan-out's jobs peak together could not be replayed.
The read that follows a job now asks for `MemoryCurrent` too and keeps each minute's most.
A job nothing follows keeps nothing.

### A running job holds what its command's earlier runs used from its minute on

A landing check peaked at 2.8 GiB building, then tested at about 100 MiB for 40 minutes.
Held at its command's earlier peak, three such checks held 10.8 GiB while using 0.3 GiB, and builds waited beside 17 GiB available.
So past the settle time a job is held at the most its command's last five followed runs used from the same minute on, or at its use now if more.
A past peak, its own or theirs, is dropped once that phase is over, unless it outgrew every earlier run.
With no run followed from launch to end, it holds its own peak.
Given up: a run peaking later than any earlier one, beyond the margin, finds the reserve.

### Settled jobs held at their own peak hold back only the two largest returns to it

A fan-out whose commands differ has no earlier runs to learn from, so 13 jobs each held the gap to a past peak and five commands waited up to 67 minutes beside 16 GiB available.
Two factories' kept minutes were replayed with every settled job held at its own peak.
Of 643 minutes in which such groups were over 2 GiB below their peaks, the margin alone fell short in 39, the margin with the largest gap in one, with the two largest in none.
Given up: three jobs returning at once, by more than that, find the reserve.
No fan-out of more than four first runs was followed, so commands that repeat stand in for them.

### A unit whose last attempt left a job running waits for it, never handed back or escalated

A job that will not stop may still write in its attempt's work tree, so the next attempt cannot commit that tree or take its branch, and tidy cannot remove it, clean or not.
Claiming at once and handing the unit back would spin, each round waiting out the stop timeout; escalating would ask the owner about something that ends on its own, since every job ends at its limit at the latest.
So the unit stays queued, is not claimable while the job runs, and says which job it waits for.

### The session's name lock is the right to its owner jobs

A server cannot tell a dead session from a quiet one, and a `claude -p` inside a thread has the thread's ids, so only the lock says whose jobs are whose: one server per session holds it, the thread's server takes it at start and keeps it, and a `claude -p` beside it is refused.
The holder takes over the session's live jobs; a server without it reaches only its own and those of the servers it replaced in place.
The cost: the lock is taken only at start, so a `claude -p` whose server starts between the thread's server ending and its replacement starting holds the thread's jobs, and stops them when it ends.

### At a moved store the session's server is replaced in its own process

Claude Code restarts a server only in a headless session; elsewhere it stays failed until someone reconnects it.
So the process becomes the next build, on the same pipes, and hands over the waiting call and all it had read past it.
A parent passing messages on would keep the old build alive.
A replaced process cannot come back, so each build is first started up to the point of serving, and one that fails later sends the old server's refusal.
Builds are tried in the launcher's order, for its reason.
A call the store moves under is refused, not repeated, since part of it may be done.
Lane sessions keep the exit: their app restarts the server.

### Whoever waits for disk space frees it

Under the refusal floor every lane can be stuck waiting to start a job, so `tidy` alone would never run, and the gate that would land the finished units waits too.
So each wait for disk space gives their build output back itself.
The work tree lock and a second look at the unit's state keep it out of a unit that just resumed.
A resumed unit takes that lock before its program runs.
A note in the work tree's git directory tells it to run `prepare` again; it goes with the tree and needs no migration.
Files from a `place` step are kept, because a replay does not place them again.

## Cache keys and files

### The cache is a crate of its own, below the lanes

Its first user is a compiler driver built on a nightly toolchain, which calls it once per crate and cannot take in the lanes, sessions or CLI.
So `cache` depends on the store and the machines only, and the lanes make every change to an entry through it: one store and one way in, whether a lane builds the key or a factory's code writes it.

### A process holds the key it writes by a lock; a step by its row

A step's job outlives its lane, so a step builder is judged by its job and its unit's claim.
A process writer holds a writing lock of its key, apart from the lock readers take, while it writes, and the kernel frees a lock however a process ends, so the next writer takes the key at once: no lease and no "may it come back".
One function judges either for a waiting lane.
A key's scratch folder outlives its writer and is no state: it goes to the next writer of the key, and tidy removes it once nobody holds the key and nothing was written there for as long as an unused entry is kept.

### The cache promises only what was declared, so it is a hook and never a default

wf makes a key from the inputs a factory's code declares and refuses one handed in, so an entry is what one writer committed on inputs that had exactly that content.
It cannot know what else the code read: only a fenced check or build, which wf starts itself, promises that.
A finished key is taken only to wait for and copy an entry, which trusts nothing the caller says.

### A cache entry may hold what an earlier writer of its key left

Chosen by the owner.
A walk killed at its time limit should lose only the group it was in, so a key's scratch folder goes to the next writer of the key, and the entry it commits is what was there when a writer finished.
This loosens #191's "what one finished run wrote"; the factory writes each finished piece by rename so a kill leaves it whole or absent.

### A key hashes a file's content and whether it may run, not its path or other mode bits

The same crate source unpacked at another path is the same input, and a umask differs between checkouts.
Git records only whether a file may run, and so does the key.

### status reads who holds a key from the kernel and takes no lock

A process writing a key holds a lock file.
One waiting on it blocks on that lock or, while a lane's step writes the key, holds the key's waiting lock between polls, so `/proc/locks` names them all.
Trying the lock instead would take it for a moment and could keep a writer out.
The kernel gives that list a page at a time, and a lock let go between pages hides another, so wf joins several readings.
A lock is matched by inode and open file, because btrfs gives `stat` a device the list lacks.
A writer's job is the systemd service in its cgroup.
A lane polls, so it records its wait as a row.

### The folder a hit is copied to is the cache's

A factory copies an entry back to the folder its step writes, which still holds the last run's files.
Left there, a file the new run no longer writes would be committed with the new entry, or read beside a copy as if it were part of it.
So `copy_to` and `get_or_build` lock the folder, empty it first and mark it, and refuse one that holds files but no `.wf-cache-entry`.

## Upgrades and replay

### A run keeps the factory that ran `up`

After a pull, even asking for status or opening an owner's session could rebuild the factory and move the next lane that restarted.
A copy of the running image survives both a rebuild during `up` and deletion of the build directory.
A session that outlives its lane can still call that copy to submit or start its tools.
The job names the wf build that launched it because the step may have begun on an earlier one while waiting for room.
The keeper service still needs its copy after `down` for the next login.

### A change note is asked for only when a factory that compiled may stop compiling

A note for every difference would be written without thought, so additions need none.
A new enum variant does, since a factory may match them all.
A type wf hands out unexported counts too, but may move or gain members.
Types are told apart by origin: several share a last name, and `?` needs a conversion from exactly one.
The comparison is with the merge base, because a listing regenerated in the same change would hide a break.
A note names each broken item, or it would excuse a second.
No gate sees a rule changed behind the same signature: its author adds a note unasked.
The number ends the version line: builds in use read what precedes it.

### Installing an older wf build does not take a migration back

The older wf build refuses the store a newer one migrated, so only `up --back` returns to it, with the store kept at the move.
Without a migration the older one can be installed: its processes see the version they understand.
The first wf build with the store's gate has none in the processes it replaces, so that once the lanes are stopped by hand before the install.
An old process's log lines after the log's own schema moved are dropped, as any failed log write is.

### `up` copies the store while it holds the store's write lock

A copy made before the lock misses what the old lanes write next, and one made after the migration is no use to the old wf build.
Under the lock a failed copy also leaves the run as it was.
A migration then shuts the old processes out.
Without one nothing would, so `up` stops the keeper, lanes and landers before it lets go of the lock.
It leaves the stack lander, whose gate would be thrown away, so what that writes until its gate ends is missing from the copy.
An old wf build whose own copy is gone or damaged does not hold `up` back, since the run could then never move: `up` says it kept nothing.

### A failed `up` keeps its copy of the store once the new keeper may be installed

An `up` that fails before it installs the new keeper drops the copy it made, since the run stays where it was.
From the install on it keeps the copy, because systemd may start the new keeper even when it answered with an error.

### `up --back` shuts the store by negating its schema version

Every process compares the version before each read and write, so one committed write locks out both wf builds at once, those already running included.
A lock file would bind only processes that look for it, and the build being left may be the broken one.
The number is still there, so opening the store again loses nothing.
From then until the prepared store is renamed into place nothing can be claimed or landed, which is what makes a cut-off move safe to finish.

### `up --back` carries what the newer store recorded, but believes git and GitHub

Starting from the kept store alone would lose units filed, questions answered and owner's decisions since the move, and would claim landed units again.
Reversing each migration would need code nobody tests until it matters.
So rows that differ are copied into the columns the older schema has, and the replaced store is set aside whole.
The build being left may be the faulty one, so its word that a unit landed counts only when the branch holds the commit or GitHub merged the pull request.
A changed unit starts a new attempt, uncounted, because the older build may not replay a newer journal.

### A store migration is numbered by its place in one list

Two units once took the same schema version, because each wrote the next number in its own SQL.
A new migration holds no number, so when two branches each add one, whichever lands second keeps both entries and changes nothing in its own.
Its version is final only once it lands.
A store migrated by a wf build from an unlanded branch may therefore count another migration under the same number, and the landed build would skip one of them.
Never run such a build on a store that is to be kept.

### Opening the store never migrates it under a run on another wf build

A session trying its own branch's build once could end the run, and if that branch had not landed, no build on the default branch could open the store again.
So the refusal is what `Store::open` does, and a factory's own code that opens the store gets it too.
`up` asks for the other way by name, and only after it has checked its arguments, because an `up` that migrated and then failed would strand the run as well.
A run that names no wf build counts as another's: only an older build could have opened it on an older store.

### wf's messages call the binary a wf build, and a kept build is the only build they name

Since steps named the binary that began them and lanes began keeping builds, "build" meant both in what wf says to a person: "another build" could be the binary or a kept output.
Chosen by the owner: the kept build keeps the plain word, because a factory's author declares and names it, and the binary is always "wf build" in status, `up`, the keeper's reasons, tool answers, hand-backs and errors.
A message about a kept build names it, "the build out", so neither reading is left to guess.
Identifiers, columns and log event names keep `build` for both.

### A session's time leaves out its checks, by what the store recorded

A longer limit would only move the point where a busy machine's checks cost a session its finished work, and would let a stuck session run longer.
The lane works the time out from the runs and calls in the store, so a lane started again finds the same number.
The tools server can die during a call, so a call is recorded with the time it gives up at, moved to when it answers: a dead server frees at most one call's wait.
The whole session's bound is three times its limit and longest check together, here 6 hours: enough for a few full checks that wait their turn.
It is no setting, since a factory sets both numbers.

### A running executable's digest is kept for the user, and never for one changed that second

Reading a debug build whole took most of what a short command cost.
The digest is kept in the user's cache folder and not in a state directory, because the checks start one executable on many new states.
The change time is what tells apart two contents of one file, as a program can put a modification time back but not a change time.
Some filesystems count it in whole seconds, so an executable changed in the second it is read is read again at the next start.
A copy that is verified is always read whole: its content is what is in question.

### A session begun by another build keeps the input it began with

`up` onto a build that only changed a prompt handed back every session in flight, losing an hour of work each.
The replay promises a program what its steps returned, and a session's result is what it said under the ask it started with, as its tools already read it from the journal.
So a session another build began, whose job started or result is written, and whose journaled ask this build reads back exactly and differs only in its words, replays or resumes under that ask; the new words apply from the next step.
Any other difference, or any other step, is still handed back.

### `up` replays what is in flight before it moves the lanes, and stops on a hand-back

Whether a unit in flight is handed back depends on what the new build's program asks at each step, so only running it can tell, and a second copy of the rule would drift.
So `up` runs each claimed or waiting unit's program through the steps a lane replays, on a copy of the state, with an OS that starts nothing, and stops at the first step that would do work; code between steps that would change a tree, the cache or the branch ends it there.
An owner's session keeps its own build, so its units are left out.
A hand-back loses a session's work, so `up` moves nothing while one would happen unless told `--hand-back`.

### `up --when-quiet` takes a length, and a unit waiting for the owner blocks it

Chosen by the overseer on 2026-12-22, acting for the owner, who has not ruled on it.
Lanes may never all be quiet at once, so the wait needs a limit, and naming it each time leaves wf no limit to pick.
A unit that waits for the owner's answer may outlast any limit, but moving past it would lose its session's work without `--hand-back`, so it is waited for and named.
An `up` typed after `down` takes the down back, but one typed before a stop and still waiting was never meant to, so a run that stops during the wait stays stopped.

### Claims are held by a lock in the state directory, not a row in the store

The `up` that waits is the new wf build and the lanes are the old one.
A row would need the new build to open the store, whose migration ends the old lanes.
A lock on a file is seen by both, and the kernel frees it when `up` dies, so nobody has to undo a hold.
The file beside it carries a latest time, for an `up` that hangs.
A queued unit that one in flight waits for is still claimed, since the wait could never end otherwise.
The hold outlasts the move until the old lanes are gone: one that claimed in between would begin work the new build may hand back.

### A landing that a move puts back is listed, and blocks only when it loses work or gets stuck

`up` replays a landing through the factory's lander, as it does a unit's program.
Put back, the landing runs its checks again, which costs time but no work of a session or review, so waiting for it would hold the lanes for little.
A factory's own lander may run a session or a review, and then the move would lose that work as a hand-back does.
A landing that diverges is put back counted, and at its last put-back it goes stuck and needs the owner, so that one blocks too.

### `up` refuses to change an open run's settings unless told which

Settings come from the shell that runs `up`, so one that lacks them would change the run without anyone meaning to, and units in flight would diverge.
Keeping the old value in silence would hide a change someone did mean.
So `up` refuses and names each, and `--change-setting` takes names, so agreeing to one change agrees to no other.
A variable the run never had cannot be lost by the wrong shell, so it needs no name; it is still previewed, because it can make a unit diverge too.

### The keeper tries a seat it left down again, after a growing pause

Chosen by the owner on 2026-12-21.
A seat that dies fast twice is left down so a broken build does not spin.
But a fault from outside, such as a full disk or a stale lock, looks the same, and with nobody there every lane stayed down after it had passed.
Trying again only for causes outside the factory would need a list that is never complete.
A pause that doubles up to two hours bounds the spinning instead, at about a dozen tries a day, and there is no last try because the cause may outlast any count.
A binary the keeper cannot read is not tried: only an install mends that.

### Nobody moves a long run onto a newer wf build while the owner is away

Chosen by the owner on 2026-12-21.
A factory that lands fixes to its own harness does not run them until `up` moves the run, and that move is the risky part: `up` from a new build can hand back every unit in flight, and going back with `up --back` stops every session begun since.
With nobody watching, a week of inactive fixes costs less than a run that moved itself onto a build that breaks it.
So the run keeps its build and the owner moves it on return.
Reopen once `up --when-quiet` is settled and a soak has shown that a bad build is survived.

## GitHub issues and pull requests

### A GitHub issue is claimed by creating its branch, and the draft pull request is the sign

Designed with the owner, after two machines worked one issue.
The store's claim fences one machine's lanes only; GitHub has no lock, but it refuses the second of two pushes that create one branch.
One call, `Issues::take_first`, looks for an open pull request that closes the issue (a lane skips it, an owner's session is refused with the pull request and its age), claims the unit with its fence row in one transaction, pushes the unit's branch create-only, and opens a draft pull request with `Closes OWNER/REPO#N`.
A hand-run session reads that draft and opens one too, so each side sees the other.
Lanes and sessions both go through the call, since the harness keeps the promise, not each program.

### A unit for an issue is named by its key, however it was added

In a two-machine run, every issue a blocker graph imported got two drafts: its units were named by the store, so the create-only push never refused either machine, and the draft came 10–13 s after the claim.
So the import names a unit by its key, as a plain take does.
A generic key keeps the store's name, since only an outside key promises one branch across machines.
An older queued unit never claimed has no live branch or saved work, so the next import renames it; a unit once claimed keeps its name, since its trees and saved work are on that branch, and the store refuses the rename.

### Text on GitHub reaches a session only from the accounts the factory names

Anyone can comment on a public repo, and a session acts on what it reads.
`Gh::words_from` is the one value every route reads.
The library's default is everyone: a factory that lands through other people's reviews would otherwise ignore them without a word.
This factory names the signed-in account alone.
wf compares the account GitHub reports as writer and as last editor, never an association or a display name.
Reading nobody drops the discussion but keeps the signed-in account's own issues and wf's failure comments, which are the task and the gate's output.
A label cannot make another account's issue safe, since its author can edit it afterwards, so it is held back until the owner copies it.

### The factory marks what it writes, and the mark outranks the account

The factory posts under the owner's login, so neither the login nor the association tells a worker's suggestion from the owner's request.
A gathered text is the factory's if it carries the factory's mark, and only then the owner's by association.
Anyone can copy the mark, but that only gives up a claim to be the owner.
The mark counts on a line of its own, so an owner who quotes it in a sentence keeps their voice.

### A choice reserved for the owner is found by words, and never called settled

Readers in a pilot always knew a choice was the owner's when asked, yet 10 of 18 asked only to plan made one.
So code points at each such choice by a fixed table of phrases and quotes it, so a reader can dismiss it.
An owner answers in the same words ("Owner's decision: hello"), so their comment after the first reservation is cited as speaking and reserves nothing.
Whether a comment answers takes judgement, so the review says unknown.
Given up: a new choice reserved in such a comment is only cited, and the record does not say when a text was edited, so an owner's comment from before an edit that added the choice counts as after it.

### The gathered record opens with the reserved decisions

A reader who weighs by length can build a long proposal that a short later comment by the owner overruled.
So the record opens with each reserved choice and the owner's later words, whole.
It is derived when the record is written, so a trial's frozen record gets it too and it cannot disagree with the text below.
A comment between two of the owner's counts as an earlier proposal, since the first may only be a question.
The body is listed there too, for its options on that choice and not for the rest of what it asks.

### A picture is fetched only from GitHub's own hosts, and matched by its upload's id

Fetching any address in an issue would let its author make the machine call it.
So wf takes an address only from GitHub's rendered text, only on the two hosts GitHub serves uploads from, and follows no redirect.
The id in the trusted text and in that address must agree, so an edit made in between adds no picture.
The address opens a private picture for some minutes, so it stays out of the journal, the log and the process list.
A picture that cannot be had is left out and the session told so, because the text may be enough.
The bytes are kept beside the store, which is copied whole before each move to another build.

### Two gatherings are compared by their texts

A comment's creation time misses an edit, and GitHub's edited flag stays set from an edit made before the first gathering.
So a comment is matched by its link and its text compared.
One missing from the later record may have been deleted, or left out because another account edited it.
The record only counts what it leaves out, so when it left anything out, the comparison says it could be either.

### A proposal is checked against every issue, closed ones too

Closing a proposal is the owner's no, so a search of open issues alone would ask again every day.
The source key settles whether two proposals are the same one; the title only catches what someone else already filed.
Titles count as close at four fifths of their distinct words shared, because titles written from one template must stay apart.
Two frictions of one kind differ in less, so titles that each hold their own source key are told apart by it.
The checks read one full listing: GitHub's search index lags behind a new issue.
The line with the source key also marks the text as the factory's, since it is posted under the owner's login.

### The next friction is proposed once the first has been, and a reached cap is no failure

A friction the owner declined can stay the most widespread for good.
Were only that one looked at, one closed issue would end every later proposal.
So the daily function passes over a friction that an experiment targets or an issue already covers.
The cap may be reached by a proposal filed by hand, and with proposing off nothing is wrong either, so each is said and logged, not raised as a fault.
The issue is the friction's own draft because that text shows only what may be made public, apart from the titles of units, which nobody reads over before it is filed.

### The owner's request is filed in their own words, last in the body

Issues drafted in a session hold the session's reading of what the owner said, and once a request is cut into issues nothing else holds the original.
So the command changes nothing in it and refuses only an empty one.
The title and the reason are given apart, because a command that worked them out would paraphrase.
The reason comes first, where a goal's reason is read, and the command reads it back before it files anything.
The words come last, so a code fence left open in them swallows nothing.
The issue gets no label: writing down what was asked for does not admit work.

### A piece of a split is found again by its mark, in a full listing

A run can stop after GitHub made an issue and before the answer arrived, so what a run remembers cannot say what is filed.
The mark on the issue can: it names the piece's key and the split issue's number.
It leaves out the repository's name, which a rename changes.
A title is the owner's to edit, a piece may not be a sub-issue yet when a run stops, and GitHub's search index lags, so none of these decides it.
Anyone can copy a mark, so only an issue whose words the factory reads counts as a piece.
A closed piece is reused too, since closing it is the owner's no.

### A defect is known by its command and first line of output, less what changes by itself

Two sessions word one defect differently, so a title cannot tell that they met the same one.
The command that reproduces it and the first line it printed can, once temporary roots, work trees, counts and plurals are taken out.
What follows a temporary root stays, because the file's name may be all that tells two defects apart.
A number in the command stays too, since it can make another command.
A wrong match hides a defect inside another's issue, while a missed one only files it twice, so whatever is in doubt is kept.
Given up: two exit statuses count as one.

### A defect met again is a comment on any open issue that carries its fingerprint

The owner may retitle a proposal, and approving it may take the `proposed` label off.
Work on it can still be under way when the next session meets the defect, so the label does not decide: an open issue with the fingerprint in its mark, written by an account the factory reads, does.
A closed one does not count, since a defect seen after its issue was closed is news.
The lookup and the filing are done under one lock in the state directory, or two sessions that report at once would each find nothing.
Two machines share no lock and can still file one defect twice.

### A defect report is refused, not waited for, while GitHub limits calls

A report waits its turn under a lock, so one that sat out the limit would hold up every lane that reports, and its own session's other tools, for something that is no part of the assignment.

### A declared split is acted on when its session says done or cannot

A session that says it cannot do the issue has still said how to cut it, so its split is filed.
One that needs an answer or hands the issue back has not finished with it, so its split is not.
After an answer, a new session starts in the same tree knowing nothing of the split, so a split counts only when the session that declared it finishes.
One continued after a job is the same session.
The record lies where a session can write, so the program validates it again.
Filing is journaled as a gathered input, not an observation, because an observation would keep GitHub's rate limit as the unit's failure.

### Only a debug build can rehearse splitting or defect reports

Whether a session may split an approved issue is the owner's decision (#636), so a constant holds it off.
The offline rehearsal runs the built factory and needs it on.
`WFACTORY_REHEARSE_SPLITTING=on` does that in a debug build only.
The factory in use is a release build and obeys the constant alone.
Defect reports (#642) are held off and rehearsed the same way, with `WFACTORY_REHEARSE_DEFECT_REPORTS=on`.

### A reading is graded against everything its reader was given

A trial graded readings against the issue's text alone, and marked readers wrong for knowing the ground rules and the state of a blocker.
A choice in a body the factory wrote is still the owner's to make, and a later comment can replace an earlier one.
So a grader's reference holds everything in the assignment but GitHub's internal ids, with whose words each text is and when each comment was written, plus the rules and the task, each labelled with its source and quoted so that issue text cannot pass for a label.
A reader answers in JSON, because code can then name a missing part, where a grader would have to guess whether prose left it out.

### A reader that changed the work tree is not read, and the next one starts from a restored tree

Readers of one issue share a work tree, and wf commits what a session leaves in it.
An answer written to a file, even one git ignores, would reach the next reader, and their agreement would then say nothing about the issue.
So a change to any file counts, the gathered issue included, and the tree is put back before the next reader starts.
The changed reading is kept as invalid instead of asked for again, because a reader that did more than read is a result too, and the owner approved a number of sessions.
No reader is told that there are others.

### A grader sees one reading and must quote it

A grader that knew the reader, or had seen another reading, could grade by comparison, and the counts would no longer say how each reading stands to the reference.
So each valid reading gets a session of its own, in an order drawn by hashing the unit and the reader, which any build repeats.
The order and the texts are journaled once, so a replay needs neither the draw nor the files.
Code cannot check a verdict, but it can check that the quoted words are in the part they are quoted from, and a grader that misquotes may have graded something else.
Its grade is kept as invalid and shown apart, never counted.

### A trial's git is limited by its environment, not its repository's settings

A worker in a trial can clone or start another repository, where settings of the first do not hold.
A limit in the environment reaches every git its lane and its jobs start, so wf passes git's own list of allowed transports through to jobs when a factory runs under one.
It holds against a mistake, not against a worker that sets out to get around it: the sign-in it needs for its model stays in its home directory, and the network stays open.

### Lanes share the search for issues and check each claim afresh

Eight idle lanes could spend nineteen searches a minute asking the same question.
Keeping one answer for a minute can delay a new issue, so a session asking for a particular issue skips it.
A listing only suggests work.
The lane still checks the issue before and after claiming it.
Each search has its own lock because a refusal during a search needs the machine's GitHub lock.
A draft's state takes one REST call from a separate budget.
The full probe keeps its GraphQL call because checks, reviews and comments would take several REST calls.
One page holds a hundred issues, so a lane also reads prioritized ones past it, or raising them would do nothing.

### A lane reads past the first hundred issues only when they give it nothing

A hundred blocked issues once left lanes idle beside newer free ones.
Asking for a thousand at once would make every take pay for a rare case, so the next page waits until the last gave nothing to take.
Each page starts at the second its predecessor ended in, not at an offset, because issues close between two calls and a search stops at a thousand results.
A failed page fails the whole look, since a partial list would read as an empty queue.
Lanes share each page under its place in the listing, so a moved edge replaces a file and leaves none behind.
The limit on pages bounds what an idle machine asks each minute.

### Lanes share the wait for an issue held elsewhere

The factory asks a lane for one unit at a time so it can run scheduled work and change the lane's assignment between polls.
A wait kept inside one poll was forgotten at the next.
The lane can skip its whole take only while its assignment and queue stay the same.
The wait for one issue can outlive the lane, so lanes share its deadline under a lock per issue.
Only evidence of another holder buys a wait.
A failed look leaves the issue for a fresh check once any GitHub rate limit clears.

### A draft wf could not close keeps its own record

Waiting for GitHub would hold up the lander or the owner's drop.
Forgetting the draft would leave every other machine passing over the issue.
The fence alone cannot say which draft to close later.
Setting a unit aside clears its pull request, and a lost claim can leave a dropped unit pointing at a pull request that belongs to someone else.
So only a failed close leaves work for tidy, with the original claim and pull request.
An unparked unit waits for that work so it cannot adopt a draft another lane is closing.

### A pull request's conflict is merged, not rebased

The branch is shared with the owner, who may push to it.
A rebase needs a force push that can drop their commit; merging the branch it lands on keeps every push a fast-forward, as a landing's is, and a squash merge flattens the history anyway.
A merge that conflicts is left in the tree with its markers for a session to resolve.

The markers show the other side's lines but not their purpose, and a wrong guess removes landed work.
So the session is told which commits there changed each file.
The list is bounded over all files too, because a worker takes its prompt as one argument and Linux limits an argument's length.

### A fix is reviewed before it is pushed, and a refused one stays in the tree

The owner chose a review of every fix.
After the push would be too late: GitHub's checks could pass there and what the reviewer refused would land.
A commit status posted before the review would call a refused commit passed, so such a check has a place of its own after it.
The next session corrects the refused fix instead of starting from the pushed head, since the findings are about that fix and a conflict would otherwise be resolved again.
The cost: the refused commit stays in the branch's history, as a refused first candidate does.
The reviewer is chosen once per landing, so a fix's review can wait for a held plan.

### A later review starts from git's own merge of the reviewed commit

A diff between the two reviewed commits shows everything the base branch brought in.
`git show --remerge-diff` avoids that but covers one merge commit: a fix committed after it, or commits someone else pushed that merged cleanly, would go unseen.
So git merges the reviewed commit with the base again, conflict markers and all, and the diff runs from that tree to the new commit.
The one diff holds every fix and resolution since, and nothing the base did alone.
A resolution that keeps what git left, such as a file the base deleted, has no lines in it, so git's conflict notices are shown too.

### Finished pull requests land as one stack

A unit that merges its own pull request must be gated again after every other landing, so ten finished ones cost up to fifty-five gates.
One stack costs one.
Halving finds a bad one, also when it fails only beside another.
The lander keeps no record: GitHub and git say what is finished and what landed.
Only a gated commit is pushed, never by force, so a second or restarted lander does no harm.

A failure goes back as a comment and a commit status, because the unit may live on another machine.
The status names the comment, so only someone who can write to the repository can wake a session.
Nothing goes back while the branch fails by itself.

### A stack is pushed only over the tip it was built on

A plain push refuses a branch that moved forward but takes one that moved back, so a commit the owner took off the branch during a gate came back with the stack.
So the push names the tip it expects, and a move either way costs that gate.

This covers only a move during the gate.
A pull request whose own history holds the dropped commit is stopped by the rule below.

### A commit taken off the branch is stopped, not removed

Chosen by the owner.
Leaving dropped commits out by itself took 1,300 lines and kept losing work.
The owner moves a branch back rarely and on purpose, so wf stops and says what to run.
A stack lander may never have fetched the dropped tip, so it asks GitHub's record of force pushes; a base carried in the pull request would miss a commit merged in later.
The owner's leave is a ref on the remote, which every machine can read.
Its name holds the branch and the tip, so it covers nothing dropped later.
A claim is known by who took it as well, because removing the commits below a claim rewrites it.

### The stack lander asks twice before it believes a lone failure

About one gate in fourteen of a live run failed on a flaky test.
A lone pull request that flakes would spend a fix session on good work, or never land the change that mends a broken branch, so its first failure is not believed.
The second gate costs one gate for each that is really broken.
On a broken branch it waits for the next round, since one that mends the branch may land first.
A failure of the branch by itself holds for one round only: kept longer, one flake would stop a running lander.
While the branch is really broken and finished work waits, that costs one gate a round.

### The stack lander takes a unit's pass on the same files

With nothing landed since, a merge gives exactly the files its unit's check passed on: 5 of 20 stack gates in one day checked such files again.
wf cannot tell a flag that changes nothing from one that does, so the factory says which check is the same.
A recorded reuse of a pass is no run of its own, or it would hide a failure between the two.
Such a landing does not show that the check can run on this machine now.
Here `--locked` sits in the `xtask` alias: without it a unit's check mends a stale lock file and passes.
The cost: after changing a dependency, have cargo write the lock file before `cargo xtask` runs.

### A stack without a verdict is split only once the branch gets one

A check that could not run says nothing about any change, so its halves would find out nothing and load a machine already in trouble.
Most such trouble passes, so the stack is tried once more before the branch is asked.
Only a run of the branch made now tells a sick machine from a change too heavy for it.
Any such run in the round counts, even one made because another change failed: a broken branch has one every round, and a stack that holds its mend would else stay whole for ever.
Once the machine is the cause, each try asks the branch alone, since one check then says as much as two.

### A stack lander ends itself, and nothing locks out a second machine

A keeper that stopped the stack lander for a new build could not see whether a gate had just passed and its push was still to come, and would throw that gate away.
So the lander asks its run between gates and ends itself.

One machine holds one stack lander by a file lock.
Across machines there is no lock: a lease needs clocks, and a dead holder would block all landing.
Two landers waste gates but cannot land ungated work, since each pushes only what its own gate passed and the slower push is refused.

### Finished work is late by its age, not by a silence in landings

On a live run the pile of finished pull requests grew for hours while no gap between landings reached 45 minutes, so a rule on silence would never have fired.
Age from the first pass of the gate also catches a stack lander that never started, died or is stuck, without wf knowing one exists.
A recheck or a fix does not restart it, because a pull request sent round and round is the case to see.
It is measured to when GitHub was last asked, since a lander can land work while no lane is free to ask.
A failed ask counts: while GitHub cannot be asked little lands either, and stuck work must not drop out of sight.

### A stop in landing is recorded by the keeper of a run that cannot land

When the machine with the stack lander sleeps, nothing on it can say so, and the others see only that landings stop.
Late work does not show that, since one pull request can be late while others land.
The keeper records the stall because it must wake a reader once: a probe keeps only its latest answer, so a stall worked out when news is read could be confirmed after the reader's cursor had passed it.
Here a failed ask does not count, or a machine that lost its own network would blame another.
Neither does an answer too old to rule out a landing.

### A factory's resolver is not taken at its word

A conflict goes to a session only for the files the factory's resolvers did not settle first.
A resolver is a function because a factory is Rust already and can run a command from it.
wf takes from a resolver only what it staged for the files it was handed, without markers: its word alone could push a half-made merge.

### The stack lander settles a conflict the way a lane would

The gates after a night's resolver-settled conflicts all passed and cost hours, and the stack's own gate judges the same merge.
A resolver is written for a lane, where the pull request is checked out and the base branch comes in.
The lander merges the other way round, so it repeats the merge as a lane does, keeps only the files that gives, and commits them with the stack first.
A resolver that fails leaves its pull request to a lane rather than ending the round.
One GitHub already calls conflicting stays with its lane, which may be pushing to it.

### A stack says which heads it checks in refs that run out

GitHub can start to call a pull request conflicting after the stack lander settled it, and a lane that then pushed a merge threw a passed check away.
A commit status costs an API call for each pull request, and one a dead lander left pending would hide a failed check.
One push names every head of the stack.
The refs run out because nobody can take back what a dead machine said.
A wrong clock costs only a check or a delay.
A unit looks again as it resumes, since a lane may take it long after it was told.
Given up: a repair already under way when a check begins still pushes.

### An entry in a list is known by its name, not by its place

Git compares lines, so it reads a dependency moved past its neighbours as edits to them, and two entries added at one place as a conflict.
A decision is therefore known by its heading, a dependency by its name in its table, a machine by its module, and each is merged whole.
What a name cannot tell goes to a session.
A decision both sides removed while one added another may be one decision retitled.
A dependency that ends up in more tables than either side had may have been meant for one of them.
Two edits to one entry may contradict each other where their lines do not.

### A gh call GitHub refuses for its rate limit waits, and the machine waits with it

GitHub refused calls with most of the hourly budget left.
Each refusal ended an attempt, and units went stuck, one with its pull request merged.
A refusal says nothing about the work, so every gh call wf makes goes through one function that knows a refusal by its words and records it in a file the machine's factories share.
No call is made until the wait ends: a minute, doubling to 8, or a spent hourly limit's reset.
A take, a probe and a draft's closing skip theirs.
A unit's program waits in place up to 15 minutes, and an attempt the limit still ended is not counted.
The cost: a limit that never clears shows only in status.

### An outage of GitHub stops claims, not calls

GitHub can answer listings while it fails every push, so a lane that never waited spent the queue.
Only an attempt that began after the wait and got through ends it.
Work in flight goes on: it may need only what answers.
An attempt can outlast a wait, so failures count in a row by when their attempts began.
Ten minutes without an attempt end it too, or an idle factory would report one forever.
A dropped connection looks slow, so a call past its time limit counts too, unless it watches a run.
A remote's hook may print anything, so only git's own reason is read.
A local `pre-push` hook's words look like git's and can pass for one.

### A provider that cannot serve pauses its lanes

Chosen by the owner over requeueing the units: at seconds a session, a short outage could use up every attempt in the queue.
The failure is known by how the worker's own final error begins, from a closed list, because a command's output can hold the same words.
A failure missing from it costs an attempt, cheaper than pausing every lane.
Codex without a network never fails, so five minutes of only its reconnect events count too.
It tries about once a minute, so a two-minute gap means it got through.
Only a session launched after the last failure's wait doubles the next, so lanes that fail together count once.
An older one repeats the same wait.

### A worker's missing program pauses this factory's lanes, not the machine's

A program updated during a run is gone for seconds, and each launch in that time used to cost an attempt.
It is now a worker that could not be served, with the same growing wait.
The record is in the factory's state directory, by program, because another factory's PATH may still have it.
Only a session's or review's own program counts.
A check that cannot start is a fault in the factory or the work, and waiting would hide it.
systemd's exit 203 with no output counts too: a file still being written can be found and yet not executed.
A worker that exits so itself cannot be told apart.

### A refused sign-in is an outage that names itself

A sign-in that had ended made 60 units stuck in 82 seconds.
The same refusal can also pass by itself, as a proxy's 403 did after half an hour, so the lanes keep trying instead of waiting for the owner.
It is known only by the CLI's `error` field together with a failed result, since a command can print the same words.
Other failures leave it standing, because a lost network says nothing about the sign-in.
`up` only warns of a sign-in that will end, because the owner may renew it during the run.
It asks the CLI for the date, so wf never reads a credential.

### A refused gh job hands the attempt back

A step that runs gh as a job can post a comment.
Repeating it inside the step would give one journal entry two jobs, so a refusal hands the attempt back and the next attempt waits before it starts the job.
A gather can return any error the factory can print.
To keep that freedom, wf keeps the refusals its own calls returned on that thread during the gather and passes one up only if the error includes it.
A file about rate limits can still fail to read for a real reason.

### A change to what judges the work is told, not refused

The gate runs in the candidate's own tree, so work can pass a gate it weakened.
The files that hold the gate change for good reasons too often to refuse.
So the reviewer and the pull request are told and decide.
The list starts where the branch meets the one it lands on: an attempt commits each round, and a comparison with the last commit would lose what an earlier round changed.
The list is journaled as a value and then gathered as a file, because the pull request shows every round and the file holds only the last.
The cost: a fix made after the pull request opened is not on the list, which names the commit it covers.

### A lost test is named, not counted

The cheapest way through a gate is to delete the test that fails.
The list of judge edits names each one, because a count per file hides a test swapped for an easier one.
It reads both revisions' sources and builds neither, so a test that stopped running because its file is no longer compiled, or that a macro wrote, is not on it.
A test whose name turns up as new elsewhere reads as moved even when its body changed: the list gives both places, and the reviewer compares them.

### Test proofs are asked for by label, and only the one on new tests sends work back

On every issue the two proofs would cost about three more runs of the workspace's tests per candidate, so an issue asks for them with `wf-prove`.
An old test that fails may cover behaviour the issue asked to change, which the reviewer can tell and the harness cannot.
A proof that could not tell says nothing about the work, so it neither stops nor returns it.
Each table reaches the record through a file the proof writes once the tests have ended: the tests' output surrounds it in the job's, whose end is kept only for a failure.
A proof that ends without its table gets no verdict, since a factory that fails to start also exits 1.

### A fix a reviewer asked for is measured from the commit they read, and only told

Counted from where the unit's changes began, the first round's tests would pass for proof of the fix.
The answer goes in the round whose review asked, because that is where a reader sees what was found.
It sends nothing back, since some findings cannot be tested.
It is measured only on a candidate that goes on to review, so one sent back sooner costs no run.
When the branch was merged in since the review, another change's test could be counted for the fix, so the answer is no verdict.

### The overseer sits outside the factories it watches

A run can need attention precisely because no lane is making progress.
Putting supervision in a lane would leave it waiting on the same capacity, and a decision about a shared machine can depend on several factories.
The owner can delegate recovery without delegating a larger scope of work.
Being away changes when to hear about a decision.
It gives no reason to widen those permissions.

### The chat thread is the overseer, and the background watch is retired

Chosen by the owner on 2026-12-19.
The bridge used to start a hidden watch, a model loop the thread only steered.
Threads that took over never knew their job or how to wake, and the watch's messages never reached the owner.
So the thread the owner talks to is the overseer: it gets `docs/overseer.md` as its job and a wait command that wakes it.
The watch's crate is removed, since each behaviour has a home.
Lanes idle beside takeable work are a standing fault in `status`, with one wake each.
Whether a requeue worked is in `news`.
What was tried is shown on the stuck unit, so nothing need be tried twice.
The journal is now `report decisions`.

### What an owner who is away must see gets a thread of its own

An overseer's own thread never finishes, so T3 Code never announces it, and a dialog there holds back every wake.
So each decision gets a thread the owner can find by its title.
Whether a phone hears of it is not wf's to promise: in the trial on 2026-12-23 both threads finished and the owner did not see both, and T3 Code turned out to have no link to its relay.
So the overseer checks, and says when nothing can arrive.
The daily report is a scheduled task because a dead overseer cannot report its own death.
It leaves out superseded waits, since a replaced thread's leftover wait would make a dead overseer look alive.

### The overseer is the last to attend, not the last to wait

A replaced overseer's thread often still has a wait to run.
If the latest waiter counted, that wait would take the run back and leave two threads acting on it.
So only `attend` names an overseer, and a wait by anyone else ends at once, with its news unread, even when some is pending.
A run is called unattended only five minutes after a wait's end, because an overseer that woke needs time to act before it waits again.

### An overseer's thread has an hourly backstop

Each wait is started by the turn the one before it woke, so one failed turn ends the chain, and T3 Code does not retry it.
A schedule outside the chain starts it again.
It asks a lock that the wait's process holds, since the time a factory records for a wait is a forecast that outlives a killed one.
The lost turn's news is told again from the record of wakes, because the cursors moved on when the wait ended, before anyone acted on it.

### What only the owner may do is refused by its effect, and a grant lasts one run

A guide stops no overseer that reasons its way past it, so a drop, a later stop time and other work in the run are refused to anyone acting for the owner by another name.
An `up` is judged by the run it would leave, because a bare `up` after the stop time clears it, and an earlier `--until` takes nothing from the owner.
A grant ends with its run, since the owner gave it knowing that run's work.
The name comes from `--by`, so this holds an overseer that says who it is: it is a guard against drift, and no defence against one that leaves the name out.

### Units stuck for one machine-wide cause are one incident

A dropped network or a full disk makes every lane's unit stuck within minutes, and an overseer woken once per unit handles one fault six times.
Only causes the whole machine shares are grouped: units whose own work failed need a look each, however close together they fail.
The gap is measured from the escalation before, so a long outage stays one incident and the same fault hours later is a new one.
A requeued unit that gets stuck again is told again, because otherwise the overseer would take the requeue to have worked.

### A requeue has worked at the unit's first hand-off, not at its claim

A lane claims a requeued unit within seconds whether or not the fault has passed, so a claim says nothing about the repair.
A hand-off, finish or landing means an attempt got through.
One that gets stuck first did not, so parking and unparking it later does not make that requeue a success.

### A session's server may run an older build than the checkout

A client waits about 30 seconds for its MCP server, and building the factory after a merge takes longer, so most sessions got no tools.
A server a few commits behind can do nearly everything the current one can, and it says in its instructions that its code differs, so the session can judge.
The checkout's own release build comes first, however old, so that building it is always the way to current tools: cargo leaves the file time of an up-to-date build alone, so picking the newest file would pass it over.
A build older than the state's schema cannot open it, so the launcher tries each before it starts one.

### News up to a time reads the same queries over the store as it stood

`news --upto` lays views under the names of the tables, each with what was there at that time as far as the store can tell.
The queries of `news` then run unchanged.
Passing the time into each query instead would give two sets of conditions to keep alike, and a query added later would read the present unnoticed.
A need and a draft pull request that failed to close keep no time, and a probe keeps only its latest check.
The first two are read as they are now, less what cannot have been there yet, and an earlier check is lost, so the reading names what may be wrong.

### A wrong word is answered after the parse, and only if someone was seen to try it

The table of guesses is read once no command has answered to the word, so a factory's own `show` or `queue` runs as if the table were not there.
Hidden subcommands would have taken those names from every factory.
Each second name is one more thing to keep true, so a spelling gets in when session transcripts show it was tried, not because it might be.

### Attention is counted over accepted issues, those corrected first among them

Most corrections come after an issue lands.
If an issue corrected before the owner saw it again did not count as accepted, its correction would count nowhere and the cost would look lower than it was.
So an accepted issue is one whose goal the owner has seen since it landed, and whether it was corrected first is the other measure's question.

### A gate pass is paired with its review by the order of an attempt's steps

A failed gate may run again at the merge base under the same check name, and that run can pass.
Counting it would give the change a pass it never had.
A gate that fails only as the base does is recorded as failed, yet the work goes on to review.
Leaving it out would hide what its reviewer found.
The verdict alone tells neither apart, but the steps around it do.

### A landed issue whose run cannot be read is unknown, and its last landing speaks for it

A merge changes the branch, and the run keeps its own copy, so calling merged work active would tell the owner something works that the run does not have.
With no run open, or a copy that is gone, `goals list` could still say landed.
A reader would take that for not active, which nobody checked, so the issue is unknown and the landing stays in its evidence.
An issue that landed twice is judged by its last landing, since a run that holds only the first lacks what the second one put right.

### An open correction, not the view, puts a goal first in the report

A landing after a correction moves the owner's view back to not seen, since there is something new to look at.
Grouped by the view alone, a corrected goal would leave the first group at the moment it could show an answer.
So a goal stays there until the owner has seen it, which closes its corrections.

### The report names ids inside the text it quotes

The owner reads no tracker, so a bare id tells them nothing.
A stuck unit's reason and an issue's own title are written by others and often hold one.
Naming only what the report itself prints would leave those bare, so quoted text goes through the same names.
Inside a title that is itself quoted, an id becomes "another issue" or "another unit", since two titles that cite each other would never end.
What to try is the exception: it is mostly a command, and a title put inside a command would stop it from running.
A path of the machine still goes: better a command to mend than a path others can read.

### What to try comes from the attempt that landed

A unit's newest recording may describe work that was handed back and never merged, so the owner would run a command the landed change does not have.
An attempt that landed without a recording reads "nothing recorded", even when an earlier attempt left one.

### A report's cursor carries the time its issue list was read

GitHub's changes reach `goals report` only through the list the last refresh kept, which can be half an hour old.
Had the cursor carried the report's own time, an issue closed between that refresh and the report would be before the cursor by the time a newer list showed it, and no report would ever tell it.
The transitions and questions are read from the store itself, so their ids need no such care.

### An experiment changed when its record was written in this checkout

A goal can stand still while an experiment refutes the idea behind it, and `--since` would then count that goal as unchanged and hide the result.
A record holds no time of its own, and the time of its commit can lie before the cursor when the branch lands after it.
The file's own time says when this checkout got it.
A fresh checkout tells every experiment again, which is better than one never told.
A result does not move the owner's view of its goal, so the one line of a goal already seen names each experiment with its outcome.
Without that, `--since` would show the goal and not say why.

### Text the report quotes keeps one line and no path of the machine

The report is to be posted where others read it, and a stuck unit's reason often ends in a gate's output or a review.
No filter can tell which of those lines are safe, and the first usually says what went wrong.
Any absolute path goes, since a list of known directories misses the next machine's.
The words for a path outside the checkout are in square brackets because GitHub drops what looks like an HTML tag.
The bound of 500 characters leaves most goals' first paragraph whole.
The owner's corrections follow the same rules where `goals list` and `goals report` print them, and sessions still read them whole.

### The report prints a command for each option, not one for the question

One command for a question has to name some option, and an owner who pastes it takes that option without having chosen it.
So each option carries its own, ready to paste.
A question without options has nothing to choose, so its command leaves the note empty, which `tracker answer` refuses: a placeholder pasted as it stands would settle the question with the placeholder.

### A filed unit's tokens count for one goal, though its questions may show under two

A question shown under the goal of the unit's own issue and under the goal of the unit that filed it helps whoever reads either.
Tokens counted under both would make the goals add up to more than was spent.
So a filed unit's sessions go to the goal of its own issue, and to its filer's only when it has none.

### The digest prints one command for a question, and passes its bound before it drops one

A command for each option would fill the digest with commands.
One command has to leave the choice open, so it says OPTION, which `tracker answer` refuses because an option's key is lowercase.
A question left out of the digest might wait for days unseen, while a digest that is too long is only slower to read, so the bound gives way.
A goal's own tracking issue is open until all of the goal is done.
As the first uncertain point it would say nothing about most goals, so the digest names it only when the report has no other.

### A run's summary is written before it closes, and one that is missing is never replaced by an older one

Whether a landing is active is asked of the open run's copy, and once the run has closed nothing can say.
The questions and stuck units also change as the owner acts on them.
So the summary is a file written at the end, and never worked out later from the store.
When the last run left none, showing the one before it would tell the owner about the wrong night, so the command names the run that has none.
An `up` that takes the run back at the last moment leaves a file for a run that goes on: the command passes over it, and the run's real end writes it again.

### The status page takes markup and text through two functions, and tells the browser to load nothing

A title can come from an issue somebody else wrote, and the page opens in the owner's browser.
Escaping at each place a title is shown fails at the one place that forgets.
So the function for markup takes only `&'static str`, and everything read from the store has one way in, which escapes it.
The page's content policy is a second guard: markup that got through all the same could still run or load nothing.

### A page of titles leaves out a question's options and a stuck unit's cause

`--titles-only` is for a page that goes where others can read it.
An option says what would change, and a program names its causes, so both can tell what the title does not.
The page keeps titles, ids, times, states and the names of lanes, steps, checks and faults.
