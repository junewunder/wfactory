# wfactory

wfactory is a harness framework so you can let your agents improve
themselves.

A repo's harness is one Rust program, built on the `wf` crate, that the
coding-agent sessions in that repo work through. It holds the work to do,
starts worker sessions on it, hands each session its tools, and lets
work land only once a check you trust has passed, whatever the session said
about it.

## The idea

**The harness takes work off the agent’s hands.** Let the agent explore
the checkout with the shell. Give it the issue and discussion up front,
let wf decide when a build fits alongside other jobs, and have the
factory check and land the result. `report tools` ranks what sessions
repeat. Look for work the factory can eliminate. A frequent search may
already be the quickest way to understand unfamiliar code.

**A session is a step in a program.** Each kind of work has a program, a
Rust function in the repo's factory. Asking an agent is one call in it,
beside running a check, waiting on a build, asking you a question and
landing the result. This one, cut down from
[`examples/tool-factory`](examples/tool-factory/src/main.rs), asks a
session, checks what it handed in, and asks again with what the failed
check printed until the check passes:

```rust
fn write_notes(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let gate = [Check::Run(says_done())];
    let workspace = cx.workspace()?;
    let mut feedback = String::new();
    for _ in 0..NOTES_ROUNDS {
        let ask = Ask {
            prompt: format!("Write the word done into notes.txt.\n\n{}{feedback}", unit.body),
            may_run: vec![says_done()],
            // the time limit, the jobs it may start, the inputs to read first…
        };
        let candidate = match cx.session_until_settled(&workspace, &ask, 2)? {
            Said::Done { candidate, .. } => candidate,
            Said::Cant { why, .. } => return Ok(Outcome::Cant { why }),
            // it needs the owner, hands back, went silent…
        };
        match cx.check(&workspace, &candidate, &gate)? {
            Verdict::Pass(checked) => {
                return Ok(match cx.land(&workspace, checked, &[])? {
                    Ok(landed) => Outcome::Landed(landed),
                    Err(refusal) => Outcome::HandedBack {
                        why: format!("the landing refused it: {refusal:?}"),
                    },
                });
            }
            Verdict::Fail(findings) => {
                feedback = format!("\n\nThe last try did not pass: {findings}");
            }
            // a check that gave no verdict hands the unit back
        }
    }
    Ok(Outcome::Cant {
        why: format!("{NOTES_ROUNDS} rounds did not write done into notes.txt"),
    })
}
```

Every step is written to a journal in SQLite before it runs, so a program
killed at any point replays to where it stopped. Landing takes a `Checked`,
and only a passed check makes one, so a program that lands unchecked work
does not compile.

**Lanes work through the units.** A unit is one piece of work. A lane is a
process that takes one unit at a time and runs its program in a git work
tree of its own. A lander takes what the lanes hand off, rebases it, runs
the landing checks on that exact commit and pushes it; a unit can land
through a GitHub pull request instead.

**Any tracker.** Units come from wf's own queue, from GitHub issues, or
from anything the factory can list: a kind of lane is a name and a function
that says what to take next. wf's part is the claim, so that no two lanes
work one item, and no two machines work one GitHub issue.

**The same tools for the sessions you start.** The factory serves its tools
over MCP, to a session a lane started and to one you opened in the repo
yourself. Yours gets the factory's ground rules and tools, heavy commands
as jobs that wait their turn for the machine's memory, and `take`, which
claims a unit for your session and runs its program there, so the same
checks and landing hold for work you drive by hand. It does not get
everything a lane's session does yet:
[what is missing](docs/harness.md#where-an-owners-session-gets-less) is
listed.

**wf restricts only where it makes a promise.** It fixes what a promise
needs, such as work running only inside a claim. The rest is the factory's
own Rust.

## Start a harness

Point an agent at [`docs/harness.md`](docs/harness.md). It says what wf
promises, and the order to build a harness in: read what sessions
in the repo already spend their calls on, remove repeated setup and
coordination, name the checks, work a few units by hand, then start lanes.
It also says [when a harness is worth
it](docs/harness.md#when-a-harness-is-worth-it): scripts piling up, merges
getting slower, changes costing more tokens than they used to.

A factory lives in the repo it works, and says how it is built: its
Cargo manifest, relative to the repo's top, and its binary. Its name is
its command's:

```rust
Factory::new("myfactory").built_from("harness/Cargo.toml", env!("CARGO_BIN_NAME"))
```

Then, once, from a checkout of the repo:

```bash
cargo run --release --manifest-path harness/Cargo.toml -- install
myfactory mcp --install   # writes .mcp.json, .claude/settings.json, .codex/hooks.json and two launchers; commit all five
```

`install` puts a shim at `~/.local/bin/myfactory` that builds and runs
the factory from whichever checkout you stand in, main or a worktree, so
it is never stale. While that checkout does not compile, `down` and the
commands that only read, such as `status`, run from the newest older
build and say so on stderr. While a run is open whose state the
checkout's build could not open, as after you pull a change with another
store version, the commands that read the state or act on the run, such as
`status`, `hold` and `down`, run from the run's own build in the same way,
with no build first. On a stranger's branch, such as `gh pr checkout`
leaves, it runs the main checkout's build and nothing of the branch, or
stops and says how to run the branch on purpose. A branch that follows
any remote but the factory's own, `origin` unless `Factory::remote` names
another, counts as a stranger's, also when you added that remote yourself.

To take wf out again, `myfactory remove` lists what it put into the repo
and on your machine for it, and `myfactory remove --yes` removes that:
settings files nobody changed since get their former bytes back. Work that
is on no other branch, an open run or a held unit stops it first, and the
crate you wrote stays unless you add `--with-harness`.

`mcp --install` gives the sessions you start in the
repo wf's tools, and `myfactory status` says when `.mcp.json` lacks them.
When the harness does not work, `myfactory doctor` says what is wrong on
this machine, such as a missing program, and how to fix each fault.
Where the repo has a `.codex` folder with more in it than wf's hooks, or
with `--app codex`, it also writes `.codex/config.toml`, which gives Codex
sessions the same tools once you trust the project there.
Where the repo has files of Cursor, OpenCode or Gemini CLI, or with
`--app cursor`, `--app opencode` or `--app gemini`, it adds the server to
that app's project settings too. OpenCode's entry is in the form that
OpenCode 1 and 2 both read, unless the file already keeps its servers under
`mcp.servers`. Nobody has run these three in a real session yet.
It also sets the hooks of Claude Code and Codex, and those of Cursor and
Gemini CLI where the repo uses them. Copilot CLI runs Claude Code's by
itself. For these last three the hooks are written from the apps'
documentation and tried in no real session yet. The hooks call what the factory
registers with `on_hook` and `guard`, tell each session the lines it adds
with `start_line`, and with `tells_of_named_issues` say where an issue
stands when a prompt names it. That news does not reach a session in Cursor
or Copilot CLI, which take no text for the session at a prompt. Codex runs
the hooks only after you trust the project and then each hook, with `/hooks`
in a Codex session there.
With `tells_a_session_what_it_still_holds` a session whose conversation was
compacted or resumed is told its unit, its running jobs and the jobs that
ended unheard.
With `tells_a_session_when_its_job_ended` a session is told once, with its next
tool call, that a job it started has ended and how.
With `tells_a_session_what_it_left_unchecked` a session that is about to stop
goes on once if a check its own changes call for failed, still runs or never
ran, and is told which and how to run it.
With `recaps::tells_a_session_what_it_leaves` a session that is about to stop
goes on once if files it changed are uncommitted, a stash it made is still
there, or commits it made are on no remote although their branch follows one.
The factory picks which of the three it is told.
With `recaps::register` a session, or you in a terminal, can leave word for
another open session in any app with `sessions tell ID TEXT`. That session
reads it once, at its next step, with who left it.
With `tells_a_session_of_a_failure_a_pipe_hid` a session that pipes a check
into a program such as `tail` is told when the output shows that the check
failed, since the exit code is then `tail`'s.
`guards install-git-hooks` writes git hooks that ask the guards at each commit
and push, and name the checks with no pass that counts for the staged files.
With `refuses_commits_left_unchecked` such a commit is refused.
With `tells_the_person_when_tools_are_missing` the Claude Code hooks tell
you when wf's tools do not reach your session, and why. With
`fetches_the_branch_every` the hooks fetch the default branch
in the background and tell your session when it moved.
The toy below is the exception: it works a repo of its own seeding, so it
is installed with `cargo install`.

## Status

Early, and Linux only: it needs a systemd user session, though a session's
tools, checks and jobs do without one. In a container with no service manager
they run under wf's own job supervisor, and the machine file can pick it
elsewhere (the help of `job room` says how). Lanes, landers,
scopes (parts of the repo that each land under their own checks), review
sessions, questions to the owner, jobs and child units a unit waits on,
landing through pull requests, GitHub issues as a tracker, usage pauses and
`up`/`down` with a stop time all work. So does a stack lander
(`stack-lander`), which lands several finished pull requests under one gate.
Work under way is in the
[open issues](https://github.com/junewunder/wfactory/issues).

Not built yet:

- [lanes on a second machine](https://github.com/junewunder/wfactory/issues/113)
- [a status per scope](https://github.com/junewunder/wfactory/issues/196)
- [a session that starts from a copy of an earlier one](https://github.com/junewunder/wfactory/issues/138)

This is wfactory 2, written from scratch. wfactory 1, a Claude Code skill
in TypeScript, is retired and kept at the tag
[`wfactory-1`](https://github.com/junewunder/wfactory/tree/wfactory-1).

## Build and check

It needs a recent stable Rust (edition 2024). For live sessions, sign in
to the CLIs the factory uses and put them on the `PATH`. Claude Code is the
default. Codex needs a CLI with `exec --json`, `--ignore-user-config` and
per-server tool approval settings.

```bash
cargo build
cargo xtask check   # the gate: fmt, the repo's own lints, clippy and the tests
cargo xtask lint    # only its steps that read files, in seconds
cargo xtask repeat --help   # run one test many times and see how often it fails
```

The gate passes at every commit. It takes two to three minutes. Run again in the
same checkout, it skips test programs that passed within the last six hours and
can see no change since. `cargo xtask check --every-test` skips none.

## Try the toy factory

`examples/toy` is a small factory that writes five functions to pass their
tests. Try it first with no model and no sign-in: `toy-worker`, a small
program, stands in for the model. The checks need `python3`. A lane refuses to
start while `python3` or its worker's program is not on the PATH.

```bash
cargo install --path examples/toy         # puts toy, toy-seed and toy-worker on the PATH
toy-seed /tmp/toy                         # a bare origin, and a clone to work in
cd /tmp/toy/repo
TOY_WORKER=toy-worker toy lane --name a   # in one terminal
toy lander                                # in another, also in /tmp/toy/repo
toy status                                # units claimed, queued, done
toy tracker show 1                        # one unit's history: a failed check, the repair, the landing
```

The lane's scheduled function files a unit for each unwritten function.
`toy-worker` writes each function wrong the first time, on purpose. The check
fails, the lane asks again with what the check printed, and the second try is
right. In under a minute all five have landed on the origin's `main`. Lane and
lander run until stopped (Ctrl-C); `toy up --lanes 1` runs them as a
service instead, with the worker `TOY_WORKER` names in the shell you run it from.

Then watch a model do it. Sign in to Claude Code, seed a second directory with
`toy-seed /tmp/toy-live`, and in `/tmp/toy-live/repo` start `toy lane --name a`,
without `TOY_WORKER`, and `toy lander` in another terminal. The lander from
the first half lands only what is in `/tmp/toy/repo`. The sessions use Claude
Code with Haiku, so this lane refuses to start while `claude` is not on the PATH.
They take a few minutes, and a model may be right the first time.

The [reviewed toy program](examples/toy/src/main.rs) can use both CLIs.
Set `TOY_CODEX_MODEL` to a model on your plan for a `reviewed` unit. Codex
implements it, Claude reviews it, and Codex resumes for fixes. Set
`TOY_FIX_WITH=claude` to give the findings to a fresh Claude session instead.
With the model set, `cargo test -p toy --test toy live_mixed_review -- --ignored`
runs a live rehearsal in a temporary repository.

A reviewer can be wrong. `cargo test -p toy --test reviewer_audit live -- --ignored --nocapture`
has Claude review right and wrong implementations of each function, written by
a script, and prints where its first verdict and a stricter check disagree.
Set `TOY_AUDIT_JSON` to the absolute path that gets the table as JSON.

With `TOY_SCOPES=1` set, each function is a scope of its own beside a
shared one, and `toy up` starts a function's lander only while it has
something to land. Every command has `--help`. The reason for each change
is in its commit message.

## License

[MIT](LICENSE)
