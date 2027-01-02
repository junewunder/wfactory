# wfactory

Coding agents don't need pages of instructions anymore, but they still need
help figuring out if their work is right. And when many agents work in one
repository, something has to orchestrate them. Normally that's either you or
another agent, spending tokens on it. **wfactory is a Rust library and
command-line tool for building your own harness: the program that orchestrates
your agents and enforces your repo's checks.**

wfactory is in beta, so expect things to change. I use it for projects big and
small, from [gbaa](https://github.com/junewunder/gbaa), about 250,000 lines of
Rust that turns Game Boy Advance games into native programs, to
[Cutlet](https://github.com/junewunder/cutlet), a video editor of about 6,000
lines. wfactory's own harness is built with wfactory too.

## Set it up

Give your agent [Harness Anything](.agents/skills/harness-anything/SKILL.md),
the skill for building or improving a harness. Try this prompt.

```text
Set up wfactory here using Harness Anything from
https://github.com/junewunder/wfactory/blob/main/.agents/skills/harness-anything/SKILL.md
Study our scripts and recent fixes. Show me one task you'd make easier
and how you'd catch a past mistake. Ask before adding anything.
```

<details>
<summary>Or try it yourself without committing anything</summary>

You need Git 2.34 or newer; lanes need 2.40 or newer.
On macOS with Rust 1.100+, run
`cargo install --git https://github.com/junewunder/wfactory --root ~/.local plain-wf`,
then `~/.local/bin/wf setup` from your repo's main checkout root.

On Linux (x86_64 or aarch64), run this there to install wf without Rust
and see the checks it finds.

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

Choose checks that can judge a change. Put their numbers in place of `1,3`
to write them into `.wf/private/wf.toml` and add wf to your Claude Code
settings:

```bash
~/.local/bin/wf setup --private --app claude-code --accept 1,3
```

Open a new Claude Code session and ask it to run one with `run_check`.

To undo it, close the session and see what wf will remove:

```bash
~/.local/bin/wf remove
```

Then remove it, your private file included:

```bash
~/.local/bin/wf remove --yes
```

</details>

## Use it in every repo

Once `wf` is installed, give the skill to every session you start, in any repo:

```bash
~/.local/bin/wf harness-anything --install
```

Without it, agents that don't know wfactory well write their own caches, locks
and hooks, even in a repo where wfactory already has them. The skill always
comes from the `wf` you have installed, so you only do this once.

To move to a newer `wf`, install it again the same way. If your repo has a tool
of its own, run that tool's `update` instead: it moves the repo to the newest
wfactory on a separate branch, and commits only if your harness still builds
and passes its tests.

## Your scripts are already a harness

If you work with coding agents, your repo has probably collected some Python
and Bash scripts for running, testing and inspecting your project. **Those
scripts are your repo's harness.** They already know a lot about how your
project works, and wfactory gives you a framework for organizing them into one
command-line tool that belongs to your repo, for you and your agents to share.

This repo's tool is called `wfactory`. These are some of the commands we added
while building it:

```sh
wfactory friction list   # what do agents keep getting stuck on?
wfactory spent jobs      # which tests and builds use the most time and memory?
wfactory flaky-tests     # which tests failed, then passed when run again?
wfactory overlap         # which waiting issues touch files an agent is changing now?
```

Those sit beside the commands every wfactory tool comes with, like `run-check`,
`status` and `job`. Your repo's tool gets the same ones, plus whatever your
project needs.

## What you don't have to build

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/parts-dark.svg">
  <img src="docs/images/parts-light.svg" width="830" alt="The parts of a factory. Lanes claim issues from the tracker, and an agent in each lane works on one. Finished changes go to the lander, which merges them into your main branch. The overseer watches the lanes and brings you questions. Under every agent, including the ones you start yourself, are room in memory, caching, checks, guards, your tools and guides for your repo.">
</picture>

**For every agent, including the ones you start yourself**

- **Memory:** heavy builds and tests wait until your computer has room, across
  every repo that uses wfactory.
- **Caching:** tell wfactory what a slow step depends on, and it reuses the
  result until one of those things changes. Checks that already passed on the
  same files don't run again.
- **Checks:** wfactory runs them itself and records the result, so "the tests
  pass" is never just the agent's word.
- **Guards:** stop a command before it runs, like one that would throw away
  uncommitted work.
- **Guides:** advice about one part of your repo reaches an agent only when it
  touches those files.

**For many agents at once**

- **Lanes:** each lane takes one issue at a time and works on it in its own Git
  work tree. Two lanes never get the same issue.
- **Claude and Codex together:** one can write the change and the other review
  it.
- **Merging:** finished changes are tested together, then merged. If the group
  fails, wfactory works out which change broke it.
- **Undo:** back out one merged change, through the same checks it came in by.
- **Usage limits:** lanes pause when your Claude or Codex plan runs low, and
  continue after it resets.

**For when you're away**

- **Crashes:** a lane that gets killed picks up from its last finished step.
- **Questions:** an agent that needs a decision leaves you a question, and the
  other lanes keep working.
- **Scheduled work:** run something every hour or every night.
- **Overseer:** one agent watches the whole run, fixes what gets stuck, and
  tells you how it's going.
- **Repeated work:** wfactory reads past sessions, shows you what agents keep
  struggling with, and drafts a fix.

## What a lane does

A lane is a program, so moving an issue from one step to the next doesn't cost
any tokens. Only the writing and the reviewing use an agent. This is a typical
one:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/lane-dark.svg">
  <img src="docs/images/lane-light.svg" width="830" alt="The steps of a lane: claim an issue, an agent writes the change, your tests check it, a fresh agent reviews it, and the lane hands it to the lander. A failed test or a problem found in review goes back to the writing agent. An agent that needs a decision asks you a question.">
</picture>

## Make it yours

Every part comes with a sensible default, and you can replace the ones that
don't fit:

- **Tracker:** use GitHub issues, wfactory's own queue, or any list your code
  can read.
- **Lanes:** choose the steps, the models, and what counts as finished.
- **Lander:** use ours, or write your own rules for merging.
- **Overseer:** use our guide, write your own, or do the job yourself.

When a part you need is missing, add it to your repo's harness as an extension.
`unused` lists your extensions, so after an update you can see which ones
wfactory has caught up with.

wfactory only insists on what it needs to keep its promises, like never giving
two lanes the same issue.

## Status

Checks, guards, guides, caching and your repo's own commands work on Linux and
macOS, for the agents you start yourself. Lanes and the lander need Linux with
systemd.

Not built yet:

- [lanes on a second machine](https://github.com/junewunder/wfactory/issues/113)
- [a status for each part of a repo that lands under its own checks](https://github.com/junewunder/wfactory/issues/196)
- [a session that starts from a copy of an earlier one](https://github.com/junewunder/wfactory/issues/138)

## Look closer

- [The harness guide](docs/harness.md) explains how the pieces fit together
  and what wfactory promises.
- [`examples/starter`](examples/starter/src/main.rs) is the smallest harness
  with a command of its own.
- [`examples`](examples) has more, like a harness with two trackers and one that
  caches a slow step.

<details>
<summary>Watch a small factory run, without a model or signing in</summary>

`examples/toy` is a factory that writes five functions to pass their tests.
Here `toy-worker`, a small program, stands in for the model. You need this
repo cloned, a recent stable Rust, and `python3`.

```bash
cargo install --path examples/toy         # puts toy, toy-seed and toy-worker on the PATH
toy-seed /tmp/toy                         # a bare origin, and a clone to work in
cd /tmp/toy/repo
TOY_WORKER=toy-worker toy lane --name a   # in one terminal
toy lander                                # in another, also in /tmp/toy/repo
toy status                                # units claimed, queued, done
toy tracker show 1                        # one unit's history: a failed check, the repair, the landing
```

`toy-worker` writes each function wrong the first time, on purpose. The check
fails, the lane asks again with what the check printed, and the second try is
right. In under a minute all five have landed. Stop the lane and the lander
with Ctrl-C. Every command has `--help`.

To watch a model do it, sign in to Claude Code and run
`toy-seed /tmp/toy-live`. Then in `/tmp/toy-live/repo` start
`toy lane --name a` in one terminal and `toy lander` in another.

</details>

<details>
<summary>Work on wfactory itself</summary>

```bash
cargo build
cargo xtask check   # the gate: fmt, the repo's own lints, clippy and the tests
cargo xtask lint    # only its steps that read files, in seconds
cargo xtask repeat --help   # run one test many times and see how often it fails
```

The gate passes at every commit. The reason for each change is in its commit
message.

</details>

## License

[MIT](LICENSE)
