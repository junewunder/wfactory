#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use support::{succeeds, wfactory};

const README: &str = include_str!("../../../README.md");

fn shown_commands() -> Vec<&'static str> {
    README
        .lines()
        .filter(|line| line.starts_with("wfactory ") && line.contains(" # "))
        .filter_map(|line| line.split(" #").next())
        .map(str::trim)
        .collect()
}

#[test]
fn this_repos_own_commands_in_the_readme_exist() {
    let shown = shown_commands();
    assert!(
        !shown.is_empty(),
        "README.md shows none of this repo's own commands with a comment on what each answers: put some back, or remove this test"
    );
    let world = tempfile::tempdir().unwrap();
    for command in shown {
        let mut asked = wfactory(world.path());
        asked
            .args(command.split_whitespace().skip(1))
            .arg("--help")
            .current_dir(world.path());
        let said = String::from_utf8(succeeds(asked).stdout).unwrap();
        assert!(
            said.contains(&format!("Usage: {command}")),
            "README.md shows `{command}`, and its --help is for another command:\n{said}"
        );
    }
}
