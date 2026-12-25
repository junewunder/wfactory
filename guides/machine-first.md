+++
cue = "This assignment may add or change a component with states."
paths = ["crates/machines/**", "machines/**"]
words = ["state machine", "state machines", "stateful", "crates/machines", "xtask machines"]
+++

A component with states starts as a Machine, in a commit of its own.

1. Write the states, the events and the TABLE of allowed transitions in crates/machines/src/NAME.rs, implementing Machine. Test there what the table must allow and refuse.
2. Add `pub mod NAME;` on a line of its own to the machines! list in crates/machines/src/lib.rs.
3. Run `cargo xtask machines`. It writes machines/NAME.mmd. Read the diagram: a missing or wrong arrow is cheapest to fix now.
4. Commit crates/machines/ and machines/ alone. The gate refuses a commit that first changes a machine together with any other path.
5. Write the implementation in a later commit. Change state only through the machine, with `machines::step`, and log each change in the one function that makes it.

If the implementation shows that the machine is wrong, change the machine and its diagram, and commit them alone again before the code that needs them.
