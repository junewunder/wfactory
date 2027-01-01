#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use kept_results::{Harness, Results};

#[test]
fn the_harness_is_told_the_state_directory_named_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("harness");
    os::write_program(
        &program,
        "#!/bin/sh\necho state in $WF_STATE_DIR >&2; exit 1\n",
    )
    .unwrap();
    let harness = Harness::program(dir.path(), &program).state_dir("/some/where");
    let got = Results::named("any")
        .each(&harness, &[1], |items: Vec<usize>| Ok::<_, String>(items))
        .unwrap();
    assert!(got.not_kept.unwrap().contains("state in /some/where"));
}
