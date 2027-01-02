---
name: harness-anything
description: "Use in any repository built on wfactory (wf), or about to be, before you write one of these yourself: a cache of slow results, hooks or a watcher that tells or stops an agent while it works, a memory limit, lock, queue or wait for heavy commands, a runner for agents, a style guide or rules for agents. wf has them. Also for building, auditing or upgrading a harness: wf setup, moving scripts into a project's own command, giving agents domain tools and checks, or making a workflow run unattended."
---

# Harness Anything

Build a wfactory harness that lets the next agent do one real piece of work, inspect the result and correct it.
Put the project's knowledge in its tools and checks.
Use wf to coordinate work and record evidence, and leave room for judgment where a command cannot decide.

**Look in wf before you write a mechanism.**
`<factory> harness-anything --help` maps what gets made by hand to the call that does it, and works from any project's own command.
These are made by hand most often.

- Results kept under a hash of their inputs: `wf::Cache`. Many small ones, such as one for each function or file: its `get_or_build_each`, or `kept_results::Results` in a crate that does not depend on wf.
- Something said to an agent after an edit, or a call or a stop refused: `Factory::on_hook_where`, `Factory::guard` and `Factory::refuses_a_stop_at_most`, not an agent app's own hooks.
- `systemd-run`, `flock`, a look at free memory or a loop around `sleep`: jobs, with slots and `memory_needed`.
- A style guide, a template or rules in AGENTS.md: a check for each rule that code can judge, with a message that names the fix. Write prose only for what no check can judge.

**Where wf does not fit, extend it in the repo you are in.**
Ideas from projects are how wf grows, so a misfit is worth as much as a fit.

1. Tell the person what does not fit, with the case that shows it.
2. Look for a way to get there through wf's public calls. Keep using the parts that do fit.
3. Put what is missing in a module of the harness with `pub fn register(factory: Factory) -> Factory`. Keep the project's own names, paths and rules out of it and pass them in, so that another repo could take the file as it is.
4. Register it with `Factory::extends_wf(name, what wf lacks, register)`, and give it a test.
5. If it cannot be built from outside wf, say which call wf would need, and build the smallest thing that works until then.
6. Once it has worked on a real task, offer the person to bring it to wfactory. wfactory's repository is public, so leave out anything private.

`<factory> unused` lists a repo's extensions. On an upgrade, drop each one that wf has by now.
Say this in the brief of every agent you start, since it sees only what you write there.

Start from the requested outcome.
For an audit, return findings with reproductions and leave the project as it is.
Edit, build and run in a disposable copy. If the checkout has uncommitted work, copy that too, leave out its `.wf`, and say whether each finding is in the committed code.
An audit needs the next two sections and the check trials in "Prove a fresh session can use it". Read the others when a finding calls for them.
For a build or upgrade, implement and exercise the useful parts within the authority given.
For a run, agree on the finish line, budget, stopping conditions and what may land.
If the goal goes beyond the first example, track what remains against the original request.

`wf` below is the ready-made program.
`<factory>` is the project's command, which can itself be `wf` with a file.
Inspect unfamiliar code and launchers before running them.
Check `command -v wf`, `wf --version` and `wf --help` outside the project and inside it.
The installed program can be old, and a project can pin a different version.
If wf is missing, follow [wfactory's setup instructions](https://github.com/junewunder/wfactory#set-it-up).
Offer the person `wf harness-anything --install`, which gives this skill to their sessions in every repository.
To try a newer build without replacing anyone's installation, run `cargo build --locked -p plain-wf` in a trusted wfactory checkout.
Use the resulting `target/debug/wf` by absolute path in the target repo and check its version there.

## Find the work before designing the harness

1. Pick a representative task, the real input and the artifact or behavior someone cares about.
   Trace how it gets made, inspected, corrected and delivered today.
   Look at CI, contributor instructions, tracked executables, task runners, scripts, notebooks and what calls them.
   Use history to find which helpers survived, what broke and why others went away.
   For a new niche, do a few examples by hand with existing tools and compare other projects' workflows where available.
   Keep reusable domain operations separate from the paths, fixtures and policy of this one project.
2. Mine the history you may read for repeated calls, work before the first edit, costly retries, corrections and claims of success followed by fixes.
   Read around the calls to recover the intent.
   Use `wf report instructions --checkout .` to see what different apps load.
   With Claude Code history also use `wf report tools --checkout .` and `wf report heavy-commands --checkout .`.
   These two reports leave out Codex. Read its sessions under `~/.codex/sessions`, choosing the ones whose recorded `cwd` is this project.
   With other apps use available chats, logs and CI failures.
   Keep transcripts, secrets, machine details and raw logs private.
   Without history, observe a trial and label guesses.
3. List the corrections from the whole history and group them by what the agent could not see or got wrong.
   Work on a group that recurs or cost the most. The latest complaint is one entry in the list, and may already be fixed.
   Take a few bugs from that group and ask which of today's checks would catch them.
   Replay a failing input or reintroduce the mistake in a disposable copy.
   If the bad version was never committed, rebuild it from the edits in the session's log.
   Which single missing observation or check would have prevented the most rework?
   A frequent search may be ordinary exploration, while one silent false pass can justify a tool.

For a harness meant to work across projects, take the first working version to a second project.
Keep what transfers in one versioned library or program that projects can pin and update.
Let each project supply its own setup, data and acceptance criteria.
Try a third task without the original author's directions before calling it general.

## Find what the project and wf already provide

First look in the project.
Find the actual launcher, MCP server and hooks, shared or private `wf.toml`, Rust manifest, lockfile and `Factory::new` registrations, including calls made by libraries.
The command may have the project's name and live outside `harness/`.

- Run `wf repo-checks --no-sessions` and `wf setup --all` from the checkout for a first inventory.
  Omit `--no-sessions` to include permitted local Claude Code history.
  Read the skipped and unrecognized entries.
  Read the scripts `wf setup` lists to inspect. It finds them by a `#!` line or an entry point, so look for other helpers yourself.
  After inspecting a suggested command, use `wf try-checks NAME` with permission to time it in a clean worktree.
- For an existing harness compare `<factory> --version`, `<factory> --help`, `<factory> describe --json` and the source of each relevant unit program.
  Describe shows what is registered, and a program can choose more checks, jobs and inputs at run time.
  Older builds leave the project's own commands out of describe, so read those in help.
  Compare what a session someone opened gets with what a lane's session gets.
  If plain wf is waiting for trust, inspect the file and use `wf verify` to check references without executing it.
- On an upgrade record the old wf revision and change note number first.
  For a pin, inspect `<factory> update --check` and the new build's `changes --after NUMBER`.
  Review the actual pin, lockfile, launchers and running build separately.
  With an installed Rust factory's shim, `--running status` asks the build running the factory.
  An open run keeps its copy until `up` moves it.
  After rebuilding, use `<factory> unused --since OLD_WF_REV` for a pinned Rust factory and `<factory> unused` for older omissions.
  This covers calls with notes. Check uncertain ones in the source.

Then look in wfactory before adding code.
Read `wf harness-anything --help` for the map from manual work to existing features.
Older builds have it in `<factory> unused --help` or `crates/wf/by-hand.txt`.
Use [wfactory](https://github.com/junewunder/wfactory) at the project's revision for the paths below.
Check promises and traps in `docs/harness.md`, the individual command's help, public exports in `crates/wf/src/lib.rs`, `crates/wf/calls/`, examples and tests.
Distinguish an API in wf from an optional crate or a command only wfactory's own factory registers.

For each important workflow show the observed problem, what already handles it, the missing project work, who needs it and how to prove it works.
Explain what you would leave alone.
Resolve open choices with the operator, especially private versus shared setup, agent app, expensive actions and decisions only a person can make.
Group the questions only a person can answer, such as how to reach a useful starting state and which devices are safe to use.
Keep sign-ins in the person's terminal. For a session with no unit, see the `run_by_person` tool.

## Build the smallest useful path through the real system

**A repository with checks, jobs, tools, guards or guides can start with a file.**
Use `examples/harness-files/` and `wf wf-toml`, which prints an entry of each kind to copy.
Show the proposals and omissions.
Leave accepting proposals and granting trust to the person.
`wf setup --accept NUMBERS` writes the chosen proposals to the shared file and records the others shown as declined, so with `--all` it declines everything not chosen.
For a private trial, `wf setup --private --app APP --accept NUMBERS` sets up Claude Code or Codex and writes them to `.wf/private/wf.toml` instead.
Give `--all` with `--accept` if the numbers came from `wf setup --all`.
It can change personal server settings and installs no hooks.
Use only the agreed entries and check `wf remove` before undoing a trial, since removal can take the private file too.
Sharing a trial with `wf setup --share` moves the file and guides.
For a shared plain wf server follow `wf write-launcher --help`, have the person review the pin, file and scripts and run `wf trust` themselves.
Never move shared commands into private configuration to evade trust.

**One lookup can be the whole harness.**
Suppose a team translating station signs already uses `tools/sign` to look up a label in every language.
An editor needs to compare the wording before approving a sign. This is a complete `wf.toml` for that lookup.

```toml
format = 1

[tool.sign]
description = "Show the translations of one station label before editing or approving it."
command = 'tools/sign --id="$INPUT_ID"'
time = "5s"

[tool.sign.input.id]
type = "string"
description = "Message ID from the source language, such as track."

[[tool.sign.example]]
input = { id = "track" }
contains = "es: Vía"

[[tool.sign.example]]
input = { id = "unknown" }
refused = true
contains = "Unknown sign"
```

Adapt the command and both examples to a real program and known inputs.
Read JSON on stdin or use a quoted input variable in a shell command as above.
Use `folder` for a stable fixture when the live data changes. See `<factory> try-tools --help`.
If signs sometimes disappear, add a `[check.NAME]` comparing label IDs. Use a `[job.NAME]` for an expensive render.
Give each a `command` as an argument array and a `time` measured on the real task.
The editor still judges the wording.

**Give a project with its own workflows its own command.**
Extend the existing Rust factory or use `wf write-crate NAME` beside a shared file and follow its output.
It keeps reading the file.
Inspect the new server entry and dependency pins before sharing.
The generated manifest pins both wf and guides to the running build's commit in the public wfactory repository.
A local build can name an unpublished commit. Use a revision everyone can fetch.
Before committing, run the check `write-crate` prints, which resolves the pin with an empty Cargo cache.
Review what the crate will execute, since the plain wf trust prompt does not protect a Rust program.
In `examples/starter/src/main.rs` a CLI command and a session tool share one implementation.
Use that pattern for actions people and agents both need.
Move repeated orchestration, argument checks and reporting into the factory's Rust.
Keep a specialist library, host plugin or existing reliable tool doing what it does well.
Migrate callers and compare behavior before removing old entry points.

Choose by what went wrong.

| Observation | What to build and test |
| --- | --- |
| The agent cannot see or operate the target | Expose inspect, act, capture, reset or replay through `Factory::command` and where useful `Factory::tool` with a narrow schema. Choose who gets the tool with `ToolFn`. Say when to call it in its description. Give a bounded answer, the first difference and a path to full evidence. |
| A mistake survives to the result | Use a check that names the mistake and remedy. Scope it with `for` and `not_for`, include shared inputs, and use `ready` to point to missing prerequisites. In Rust these are `covers`, `does_not_cover` and `only_when_ready` on `OperatorCheck`. A check with no scope counts for every file, so `needed-checks` can report all passed on a file no check opens. Give a quick focused test alongside the full gate. |
| Tests pass while the defect remains | Run the new test against the old behavior. See `Factory::proves_new_tests` for doing this in a session. Check that the test fails for the right reason. A test written with the fix can share its misunderstanding, so take the expected result from the person's request and compare everything the action could change, not only the field it was meant to change. |
| Work gets handed back unchecked | Inspect `Factory::tells_a_session_what_it_left_unchecked`, `Factory::deciding_files` and `Factory::left_to_ci`. Test a change to the checks themselves. Make the policy for blocking commits explicit before installing any Git hook. |
| A command can do damage immediately | Use a guard that names the safe alternative. Test both harmful and legitimate calls. Warn on ambiguous cases. Use a scoped guide for judgment and context, and keep always-loaded rules short. |
| Builds, analyses or renders compete | Measure a job with `job show` and inspect `job room`. A named slot limits nothing until it has a number: give it one with `Factory::slot`. Consider `Factory::job_target`, `Factory::checkout_job`, `Factory::dev_server` and `Factory::job_variables`. Check readiness, cancellation and cleanup. |
| Expensive work repeats | Separate check reuse from artifact caching. Use `wf::Cache` as in `examples/cache-factory` for deterministic steps. Where one change touches a few of many results, each slow to make, use `Cache::get_or_build_each`, or `kept_results::Results` in a crate that does not depend on wf. Where it changes them all, keep one entry. Include source, tools, settings, dependencies and relevant environment. Prove a hit and a miss after changing an input. Keep timeouts and incomplete runs out of reusable successes. |
| Sessions lose context or collide | Inspect the registrations in `crates/recaps`, `crates/together`, `crates/plans` and `crates/pulls` before building handoffs, coordination or PR polling. |

For example, a preview command should identify the build, open a clean scene, play the requested steps and return the frames around the first mismatch.
Try a stale build, two simultaneous runs and a crash. Check the user's files are untouched and temporary resources are released.
Check frame count and timing mechanically.
Show the transition to someone who can judge it, using `Factory::check_by_eye` when a person must decide.
An attractive image from yesterday's build is a failed rehearsal.

## Prove a fresh session can use it

- Check wiring with `<factory> verify`, inspect what it could not judge, and run `<factory> try-tools --require-examples` for script tools.
  For a Rust factory review `<factory> install --help` and `<factory> mcp --install --help` for the chosen app.
  Check `<factory> guards list` and the relevant guide cues separately.
  For file-based guides put `guides = true` above the tables and follow `wf guides list --help`.
  In a shared file that command appears only after the person has run `wf trust`.
  Confirm the app actually invokes the hooks for guards and guides.
- Only run `<factory> doctor` after inspecting and trusting the server it starts.
  It probes the shared entry. For a private one use `wf doctor --app claude-code` or `wf doctor --app codex`.
  If the client lists a server with no tools, check which directory it started in.
  The private Codex launcher offers nothing outside its registered checkouts. Try the same lookup from a session in the project.
  On Linux without a systemd user manager wf picks its supervisor for checks and jobs by itself.
  If doctor's jobs finding is broken, follow the fix it prints there.
  Setting `job_runner` in `machine.toml` affects every factory for that account, so get permission and make sure no jobs are running first.
  In a new session in the intended app, list and actually call the domain tool.
  Where offered, run a check with `run_check`, start a job with `start_job` and follow it to completion.
  Exercise a matching and a nonmatching edit or call.
  If you can only test the server directly, say which app behavior remains untested.
- For each check, try good work, a plausible defect and a missing prerequisite.
  Require a pass, an actionable failure and no verdict respectively.
  Map setup failures to a code in `wf::COULD_NOT_RUN`, such as 75.
  Use `<factory> run-check NAME --restart` to force a fresh run, especially when a prerequisite or output is ignored by Git.
  Verify which build, input, worktree and artifact each answer belongs to.
  Inspect `<factory> needed-checks` and `<factory> verified` on the final files.
  For each changed file, name the check that would fail if that file were wrong.
  If the change touched what judges the work, review that change and replay the defect against the new check.

## When work should run unattended

Start here only when the task needs it.
Keep the useful tools available without a unit.

1. Define a unit with a concrete input, outcome, independent evidence and stop rule.
   Choose wf's queue, `Factory::issue_lane` with `Hand::issue_needs`, or a custom source as in `examples/two-trackers`.
   For GitHub distinguish who may approve work with `Gh::labels_from` from whose text may reach agents with `Gh::words_from`.
   Let wf claim work and supply isolated worktrees.
   Put deterministic steps in the program, spending model calls where judgment helps.
2. Journal changing observations with `cx.observe`, gather context with `cx.gather` and give it through `Ask::read_first`.
   Pair `Factory::operator_check` and `Factory::operator_job` for ordinary sessions with `Ask::may_run` and `Ask::may_start` where the unit needs them.
   Offering a check does not enforce it.
   Run the gate on the candidate, keep independent cases outside the worker's control and bound repair and review attempts.
   For example, when porting a library compare the two implementations on withheld inputs and return a small counterexample.
   Record which original, inputs and dependencies each result covers. Change one of them and show which results need checking again.
   Set per-unit budgets with `Factory::max_session_time` or `Factory::max_tokens` where useful.
   Escalate real choices and preserve progress on interruption.
3. Decide how results reach their destination.
   A finding can finish with evidence.
   For commits handed to the lander use `Factory::program_with_lander` and `cx.hand_off`.
   For PRs review the initial candidate separately from repairs. `PullRequest::review` only sees fixes.
   Check merge authority and required statuses. Without CI see `RunCheck::posts_status` and `cx.check_reviewed` in `docs/harness.md`.
   Rehearse success, rejection and correction with `test_factory::rehearse` as in `examples/two-trackers/tests/change.rs`.
   Interrupt and resume a disposable run to check replay.
   See `examples/toy` and `examples/py-to-rs-factory`.
4. Try one unit via `take` before scaling.
   Lanes and landers need Linux and a systemd user session.
   Check `<factory> up --dry-run --lanes 1`, the actual build, queue and landing path.
   Start real work only when authorized.
   Give an overseer a job, wake path, stop condition and escalation route using `docs/overseer.md`.
   Follow `status`, `news --wait`, questions and landings through the agreed outcome.
   Use `why` and `tracker show` to diagnose delays before intervening.
   Check the original goal again when the queue empties.

## Measure the difference

Repeat the task with the harness and try a comparable fresh case without coaching.
For a reusable harness, compare agents with and without it on similar tasks, with the same budget and an independent way to judge the result.
Judge the harness by what those runs did and produced. An agent's account of what helped it, or of what it would have done otherwise, is not evidence.
Compare correct results, missed defects, manual calls, time and resource use against the original workflow.
Use `report tools --since 7d` and `report served-tools --since 7d` on recorded runs.
Where the project has registered `friction offered`, compare `--sessions lanes` with `--sessions opened` for permitted Claude Code history.
Distinguish an unused tool from one the agent never got, one too new to judge and one whose work the agent did by hand.
If agents still go around a tool, investigate discovery, speed, missing inputs and misleading answers before adding instructions.
Report what the person can try now, what wf actually ran, what still needs judgment or permission, and where the harness did no better.
