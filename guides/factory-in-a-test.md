+++
cue = "This work may start a factory, or another program built here, in a test."
paths = ["crates/*/tests/**", "examples/*/tests/**"]
quotes = [{ file = "crates/harness/tests/support/mod.rs", words = "const SET_BY_A_SURROUNDING_FACTORY" }]
+++

A factory started in a test inherits what the session running the test was given: its unit, its attempt, its submit command and its own conversation. The factory under test then acts as part of that unit, so the test passes in a plain shell and fails in a lane, or the other way round. Six units each found this alone and cleared only the variables they had met.

1. Start it through the helper the package's tests already have. In `crates/harness/tests` that is `support::wfactory`, or a `support::World`.
2. With no helper, write one in the package's `tests/support/mod.rs`, for every test there. Copy how `crates/harness/tests/support/mod.rs` does it: `test_services::command_in_world`, which leaves the unit and the conversation in place, then every name in `SET_BY_A_SURROUNDING_FACTORY` removed in one loop.
3. Set `WF_STATE_DIR` to a folder in the test's own temporary directory, and make that directory the current one. Left unset, the factory looks for its state from the folder it runs in.
4. After clearing, set `WF_UNIT` and the like only where the test is about a session inside a unit.
