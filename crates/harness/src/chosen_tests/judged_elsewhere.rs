use std::path::Path;
use std::process::Command;

use crate::test_target;

struct Judged {
    files: &'static [&'static str],
    by: &'static [Test],
}

struct Test {
    target: &'static str,
    word: Option<&'static str>,
}

const JUDGED_ELSEWHERE: &[Judged] = &[
    Judged {
        files: &["README.md"],
        by: &[
            whole("-p toy --test readme"),
            whole("-p tool-factory --test readme"),
        ],
    },
    Judged {
        files: &["README.md", "docs/harness.md"],
        by: &[only("-p wf --lib", "page_names::")],
    },
    Judged {
        files: &[
            ".mcp.json",
            ".claude/settings.json",
            "crates/harness/mcp.sh",
            "crates/harness/hook.sh",
        ],
        by: &[only("-p wf --lib", "install::tests::this_repos_own")],
    },
    Judged {
        files: &["cases/"],
        by: &[
            whole("-p cases --test split"),
            whole("-p cases --test synthetic"),
            only(HARNESS, "intake::tests::a_synthetic_case"),
        ],
    },
    Judged {
        files: &["guides/"],
        by: &[only(HARNESS, "guide::")],
    },
    Judged {
        files: &["experiments/"],
        by: &[whole("-p experiments --test tracked")],
    },
    Judged {
        files: &["soak/faults/"],
        by: &[only("-p soak --lib", "fault::")],
    },
    Judged {
        files: &[".gitignore"],
        by: &[
            whole("-p wfactory --test facts"),
            whole("-p wfactory --test follow_ups"),
            whole("-p wfactory --test shared_fixes"),
        ],
    },
    Judged {
        files: &[".cargo/config.toml"],
        by: &[
            whole("-p checked-out --test programs"),
            only(HARNESS, "tests::the_stack_lander_takes_a_pass"),
        ],
    },
    Judged {
        files: &["Cargo.toml"],
        by: &[whole("-p starter --test write_factory")],
    },
    Judged {
        files: &[
            "Cargo.toml",
            "crates/machines/src/lib.rs",
            "crates/mining/src/subcommands.rs",
            "crates/store/src/schema.rs",
            "crates/wf/src/cli.rs",
            "crates/wf/src/commands.rs",
            "crates/wf/src/factory.rs",
            "xtask/src/main.rs",
            "xtask/test_budgets.toml",
            "xtask/test_services.toml",
        ],
        by: &[only(HARNESS, "lists::")],
    },
    Judged {
        files: &["crates/harness/src/main.rs"],
        by: &[whole("-p xtask --test additions")],
    },
    Judged {
        files: &[
            "crates/lane/src/session.rs",
            "crates/lane/src/session_jobs.rs",
            "crates/wf/src/mcp/start_job.rs",
            "xtask/src/machine_first.rs",
            "xtask/src/main.rs",
        ],
        by: &[only(HARNESS, "rules::")],
    },
    Judged {
        files: &["xtask/src/main.rs"],
        by: &[only(HARNESS, "issue_work::tests::the_api_listing")],
    },
    Judged {
        files: &["xtask/src/quick_pass.rs"],
        by: &[only(HARNESS, "tests::the_full_check_reads")],
    },
    Judged {
        files: &["crates/lane/tests/script_landing.rs"],
        by: &[only(HARNESS, "tests::each_job_that_runs")],
    },
    Judged {
        files: &[
            "xtask/src/failed_lint.txt",
            "xtask/src/test_run/two_failed.txt",
        ],
        by: &[
            whole("-p mining --test sent_back"),
            only(HARNESS, "failed_there::"),
        ],
    },
    Judged {
        files: &[
            "xtask/src/test_run/beside_a_crash.txt",
            "xtask/src/test_run/two_failed.txt",
        ],
        by: &[only(HARNESS, "handed_over::")],
    },
    Judged {
        files: &["xtask/src/test_run/two_failed.txt"],
        by: &[only(HARNESS, "flaky_tests::"), only(HARNESS, "red_base::")],
    },
    Judged {
        files: &[
            "crates/guides/src/given.rs",
            "crates/harness/src/arm.rs",
            "crates/harness/src/settle_conflict.rs",
            "crates/jobs/src/lib.rs",
            "crates/lane/src/journal.rs",
            "crates/lane/src/outage.rs",
            "crates/lane/src/owner.rs",
            "crates/lane/src/owner_calls.rs",
            "crates/lane/src/owner_check.rs",
            "crates/lane/src/pull_request.rs",
            "crates/lane/src/run.rs",
            "crates/lane/src/session.rs",
            "crates/lane/src/session_jobs.rs",
            "crates/lane/src/stack_lander/conflicts.rs",
            "crates/lane/src/taken_by.rs",
            "crates/lane/src/tools.rs",
            "crates/lane/src/work.rs",
            "crates/wf/src/factory/hook.rs",
            "crates/wf/src/factory/mcp.rs",
            "crates/wf/src/guard.rs",
            "crates/wf/src/lib.rs",
            "crates/wf/src/mcp.rs",
            "crates/wf/src/schedule.rs",
        ],
        by: &[whole("-p mining --test events")],
    },
    Judged {
        files: &["crates/", "examples/"],
        by: &[only("-p mining --test events", "every_place_that_keeps")],
    },
];

const HARNESS: &str = "-p wfactory --bin wfactory";

const fn whole(target: &'static str) -> Test {
    Test { target, word: None }
}

const fn only(target: &'static str, word: &'static str) -> Test {
    Test {
        target,
        word: Some(word),
    }
}

impl Judged {
    fn has(&self, changed: &str) -> bool {
        self.files.iter().any(|file| {
            if file.ends_with('/') {
                changed.starts_with(file)
            } else {
                changed == *file
            }
        })
    }
}

impl Test {
    fn words(&self) -> String {
        [self.target]
            .into_iter()
            .chain(self.word)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

pub fn brought_by(tree: &Path, since: &str, commit: &str) -> Result<Vec<String>, String> {
    let tests = judging(&changed(tree, since, commit)?);
    if tests.is_empty() {
        return Ok(Vec::new());
    }
    let offered = test_target::offered_by(tree);
    Ok(tests
        .into_iter()
        .filter(|test| {
            offered
                .as_ref()
                .map_or(true, |offered| offered(test.target))
        })
        .map(Test::words)
        .collect())
}

fn judging(changed: &[String]) -> Vec<&'static Test> {
    JUDGED_ELSEWHERE
        .iter()
        .filter(|judged| changed.iter().any(|file| judged.has(file)))
        .flat_map(|judged| judged.by)
        .collect()
}

fn changed(tree: &Path, since: &str, commit: &str) -> Result<Vec<String>, String> {
    let output = Command::new("git")
        .current_dir(tree)
        .args(["diff-tree", "-r", "-z", "--name-only", "--no-renames"])
        .args(["--no-relative", since, commit])
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git cannot list what {commit} changes since {since}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(String::from)
        .collect())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use mining::{READ_EVENTS, READ_SPANS, Writer};

    use super::*;
    use crate::rules::{HeldBy, LIST};

    fn root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn brought(files: &[&str]) -> Vec<String> {
        let files: Vec<String> = files.iter().map(|file| (*file).to_owned()).collect();
        judging(&files).into_iter().map(Test::words).collect()
    }

    #[test]
    fn every_pair_names_files_that_are_there_and_tests_that_are_there() -> Result<(), String> {
        let offered = test_target::offered_by(&root())?;
        for judged in JUDGED_ELSEWHERE {
            for file in judged.files {
                assert!(
                    root().join(file).exists(),
                    "{file} is gone: name in JUDGED_ELSEWHERE where it lives now"
                );
            }
            for test in judged.by {
                assert!(
                    offered(test.target),
                    "{} is no test target: name in JUDGED_ELSEWHERE what judges {:?} now",
                    test.target,
                    judged.files
                );
            }
        }
        Ok(())
    }

    #[test]
    fn every_word_picks_a_test_or_a_module_its_package_has() -> Result<(), String> {
        let (tests, words): (Vec<&Test>, Vec<&str>) = JUDGED_ELSEWHERE
            .iter()
            .flat_map(|judged| judged.by)
            .filter_map(|test| Some((test, test.word?)))
            .unzip();
        let targets: Vec<String> = tests.iter().map(|test| test.target.to_owned()).collect();
        let targets = test_target::with_their_files(&root(), &targets)?;
        for ((test, word), target) in tests.into_iter().zip(words).zip(targets) {
            let (modules, last) = match word.strip_suffix("::") {
                Some(module) => ("", format!("mod {module};")),
                None => word
                    .rsplit_once("::")
                    .map(|(modules, name)| (modules, format!("fn {name}")))
                    .unwrap_or_default(),
            };
            let module = modules
                .split("::")
                .next()
                .filter(|module| !["", "tests"].contains(module));
            let source = root().join(&target.file);
            let source = source.parent().unwrap_or(&source);
            let mut places = vec![root().join(&target.file)];
            places.extend(module.into_iter().flat_map(|module| {
                [format!("{module}.rs"), format!("{module}/tests.rs")].map(|file| source.join(file))
            }));
            assert!(
                places.iter().any(|place| {
                    std::fs::read_to_string(place).is_ok_and(|text| text.contains(&last))
                }),
                "no {last} in {places:?}, so {} runs no test: correct JUDGED_ELSEWHERE",
                test.words()
            );
        }
        Ok(())
    }

    #[test]
    fn a_change_to_none_of_the_files_brings_no_test_and_the_readme_brings_the_one_of_its_commands()
    {
        assert_eq!(
            brought(&["docs/README.md", "xtask/src/api_notes.rs", "casesx"]),
            [""; 0]
        );
        assert_eq!(
            brought(&["README.md", "docs/harness.md"]),
            [
                "-p toy --test readme",
                "-p tool-factory --test readme",
                "-p wf --lib page_names::",
            ]
        );
        assert!(brought(&["cases/issue-1.toml"]).contains(&String::from("-p cases --test split")));
    }

    #[test]
    fn a_change_to_any_crate_or_example_brings_the_test_of_what_facts_forget_clears() {
        for changed in [
            "crates/lane/src/check.rs",
            "crates/a-new-one/src/lib.rs",
            "examples/toy/src/main.rs",
        ] {
            assert_eq!(
                brought(&[changed]),
                ["-p mining --test events every_place_that_keeps"],
                "{changed}"
            );
        }
    }

    #[test]
    fn every_file_whose_events_or_words_another_test_reads_brings_that_test() {
        let writers = READ_EVENTS.iter().filter_map(|event| match event.writer {
            Writer::PrivateCodeIn(file) => Some(file),
            Writer::LogSessionEnded | Writer::LogReviewEnded => None,
        });
        let events = writers.chain(READ_SPANS.iter().map(|span| span.opened_in));
        let words = LIST.iter().filter_map(|rule| match rule.held_by {
            HeldBy::Check { file, .. } | HeldBy::WfWords { file, .. } => Some(file),
            HeldBy::Nothing { .. } => None,
        });
        let of_another_package = words.filter(|file| !file.starts_with("crates/harness/"));
        let missing: BTreeSet<(&str, &str)> = events
            .map(|file| (file, "-p mining --test events"))
            .chain(of_another_package.map(|file| (file, "-p wfactory --bin wfactory rules::")))
            .filter(|(file, test)| !brought(&[file]).iter().any(|brought| brought == test))
            .collect();
        assert!(
            missing.is_empty(),
            "add each file to the test beside it in JUDGED_ELSEWHERE: {missing:?}"
        );
    }
}
