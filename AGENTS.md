# wfactory

Visibility: public (github.com/junewunder/wfactory)

`cargo xtask check` is the gate: it passes at every commit.

- **Restrict only where wf makes a promise.** The harness fixes what a promise needs, such as work running only inside a granted claim. Everything it promises nothing about is the factory's own Rust.
- **Machine first.** A component with states starts as a `Machine` in `crates/machines` with its generated diagram in `machines/`, in a commit of their own. The implementation comes in a later commit and changes state only through that machine.
- **A correction becomes a check.** When a mistake is corrected, add the lint, type or test that refuses it, with an error message that names the fix. A line in this file is for what no check can hold.
- **Say it in code.** Names, types, tests and error messages carry the meaning. `.rs` files hold no comments, and help text lives in `clap` attributes.
- **Code is the source of truth; docs hold only what has no other source.** `docs/decisions.md` holds bets on things outside the code, with a `Wrong if:` line; other reasons go in commit messages, even when an issue wants an entry. `docs/harness.md` says what wf does; code, `--help`, diagrams and log the rest.
- **Log by construction.** A state change goes through the one function that logs it. A new kind of work gets a span that carries its ids.
- **Nothing personal.** No names, hostnames or setup paths; keep the gitignored `private/` and `rehearsals/`.
