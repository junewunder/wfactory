#![allow(clippy::unwrap_used)]

use std::process::Command;

use super::*;
use crate::arm;

const GUIDE: &str = "guides/machine-first.md";
const ON_EDIT: &str = "current+edit-machine-first";

fn here(file: &str) -> String {
    let top = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::read_to_string(top.join(file)).unwrap()
}

fn why_not(files: &[(&str, String)]) -> Option<String> {
    let repo = tempfile::tempdir().unwrap();
    for (name, text) in files {
        let path = repo.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "base",
        ],
    ] {
        let ran = Command::new("git")
            .current_dir(repo.path())
            .args(args)
            .status();
        assert!(ran.unwrap().success(), "{args:?}");
    }
    let arm = arm::named(Some(ON_EDIT.into())).unwrap();
    why_not_given(&arm, repo.path(), "HEAD").unwrap()
}

#[test]
fn a_base_gives_a_guide_on_edit_only_with_this_builds_guide_and_the_hook() {
    let guide = || (GUIDE, here(GUIDE));
    let settings = || (SETTINGS, here(SETTINGS));
    let launcher = || (LAUNCHER, here(LAUNCHER));
    assert_eq!(why_not(&[guide(), settings(), launcher()]), None);
    let recued = here(GUIDE).replace("cue = \"", "cue = \"Made up: ");
    assert_eq!(why_not(&[(GUIDE, recued), settings(), launcher()]), None);

    let no_hook = "no PostToolUse hook";
    let another = "another body or other paths";
    let elsewhere = here(SETTINGS).replace("PostToolUse\"", "PreCompact\"");
    for (files, says) in [
        (
            vec![settings(), launcher()],
            "base has no guides/machine-first.md",
        ),
        (vec![guide()], no_hook),
        (vec![guide(), settings()], no_hook),
        (vec![guide(), (SETTINGS, elsewhere), launcher()], no_hook),
        (vec![guide(), (SETTINGS, "{".into()), launcher()], no_hook),
        (
            vec![
                (GUIDE, format!("{}\nMore.\n", here(GUIDE))),
                settings(),
                launcher(),
            ],
            another,
        ),
        (
            vec![
                (
                    GUIDE,
                    here(GUIDE).replace("crates/machines", "crates/made-up"),
                ),
                settings(),
                launcher(),
            ],
            another,
        ),
        (
            vec![(GUIDE, "no guide".into()), settings(), launcher()],
            another,
        ),
    ] {
        let why = why_not(&files).unwrap_or_default();
        assert!(why.contains(says) && why.contains(ON_EDIT), "{says}: {why}");
    }
}
