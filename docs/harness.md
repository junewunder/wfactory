# What wf does, and how to start a harness with it

To build or improve a harness, start with [Harness Anything](../.agents/skills/harness-anything/SKILL.md) or run `wf harness-anything`.
`wf harness-anything --install` gives it to every session you start.
For details see `<factory> --help`, each command's help, the API in `crates/wf/src/lib.rs`, the factories under `examples/`, wf's messages and test names.
`<factory> unused` suggests calls on `Factory` the project may have missed.

## The model

wf is a framework for a repo's own harness.
Start with a single `wf.toml` and the ready-made `wf` to serve checks, jobs and tools to sessions a person opens.
When the repo needs to run work itself, its **factory** is a Rust program built on the `wf` crate that can keep reading that same file.
It is also **the repo's own command**: `Factory::command` puts its scripts, as `NAME render`, beside `NAME run-check`.
The **operator** runs this factory and decides what it may spend and when it stops.
The **project** is the repository and the people who maintain it.
Ask someone who may approve work for the project to admit a proposal, and someone who may merge to land a pull request.
The operator may have either permission, both or neither.

- **Unit**: one piece of work, with a kind, a title and body, and a JSON payload the factory reads typed.
- **Tracker**: where units come from: wf's own queue, GitHub issues, or anything the factory can list.
  A **kind of lane** is a name and a function that says what a lane works next.
- **Program**: the Rust function that works one kind of unit.
  Each step is journaled, so a killed program replays to where it stopped: read what a step depends on with `cx.observe`, or the replay may see something else.
- **Session**: an agent at work, started by a person or as a step in a program.
  A program sets its session's task, inputs, checks and jobs, and decides what to do with the result.
- **Check**: a command whose exit status judges the work.
  A session's word never does.
- **Lane**: a process that takes one unit at a time and runs its program in a git work tree of its own.
- **Lander**: a process that takes what lanes hand off, rebases it, runs the landing checks on that commit and pushes it.
  A unit can land through a GitHub pull request instead, and a **stack lander** lands many of those under one check.
- **Job**: any detached process the harness starts and finds again by name: a session, a check, a build.

A session reaches the harness through one server, `wf mcp` for the file alone or `<factory> mcp` for a Rust factory.
A **lane's session** is a headless worker that a program started.
A **session someone opened** in the repo can use the same server.
With a Rust factory it gets the factory's ground rules and tools, and can `take` a unit, which runs that unit's program inside the session's server.

## What wf promises

wf restricts only what a promise needs.
Everything it promises nothing about is the factory's own Rust.
`cargo xtask ledger` lists the faults each promise was tried against and the tests that show it.

- A unit is worked only inside a claim, by one holder at a time.
  A claim on a GitHub issue holds across machines.
- Only checked work lands, on the commit the checks ran on.
  In a stack, which keyed landing checks get by default, that is the last commit: `tracker unchecked` lists those beneath it.
  That covers what wf lands: a session with the whole shell can push with the operator's sign-in, and only a branch rule on the host refuses that.
- A unit that holds a commit the default branch once had and no longer has does not land.
  It goes stuck with the commands that keep only its own work, and wf rewrites nothing.
- `tracker undo ID --note WHY` takes what one landed unit changed out of the branch, by a new unit that is checked and landed like any other.
  wf writes the revert only when every commit in it is recorded as that unit's own.
- A check runs once on the same files for a unit: a pass on exactly those files stands, and any other change runs it again.
- A check that exits 75, 126 or 127 could not run, and that is no verdict: `wf::COULD_NOT_RUN` holds these codes.
  Wrap a tool that has a code of its own for a broken setup, or a session is sent to fix code that is fine.
- A check that gives no verdict is run again on the same commit, in the same attempt, before the program hears of it.
- A lane's session is stopped once it has worked for its `time_limit`, and waiting for its checks is not work.
- The time a job is blocked on the lock of a cargo build folder that something else holds does not count as running too long.
- `up --stack-lander`, on one machine only, has a run keep the stack lander.
  Nothing refuses a second machine the flag.
- A check of the stack lander that fails on a group or on one pull request wakes `news --wait` on its machine, with what failed.
- A keeper that fails is started again after five seconds, then after growing pauses.
- A keeper that closed its run, or finds none open when it starts, disables its own service, so it does not start at the next login.
- `status` shows each keeper on the machine that keeps failing, of any factory, and leaves the keeper alone.
- `status` shows a service manager that answers too slowly, without needing its answer.
- A question waits for a person, however long that takes, unless the factory sets `Factory::questions_take_defaults_after`.
  A default taken is never recorded as an answer.
- A stuck or parked unit whose pull request someone merged finishes by itself.
- What needs the operator is handed to the factory's sender until the sender takes it, so a message can come twice.
- A run keeps its own copy of the factory, and only `up` moves it to another build.
  So a merged change is not yet in use.
- A factory can keep the main checkout's build current by itself, and a new build takes over only once it opens the state and answers.
- A crash loses nothing: programs replay from the journal, and a work tree is committed to its unit's branch before it is removed.
- `hold` keeps lanes from claiming a unit none has started, and everything started goes on and lands.
- `up --hours 22:00-08:00` has the run's lanes start new units only between those times, and finish what they started outside them.
- `up --until-empty` has the run end as after `down` once it is out of work.
- `down --once-landed` ends the run by itself, without a grace period, once nothing is in flight.
- An attempt has one title and body from its claim to its end.
- `tracker wait UNIT...` ends when one of the units ends in any way or needs somebody, and tells which.
- `tracker tell UNIT TEXT` reaches the session or review running on a unit, or else its next one, once.
- An attempt that ends without landing keeps a cause beside its note, and `status` lists units stuck for the same one together.
- A command started as a job waits for the machine's memory and slots, counted across every factory on the machine.
  wf counts one machine.
- A branch on the remote is deleted only where the factory asked for it or the operator did, and only while it holds nothing but what wf landed.
- `status --machine`, with no name after it, changes no file of any factory it shows.
- A command that answers from the state, such as `status`, `news` or `job list`, makes nothing where there is none, and says where it looked.
- Git ignores the state directory, wherever in the repository it is, but `git clean -x` still removes it.
- A backup has its name only once it is whole.
  Uncommitted work is in no backup.
- A restored factory goes on from its backup.
  wf stops no factory on another machine, and two that go on from one backup work the same units.
- Plain `wf` runs and offers no command of a clone's `wf.toml` before a person has accepted it with `wf trust`.
  A factory in a Rust crate asks for no such yes.
- Text on GitHub reaches a session only from the accounts `Gh::words_from` names, by default everyone.
  When `Gh::labels_from` checks approvers, it may also read the claimed issue's title and body as they stood when an account that may approve work applied the queue's label.
  That does not cover a `gh` that a session runs in its shell.
- A command a session hands to a person runs at most once, after a yes in that person's terminal, and wf keeps nothing it read or printed.
- Every state change is logged by the one function that makes it, and so is every tool call of a lane's session.
  Known passwords and tokens are left out, but the log is still not fit to share.
- A cache entry is what one writer committed under a key wf hashed from the inputs the factory declared, and it never changes.
  It promises nothing about an input left undeclared.
- The `wf.sh` that `wf write-launcher` writes runs only a `wf` whose archive had the checksum the script holds.
  Where a newer `wf` has moved the state that all worktrees share, the pinned one hands over to that one, if a launcher has fetched it on this machine.

## When a harness is worth it

Suggest one when the repo shows these signs:

- **Scripts are piling up**, each enforcing the same rule its own way.
- **Agents cannot see or replay what changed.**
- **Merging is getting slower.**
  Branches wait on each other, checks run again after every rebase, or landed work breaks the branch.
- **Changes cost more tokens than they used to**, because sessions spend more calls finding out what is true before the first edit.
- **The same correction keeps being given**, to one session after another.
- **Sessions say done on work that is not.**
- **Sessions get in each other's way**: two work one issue, or their builds take the machine's memory together.

With wf installed, steps 1 to 3 need no Rust or service manager, and a repo can stop there.
Move on to a Rust factory when the repo wants its own command, or the operator wants programs to work units and lanes to run them unattended.
That costs a crate to maintain and a Rust toolchain wherever it is built.
On macOS and Linux without systemd, sessions you start yourself can use tools, checks, jobs, guides and guards.
With a Rust factory they can take a unit.
Lanes and landers need Linux with a systemd user session so they can restart after a crash and outlive a logout.
Register a program that calls `cx.hand_off` with `program_with_lander` so `take` can warn when the unit cannot land here.
A check that fails good work holds the lanes up.
When a person judges the result, one preview tool can be a complete harness.
Leave the harness out where there are too few sessions for anything to recur.

## Starting a harness

1. **Survey the repo with the operator.**
   Look for an existing `wf.toml` and start with the [ready-made wf](../README.md#set-it-up).
   Use `~/.local/bin/wf` for `wf` below if that folder is outside your PATH.
   Read the contributor guide, CI and scripts, then compare them with `wf repo-checks`.
   Ask what catches mistakes and which slow commands sessions compete to run.
   Where the operator has Claude Code history, `wf report tools --checkout DIR` ranks what sessions spent their calls on and `wf report instructions --checkout DIR` lists the instructions each carries.
   `wf report heavy-commands --checkout DIR` finds repeated slow commands and shows how to make each a job in a Rust factory.
   Read a sample of the surrounding calls to see what the agent was after.
   Leave exploration of the checkout to the agent.
2. **Propose a file and ask.**
   Run `wf setup` and show the operator the proposals, what each script actually does and anything useful left out.
   Suggest checks that judge changes and jobs for heavy work that should wait for room.
   If nothing fits, adapt the example `wf wf-toml` prints to a command the operator trusts.
   Ask which numbers to keep, what time each needs, which app to use and whether to try privately or share.
   Never accept proposals or grant trust on the person's behalf.
   For a trial the person runs `wf setup --private --accept 1,3` with their own numbers.
   For a shared file they leave out `--private`.
   Either way the other proposals shown are recorded as declined.
   To share a trial instead, `wf setup --share` moves the private file and guides into the checkout.
   For a shared server, run `wf write-launcher SHA256SUMS` with the release's checksums and copy the wf server it prints into `.mcp.json`.
   Have the person review the launcher and run `sh wf.sh get` once per machine.
   They inspect the shared file and its scripts and run `wf trust` in their terminal if they agree.
   Commit the file, launcher and server settings together once the operator is satisfied.
3. **Try each check and capture repeated advice.**
   With the operator's permission, `wf try-checks NAME` can try a command from `wf repo-checks` before you add it.
   In a fresh session, try each chosen check by name with `run_check` on a clean checkout and again with a small, deliberately wrong change in a disposable worktree.
   Expect a pass, then a failure that names the mistake.
   Fix missing prerequisites, misleading verdicts and guessed time limits before relying on the check.
   Try the jobs too.
   When the operator gives the same correction twice, make it a check if a command can judge it.
   Otherwise write a short guide for the next session, with the decision and an example, scoped to the files or command that prompted it.
   Set `guides = true` above the tables and use `wf guides list --help` for the form of `guides/NAME.md` or `.wf/private/guides/NAME.md`.
   For reminders on edits, ask before adding the app hooks that `wf guards list` names.
   Check that a fresh session gets the guide where it applies.
4. **Write one kind's program and work it by hand.**
   If the operator needs a Rust factory, `wf write-crate NAME` starts one beside the shared file.
   Follow what it prints.
   Give the repo's scripts commands first.
   [crates/wf/by-hand.txt](../crates/wf/by-hand.txt), which `<factory> unused --help` prints too, says what can take repeated work off the session's hands.
   Rehearse it in a test first, with `test_factory::rehearse` as `examples/two-trackers/tests/change.rs` does.
   Then add a few units and `take` each in a session someone opened.
   Done when units have landed this way with no fix to the factory between them.
   No message tells you of these traps:
   - `PullRequest::review` reads only what fix sessions change.
     The program itself reviews the candidate it hands over, on every attempt, since a stopped attempt leaves a refused fix in the work.
   - wf posts no commit status by itself: in a repository without CI, nothing merges without `RunCheck::posts_status` in `after_review`, and `cx.check_reviewed` on the first candidate.
   - `red_at_base` is for a check meant to pass on the branch: one that judges the unit's own goal fails there until the work is done, and would be let through.
   - `Landed::merged_files` also reads as different when the stack lander landed the change beside others.
   - A check on random inputs takes its seed from a `cx.observe` made after the session submitted, or the session can find it.
   - A gather of your own that reads GitHub asks `Gh::trusted`, and `Issues::list` and `Issues::view_step` leave no account out.
   - Outside a step, read the store with `Cx::store_to_read`.
   - Keep the name given to `cx.name_cause` short and the same each time, since `status` groups by it.
5. **Say where work comes from.**
   Keep wf's queue, use `Factory::issue_lane` for GitHub issues with a label and schedule `Hand::issue_needs` beside it, or name a kind of lane whose function lists the operator's tracker.
   Set `Gh::labels_from` where people with only triage access, issue forms or workflows can apply that label.
   Done when a take claims the item the operator expects.
6. **Start lanes.**
   `up --dry-run` says what is missing.
   Run `up` with one lane, and read `status` and `news --wait` until the first units land unattended.
   Add lanes once the queue outruns one and finished work does not already wait to land.
7. **Mine again.**
   Run `report tools --since 7d`, `report served-tools --since 7d`, and with `crates/mining` `friction list`, `friction sent-back` and `spent unit`.
   Look for a repeated detour around a check or job, offer what several sessions run by hand as a job, and turn each correction into a check.
   Then see whether the detour is gone.

### Whether a rule is a guard, a check or a guide

- **A guard** is for a call that does its harm as it runs, such as one that discards uncommitted work.
  The call, or a quick look at the state, must tell wrong from right, and the refusal must name a way that works.
  Let it warn where the call is sometimes right, and refuse where it hardly ever is.
- **A check** is for a mistake that shows in the files and can still be mended there.
  It judges the result whoever made it, where a guard sees only calls of sessions with hooks, and of scripts only uncommitted shell and Python.
  When both could hold a rule, take the check; one that is also costly at once can have both.
- **A guide** is for what no command can judge: why a part is built as it is, or what to weigh.
  It stops one call at most: leave no rule that must hold to it alone.

## Where a session someone opened gets less

A session someone opened should get what a lane's does.
Today it does not, in these ways:

- **Its checks are the ones named for it.**
  With no unit, `run_check` uses checks from `wf.toml` or `Factory::operator_check`.
- **Its calls are logged late, and some never**: those made while no server ran, or before a server that was killed, and those of a session in plain Codex.
- **Its waits need a command in the background.**
  wf cannot continue a session a person opened, so the answer to `submit` or `start_job` gives a command whose end wakes it.
- **A session it starts is its child**: it cannot take a unit or reach its parent's jobs.
- **No limits or pauses.**
  It has no time limit, and is held back by the plan's usage only with `Factory::holds_takes_while_paused`.

By design, it has no `ask_owner`, since it can ask the person in the thread, and keeps its own permissions and other servers.
A unit it takes is worked in that unit's own work tree: wf never switches, commits in or cleans the session's own checkout.

## Overseeing a factory from a chat thread

`tools/wf-t3/bridge.py` is a server that makes a chat thread the overseer of a run on one or more machines.
Its `--help` says how to install and configure it, and `docs/overseer.md` is the guide it hands the thread.
All that watches a run is on one machine: `bridge.py outside-check` prints how to be told when that machine itself goes quiet.
