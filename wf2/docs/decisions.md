# Decisions

Each entry is a choice and its reason, which nothing else in the repo records. An entry is added in the commit that first builds on it, and replaced when the choice changes.

## From scratch, in Rust, beside wfactory 1

Chosen by the owner. wfactory 1 stores about twelve facts in about eighty places, and most of its incidents are two copies of one fact disagreeing after a crash. Removing copies from that code is harder than writing the few machines again with one owner each. It lives in `wf2/` on its own branch so the first version stays readable while this one is built.

## One SQLite file holds the state

Over JSON files on a git branch, lock files and marker files. A transaction writes a task's state and its history together or not at all, so the crash windows between two writes are gone, and no lock file or merge driver is needed. The cost: the state is on one machine. A second machine will reach it through the process that owns the file, never by copying it.

## A claim is fenced by its attempt number

Each claim of a task raises its attempt number, and every later write about that claim names the attempt. A holder that stalled past its lease is refused, because the task has moved to a higher attempt. Without this a slow holder overwrites the next one's work.

## Each component's states are a table, and its diagram is generated

Over a state machine library, and over states implied by which files exist. A `Machine` is a table of rows (state, event, next state), and a pair with no row is refused. The diagram in `machines/` is generated from it and a test refuses a diagram that differs, so the owner reviews a component's states as a picture before any of it is built, and the picture cannot go stale. Guards on data stay out of the table: a pure function picks which event to send.

## Crate boundaries are the architecture

`machines` depends on nothing that does I/O, so a state machine cannot read a file or a clock. The compiler enforces the layering, so no reviewer has to.

## Logging is `tracing`, stored in SQLite

`tracing` over `log`, `slog` and `fastrace`: spans nest (lane, run, effect, tool call), so every line carries the ids of the work it belongs to without each call site passing them. The sink is our own layer writing to `log.db`. The one published SQLite sink is abandoned, and SQL can answer "what happened to task 12" and join the log to the state. The log is a separate file from the state, so a log write never waits on a state transaction and the log can be deleted. The log is for reading. Nothing reads state back from it.

## No comments in Rust code

After Lauren Tan's talk "All Code Is Slop (Except Mine)". A comment goes stale, nothing enforces it, and agents use comments to justify the quick fix. What a comment would say goes into a name, a type, a test or an error message, where it is checked. The reason behind a choice goes here.

## Docs hold only what has no other source

A doc that repeats the code is a second copy of a fact and drifts. This file holds reasons, because a reason has no other home. `AGENTS.md` holds the working rules that no check enforces yet.

## A session and a check are both jobs

Each is a detached process the harness starts under a name and finds again by that name after a crash, so one machine covers both. What differs is how the end is read: a session's submitted outcome, a check's exit status. Two edges are missing on purpose. A job the OS could not be asked about stays in its state, because in wfactory 1 a stalled service manager read as "stopped" dropped running lanes. A job still launching is never taken for vanished, because a restart that polled faster than the launch recorded a live session as lost and started a second one.
