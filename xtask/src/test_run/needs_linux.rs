use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, bail};
use os::System;

use super::build::{Executable, Workspace};
use super::in_the_workspace;

mod hidden;

pub const LISTED_IN: &str = "xtask/needs_linux.toml";
const LEFT_OUT: &str = "     Left out ";
const LEAVE_OUT_ONE_TEST: &str = "leave out only the tests that need Linux, each with #[cfg_attr(not(target_os = \"linux\"), ignore = \"why it needs Linux\")]";

const A_MAC_RUNS: [(&str, &str); 7] = [
    ("crates/os/", STARTS_JOBS_THERE),
    ("crates/jobs/", STARTS_JOBS_THERE),
    ("crates/store/", KEEPS_FILES_THERE),
    ("crates/cache/", KEEPS_FILES_THERE),
    ("crates/logdb/", KEEPS_FILES_THERE),
    ("crates/mining/", KEEPS_FILES_THERE),
    ("examples/tool-factory/tests/", SERVES_TOOLS_THERE),
];
const MAY_STILL_BE_ENTERED: [(&str, &str); 2] = [
    (
        "examples/tool-factory/tests/pull_request_news.rs",
        "each of its tests waits for the look at GitHub that only systemd-run starts",
    ),
    (
        "examples/tool-factory/tests/take.rs",
        "its sessions take units beside lanes that run under systemd",
    ),
];
const STARTS_JOBS_THERE: &str = "wf starts and follows jobs on a Mac with this code";
const KEEPS_FILES_THERE: &str = "wf keeps and reads its records on a Mac with this code";
const SERVES_TOOLS_THERE: &str = "wf serves its tools without lanes on a Mac";

#[derive(Debug, Default)]
pub struct NeedsLinux {
    reasons: BTreeMap<String, String>,
}

impl NeedsLinux {
    pub fn left_out_on(system: System, root: &Path) -> anyhow::Result<NeedsLinux> {
        match system {
            System::Linux => Ok(NeedsLinux::default()),
            System::MacOs => {
                let listed = listed(root)?.into_iter();
                Ok(NeedsLinux {
                    reasons: listed
                        .flat_map(|(reason, files)| {
                            files.into_iter().map(move |file| (file, reason.clone()))
                        })
                        .collect(),
                })
            }
        }
    }

    pub fn leave_out(
        &self,
        root: &Path,
        executables: Vec<Executable>,
    ) -> (Vec<Executable>, String) {
        let mut files_of: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        let built = executables.len();
        let to_run: Vec<Executable> = executables
            .into_iter()
            .filter(|executable| {
                let file = in_the_workspace(root, executable);
                let Some(reason) = self.reasons.get(&file) else {
                    return true;
                };
                files_of.entry(reason).or_default().push(file);
                false
            })
            .collect();
        if files_of.is_empty() {
            return (to_run, String::new());
        }
        let mut told = format!(
            "{LEFT_OUT}{} of {built} test file(s), which {LISTED_IN} says need Linux:\n",
            built - to_run.len()
        );
        for (reason, mut files) in files_of {
            files.sort();
            told += &format!("{LEFT_OUT}{}: {reason}\n", files.len());
            for file in files {
                told += &format!("         {file}\n");
            }
        }
        (to_run, told)
    }
}

fn listed(root: &Path) -> anyhow::Result<BTreeMap<String, Vec<String>>> {
    let text = match std::fs::read_to_string(root.join(LISTED_IN)) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).with_context(|| format!("cannot read {LISTED_IN}")),
    };
    toml::from_str(&text)
        .with_context(|| format!("{LISTED_IN} does not give a list of test files for each reason"))
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let workspace = Workspace::of(root)?;
    let there = workspace
        .tests
        .keys()
        .filter_map(|source| source.strip_prefix(&workspace.root).ok())
        .map(|source| source.display().to_string())
        .collect();
    check_against(&workspace.root, &there)?;
    hidden::check(&workspace.root)
}

fn check_against(root: &Path, there: &BTreeSet<String>) -> anyhow::Result<()> {
    let mut wrong = Vec::new();
    let mut seen = BTreeSet::new();
    for (reason, files) in listed(root)? {
        if reason.trim().is_empty() {
            wrong.push(format!(
                "{LISTED_IN} lists {files:?} under no reason: say in a few words what of Linux they need"
            ));
        }
        for file in files {
            if !there.contains(&file) {
                wrong.push(format!(
                    "{LISTED_IN} lists {file}, which is the source of no test executable: rename its line with the file, or take the line out"
                ));
            }
            let must_run = A_MAC_RUNS.iter().find(|(place, _)| file.starts_with(place));
            let may_be_entered = MAY_STILL_BE_ENTERED.iter().any(|(named, _)| *named == file);
            if let Some((place, why)) = must_run
                && !may_be_entered
            {
                let but_for: String = MAY_STILL_BE_ENTERED
                    .iter()
                    .filter(|(named, _)| named.starts_with(place))
                    .map(|(named, why)| format!(", all but {named}, since {why}"))
                    .collect();
                wrong.push(format!(
                    "{LISTED_IN} lists {file}, but a Mac must run the tests of {place}{but_for}: {why}. Take the line out and {LEAVE_OUT_ONE_TEST}"
                ));
            }
            if !seen.insert(file.clone()) {
                wrong.push(format!(
                    "{LISTED_IN} lists {file} twice: keep it under the reason that fits best"
                ));
            }
        }
    }
    if wrong.is_empty() {
        return Ok(());
    }
    bail!("{}", wrong.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(text: &str) -> Option<String> {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("xtask")).unwrap();
        std::fs::write(root.path().join(LISTED_IN), text).unwrap();
        let there = [
            "a/tests/lanes.rs",
            "crates/os/tests/new.rs",
            "examples/tool-factory/tests/script_tools.rs",
            "examples/tool-factory/tests/take.rs",
        ];
        check_against(root.path(), &there.map(String::from).into())
            .err()
            .map(|why| format!("{why:#}"))
    }

    #[test]
    fn an_entry_is_refused_that_names_no_test_executable_or_comes_twice_or_gives_no_reason() {
        assert_eq!(refused(""), None);
        assert_eq!(refused("\"runs lanes\" = [\"a/tests/lanes.rs\"]"), None);
        for (text, part) in [
            (
                "\"runs lanes\" = [\"a/tests/gone.rs\"]",
                "a/tests/gone.rs, which is the source of no test executable",
            ),
            (
                "\"runs lanes\" = [\"a/tests/lanes.rs\"]\n\"runs up\" = [\"a/tests/lanes.rs\"]",
                "a/tests/lanes.rs twice",
            ),
            ("\" \" = [\"a/tests/lanes.rs\"]", "under no reason"),
            (
                "\"a/tests/lanes.rs\" = \"runs lanes\"",
                "a list of test files for each reason",
            ),
        ] {
            let why = refused(text).unwrap_or_default();
            assert!(why.contains(part), "{part}: {why}");
        }
    }

    #[test]
    fn a_test_a_mac_must_run_cannot_be_entered_and_the_message_says_why() {
        for (file, why) in [
            ("crates/os/tests/new.rs", STARTS_JOBS_THERE),
            (
                "examples/tool-factory/tests/script_tools.rs",
                SERVES_TOOLS_THERE,
            ),
        ] {
            let told = refused(&format!("\"needs flock\" = [\"{file}\"]")).unwrap_or_default();
            for part in [file, why, LEAVE_OUT_ONE_TEST] {
                assert!(told.contains(part), "{part}: {told}");
            }
        }
        assert_eq!(
            refused("\"runs lanes\" = [\"examples/tool-factory/tests/take.rs\"]"),
            None
        );
    }

    #[test]
    fn each_place_a_mac_must_run_is_there() {
        let root = crate::workspace_root().unwrap();
        for (place, _) in A_MAC_RUNS.iter().chain(&MAY_STILL_BE_ENTERED) {
            assert!(
                root.join(place).exists(),
                "{place} is gone: name in A_MAC_RUNS or MAY_STILL_BE_ENTERED where it lives now"
            );
        }
    }
}
