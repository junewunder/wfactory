# What wf does, and how to start a harness with it

For an agent asked to set up a wfactory harness in a repo, add to one, or work inside one.
This page holds only what no other source says: the model, what wf promises, when a harness is worth it and how to start one.
How each thing behaves stands at its source: `<factory> --help` and each command's own help, the API in `crates/wf/src/lib.rs`, the factories under `examples/`, the messages wf prints, and the names of its tests.
`<factory> unused` lists calls on `Factory` that a factory does not make, with what each gives.

## The model

wf is a framework for a repo's own harness.
The repo gets one Rust program, its **factory**, built on the `wf` crate, and that binary is the harness: it holds the work, starts sessions on it, serves every session's tools and shows what is going on.
The person the factory works for is its **owner**.

- **Unit**: one piece of work, with a kind, a title and body, and a JSON payload the factory reads typed.
- **Tracker**: where units come from: wf's own queue, GitHub issues, or anything the factory can list.
  A **kind of lane** is a name and a function that says what a lane works next.
- **Program**: the Rust function that works one kind of unit.
  Each step is journaled, so a killed program replays to where it stopped: read what a step depends on with `cx.observe`, or the replay may see something else.
- **Session**: a step in a program, as running a command is.
  The program decides what it is asked, what it is handed to read, which checks and jobs it may run, and what happens to what it hands in.
- **Check**: a command whose exit status judges the work.
  A session's word never does.
- **Lane**: a process that takes one unit at a time and runs its program in a git work tree of its own.
- **Lander**: a process that takes what lanes hand off, rebases it, runs the landing checks on that commit and pushes it.
  A unit can land through a GitHub pull request instead, and a **stack lander** lands many of those under one check.
- **Job**: any detached process the harness starts and finds again by name: a session, a check, a build.

A session reaches the harness through one server, `<factory> mcp`.
A **lane's session** is a headless worker that a program started.
An **owner's session** is one a person opened in the repo: it gets the factory's ground rules and tools, and can `take` a unit, which runs that unit's program inside the session's server.

## What wf promises

wf restricts only what a promise needs.
Everything it promises nothing about is the factory's own Rust.
`cargo xtask ledger` lists the faults each promise was tried against and the tests that show it.

- A unit is worked only inside a claim, by one holder at a time.
  A claim on a GitHub issue holds across machines.
- Only checked work lands, on the commit the checks ran on.
  That covers what wf lands: a session with the whole shell can push with the owner's sign-in, and only a branch rule on the host refuses that.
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
- A branch on the remote is deleted only where the factory asked for it or the owner did, and only while it holds nothing but what wf landed.
- `status --machine`, with no name after it, changes no file of any factory it shows.
- A command that answers from the state, such as `status`, `news` or `job list`, makes nothing where there is none, and says where it looked.
- Git ignores the state directory, wherever in the repository it is, but `git clean -x` still removes it.
- A backup has its name only once it is whole.
  Uncommitted work is in no backup.
- A restored factory goes on from its backup.
  wf stops no factory on another machine, and two that go on from one backup work the same units.
- Text on GitHub reaches a session only from the accounts `Gh::words_from` names, by default everyone.
  That does not cover a `gh` that a session runs in its shell.
- A command a session hands to a person runs at most once, after a yes in that person's terminal, and wf keeps nothing it read or printed.
- Every state change is logged by the one function that makes it, and so is every tool call of a lane's session.
  Known passwords and tokens are left out, but the log is still not fit to share.
- A cache entry is what one writer committed under a key wf hashed from the inputs the factory declared, and it never changes.
  It promises nothing about an input left undeclared.
- The `wf.sh` that `wf write-launcher` writes runs only a `wf` whose archive had the checksum the script holds.

## When a harness is worth it

Suggest one when the repo shows these signs:

- **Scripts are piling up**, each enforcing the same rule its own way.
- **Merging is getting slower.**
  Branches wait on each other, checks run again after every rebase, or landed work breaks the branch.
- **Changes cost more tokens than they used to**, because sessions spend more calls finding out what is true before the first edit.
- **The same correction keeps being given**, to one session after another.
- **Sessions say done on work that is not.**
- **Sessions get in each other's way**: two work one issue, or their builds take the machine's memory together.

What it costs: a Rust crate in the repo that the repo then owns, a Rust toolchain wherever it is built, and Linux with a systemd user session.
Steps 1 and 2 below are the small part, one crate that serves tools to the owner's sessions with no lanes or units, and a repo can stop there.
Programs, checks and lanes are code to maintain, and a check that fails good work holds the lanes up.
Leave it out where no command can judge the work, or where there are too few sessions for anything to recur.

## Starting a harness

1. **Mine.**
   `wf report tools --checkout DIR` ranks what past Claude Code sessions in the repo spent their calls on, and `wf report instructions --checkout DIR` lists the instructions every session carries.
   `wf report heavy-commands --checkout DIR` writes the lines that make a job of each slow command that sessions keep typing.
   Plain `wf` comes from `cargo install --path crates/wf` in a checkout of wfactory.
   Read a sample of the surrounding calls: what was the agent after, and could the factory do that before asking it?
2. **Remove work from the session.**
   Leave exploration of the checkout to the agent.
   Start with what is missing from the checkout and with decisions that depend on other sessions.
   Create the crate with `cargo run -p starter --bin write-factory -- REPO NAME --git URL --rev REV` in a checkout of wfactory, run the `install` and `mcp --install` it prints, keep its everyday guards, and replace its other samples with the repo's own:
   - an assignment spread across a tracker and its discussion → `cx.gather`, given to sessions through `Ask::read_first`;
   - a lookup of something the agent cannot get locally → `Factory::tool`;
   - a small lookup that sessions keep writing as a script → that script in a folder given to `Factory::script_tools`, with an example and [the check that runs it](#a-check-that-runs-the-examples-of-script-tools);
   - a slow lookup whose answer depends only on files → `reads` in its declaration, or `SessionTool::reads`;
   - several `gh` calls to learn why a pull request is not merged, or what the repo asks of one → `pulls::register` of `crates/pulls`;
   - steps of a plan ticked and since broken, or done and never ticked → `plans::register` of `crates/plans`;
   - a command that judges work → a `RunCheck` in the program's gate and in `Ask::may_run`, and `Factory::owner_check` for an owner's session (a formatter: `OwnerCheck::fixed_by`);
   - a heavy command → a `Run` in `Ask::may_start`, and `Factory::owner_job` for an owner's session (one that must outlive the session: `Factory::checkout_job`; one that needs a token, a display or a virtual environment: `Factory::job_variables`);
   - one test file run in the shell → `Factory::job_target` with the function of `crates/test-targets` for Cargo, pytest, Vitest, Jest or a `go test` with no flag of its own;
   - a slow command whose result depends only on its inputs → `wf::Cache`, as in `examples/cache-factory`;
   - a mistake sessions repeat → a check whose message names the fix;
   - one kind of command or edit to stop before it runs → `Factory::guard_pack` with a pack of `guards::packs`, or `Factory::guard` for one of the repo's own;
   - what a session must know when it touches certain files, commands or libraries → a guide, with `guides::register` of `crates/guides`;
   - something to tell at a set moment in every session → `Factory::on_hook`, as in `examples/hook-factory`, or `Factory::start_line`;
   - which files each session changed, and what one did that nobody remembers → `crates/together` and `crates/recaps`;
   - a session that looks up again what it did before its conversation was compacted → `recaps::register_after_compaction`;
   - a question a person already answered in another chat → `recaps::register_hook`, whose recaps `past_answers` searches;
   - a session that reasons from a file someone else has changed since → `together::tells_of_changes_elsewhere`;
   - two sessions asked to work the same issue → `together::register_same_issue`;
   - two sessions changing one uncommitted file of one checkout → `together::tells_of_shared_files`;
   - a session that stops with its own work uncommitted, stashed or unpushed → `recaps::tells_a_session_what_it_leaves`;
   - work that must go on in another session or another app → `recaps::register`, whose `sessions hand-over` prints what the next session needs;
   - what units cost and what sessions stumble over → `crates/cost` and `crates/mining`, as in `examples/toy`;
   - a rule no check can hold → a line of `Factory::ground_rules`.
     Every session pays for those, so keep them few.

   Then open a fresh session and try the jobs and tools.
3. **Name the checks.**
   `wf repo-checks` lists the repo's, and `wf try-checks` tries them.
   Decide with the owner which commands say a unit is done.
   Done when each runs from a clean work tree and fails on work known wrong.
4. **Write one kind's program and work it by hand.**
   Rehearse it in a test first, with `test_factory::rehearse` as `examples/two-trackers/tests/change.rs` does.
   Then add a few units and `take` each in an owner's session.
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
   Keep wf's queue, use `Factory::issue_lane` for GitHub issues with a label and schedule `Hand::issue_needs` beside it, or name a kind of lane whose function lists the owner's tracker.
   Set `Gh::labels_from` where people with only triage access, issue forms or workflows can apply that label.
   Done when a take claims the item the owner expects.
6. **Start lanes.**
   `up --dry-run` says what is missing.
   Run `up` with one lane, and read `status` and `news --wait` until the first units land unattended.
   Add lanes once the queue outruns one and finished work does not already wait to land.
7. **Mine again.**
   Run `report tools --since 7d`, `report served-tools --since 7d`, and with `crates/mining` `friction list`, `friction sent-back` and `spent unit`.
   Look for a repeated detour around a check or job, offer what several sessions run by hand as a job, and turn each correction into a check.
   Then see whether the detour is gone.

To move a factory to a newer wf later, run `<factory> update`.

### Whether a rule is a guard, a check or a guide

- **A guard** is for a call that does its harm as it runs, such as one that discards uncommitted work.
  The call, or a quick look at the state, must tell wrong from right, and the refusal must name a way that works.
  Let it warn where the call is sometimes right, and refuse where it hardly ever is.
- **A check** is for a mistake that shows in the files and can still be mended there.
  It judges the result whoever made it, where a guard sees only calls of sessions with hooks, and of scripts only uncommitted shell and Python.
  When both could hold a rule, take the check; one that is also costly at once can have both.
- **A guide** is for what no command can judge: why a part is built as it is, or what to weigh.
  It stops one call at most: leave no rule that must hold to it alone.

### A check that runs the examples of script tools

A script tool breaks without a sound when a file it reads moves.
`<factory> try-tools` runs the `[[example]]` tables of the declarations, and its `--help` says what one may hold.
Declare it with the manifest of your factory's crate:

```rust
fn script_tools_answer() -> RunCheck {
    RunCheck {
        name: String::from("script_tools_answer"),
        command: ["cargo", "run", "--quiet", "--manifest-path", "harness/Cargo.toml", "--", "try-tools", "--require-examples"]
            .map(String::from)
            .to_vec(),
        time_limit: SignedDuration::from_mins(10),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
    }
}
```

Put `Check::Run(script_tools_answer())` in the gate of each program that can change a script or what one reads, so that it runs before the change lands, and give it to `Factory::owner_check` for an owner's session.

## Where an owner's session gets less

An owner's session should get what a lane's does.
Today it does not, in these ways:

- **Its checks are the ones named for it.**
  With no unit, `run_check` runs only what `Factory::owner_check` names.
- **Its calls are logged late, and some never**: those made while no server ran, or before a server that was killed, and those of a session in plain Codex.
- **Its waits need a command in the background.**
  wf cannot continue a session a person opened, so the answer to `submit` or `start_job` gives a command whose end wakes it.
- **A session it starts is its child**: it cannot take a unit or reach its parent's jobs.
- **No limits or pauses.**
  It has no time limit, and is held back by the plan's usage only with `Factory::holds_takes_while_paused`.

By design, it has no `ask_owner`, since the owner is there, and keeps its own permissions and other servers.
A unit it takes is worked in that unit's own work tree: wf never switches, commits in or cleans the session's own checkout.

## Overseeing a factory from a chat thread

`tools/wf-t3/bridge.py` is a server that makes a chat thread the overseer of a run on one or more machines.
Its `--help` says how to install and configure it, and `docs/overseer.md` is the guide it hands the thread.
All that watches a run is on one machine: `bridge.py outside-check` prints how to be told when that machine itself goes quiet.
