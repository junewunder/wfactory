+++
cue = "This work may change a step of a unit's program."
paths = [
    "crates/harness/src/issue_work.rs",
    "crates/harness/src/issue_work/**",
    "crates/lane/src/add_unit.rs",
    "crates/lane/src/blame.rs",
    "crates/lane/src/build.rs",
    "crates/lane/src/check.rs",
    "crates/lane/src/check_again.rs",
    "crates/lane/src/command.rs",
    "crates/lane/src/gather.rs",
    "crates/lane/src/issues.rs",
    "crates/lane/src/land.rs",
    "crates/lane/src/land/stack.rs",
    "crates/lane/src/lost_tools.rs",
    "crates/lane/src/measure.rs",
    "crates/lane/src/missing_check_program.rs",
    "crates/lane/src/observe.rs",
    "crates/lane/src/open_failure.rs",
    "crates/lane/src/pictures.rs",
    "crates/lane/src/pull_request.rs",
    "crates/lane/src/red_at_base.rs",
    "crates/lane/src/remarks_heard.rs",
    "crates/lane/src/repair_again.rs",
    "crates/lane/src/repair_note.rs",
    "crates/lane/src/resolver.rs",
    "crates/lane/src/review.rs",
    "crates/lane/src/session.rs",
    "crates/lane/src/since_pass.rs",
    "crates/lane/src/start.rs",
    "crates/lane/src/tries.rs",
    "crates/lane/src/wait_on.rs",
    "crates/lane/src/what_else.rs",
    "crates/lane/src/workspace.rs",
]
+++

A program runs again from its first line after a restart, a wait or a new build. Finished steps answer from the journal, and the code between them runs anew.

What goes wrong: that code reads the work tree. The first run and its tests pass. By the replay a session has changed the tree, the program asks for something else, and the attempt is lost.

1. Read the work tree, git and the clock inside `cx.observe` or `cx.gather`, after the step whose result you want to see.
2. A replay compares a step's place, kind and input, never the code inside it. A reading's input is only its name, so a unit in flight keeps the old value. If its type changes, let the old value still parse, with a serde default, or the unit gets stuck.
3. A changed input is a changed step. On the same build the unit gets stuck; on a new one it is handed back and starts over. `crates/harness/tests/support/issue_steps.txt` lists only kinds and names, so no test shows a changed command or review prompt.
4. `crates/lane/src/kept_input.rs` says which parts of a session's or review's input may change without that.
