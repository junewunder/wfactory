use std::path::Path;
use std::process::Command;

use proof::{builds_only_for_tests, differ_only_in_tests, is_test_file, logs_something_new};

use super::{RunAs, takes_several_targets};
use crate::test_target;
use crate::trial::older_base::file_at;

struct Judged {
    files: &'static [&'static str],
    by: &'static [Test],
}

#[derive(PartialEq, Eq)]
struct Test {
    target: &'static str,
    word: Option<&'static str>,
}

const JUDGED_ELSEWHERE: &[Judged] = &[
    Judged {
        files: &["examples/harness-files/", "crates/repo-checks/src/"],
        by: &[whole("-p wf --test harness_examples")],
    },
    Judged {
        files: &["README.md"],
        by: &[
            whole("-p toy --test readme"),
            whole("-p wfactory --test readme"),
        ],
    },
    Judged {
        files: &[
            "README.md",
            "docs/harness.md",
            "crates/wf/by-hand.txt",
            ".agents/skills/harness-anything/SKILL.md",
        ],
        by: &[only("-p wf --lib", "page_names::")],
    },
    Judged {
        files: &[
            "crates/wf/by-hand.txt",
            ".agents/skills/harness-anything/SKILL.md",
            ".claude/skills/harness-anything/SKILL.md",
        ],
        by: &[only("-p wf --test setup", "harness_anything")],
    },
    Judged {
        files: &[".agents/skills/harness-anything/SKILL.md"],
        by: &[
            only("-p wf --test harness_file", "harness_anything"),
            only("-p plain-wf --test guides", "harness_anything"),
        ],
    },
    Judged {
        files: &[
            ".mcp.json",
            ".codex/config.toml",
            ".claude/settings.json",
            ".codex/hooks.json",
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
        by: &[
            only(HARNESS, "guide::"),
            only("-p wfactory --test on_edit", "each_guide_of_this_repo"),
        ],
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
        files: &[".github/workflows/mac-night.yml"],
        by: &[whole("-p xtask --test mac_night")],
    },
    Judged {
        files: &[".github/workflows/release.yml"],
        by: &[only("-p xtask --bin xtask", "release_builds::")],
    },
    Judged {
        files: &[
            "Cargo.lock",
            "Cargo.toml",
            "crates/proof/Cargo.toml",
            ".github/workflows/next-rust.yml",
        ],
        by: &[whole("-p plain-wf --test newer_rust")],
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
        files: &["crates/store/src/schema.rs"],
        by: &[only("-p logdb --lib", "tables::")],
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
            "xtask/src/test_run/at_base.rs",
            "xtask/src/test_run/services.rs",
        ],
        by: &[only(HARNESS, "red_base::")],
    },
    Judged {
        files: &[
            "crates/guides/src/given.rs",
            "crates/harness/src/arm.rs",
            "crates/harness/src/settle_conflict.rs",
            "crates/jobs/src/lib.rs",
            "crates/lane/src/idle_log.rs",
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
            "crates/mining/src/before_after.rs",
            "crates/tracker/src/outside.rs",
            "crates/tracker/src/take_unit.rs",
            "crates/wf/src/factory/hook.rs",
            "crates/wf/src/factory/mcp.rs",
            "crates/wf/src/guard.rs",
            "crates/wf/src/guard/packs.rs",
            "crates/wf/src/guard/refusals.rs",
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
    Judged {
        files: &["crates/mining/src/events.rs", "crates/harness/src/rules.rs"],
        by: &[THE_LISTS_HERE],
    },
];

const THE_LISTS_HERE: Test = only(HARNESS, "chosen_tests::judged_elsewhere::tests::every_");

const LIST_SOURCE_FILES: &[Test] = &[
    THE_LISTS_HERE,
    only(HARNESS, "trial_run::candidate::tests::every_source"),
    only(HARNESS, "guide::"),
    only(HARNESS, "harness_parts::"),
    only("-p mining --test events", "every_writer_listed"),
];

const CODE_OTHERS_TEST: [&str; 2] = ["crates/wf/src/", "crates/lane/src/"];

const BROKEN_BY_IT: [&str; 5] = [
    "-p toy --test up",
    "-p tool-factory --test take",
    "-p tool-factory --test owner",
    "-p wfactory --test follow_ups",
    "-p test-factory --test own_runner",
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

pub fn beside_together() -> String {
    BROKEN_BY_IT.join(" ")
}

pub fn is_run_beside(target: &str) -> bool {
    BROKEN_BY_IT.contains(&target)
}

#[derive(Default)]
pub struct Brought {
    pub judging: Vec<String>,
    pub beside: Vec<String>,
}

pub fn runs_beside_together(tree: &Path, run_as: &RunAs) -> bool {
    takes_several(tree, run_as) && {
        let offered = test_target::offered_by(tree);
        has_all_beside(|target| offered.as_ref().map_or(true, |offered| offered(target)))
    }
}

fn takes_several(tree: &Path, run_as: &RunAs) -> bool {
    run_as.is_by_xtask() && takes_several_targets(tree)
}

fn has_all_beside(is_offered: impl Fn(&str) -> bool) -> bool {
    BROKEN_BY_IT.into_iter().all(is_offered)
}

pub fn brought_by(
    tree: &Path,
    since: &str,
    commit: &str,
    run_as: &RunAs,
    is_chosen: impl Fn(&str) -> bool,
) -> Result<Brought, String> {
    let changed = changed(tree, since, commit)?;
    let mut tests = judging(&changed);
    for test in reading_lists_of_sources(tree, since, commit, &changed)? {
        if !tests.contains(&test) {
            tests.push(test);
        }
    }
    let beside = changes_code_others_test(tree, since, commit, &changed)?;
    if tests.is_empty() && !beside {
        return Ok(Brought::default());
    }
    let offered = test_target::offered_by(tree);
    let is_offered = |target: &str| offered.as_ref().map_or(true, |offered| offered(target));
    let judging = tests
        .into_iter()
        .filter(|test| is_offered(test.target) && !(beside && is_run_beside(test.target)))
        .map(Test::words)
        .filter(|words| !is_chosen(words))
        .collect();
    let beside = if !beside {
        Vec::new()
    } else if takes_several(tree, run_as) && has_all_beside(is_offered) {
        vec![beside_together()]
    } else {
        BROKEN_BY_IT
            .into_iter()
            .filter(|target| is_offered(target) && !is_chosen(target))
            .map(String::from)
            .collect()
    };
    Ok(Brought { judging, beside })
}

fn reading_lists_of_sources(
    tree: &Path,
    since: &str,
    commit: &str,
    changed: &[String],
) -> Result<&'static [Test], String> {
    let mut found: &[Test] = &[];
    for file in changed.iter().filter(|file| is_source(file)) {
        let file = Path::new(file);
        match (file_at(tree, since, file)?, file_at(tree, commit, file)?) {
            (Some(before), Some(after)) => {
                if logs_something_new(&before, &after) {
                    found = &[THE_LISTS_HERE];
                }
            }
            _ => return Ok(LIST_SOURCE_FILES),
        }
    }
    Ok(found)
}

fn is_source(file: &str) -> bool {
    file.ends_with(".rs") && file.contains("/src/")
}

fn changes_code_others_test(
    tree: &Path,
    since: &str,
    commit: &str,
    changed: &[String],
) -> Result<bool, String> {
    for file in changed {
        let is_code = CODE_OTHERS_TEST.iter().any(|code| file.starts_with(code));
        if is_code && !changes_only_tests(tree, since, commit, Path::new(file))? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn changes_only_tests(tree: &Path, since: &str, commit: &str, file: &Path) -> Result<bool, String> {
    if is_test_file(file) {
        return Ok(true);
    }
    if file.extension().is_none_or(|extension| extension != "rs") {
        return Ok(false);
    }
    let before = file_at(tree, since, file)?;
    let after = file_at(tree, commit, file)?;
    let declared_at = if after.is_some() { commit } else { since };
    if let (Some(before), Some(after)) = (&before, &after)
        && differ_only_in_tests(before, after)
    {
        return Ok(true);
    }
    let (Some(folder), Some(module)) = (file.parent(), file.file_stem()) else {
        return Ok(false);
    };
    let module = module.to_string_lossy();
    for declares in [
        folder.with_extension("rs"),
        folder.join("mod.rs"),
        folder.join("lib.rs"),
    ] {
        if let Some(source) = file_at(tree, declared_at, &declares)?
            && builds_only_for_tests(&module, &source)
        {
            return Ok(true);
        }
    }
    Ok(false)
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
    use crate::chosen_tests::{Chosen, Gate, HOW, Target};
    use crate::red_base::RedBase;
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
    fn what_wf_and_the_lane_break_is_there_and_one_run_of_the_check_takes_it_all()
    -> Result<(), String> {
        for code in CODE_OTHERS_TEST {
            assert!(root().join(code).is_dir(), "{code} is gone");
        }
        assert_eq!(
            test_target::as_the_job_takes_them(&root(), &beside_together())?,
            beside_together(),
            "one run must take these and no other"
        );
        assert!(
            HOW.contains(crate::chosen_tests::BESIDE)
                && BROKEN_BY_IT
                    .iter()
                    .chain(&CODE_OTHERS_TEST)
                    .all(|named| HOW.contains(named)),
            "tell a session of the check, of the code that calls for it and of what it runs"
        );
        Ok(())
    }

    const BEFORE: &[(&str, &str)] = &[
        (
            "crates/wf/src/lib.rs",
            "mod new_tests;\n#[cfg(test)]\nmod at_tests;\nfn a() {}\n",
        ),
        ("crates/wf/src/new_tests.rs", "fn a() {}\n"),
        ("crates/wf/src/at_tests.rs", "fn a() {}\n"),
        ("crates/lane/src/kept/tests.rs", "fn a() {}\n"),
        ("crates/lane/src/run.rs", "fn a() {}\n"),
        ("crates/lane/src/run.sh", "true\n"),
        ("crates/lane/tests/run.rs", "fn a() {}\n"),
        ("crates/os/src/lib.rs", "fn a() {}\n"),
    ];

    struct Tree {
        at: tempfile::TempDir,
        since: String,
    }

    impl Tree {
        fn with(files: &[(&str, &str)]) -> Result<Tree, String> {
            let at = tempfile::tempdir().map_err(|error| error.to_string())?;
            let mut tree = Tree {
                at,
                since: String::new(),
            };
            tree.git(&["init", "-q"])?;
            for (file, text) in files {
                tree.writes(file, text)?;
            }
            tree.since = tree.commits()?;
            Ok(tree)
        }

        fn path(&self) -> &Path {
            self.at.path()
        }

        fn git(&self, args: &[&str]) -> Result<String, String> {
            let output = Command::new("git")
                .current_dir(self.path())
                .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .map_err(|error| error.to_string())?;
            assert!(output.status.success(), "git {args:?}: {output:?}");
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        }

        fn writes(&self, file: &str, text: &str) -> Result<(), String> {
            let file = self.path().join(file);
            std::fs::create_dir_all(file.parent().unwrap_or(self.path()))
                .and_then(|()| std::fs::write(&file, text))
                .map_err(|error| error.to_string())
        }

        fn commits(&self) -> Result<String, String> {
            self.git(&["add", "."])?;
            self.git(&["commit", "-q", "-m", "a change"])?;
            self.git(&["rev-parse", "HEAD"])
        }

        fn goes_back(&self) -> Result<String, String> {
            self.git(&["reset", "-q", "--hard", &self.since])
        }
    }

    #[test]
    fn code_of_wf_or_the_lane_calls_for_the_tests_beside_it_and_its_tests_alone_do_not()
    -> Result<(), String> {
        let tree = Tree::with(BEFORE)?;
        for (file, text, calls) in [
            ("crates/lane/src/run.rs", "fn b() {}\n", true),
            (
                "crates/lane/src/run.rs",
                "fn a() {}\n\n#[cfg(test)]\nmod tests { fn b() {} }\n",
                false,
            ),
            ("crates/lane/src/run.sh", "false\n", true),
            ("crates/lane/src/added.rs", "fn b() {}\n", true),
            ("crates/lane/src/kept/tests.rs", "fn b() {}\n", false),
            ("crates/lane/tests/run.rs", "fn b() {}\n", false),
            ("crates/wf/src/new_tests.rs", "fn b() {}\n", true),
            ("crates/wf/src/at_tests.rs", "fn b() {}\n", false),
            ("crates/os/src/lib.rs", "fn b() {}\n", false),
        ] {
            tree.writes(file, text)?;
            let commit = tree.commits()?;
            let changed = changed(tree.path(), &tree.since, &commit)?;
            assert_eq!(
                changes_code_others_test(tree.path(), &tree.since, &commit, &changed)?,
                calls,
                "{file}: {text}"
            );
            tree.goes_back()?;
        }
        Ok(())
    }

    #[test]
    fn the_tests_beside_wf_run_once_in_one_job_or_each_alone_under_an_older_xtask()
    -> Result<(), String> {
        const QUIET: &str = "-p greets --test quiet";
        let tree = Tree::with(BEFORE)?;
        let runs = |tree: &Tree| -> Result<(String, String), String> {
            tree.writes("crates/wf/src/new_tests.rs", "fn b() {}\n")?;
            tree.writes(".gitignore", "/judged-by-follow-ups\n")?;
            let commit = tree.commits()?;
            let run_as = RunAs::default();
            let brought = brought_by(tree.path(), &tree.since, &commit, &run_as, |_| false)?;
            let follow_ups = "-p wfactory --test follow_ups";
            assert!(!brought.judging.iter().any(|test| test == follow_ups));
            let chosen = Chosen {
                targets: vec![Target {
                    target: QUIET.to_owned(),
                    file: String::new(),
                }],
                why: String::from("the greeting is quiet"),
                brought: Vec::new(),
                beside: brought.beside,
                in_one_job: takes_several_targets(tree.path()),
            };
            let gate = Gate::of(&chosen, &RedBase::Strict, &run_as);
            Ok((gate.command(), chosen.below("Done.")))
        };
        let each_alone = BROKEN_BY_IT.map(|target| format!("cargo xtask test {target}"));
        let (older, told) = runs(&tree)?;
        assert_eq!(
            older,
            format!(
                "cargo xtask quick && cargo xtask test {QUIET} && {}",
                each_alone.join(" && ")
            )
        );
        assert_eq!(told.matches("follow_ups").count(), 1, "{told}");
        assert!(!runs_beside_together(tree.path(), &RunAs::default()));

        tree.goes_back()?;
        tree.writes("xtask/src/test_run/targets.rs", "")?;
        let (together, _) = runs(&tree)?;
        assert_eq!(
            together,
            format!(
                "cargo xtask quick && cargo xtask test {QUIET} && cargo xtask test {}",
                beside_together()
            )
        );
        assert!(runs_beside_together(tree.path(), &RunAs::default()));
        Ok(())
    }

    #[test]
    fn a_source_file_that_comes_or_goes_and_a_new_event_call_for_the_tests_that_list_files()
    -> Result<(), String> {
        const LOGS: &str = "fn a() { tracing::info!(\"a.b\"); }\n";
        const THE_LISTS: &str =
            "-p wfactory --bin wfactory chosen_tests::judged_elsewhere::tests::every_";
        let tree = Tree::with(BEFORE)?;
        let brought_after = |tree: &Tree| -> Result<Vec<String>, String> {
            let commit = tree.commits()?;
            let run_as = RunAs::default();
            let brought = brought_by(tree.path(), &tree.since, &commit, &run_as, |_| false)?;
            tree.goes_back()?;
            Ok(brought.judging)
        };
        let all: Vec<String> = LIST_SOURCE_FILES.iter().map(Test::words).collect();
        assert_eq!(all[0], THE_LISTS);
        for file in [
            "crates/os/src/idle_log.rs",
            "examples/toy/src/deep/idle_log.rs",
            "xtask/src/idle_log.rs",
        ] {
            tree.writes(file, "fn a() {}\n")?;
            let brought = brought_after(&tree)?;
            assert!(all.iter().all(|test| brought.contains(test)), "{file}");
        }
        tree.git(&["mv", "crates/os/src/lib.rs", "crates/os/src/moved.rs"])?;
        let brought = brought_after(&tree)?;
        assert!(all.iter().all(|test| brought.contains(test)), "{brought:?}");
        for (file, text, only_the_lists) in [
            ("crates/os/src/lib.rs", LOGS, true),
            ("crates/os/src/lib.rs", "fn b() {}\n", false),
            ("crates/os/tests/added.rs", LOGS, false),
            ("crates/os/src/added.txt", LOGS, false),
        ] {
            tree.writes(file, text)?;
            let brought = brought_after(&tree)?;
            let of_these: Vec<&String> = all.iter().filter(|test| brought.contains(test)).collect();
            let expected: &[&str] = if only_the_lists { &[THE_LISTS] } else { &[] };
            assert_eq!(of_these, expected, "{file}: {text}");
        }
        Ok(())
    }

    #[test]
    fn a_session_is_told_of_each_test_that_lists_source_files() {
        for test in LIST_SOURCE_FILES {
            let told = test.word.is_some_and(|word| HOW.contains(word));
            assert!(told, "name {} in HOW, or no session runs it", test.words());
        }
    }

    #[test]
    fn every_word_picks_a_test_or_a_module_its_package_has() -> Result<(), String> {
        let (tests, words): (Vec<&Test>, Vec<&str>) = JUDGED_ELSEWHERE
            .iter()
            .flat_map(|judged| judged.by)
            .chain(LIST_SOURCE_FILES)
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
            let modules: Vec<&str> = modules
                .split("::")
                .filter(|module| !["", "tests"].contains(module))
                .collect();
            let module = (!modules.is_empty()).then(|| modules.join("/"));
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
                "-p wfactory --test readme",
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
            HeldBy::Check { file, .. }
            | HeldBy::WfWords { file, .. }
            | HeldBy::PartlyByCheck { file, .. } => Some(file),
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
