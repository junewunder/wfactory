# wfactory

Give your coding agent the checks you trust. Describe them in one file,
`wf.toml`, and wf serves them to sessions in your repository over MCP.
The command's exit status tells you whether the work passed.

## Start a harness

Try one file, `wf.toml`, in any Git repository without committing anything.
Start at the top of the main checkout. On macOS, install wf with Rust
using `cargo install --git https://github.com/junewunder/wfactory --root ~/.local plain-wf`
and run `~/.local/bin/wf setup`.

On Linux (x86_64 or aarch64), once a
[release](https://github.com/junewunder/wfactory/releases) has your build,
install `wf` without Rust and see what checks it proposes.

```bash
(
  set -e
  dir=$(mktemp -d)
  trap 'rm -rf "$dir"' EXIT
  cd "$dir"
  url=https://github.com/junewunder/wfactory/releases/latest/download
  curl -fsSLO "$url/SHA256SUMS"
  archive=$(awk -v cpu="$(uname -m)" '$2 ~ cpu "-unknown-linux-musl" {print $2}' SHA256SUMS)
  curl -fsSLO "$url/$archive"
  sha256sum --check --ignore-missing SHA256SUMS
  tar -xzf "$archive"
  install -D "${archive%.tar.gz}/wf" ~/.local/bin/wf
)
~/.local/bin/wf setup
```

Inspect the scripts behind the proposals. You decide which commands can
judge a change. If wf finds none, adapt its example to your test command.
Register the server in your personal Claude Code settings.

```bash
~/.local/bin/wf setup --private --app claude-code
```

Copy each check table you chose into `.wf/private/wf.toml` below
`format = 1`. Open a fresh Claude Code session here and ask it to run one
by name with `run_check`.

To undo the trial, close the session and preview what wf will remove.

```bash
~/.local/bin/wf remove
```

Confirm only if you're ready to delete your private file too.

```bash
~/.local/bin/wf remove --yes
```

Follow the [harness guide](docs/harness.md#starting-a-harness) to share
the file or add jobs and guides. A Rust factory earns its keep when you
want lanes to claim work, start sessions and land checked changes unattended.

## The idea

A Rust factory is a program built on the `wf` crate that runs the workflow
you choose for your repository.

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
            // it needs the operator, hands back, went silent…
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
[what is missing](docs/harness.md#where-a-session-someone-opened-gets-less) is
listed.

**wf restricts only where it makes a promise.** It fixes what a promise
needs, such as work running only inside a claim. The rest is the factory's
own Rust.

## Status

On macOS and Linux, sessions you start yourself can use MCP tools, checks,
jobs, guides and guards. On macOS and on Linux without a user service
manager, wf runs jobs under its own supervisor. See `job room --help`
for how to choose the runner.

Lanes and landers need Linux with a systemd user session, as do `up` and
`down`. A session can still take a unit without systemd. If its program
hands work to wf's lander, the work waits to land.

The project is young. Lanes, landers,
scopes (parts of the repo that each land under their own checks), review
sessions, questions to the operator, jobs and child units a unit waits on,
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
