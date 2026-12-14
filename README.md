# wfactory

wfactory runs a software factory: a queue of similar units of work that
Claude Code sessions work through unattended, where a check you trust, not
the session, decides when a unit is done. Porting a library is one example:
each function is a unit, and its tests passing is the check.

A factory is a Rust program of its own, built on the `wf` crate. It says
what kinds of units it has and, for each kind, a program: what a session is
asked, which checks judge the result, and what the unit waits on. The
harness holds the queue in SQLite and runs lanes (each works one unit at a
time, in its own work tree) and a lander, which rebases each finished unit,
runs its landing checks again and pushes it or lands it through a pull
request. A factory may also split its files into scopes, one of them
shared: a unit may change only its scope's files, each scope lands
through a lander of its own that runs only its scope's checks, and a
change to shared code becomes a unit of the shared scope, landed under
every scope's checks. A unit and a job each change state only through
their own state machine, so a crash at any point resumes where it
stopped.

This is wfactory 2, written from scratch. wfactory 1, a Claude Code skill
in TypeScript, is retired and kept at the tag
[`wfactory-1`](https://github.com/junewunder/wfactory/tree/wfactory-1).

## Status

Early. Lanes, the lander, scopes with a lander each, checks, review
sessions, questions to the owner, jobs a unit waits on, child units,
usage pauses, and `up`/`down` with a stop time all work. Still to come:
a status that says what needs the owner, lanes on a second machine, and
a status per scope on `main`; macOS is not planned yet. The open issues
whose titles start "wf2:" are the list.

## Build and check

It needs Linux with a systemd user session, a recent stable Rust (edition
2024), and Claude Code on the `PATH` for real sessions.

```bash
cargo build
cargo xtask check   # the gate: fmt, clippy, the tests, and the repo's own lints
```

The gate passes at every commit. It takes two to three minutes.

## Try the toy factory

`examples/toy` is a small factory that writes five functions to pass their
tests. Its sessions use Claude Code with Haiku, and its checks need
`python3`.

```bash
cargo install --path examples/toy   # puts toy and toy-seed on the PATH
toy-seed /tmp/toy                   # a bare origin, and a clone to work in
cd /tmp/toy/repo
toy lane --name a                   # in one terminal
toy lander                          # in another, also in /tmp/toy/repo
toy status                          # units claimed, queued, done
```

The lane's scheduled function files a unit for each unwritten function,
and in a few minutes all five have landed on the origin's `main`. Lane and
lander run until stopped (Ctrl-C); `toy up --lanes 1` runs them as a
service instead. With `TOY_SCOPES=1` set, each function is a scope of
its own beside a shared one, and `toy up` starts a function's lander
only while it has something to land. Every command has `--help`. Why each part is built the
way it is lives in [`docs/decisions.md`](docs/decisions.md).

## Your own factory

A factory lives in the repo it works, and says how it is built: its
Cargo manifest, relative to the repo's top, and its binary. Its name is
its command's:

```rust
Factory::new("myfactory").built_from("factory/Cargo.toml", env!("CARGO_BIN_NAME"))
```

Then, once, from a checkout of the repo:

```bash
cargo run --release --manifest-path factory/Cargo.toml -- install
myfactory mcp --install   # writes the wf server into .mcp.json; commit it
```

`install` puts a shim at `~/.local/bin/myfactory` that builds and runs
the factory from whichever checkout you stand in, main or a worktree, so
it is never stale. `mcp --install` gives the sessions you start in the
repo wf's tools, and `myfactory status` says when `.mcp.json` lacks them.
The toy above is the exception: it works a repo of its own seeding, so it
is installed with `cargo install`.

## License

[MIT](LICENSE)
