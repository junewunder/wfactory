#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

#[test]
fn a_factory_that_depends_on_cost_does_not_pull_in_this_repositorys_own_factory() {
    let output = Command::new(env!("CARGO"))
        .args(["tree", "--locked", "--offline", "--package", "cost"])
        .args(["--edges", "normal,build", "--prefix", "none"])
        .args(["--format", "{p}"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let tree = String::from_utf8(output.stdout).unwrap();
    let pulls_in = |folder: &str| tree.lines().any(|line| line.contains(folder));
    assert!(pulls_in("/crates/wf)"), "{tree}");
    assert!(
        !pulls_in("/crates/harness)"),
        "cost must not depend on crates/harness, or every factory that registers it builds this repository's own: move what cost needs into a crate of its own\n{tree}"
    );
}
