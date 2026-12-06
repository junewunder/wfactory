# Design notes

Why the tracker, the loop and the fleet are built the way they are. How to
use them is in [SKILL.md](../SKILL.md).

## The tracker

### Principles

1. **The owner sees titles, never IDs.** Everything the CLI prints puts the
   title first and the ID in parentheses. Text that refers to a unit uses
   `{unit:<id>}`, which the CLI expands, so an agent can't write a bare ID
   into anything the owner reads.
2. **Agents query; they don't read.** No session reads the whole tracker.
   `next` returns one unit with its context, and done units cost nothing.
3. **Status is computed where a check can see it.** Agents record only what
   no check can see: claims, blockers, questions, decisions, drops and
   judgement calls.
4. **One way to write.** The JSON is changed only by the CLI, which validates
   every write. `lint` catches a hand edit.
5. **A question is asked once.** Decisions are stored with their scope, and
   `ask` looks them up before it accepts a new question.

### Files

```
tracker/
  project.json        settings, resources, store, CI steps, schema version
  templates/<name>.json
  groups/<group>.json a group and its units (recorded fields only)
  questions.json      open and answered questions
  decisions.json      every decision, the owner's and agents'
  leases.json         which machine holds which group's data
  log.jsonl           append-only events
.tracker/             gitignored: the computed cache, the viewer, the state clone
```

`project.json` and the templates are written by people and agents, not by a
command of their own. With an origin they're in no checkout (below), so
`tracker project` prints the settings and `project set <key> <value>` changes
one, refusing a change that would leave broken data; `tracker template <name>
--from <file>` writes a template. A setting is changed by key, never by
writing the whole file back: the tracker keeps a few values of its own there
(the hold on the lanes, where CI's `affected` hook has covered to), and a
whole file read a minute ago would put those back.

**One file per group,** not one per unit and not one in total. With 4,000
units, one file each would make `git status` and the viewer slow. A single
file would make every write conflict with every other. A group (one
module, one phase) is also the unit of ownership: a machine works one
group's data at a time.

The files are pretty-printed with a stable key order, so diffs read well.
Writes take a lock and go through a temporary file plus a rename. The data
carries a schema version, and the CLI refuses a tracker newer than it
understands rather than corrupting it.

### The state is a branch of origin of its own

With an origin, the state is origin's `tracker-state` branch: it holds
`tracker/` and nothing else, with a history unrelated to main's. No checkout
has a `tracker/` folder. The CLI keeps a blobless clone of that branch in
`.tracker/state`, fetches it before each command (at most every 20 seconds),
and commits and pushes every write at once. If the push is refused because
someone else pushed first, the write is thrown away and done again on the
new state. For a claim that means picking again, so two lanes racing for one
unit can't both get it, and two lanes racing for different units both do.

This is what lets a unit live on its own branch while its claim, notes,
questions and done reach every lane within seconds. Neither main nor a unit's
branch carries `tracker/` (the loop drops one a branch made before merging).
Without an origin, the checkout's `tracker/` is the state, a folder on main.

**Why not main.** The state was origin's main at first: one branch, one
clone, and a checkout of any commit showed the tracker as it was then. But
every write is a commit, and in two factories 62% and 71% of main's commits
were the tracker's. Main's history stopped being readable as the work, every
tool that walks it had to skip them ("main's newest commit outside
`tracker/`"), and a tracker push raced each landing for the same branch. On a
branch of its own the writes cost main nothing, and what's given up is the
tracker's past by checking out an old commit: the log (`just log`) and the
branch's own history have it by time instead. Git and origin stay the one
thing every lane already reaches, so there's still no server to run, and
origin still refuses the second of two racing pushes, which is the whole of
how claims are atomic.

The state's clone also fetches main's commits (not their files): CI records
which of main's commits it passed on, and asks which commit is in which.

**The move.** A factory starts without an origin, its `tracker/` on main.
`tracker state-branch` moves it once the factory has one: the state branch
gets `tracker/` as origin's main has it, and main gets one commit that takes
the folder out, both in one atomic push, so no write can be in one and
missing from the other. Until then every other command refuses and says so,
since the alternative (each checkout quietly writing its own copy) is the
split state the shared one exists to prevent. Main's old tracker commits stay
in its history; taking them out would rewrite every commit ID that CI's
records, the store's stamps and the lanes' clones hold.

Merges of tracker JSON (a factory without an origin whose clones are pulled
by hand; this machine's unpushed writes replayed on a newer state) go through
a merge driver (`tracker merge-json`): lists of things with an id merge by
id, objects merge key by key, and the same field changed two ways is a
conflict that names the field. `merge=union` breaks JSON, so it isn't used.

### Status

Status is derived each time. The first rule that matches wins:

| Status | Comes from |
|---|---|
| dropped | recorded |
| done | the probe passes, or a recorded done with evidence |
| broken again | the probe fails after having passed |
| waiting on you | a block on an open question or gate |
| waiting on a resource | the resource's `free` probe says busy |
| waiting on other work | its needs aren't done |
| interrupted | a claim whose session is gone |
| in progress | a live claim |
| in review | done, waiting for a second check |
| merging | done on a branch the loop hasn't merged yet; counts as not done for what needs it |
| ready | none of the above |

A claim is interrupted when its process is gone (same machine) or its
machine's heartbeat is over 30 minutes old (another machine). Probes
declare their `inputs`, and the cache keeps a fingerprint of them, so
`refresh` reruns only the probes whose inputs changed.

**A check waits for the fixes it covers.** A check unit (one that judges
other units' fixes in the built thing; which units are checks is the
project's `checks.units`) waits for the open fixes of its group that name
it, or that its detail names, as if it needed them (`checks.ts`). Its
status, `next` and the card all see them; nothing is written into its
needs, so a fix that lands or is dropped lets it go with no edit. The link
is the `{unit:…}` reference the tracker already asks for: a fix filed from
a check's look names the check it came from ("look in {unit:x-check}"), and
a note saying a check waits on a fix names it too. Shared tags or moves
would need a field nobody fills in, and a whole group's open fixes would
hold every look behind unrelated work. A fix that needs the check, even
through other units, is left out, so this makes no cycle. A covered fix that's
stuck holds the check too: the look would show its defect. Only a parked
one doesn't. A check's card
also lists the open fixes its group's other checks found, not waited for:
a look sees the whole built thing, and whether one shows in this look is the
session's call before the look.

**A check needs its reference.** Whether a check has what it needs to be
judged (the original's frames of the same move, a reference render) is the project's
knowledge, so it's a hook (`checks.ready`), run before `next` or `claim`
hands a check out. Not ready, the check waits on the unit the hook names,
filed by the hook's `file` line if it doesn't exist; naming none it could
use, the check is stuck with the hook's reason, for the overseer. The hook
runs outside the lock, and what it found is recorded only if the check is
still unclaimed (another lane's hook may have passed meanwhile). Exit 75
(it couldn't tell here) hands the check out as before. One `next` runs the
hook at most eight times; past that, checks it hasn't vetted are passed
over until the next `next`, never handed out unvetted. Lesson 32.

**Claiming a unit in review is checking it.** The claim keeps who worked it
and their evidence, so the checker can record it done, and a check that ends
without a verdict puts it back in review.

### Questions and decisions

A question has a title in plain words, context, at least two options that
each say what they change, a default, a `scope` (which future units the
answer applies to) and `blocks` (selectors such as `tag:multi-hit`, so units
created later are blocked too). Answering writes a decision, links it,
unblocks every matching unit, and logs who answered and through what.
Agents record their own judgement calls as decisions too. A reversal is a
new decision that `replaces` the old one, which is then shown as replaced.

### The viewer

`just view` opens one self-contained HTML file, rebuilt on every write, with
the data embedded so it opens without a server. It has no editing: answers
go through a command, so there's one write path. No separate channel for
answering away from the computer, either: questions go to wherever the
owner reads the overseer (the profile's "Reports").

## The loop and the fleet

**Not built, on purpose:** pull requests or a merger agent (the session that
wrote the code settles its own conflicts, and the loop merges); Git LFS;
network mounts for data; an overseer that works units.

**Lanes.** Every lane takes any unit its machine can do (but one started
for some units only: "Wide", below). A resource (an
editor, a device) is a lock a unit takes, and a lane whose unit's lock is
busy takes something else. Each lane works in its own plain clone, never a
worktree, because a lane switches branches, merges and commits without
touching anyone else's index. Its `work/` links to the machine's one
`work/`.

**Branches.** The loop merges a finished branch into main from the lane
that worked it. One it couldn't land yet (origin unreachable, main red) is
pushed, and once that lane is gone any lane on that machine (where the
unit's outputs in `work/` are) may land it, one at a time: the tracker's
landing claim, held by the lane that worked the unit while it lives, says
whose it is. Never an earlier attempt's copy: another lane lands only a
copy pushed after the unit was finished. An unfinished unit's branch (pause asap, a dead
session, a question) is pushed, so either machine can carry on from it. A
branch the loop can't merge becomes a "Merge main" unit that only that lane
takes, before anything else; while it can't move (it waits on the owner,
say) the lane takes other work meanwhile. It goes through the same claim as
any unit: one that won't fit before the stop, or that this lane's session
gave back, isn't taken again that run (a lane's merge, filed 17 minutes
before the stop and needing the project's whole check, was claimed seven
times in 18 minutes, each session cut off after a minute or two). A merge
unit with no sessions to go by needs `min_unit_minutes`, and a session cut
off (at the stop, or otherwise) isn't in any unit's median: its length is
only the least the unit needs. After three failures it's stuck, for the
overseer.
When main itself fails `just check` in a lane's clone, the branch gets no
merge unit and the lane doesn't stop. The check reads more than main's code
(the `work/` the machine's lanes share, tools, the tracker's data), and a
lane can't tell which of them failed. So it files one unit per machine for
a session to find what fails and put it right, takes it next, and goes on;
finished branches wait, pushed, and are checked again once that unit is
done. Only when two sessions haven't put it right (or nobody could take
the unit for an hour) is main red: the lanes there stop taking units and
the overseer hears. A lane started again checks
main once more. A check that gave no verdict (out of time, killed, no
memory for it) says nothing of the branch or of main: the branch waits and
is checked again later (lesson 45).

**Capabilities, not pins.** What ties a unit to a machine is a capability it
needs (`caps`) and the machine's "Can" column, not a hostname. Code shared
by a family of units is its own unit rather than a reason to keep them on
one machine.

**Usage.** The lanes read the plan's own numbers: every headless session's
transcript carries `rate_limit_event` lines with the share used and the
reset time, for the 5-hour window and the week. Under the profile's "pause
below" of the 5-hour window, every lane pauses between units and resumes at
the reset.

The week is shown, never acted on. A fixed floor under it (stop with 15%
left) ended weeks early with their last share unused, and the line that
replaced it (the share of the week gone by, less a share kept back) paused
the lanes on the nights the owner meant the week to be spent, and at its end
held back group CI, which uses no model, until the reset (lesson 39). Both
assumed an owner who wants some of the week kept; the owner may want it all
spent, and holds the lanes back by hand (a stop time, `just pause`) when not.

The plan is shared by every factory on a machine, and a factory reads only
its own lanes' transcripts. So each lane writes the newest reading it sees
to one file in the machine's wfactory state folder, and every factory's
lanes there act on the newest in it. Nothing keeps a list
of the factories. The owner's interactive sessions leave no reading on disk
(their transcripts carry no `rate_limit_event`; the CLI shows the figures
only to a status line command), so what they use is seen at the next
headless session's reading, on any factory there. Across machines each one
still knows only what its own last session saw, so readings carry their
time, and `just fleet usage` points at the newest.

**The session's shell.** A session's Bash runs `runtime/lane-bash.sh`
(through `CLAUDE_CODE_SHELL`, which Claude Code reads for its Bash tool and
not for hooks): plain `/bin/bash` whatever the owner's shell is, stdin from
`/dev/null`, and `unalias -a` appended to the setup snapshot the CLI takes
by sourcing `~/.bashrc`. Commands see `SHELL=/bin/bash`, so what they start
keeps its stdin. The PATH stays the owner's: the snapshot ends by exporting
the PATH the owner's own shell sets up interactively (`FACTORY_OWNER_SHELL`,
from the loop's `SHELL`), then the rest of the session's. Bash's rc files
don't build it (rustup's cargo, a pinned Java, pnpm came from `~/.zshrc` in
one factory), and a lane starts with systemd's bare PATH. The sessions also take the CLI's Grep and Glob tools:
without them the CLI puts its own ugrep and bfs in place of `grep` and
`find`. The owner's own sessions are untouched. The snapshot can't be
skipped (there's no setting for it), hence the strip after it. Before this,
sessions ran the owner's shell setup: commands failed on aliased tools'
flags, and a command that read the CLI's never-ending stdin sat out the
whole time limit.

**A job longer than the night.** A "hold" state that freed a lane while a
long job ran was designed and dropped. It touched claims, leases, busy
groups, CI and the data copy-back, and the job would have needed a checkout
of its own. A unit whose job runs past the stop time is too big; split it.

**The daemon.** One per machine, serving every factory on it, so that the
lanes don't hang off the overseer's chat. Lanes stay jobs of their own
(systemd units, or on macOS the skill's own supervisor) rather than the
daemon's children: a service's children die with it when
it crashes or restarts, and the way round that (`KillMode=process`) leaves a
restarted daemon unable to wait on them. So killing the daemon costs the
lanes nothing, and a restarted one picks them up from its records.
`oversee.sh start` writes a record of each lane; the daemon drops it when the
lane ends, and exits once it has none and nobody waits on it. Its service is
enabled at login, and a record from another run of the service manager is a
lane the machine's going down cut off (a reboot, a crash, a logout): it's
brought back with what's left of its time, unless the stop time has passed,
the owner's last call had begun, or the machine went down within half an hour
of the last two resumes (then it stays down, and the overseer hears). A timed
last call is working time, so a lane cut off in it comes back into it, by the
last call its factory's lanes on the machine last wrote to their lock folder
(after a reboot, which empties it, by "last_call" alone). It restarts on
failure, never after a clean exit, and a deploy restarts it onto the new copy.
It answers `fleet wait` for its machine over a socket, which other machines
reach by ssh, with no network port. Everything it and the runtime ask of the
OS goes through `runtime/src/os.ts`, in the runtime's terms: systemd and
cgroups in `os/linux.ts`, macOS in `os/darwin.ts`.

**macOS without launchd.** launchd takes an agent only into a session at
the screen, and only root can put one in the background session, so an
account reached over ssh alone (the usual way a Mac in a closet is run)
can't start one. A job on macOS is instead a supervisor of the skill's own
(`os/darwin-job.ts`), started detached: it runs the command in its own
process group, records how it ended, stops everything it started, and runs
its end step, as a systemd unit would. The daemon's service is such a job,
started by the user's crontab at boot and checked by it every minute. There
are no cgroups either, so a memory cap is a watch (`os/darwin-cap.ts`) that
adds up the footprint of every process in the run once a second and, over
the cap, kills the biggest and then, unless the run carries on, the rest,
as Linux's kernel and systemd do. It isn't the kernel's limit: a run that grows fast passes its cap until
the next look.

**The overseer attaches.** Which thread oversees is factory-wide, so it's
kept with the leases on main: the newest `fleet attach` wins, and the old
thread's next `fleet wait --as <id>` says it was replaced. The journal is the
lanes' `runs/events.log` and each machine's `runs/oversee.log` (every wake,
and the overseer's own notes), kept outside git; attaching catches up from
it since the last overseer's last note.

**The wait wakes the overseer, and a timer catches a wait that isn't running.**
A background `fleet wait` hears news as it comes, but it keeps the overseer
awake only while the overseer starts the next one, and overseers forget: the
lanes then run unwatched until the owner looks. For two weeks a timer the chat
app runs (T3 Code's scheduled tasks) stood in for the wait, every 20 minutes,
each wake a `fleet wait --check`. It never forgot, and it cost a wake every 20
minutes with nothing to say, news heard up to a tick late, and a heartbeat that
read the same while finished work sat unlanded (lesson 42). So the two are
split by what each is good at. The wait wakes the overseer, in T3 Code too. The
timer, at 55 minutes, runs `fleet wait --check`, which answers in one command
which state the wait is in: running (one line, no lane read, nothing to post),
not running (what changed since `runs/.check-<id>.json`, which attach and every
wait and check write, then the command that starts a wait), or ten minutes past
its time and not back (ended, then as not running). The wait's lock file says
whose it is and when it's due back. A quiet wait's 55 minutes exist to wake the
overseer inside the hour its prompt cache lives; a timer's check-in has done
that, so the wait reads when the last one came (`runs/.tick-<id>`) and watches
on until 58 minutes after it, 110 in all at most (a background command is
stopped at two hours). With a timer a quiet hour has one wake, the check-in;
without one, the wait's own. If the timer dies, the wait returns within the
hour of its last check-in, and is back on its 55 from then.

**Finished work that can't land is news.** A lane whose landing check (or a
probe of the loop's own) waits
for its turn in the machine's memory budget reads as busy: its session is
over, its last log line names the unit, and nothing moves. Past 30 minutes
(a landing took 3 to 11 minutes at the median in the two factories' records,
nine in ten were over inside 30, and a wait for memory was under 10 minutes
or over 45) the loop logs a `landing-waits` event, once, naming the unit and
what holds the budget, and the wait wakes for it. The heartbeat reads the
same wait from the machine's budget (`heavy brief`) and says it in place of
"nothing for you" for as long as it lasts.

**A question is told once, by whoever reads.** The questions are main's, so
a question asked anywhere (a lane's session, an interactive one, the owner's
`just ask`) is new to every lane when its unit ends, and each logs it. The
lanes don't settle among themselves which one tells: only the asker's lane
would lose questions asked outside the lanes, and one whose loop died before
its unit ended, and lanes on different machines share no lock. The
overseer reads every lane's log on every machine, so it drops the repeats:
`fleet wait` keeps the questions told in `runs/.fleet-questions`, `fleet
attach` adds every one the logs have (an overseer taking over elsewhere
isn't told them again), and attach and the summary list each once.

### Sweep and sprint: the lanes held off

The owner's own passes over the tracker (docs/sweep.md, docs/sprint.md;
[lesson 43](lessons.md)) run with the lanes off, a foreman thread merging
what workers in git worktrees finish. Four things are built for them:

- **The hold is the tracker's** (`project.json` `lanes_off`, set by `just
  fleet off`), not a file beside the lanes. It's on main, so `fleet start`
  from any machine, a loop by hand and a lane the daemon brings back all
  read the same record and refuse, and a lane no pause reached stops after
  its unit. The lanes stop for it; they don't wait. A waiting lane reaches
  its stop time and runs last call's CI, a rebuild and a publish in the
  middle of a sweep. The record keeps which lanes ran and until when, and
  `fleet on` gives back the command, because starting them is the owner's
  call and the thread that stopped them may be gone by then.
- **A worker's claim names its branch** (`claim --branch`), so its unit
  recorded done is merging until the foreman's `merged --branch`, as a
  lane's is until the loop's. It's asked for, not taken from whatever
  branch a checkout is on: nothing would ever say "merged" for a session
  that happened to work on a branch.
- **A worktree gets what a lane's clone gets** (`factory/lane.sh
  worktree`), from the same code. Lanes still run in clones: a worker's
  worktree lasts one unit and its harness makes it.
- **The worker's side is one guide a recipe prints** (`just worker-guide`:
  `runtime/worker.md`, then the loop's prompt it builds on), so a foreman's
  brief holds only its run.

The merge is the foreman's, on a lighter check than a landing, on purpose:
the loop's landing is paced for one lane on one machine, and these passes
are for work that is wide or waits on the owner. What that leaves unproven
is listed, and the lanes' CI proves it.

### Wide: a sweep or a sprint run as lanes

By hand, those passes did two thirds of the units finished in one fortnight,
outside the machinery: no store marks or copy back, no memory budget or
resource locks applied by code, no landing review or check before landing, no
session records, no usage pause. One such run of 59 sessions had ten workers
rebuild the same installed build from different branches, each undoing the
last. They cost more per unit too: a measured sweep's workers started at 68k
tokens, about six times a lane's session, and its foreman's thread cost as
much as six workers. The lanes are cheap and safe, and narrow: the table's
count per machine, taking whatever is next. So the same pass can run wide,
as lanes: `fleet start --only "<words>"` or `--units <id>…`, with `--lanes
N`. The by-hand modes stay, for what a card can't carry (the run's brief,
answers within minutes, the foreman's read); each doc says when to pick
which. A wide run isn't beside the lanes ([lesson 43](lessons.md)): it is
the lanes, and a hold refuses its start as any other.

- **The narrowing is the tracker's** (`next --only`, `next --units`), not a
  filter in the loop. What a lane may take and why it has nothing to take
  are one question there, so a narrowed lane waits and stops by the same
  rule as any lane, over its own units: it waits while one of them is in
  progress elsewhere, on a busy resource, or needs a unit someone has in
  hand, and stops when none can move, naming what they wait on. A lane's
  own merges and due CI are untouched: a unit whose group's CI is due waits
  for that CI, so a lane that skipped CI would wait on it for good.
- **`--only` takes units with every one of the words**, where `find` ranks
  by any of them: a sentence's one common word is in half a tracker, and a
  foreman reading each card isn't there to leave those out. `find --every`
  lists the same units, so what the lanes will take can be read first, and
  the start refuses words no open unit has.
- **One landing at a time on a machine, from its check to its push.** Two
  lanes' checks side by side, each the project's whole suite, took a
  24-core laptop to 99.9 °C. A lock around the check alone would stop that
  and waste the checks instead: the lane next in line would check a main
  the landing ahead is about to move (that one is still in its review), and
  check again once it had, and so on down the line. Held to the push, each
  landing is checked once, on the main it lands on; a landing that waited
  merges main again first. The price is that reviews on a machine run one
  after the other too. The lock sits beside the memory budget, which is the
  machine's too, so every factory there shares it, and it's taken before
  the check's turn in that budget: a landing in line holds no memory. Its
  wait ends as a wait for memory does (no verdict past an hour, the lane
  goes on), and each one of a minute or more is an event with its minutes,
  for the scorecard. Not the heavy-job slots: those are for jobs that run
  long, and a landing check waits behind none of them on purpose. A
  session's own run of the check isn't in this line either: it's the
  session's heavy job, and the slots are what limit those.
- **Past the table's count, memory is the limit.** The table's count is the
  owner's, sized for the machine; a count a start asks for above it isn't.
  A lane past it claims only while the memory available now would stay
  above the reserve with one more session (4G unless set), that much of the
  budget is free and no job waits for memory. A look at the machine, not a
  reservation: a session holding a share of the budget for an hour would
  starve the landing checks, which ask for more at a time, and a lane
  holding one across its look would wait on its own probes. A look alone
  would tell every lane started in the same minute the same room, their
  sessions still small, so each running lane's newest claim counts as in
  use for a minute. With no room the tracker is still asked, without a claim: a lane
  with nothing left to take stops, and isn't left waiting for memory it has
  no use for.

Left for later: a foreman in code for worktree workers, chat threads as the
lanes' back end, and waits handled by the loop in place of the overseer's
wake-ups.

## Group data on a store

- The store holds the true copy of each group's big files. One machine at a
  time leases a group; only the holder writes its folder.
- A claim of a group's first unit on a machine takes the lease in the same
  push, so ties have one winner. A heartbeat keeps it; 30 minutes of silence
  and the next claim takes it over.
- A sweep or a sprint (the lanes off, workers writing `work/` by hand)
  holds each group it writes the way a lane does (lesson 49): the
  foreman's `store hold` takes the lease and copies down as a lane's take
  does, and marks the copy as owing the store a copy back; `store give`
  sends it and lets the lease go. Nobody's lanes beat a held lease, so it
  never goes stale: otherwise another machine would take the group over
  half an hour after this one's lanes stopped and start from the store's
  older copy. The cost is a hold that's forgotten: `fleet on` names it,
  the pre-flight of `fleet start` does too, and `tracker leases` says so.
- The loop copies the data down with a new lease (only when the stamps
  differ) and back after every unit, finished or not, and after every CI
  run that rebuilt some of it (lesson 31): CI runs main's code, so what it
  writes is merged work, and a laptop taking the group over from the
  store's older copy redid the whole rebuild every time. Inputs (read-only
  data such as downloads or extracted archives) are copied down part by part, once per machine.
- **Safe to delete** means the stamp matches the store's and `rsync
  --dry-run` has nothing to send, or the store has moved on (a finished copy
  back newer than this one, never a torn or older one) and every file is
  exactly as listed when the copy last matched the store. The first rule
  alone would never free a copy another machine has superseded.
- A copy down over a copy not proven to be on the store moves what it
  replaces into `work/.store/aside/`. That's how a migration deletes nothing
  locally.
- A copy down never replaces work the store never saw (lesson 49): files
  that `store.rebuilt` doesn't match, changed since the copy was last the
  store's, and newer than the store's copy. It refuses, the lane gives its
  unit back, and the overseer is woken to say which copy counts; until then
  the copy stays refused, whatever the store's copy becomes, and the group's
  lease stays on that machine, so no lane starts the group from the store's
  older copy: none there, and none elsewhere while that machine's lanes keep
  the lease alive. It goes by
  file times, which lesson 8 says never to pick a winner by; it doesn't pick
  one. A refusal deletes and copies nothing: a file only touched trips it,
  and costs a person's look. Work with old times doesn't trip it, and gets
  what every copy down gave before. Nothing is copied back on its strength
  either: a newer file doesn't show the copy was made from the store's.
- A set that stays (nothing recorded whose work it holds) keeps the files
  `store.rebuilt` matches too. Left out, as they are from a set that goes,
  the set couldn't be put back whole, and putting one back is the only way
  out when it turns out to hold someone's work (`just store aside put-back`).
- What's set aside is settled by a rule, with no unit and no question
  (lesson 41). A set is removed only when the store's own record names the
  units whose outputs it holds and the tracker's record says each has landed
  on main or is dropped: main rebuilds those. Anything short of that stays,
  with a line in the morning summary; a person or an audit removes it, never
  a guess.
- A store without its `stamps/` folder (a dataset not mounted, a wrong path)
  is an outage, never "nothing there yet".
- Every rsync has an I/O timeout, and ssh a keepalive and BatchMode, so a
  laptop asleep or a wifi change can't hang a lane.
- History comes from the store's own snapshots (on ZFS: hourly kept 2 days,
  daily kept 2 weeks), which gives an undo without keeping every version.

## Group CI

A step that verifies or ships a group's finished work isn't a unit, so
nobody reopens it or chains "republish" units. The tracker works out the
state:

- **stale:** a unit finished, was reopened or was added since the last pass
  (a unit of another group that works on this group's data counts);
- **due:** stale, and the group is done for the night (nothing in progress,
  interrupted, merging, in review, broken or ready), or it has been stale
  `ci_every` minutes (default 120). A group with nothing left that only
  changes from outside it (ci-touch) made stale waits `ci_idle_every` minutes
  after its last pass when that's set (0: for last call), unless a unit of it
  waits on its CI or nothing in the run's scope can move tonight. Due CI comes before the group's new units,
  and each step takes its turn in the machine's memory budget like any heavy
  job, so CI runs through the night rather than all at once at last call,
  where every group's heavy steps at once can run the machine out of memory;
- **broken:** failed since the last pass. It's tried again once main has
  moved and 6 hours have passed, when a unit of the group is done, or after
  `ci-retry`. While its fix is in a session, in review or waiting to land, it
  waits for the fix to reach main: a run before that fails the same way;
- **couldn't run:** the last run got to no verdict. A step ran out of time,
  was killed by a signal, or twice in a row said it didn't run (exit 79) for
  the same reason. None of these says the group's work is wrong (a slower
  machine, a cold cache, a memory cap, another unit's files in the copy), so
  nothing is filed and nothing held, and the morning summary says "couldn't
  run", not "failed". It's tried again when something changes (a unit of the
  group done, a change from outside, a step's command, `ci-retry`, or time:
  an hour for a step not run, 6 hours once main has moved for the others).
  A step out of time or killed on two runs in a row counts as failing after
  all, so a step that never ends still reaches a fix;
- **known failing:** broken again on the same step after its `<group>/ci-fix`
  was done. A failure a fix didn't cure isn't the end of the world, and
  sticking the fix only left the group for the overseer to get moving, so
  the fix stays done and the failure is marked known, with the step and the
  fix's last note as the reason. Like broken it holds nothing and files
  nothing more; it comes due when a unit of the group is done after the mark,
  or once main has moved and 6 hours have passed (a shared cause may be cured
  on main). `status`, the overseer's wake (`ci-known-failing`, once) and the
  morning summary give the reason; the next pass clears it. Another step
  failing after the fix starts a new cycle: the fix is reopened for it. A
  fix done after the failing run started wasn't in that run, so it says
  nothing of the fix: CI is tried again at once.

One cause can break several groups' CI at once (a file they all read), and
filing a fix per group had several sessions make the same fix. So a step
failing on the same tested commit within 30 minutes of another group's
failure on that step joins that group's open `ci-fix` instead: the fix
lists the groups that joined (`also`), its card gets each one's failing
rows, and each group's CI comes due again when it's done (and is known
failing if the fix didn't cure it). The fix stays the first group's: its
`uses` and data lease, since the session works on the shared code. Only the
same commit counts: a group tested after main moved files its own, which
misses some shared causes but never joins two failures of different code.
A session that finds two failures only look alike splits one off with
`ci-split <group>`, which files that group a fix of its own. A pass settles
a shared fix only once every group in it has passed (one group's pass says
nothing of the others' failures), and reopening a shared fix that was done
for a new cycle first retries the groups it was done for. A group in a
shared fix that fails another step leaves it (the step the fix is for
passed, or wasn't reached there) and is judged on its own.

A group's build can change without any unit of it finishing: shared code
or a tool landing in another group (effects roll-outs, a fix to a shared
module) left every group's CI "passed" overnight, and nothing was
republished. Units naming the groups they affect, or groups declaring the
paths they read, would each copy into the tracker what only the project
knows (its import graph, its build keys), and miss merges made outside the
lanes. So the project gives one command (`ci.affected`) that maps a range
of main to the groups it changes, and the loop runs it whenever main's code
moves past the last commit it covered, recording each as a touch on the
group (`ci-touch`): stale like a finished unit, and a retry for broken CI.
The covered commit lives in the tracker, so every machine shares it, and a
failed run records nothing, so no range is skipped.

Night CI finds a unit that left the group's copy ahead of git hours later,
as a `ci-fix` a session with no context has to untangle (14 groups at one
last call). The check before landing (`ci.land`) runs the project's quick
check on the merged tree in the lane that worked the unit, where its copy
in `work/` is, and sends a failure back to the same unit with the check's
last line, not to a new fix. It's skipped while the group's CI stands failed
or its fix is open (or every unit of a group that already fails would be
held), and a timeout lands the unit: the lane mustn't be held by a queue
for a heavy-job slot, and night CI still covers it.

CI's steps run main's code on the copy of the group's data on that machine.
A unit whose outputs are in that copy and whose code isn't on main yet (in
a session, in review, waiting to land; the store marks them) would have
the steps test neither main nor the unit, so due CI waits there until it
lands. One stuck or waiting on the owner holds nothing: CI would wait on
the owner.

A pass records the steps that ran, the commit tested, the start of the
run and how long it took, so a unit finished during the run makes CI stale
again. A run cut short is recorded as cut off, so the morning summary can
tell "cut off" from "never started". Steps that ship default to `on_fail: owner` (raise
it, file nothing); other steps default to `on_fail: unit`, which files a
`<group>/ci-fix` unit for the lanes. Its card says what changed since the
step last passed (the group's units finished since, and the latest change
from outside with its range of main). The owner is told at once only of a
failure that holds back a publish and is theirs to look at; one the lanes
have the fix of goes in the morning summary.

Last call (default 30 minutes before the stop) holds back only what would
make CI here run again: units of a
group whose CI the machine runs tonight, or on its data, passed or not, and
units using a resource that CI still needs. Everything else keeps starting
until the stop time, and a unit that doesn't fit is ended at the overrun,
its work pushed: a factory with no CI used to lose its last hour every night,
and sessions see the stop time and split what won't fit. A lane in last call
stops the way it does at any other time, once nothing is left it may start.
`just fleet last-call` ("wrap up and publish") is the owner ending the night
now, so it starts no unit at all.

One queue at a resource, CI first. A CI run takes every resource its steps
use as it starts and keeps each to the last step that uses it, and due CI
waiting for a resource gets it before a unit that wants it; while it waits
on one, no unit starts with any of its others, or a run needing two could
wait behind units forever. Taking each as
its step came had a run wait up to an hour mid-way at its publish step for
the editor while its lane did nothing; it now waits before its first step,
and its lane works other units meanwhile. An hour's reserve before last
call, when no unit using what CI needs could start, used to keep the
editor free for CI (14 Oct: a unit resumed 7 minutes before last call held
the editor 40 minutes past it, and 18 groups' CI never ran). The wrap-up
alone caps that case (`last_call_grace`), and the reserve idled the editor
for most of the last two hours every night, so it went. A session using a
resource CI needs is told in its prompt when that resource goes to CI.

No CI reserve either (#159). Last call used to come early by as long as the
CI still to run here took last time, plus the wrap-up. One night (28 Oct)
that estimate swung between half an hour and three hours as the other
laptop's merges made groups due again, so last call jumped about under
claimed units, came over three and a half hours early, and the lane spent
those hours rebuilding the same groups. CI already runs whenever it falls
due through the night and goes first at a resource, so the reserve wasn't
what got it run. Last call is `last_call` minutes again, and what CI hasn't
run by the stop is named for the morning.

In last call each landing of shared work ran the CI of every group it
touched again: one night 9 runs in 180 minutes, two groups three times
each, and all five still due at the stop (#35, #48). Holding CI until
nothing is in flight anywhere would end the repeats, but CI may then not
fit before the stop (lesson 29). So due CI waits for shared work in flight
(a unit of a group with no CI, which reaches CI only through the
`affected` hook, and whose groups can't be told before it lands) only
while the time left covers the runs still to come on the machine, by how
long each took last time, plus ten minutes; then it runs whatever is in
flight. Meanwhile a lane there starts no unit whose usual session would
outlast the hold, or a session claimed just before it lapses would keep
the lane from the CI. The owner's `fleet last-call` ends the night now,
and holds nothing. And a group that ran in this last call goes after every one that
hasn't, so each gets one run before any gets a second. Unlike the old
reserve, the estimate moves nothing but when the hold lapses: last call
starts when it did, and units are claimed as before. A group with no run
time on record isn't held.

A unit is claimed only if it fits. Sessions that claimed an editor unit 40
minutes before last call read its card, saw it couldn't fit, and gave it
back: five in five minutes that night. Before last call the loop now passes
over a unit last call will hold back when the time left before it is less
than the least a unit like it needs (its `--min-minutes`, the median of
past sessions like it, or `min_unit_minutes`, 45 by default), and the lane
takes another unit or waits for last call.

## Deploying

The loop's code lives only in this repo. Each machine deploys a commit
that's been pushed (`scripts/deploy.sh`) into its own folder and points
`current` at it, so an edit in progress never reaches running lanes. A
running loop keeps the version it started with (`FACTORY_SKILL`,
inherited), so a deploy mid-run never mixes versions, and a replaced
version is kept for two days or while a process still runs it. A factory's
`factory/` holds stubs that run the deployed copy, and `just` reads the
recipes through a link the stubs keep. The stubs set
`allow-duplicate-recipes`, so a recipe the factory defines too is the
factory's: a recipe added here later can never break a factory's `just`.

## Landing, apart from the loop

`runtime/loop.sh` grew past 1,000 lines of bash, with landing, branches,
leases and pauses interleaved, and the bugs clustered where they met. In
the TypeScript loop, branches and landing are their own module
(`runtime/src/landing.ts`), which the loop hands what it needs (the
tracker, the check, its log and events), with unit tests of their own
(`runtime/test/landing.test.ts`) beside the lanes racing in
`test/branches/`. (The store suite's ssh-backed case, the other
candidate this section named, is in: a fake ssh that refuses or stalls.)

### The review before a branch lands

24 Oct: one project's lanes landed 31 units and one was reviewed; bugs
from the rest surfaced in later units and on the device. Its spec asked
for a review in a section lanes never get, and `prompt.md` asked for a
verifier only for `independent` units. So the loop reviews every finished
branch itself (`runtime/src/review.ts`): the reviewer gets a diff and
needs no exploring, while the session that did the work is the one short
of context, which makes review the cheap place for a project's standards
(`CODING_STANDARDS.md`).

- **After the check, not before.** A branch that fails, or a red main,
  spends no review; and the review runs once per landing, however often
  main moves under the push.
- **A fix goes back to the unit, on its branch.** Its findings go on the
  card, and the next claim carries the branch on. A second fix makes it
  stuck: two rounds the reviewer and the lanes can't settle are the
  overseer's, not a loop. The overseer weighs the findings against the
  Evidence the review sent back (kept on the stuck unit's card) and the
  files it cites; findings that don't hold are overruled (`tracker
  overrule`), and the loop lands the branch unreviewed, since a third
  review is one more chance to be wrong the same way (lesson 47).
- **A later review isn't a second first review.** Of one factory's 17
  reviews of a branch already sent back, 9 sent it back again, against 15
  of 43 first reviews. Three of the nine read the same card and diff from
  the top and asked for what the first hadn't, and a second fix is a stuck
  unit. So a branch sent back before is reviewed for two things, each in
  full: the fixes that review asked for (made, or answered with a reason
  that holds), and what the sessions changed on the branch since
  (`review-since.ts`: the diff from the commit that review read, with
  main's merges taken out; the tracker keeps that commit and the Evidence
  it read). What the earlier review read and let pass stands, but for a
  bug that would break main, a secret or a weakened test (lesson 48). A
  reviewer misses things, and this lets a first review's miss land; so
  does a first review that passes. Where the change since can't be worked
  out (the branch was started again, a merge conflict was settled since,
  the review named no fix), the review is a whole one.
- **The reviewer is told what's there.** It has no shell, and Glob lists
  files, not folders, so before the review the loop looks up each path the
  Evidence cites (`review-paths.ts`) and gives it the results. A reviewer
  once sent a unit back for a folder of outputs under `work/` that was
  there.
- **No verdict waits, and three go to the overseer.** A reviewer that can't
  give a verdict (the CLI failing, a review that runs too long, a verdict
  that won't parse) leaves the branch waiting, pushed, and the lane goes
  on with other units; the branch is reviewed again half an hour later, as
  a landing check with no verdict is checked again, and the overseer hears
  each time (`review-unrun`). The third with no verdict for the same change
  makes the unit stuck, for the overseer: a reviewer that can't run at all
  holds branches back instead of letting them land unreviewed, and the
  overseer hears it within the hour. A usage limit isn't a try: the lanes
  pause for it anyway. (It first landed such branches, with a note, so a
  broken reviewer couldn't hold every branch all night; it never had to.)
- **No MCP servers.** The reviewer's tools are Read, Grep and Glob, and
  without tool search the CLI loads every tool of every connector on the
  owner's account in full: most of each review's cost in one factory, and
  nine tenths of it once the account had thirteen connectors (lesson 48).
  It runs with `--strict-mcp-config` and no `--mcp-config`.
- **Not a turn in the memory budget.** The lane runs the review in place
  of a session, never beside one, and sessions take no turn either; a
  turn would reserve 4G for a process a fraction of that (#116).

## The scorecard

`just scorecard` (`runtime/src/scorecard*.ts`) says where a run's sessions
and time went: the sessions, what each finished or what became of it, and
the units done, in lines that add up as they stand; then sessions whose
work was lost, units claimed over and over, the review, waiting and CI,
and the cost of a finished unit. A line that is waste carries the share of
the period's session cost or lane time it accounts for, and they're ranked
by it. `fleet summary` ends with the card for its run, so the morning
report quotes it instead of doing its own sums (lesson 38).

- **From the records only.** It reads the tracker's log, the lanes' run
  index and events and the heavy-job history, and nothing else: no model,
  no network, no daemon. The retros that paid off each began by tallying
  these records by hand. A figure has to be cheap and the same every time
  it's taken before anything can propose a fix, or say afterwards whether
  the fix moved it. A model's reading of the transcripts would be neither.
- **What isn't recorded says so.** It prints "not recorded" and what the
  loop would have to record, rather than guess from text (what a lane
  waited for is in a log line's words only, so it isn't counted). A record
  it doesn't understand is counted as unknown and named, so a new kind of
  event shows up instead of vanishing from the figures.
- **Only lost work is waste.** A session killed over memory, cut off or
  ended for going silent lost its work. A unit sent back by the review or
  handed back keeps its branch for the next session, a question waits on
  the owner, and a unit given back unstarted cost next to nothing: those
  are said as what they are, with their cost and no share (lesson 38).
- **This machine's lanes.** The run index and events stay in each lane's
  clone, so the session, cost, waiting and review figures cover the machine
  it runs on; units and CI come from the log, every machine's. Removing a
  clone moves them to the checkout's `runs/removed-clones/` first, and the
  card reads them there; loop claims here with no record are counted.
