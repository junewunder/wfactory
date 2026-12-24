mod api_notes;
mod branch_lint;
#[cfg(test)]
mod build_profile;
mod citation_lint;
mod code_words;
mod comment_lint;
mod docs_lint;
mod experiment_records;
mod files;
mod ledger;
mod machine_diagrams;
mod machine_first;
mod machine_list;
mod migration_lint;
mod pinned_texts;
mod program_lint;
mod query_lint;
mod quick_pass;
mod revision_lint;
mod sentence_lines;
mod state_lint;
mod test_items;
mod test_run;
#[cfg(test)]
mod workspace_members;
mod world_lint;
mod worth;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode};
use std::thread::ScopedJoinHandle;

use anyhow::{Context, bail};
use clap::Parser;
use quick_pass::ReliedOn;

const CHECK: &str = "check";
const LINT: &str = "lint";
const QUICK: &str = "quick";
const TEST: &str = "test";

const VERBS: &[Verb] = &[
    Verb::new("check", check),
    Verb::new("machines", write_machines),
    Verb::new("soak", soak),
    Verb::new("ledger", print_ledger),
    Verb::new("lint", lint),
    Verb::new(TEST, test),
    Verb::new("api", api_notes::write),
    Verb::new("api-listing", api_notes::write_listing),
    Verb::new(QUICK, quick),
    Verb::new("worth", worth::run),
];

const STEPS: &[Step] = &[
    Step::reads("cargo fmt", check_format),
    Step::reads("machine files format", machine_list::check_format),
    Step::reads("machines list", machine_list::check),
    Step::reads("comment lint", comment_lint::check),
    Step::reads("branch name lint", branch_lint::check),
    Step::reads("state enum lint", state_lint::check),
    Step::reads("fake program lint", program_lint::check),
    Step::reads("test world lint", world_lint::check),
    Step::reads("query name lint", query_lint::check),
    Step::reads("checked-out commit lint", revision_lint::check),
    Step::reads("store migration lint", migration_lint::check),
    Step::reads("docs lint", docs_lint::check),
    Step::reads("experiment records", experiment_records::check),
    Step::reads("guidance citations", citation_lint::check),
    Step::reads_commits_too("pinned texts", pinned_texts::check),
    Step::reads("test budgets", test_run::budgets::check),
    Step::reads("fault records", |root| {
        ledger::check(root, ledger::PROMISES)
    }),
    Step::reads("machines diagrams", machine_diagrams::check),
    Step::reads_commits_too("machine first", machine_first::check),
    Step::reads_commits_too("wf API notes", api_notes::check),
    Step::tests_without_a_build("wf-t3 bridge test", |root| {
        check_bridge(root, &mut Command::new("python3"))
    }),
    Step::builds("cargo clippy", check_clippy),
    Step::builds_and_reads_commits("tests", test_run::run_what_changed),
];

const EVERY_TEST: Step = Step::builds_and_reads_commits("tests", test_run::run_every_test);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Does {
    OnlyReads,
    TestsWithoutABuild,
    Builds,
}

struct Step {
    name: &'static str,
    does: Does,
    reads_commits: bool,
    run: fn(&Path) -> anyhow::Result<()>,
}

impl Step {
    const fn reads(name: &'static str, run: fn(&Path) -> anyhow::Result<()>) -> Step {
        Step {
            name,
            does: Does::OnlyReads,
            reads_commits: false,
            run,
        }
    }

    const fn reads_commits_too(name: &'static str, run: fn(&Path) -> anyhow::Result<()>) -> Step {
        Step {
            reads_commits: true,
            ..Step::reads(name, run)
        }
    }

    const fn tests_without_a_build(
        name: &'static str,
        run: fn(&Path) -> anyhow::Result<()>,
    ) -> Step {
        Step {
            name,
            does: Does::TestsWithoutABuild,
            reads_commits: false,
            run,
        }
    }

    const fn builds(name: &'static str, run: fn(&Path) -> anyhow::Result<()>) -> Step {
        Step {
            name,
            does: Does::Builds,
            reads_commits: false,
            run,
        }
    }

    const fn builds_and_reads_commits(
        name: &'static str,
        run: fn(&Path) -> anyhow::Result<()>,
    ) -> Step {
        Step {
            reads_commits: true,
            ..Step::builds(name, run)
        }
    }

    fn run(&self, root: &Path) -> anyhow::Result<()> {
        let (ran, read_commits) = files::and_whether_it_read_commits(|| (self.run)(root));
        ran?;
        if read_commits && !self.reads_commits {
            bail!(
                "this step reads commits and its line in STEPS does not say so, so a full check would leave it out after a quick pass on the same files at another commit, where it may find something else: write the line in xtask/src/main.rs with Step::reads_commits_too"
            );
        }
        Ok(())
    }
}

struct Verb {
    name: &'static str,
    run: fn(&Path) -> anyhow::Result<()>,
}

impl Verb {
    const fn new(name: &'static str, run: fn(&Path) -> anyhow::Result<()>) -> Verb {
        Verb { name, run }
    }
}

#[derive(Debug)]
struct CouldNotStart {
    program: std::ffi::OsString,
    remedy: &'static str,
}

impl std::fmt::Display for CouldNotStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cannot run {}: {}", self.program.display(), self.remedy)
    }
}

#[derive(Debug)]
struct Failed {
    a_lint: bool,
    every_message: String,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.every_message)
    }
}

impl std::error::Error for Failed {}

fn start(command: &mut Command, remedy: &'static str) -> anyhow::Result<Child> {
    command.spawn().with_context(|| CouldNotStart {
        program: command.get_program().to_owned(),
        remedy,
    })
}

fn error_exit(error: &anyhow::Error) -> ExitCode {
    if error.is::<CouldNotStart>() {
        ExitCode::from(75)
    } else {
        ExitCode::FAILURE
    }
}

fn told(error: &anyhow::Error) -> String {
    let told = format!("Error: {error:?}");
    match error.downcast_ref::<Failed>() {
        Some(failed) if failed.a_lint => format!(
            "{told}\n\nTo look again in seconds, run cargo xtask {LINT}: it runs every step that only reads files, and no build or test"
        ),
        _ => told,
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}", told(&error));
            error_exit(&error)
        }
    }
}

fn run() -> anyhow::Result<()> {
    let root = workspace_root()?;
    let asked = std::env::args().nth(1);
    let Some(verb) = VERBS
        .iter()
        .find(|verb| asked.as_deref() == Some(verb.name))
    else {
        bail!(usage(VERBS));
    };
    (verb.run)(&root)
}

fn usage(verbs: &[Verb]) -> String {
    let commands: Vec<String> = verbs
        .iter()
        .map(|verb| format!("cargo xtask {}", verb.name))
        .collect();
    format!("usage: {}", commands.join(" | "))
}

fn write_machines(root: &Path) -> anyhow::Result<()> {
    machine_list::format(root)?;
    machine_list::check(root)?;
    machine_diagrams::write(root)
}

fn soak(root: &Path) -> anyhow::Result<()> {
    run_cargo(
        root,
        &["build", "--quiet", "--package", "toy", "--bins"],
        "the toy's binaries do not build",
    )?;
    let mut soak = cargo(root, &["run", "--quiet", "--package", "soak", "--"]);
    soak.args(std::env::args_os().skip(2));
    if !start(&mut soak, CARGO_REMEDY)?.wait()?.success() {
        bail!(
            "the soak run could not finish, left a unit neither done nor explained, broke a promise, was slow to recover from a fault or never did, or left something behind, as shown above"
        );
    }
    Ok(())
}

fn print_ledger(root: &Path) -> anyhow::Result<()> {
    print!("{}", ledger::text(root, ledger::PROMISES)?);
    Ok(())
}

fn workspace_root() -> anyhow::Result<PathBuf> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .context("xtask must sit one directory below the workspace root")
}

#[derive(Debug, Parser)]
#[command(
    bin_name = "cargo xtask check",
    about = "The gate: every lint, clippy and the tests",
    after_help = "Right after cargo xtask quick passed on the same files, the stack lander's check runs only the steps that one left out, and names each step it did not repeat and the pass it relies on. With another toolchain or another build of xtask every step runs, and so it does for a check anyone else starts.\n\nA test program that passed in this work tree within the last six hours is not run again while its own bytes, the programs it starts and the files of its package are the same. The output lists each one, and each that runs every time because it may read files outside its package.\n\nEach test file that ran is held to a budget of processor time: 15 seconds, or its number in xtask/test_budgets.toml. A file that takes more than twice its budget fails only the check of a unit that changes the file's package, and only if it does so again when run once more alone. Everywhere else, the merge included, the output says so and nothing fails. A file that takes less than half its number never fails: the output says what to write to keep the saving. The output ends its list of tests with the total and the ten costliest files."
)]
struct AskedToCheck {
    #[arg(long, help = "Run every test program, also those that passed before")]
    every_test: bool,
}

fn check(root: &Path) -> anyhow::Result<()> {
    let asked = AskedToCheck::parse_from(std::env::args_os().skip(1));
    let passed_quickly = quick_pass::told_of(root);
    run_steps(
        root,
        CHECK,
        steps_of_a_check(asked.every_test),
        passed_quickly.as_ref(),
    )
}

fn steps_of_a_check(every_test: bool) -> impl Iterator<Item = &'static Step> {
    STEPS.iter().map(move |step| {
        if every_test && step.name == EVERY_TEST.name {
            &EVERY_TEST
        } else {
            step
        }
    })
}

fn lint(root: &Path) -> anyhow::Result<()> {
    run_steps(root, LINT, only_reading(STEPS), None)
}

fn quick(root: &Path) -> anyhow::Result<()> {
    quick_pass::run(root, before_the_tests())?;
    println!("xtask {QUICK}: the tests did not run");
    Ok(())
}

fn before_the_tests() -> &'static [Step] {
    STEPS.split_last().map_or(&[], |(_, before)| before)
}

fn test(root: &Path) -> anyhow::Result<()> {
    let words: Vec<String> = std::env::args().skip(2).collect();
    println!("xtask {TEST}: {}", words.join(" "));
    test_run::run_target(root, &words)?;
    println!("xtask {TEST}: all passed");
    Ok(())
}

fn only_reading(steps: &[Step]) -> impl Iterator<Item = &Step> {
    steps.iter().filter(|step| step.does == Does::OnlyReads)
}

fn run_steps<'a>(
    root: &Path,
    verb: &str,
    steps: impl IntoIterator<Item = &'a Step>,
    passed_quickly: Option<&ReliedOn>,
) -> anyhow::Result<()> {
    let failed = std::thread::scope(|scope| {
        let mut failed = Vec::new();
        let mut beside_a_build = Vec::new();
        for step in steps {
            if let Some(relied_on) = passed_quickly.filter(|relied_on| relied_on.covers(step)) {
                println!(
                    "xtask {verb}: {}: not run again, it passed in {}",
                    step.name,
                    relied_on.told()
                );
                continue;
            }
            if step.does == Does::Builds && !failed.is_empty() {
                break;
            }
            println!("xtask {verb}: {}", step.name);
            if step.does == Does::TestsWithoutABuild {
                beside_a_build.push((step, scope.spawn(|| step.run(root))));
                continue;
            }
            if let Err(error) = step.run(root) {
                failed.push((step, error));
            }
            if step.does == Does::Builds {
                failed.extend(failures_of(&mut beside_a_build));
            }
        }
        failed.extend(failures_of(&mut beside_a_build));
        failed
    });
    reported_together(failed)?;
    println!("xtask {verb}: all passed");
    Ok(())
}

type RunsBeside<'a, 'scope> = (&'a Step, ScopedJoinHandle<'scope, anyhow::Result<()>>);

fn failures_of<'a>(beside: &mut Vec<RunsBeside<'a, '_>>) -> Vec<(&'a Step, anyhow::Error)> {
    beside
        .drain(..)
        .filter_map(|(step, running)| {
            let ended = running
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            ended.err().map(|error| (step, error))
        })
        .collect()
}

fn reported_together(failed: Vec<(&Step, anyhow::Error)>) -> anyhow::Result<()> {
    if failed.is_empty() {
        return Ok(());
    }
    let together = Failed {
        a_lint: failed.iter().any(|(step, _)| step.does == Does::OnlyReads),
        every_message: failed
            .iter()
            .map(|(step, error)| format!("{}: {error:#}", step.name))
            .collect::<Vec<_>>()
            .join("\n"),
    };
    let mut errors = failed.into_iter().map(|(_, error)| error);
    match errors.next() {
        Some(first) if first.is::<CouldNotStart>() && errors.all(|e| e.is::<CouldNotStart>()) => {
            Err(first.context(together))
        }
        _ => Err(together.into()),
    }
}

fn check_format(root: &Path) -> anyhow::Result<()> {
    run_cargo(
        root,
        &["fmt", "--all", "--check"],
        "cargo fmt found unformatted code: run cargo fmt --all",
    )
}

fn check_clippy(root: &Path) -> anyhow::Result<()> {
    run_cargo(
        root,
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
        "cargo clippy found warnings",
    )
}

const CARGO_REMEDY: &str = "install cargo or set CARGO to its executable";

fn cargo(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.args(args).current_dir(root);
    #[cfg(test)]
    build_in_a_folder_of_its_own(&mut command, root);
    command
}

#[cfg(test)]
fn build_in_a_folder_of_its_own(command: &mut Command, root: &Path) {
    for folder in ["CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"] {
        command.env(folder, root.join("target"));
    }
}

fn run_cargo(root: &Path, args: &[&str], failure: &str) -> anyhow::Result<()> {
    let status = start(&mut cargo(root, args), CARGO_REMEDY)?.wait()?;
    if !status.success() {
        bail!("{failure}");
    }
    Ok(())
}

fn check_bridge(root: &Path, python: &mut Command) -> anyhow::Result<()> {
    let status = start(
        python.arg("tools/wf-t3/test_bridge.py").current_dir(root),
        "install python3",
    )?
    .wait()?;
    if !status.success() {
        bail!(
            "tools/wf-t3/test_bridge.py failed: run python3 tools/wf-t3/test_bridge.py to see the failing assertion"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    use super::*;

    const LEFT_BY_A_BUILD: &str = "built";

    fn fails_a_lint(_: &Path) -> anyhow::Result<()> {
        bail!("line 3 is too long")
    }

    fn fails_another_lint(_: &Path) -> anyhow::Result<()> {
        bail!("line 7 holds a comment")
    }

    fn cannot_start(_: &Path) -> anyhow::Result<()> {
        start(
            &mut Command::new("/missing/interpreter"),
            "install the interpreter",
        )
        .map(drop)
    }

    fn passes(_: &Path) -> anyhow::Result<()> {
        Ok(())
    }

    fn leaves_a_build(root: &Path) -> anyhow::Result<()> {
        std::fs::write(root.join(LEFT_BY_A_BUILD), "")?;
        Ok(())
    }

    fn fails_to_build(_: &Path) -> anyhow::Result<()> {
        bail!("the build is broken")
    }

    fn ran(steps: &[Step]) -> (Option<anyhow::Error>, bool) {
        let root = tempfile::tempdir().unwrap();
        let error = run_steps(root.path(), CHECK, steps, None).err();
        (error, root.path().join(LEFT_BY_A_BUILD).exists())
    }

    #[test]
    fn no_step_that_only_reads_waits_for_a_build() {
        let first_build = STEPS
            .iter()
            .position(|step| step.does == Does::Builds)
            .unwrap();
        let late: Vec<&str> = STEPS[first_build..]
            .iter()
            .filter(|step| step.does != Does::Builds)
            .map(|step| step.name)
            .collect();
        assert!(
            late.is_empty(),
            "{late:?} need no build, so a tree they refuse must hear it before one: move them above {:?} in STEPS",
            STEPS[first_build].name
        );
    }

    #[test]
    fn a_failed_test_keeps_no_later_step_from_running() {
        assert_eq!(
            STEPS.last().map(|step| step.name),
            Some("tests"),
            "Keep the tests last in STEPS: cargo xtask quick leaves out the last step alone, and a factory started with WFACTORY_RED_BASE=compare passes a change over failed tests its merge base fails too, and a step after them would not have run"
        );
    }

    #[test]
    fn the_flag_changes_only_how_the_tests_run_and_a_misspelled_one_is_refused() {
        let steps = |every_test| steps_of_a_check(every_test).collect::<Vec<_>>();
        let changed: Vec<&str> = steps(false)
            .into_iter()
            .zip(steps(true))
            .filter(|(usual, every)| !std::ptr::fn_addr_eq(usual.run, every.run))
            .map(|(usual, _)| usual.name)
            .collect();
        assert_eq!(changed, ["tests"]);
        let asked = |flags: &[&str]| {
            AskedToCheck::try_parse_from(["check"].iter().chain(flags))
                .map(|asked| asked.every_test)
        };
        assert!(!asked(&[]).unwrap() && asked(&["--every-test"]).unwrap());
        assert!(asked(&["--every-tests"]).is_err());
    }

    #[test]
    fn the_quick_check_runs_clippy_and_every_other_step_but_the_tests() {
        let names = |steps: &[Step]| steps.iter().map(|step| step.name).collect::<Vec<_>>();
        let quick = names(before_the_tests());
        assert!(quick.contains(&"cargo clippy"), "{quick:?}");
        assert_eq!([quick, vec!["tests"]].concat(), names(STEPS));
    }

    #[test]
    fn every_failed_lint_is_reported_at_once_and_no_build_starts() {
        let (error, built) = ran(&[
            Step::reads("docs lint", fails_a_lint),
            Step::reads("machines list", passes),
            Step::reads("comment lint", fails_another_lint),
            Step::builds("cargo test", leaves_a_build),
        ]);
        assert_eq!(
            error.unwrap().to_string(),
            "docs lint: line 3 is too long\ncomment lint: line 7 holds a comment"
        );
        assert!(!built, "a refused tree must not pay for a build");
    }

    #[test]
    fn a_build_starts_after_clean_lints_and_a_failed_one_stops_the_next() {
        let (error, built) = ran(&[
            Step::reads("docs lint", passes),
            Step::builds("cargo test", leaves_a_build),
        ]);
        assert!(error.is_none() && built, "{error:?}");
        let (error, built) = ran(&[
            Step::builds("cargo clippy", fails_to_build),
            Step::builds("cargo test", leaves_a_build),
        ]);
        assert!(error.is_some() && !built, "{error:?}");
    }

    #[test]
    fn a_step_that_reads_commits_is_refused_until_its_line_says_so() {
        type Reads = fn(&Path) -> anyhow::Result<()>;
        let reads_commits: [Reads; 3] = [
            |root| machine_first::default_branch_refs(root).map(drop),
            |root| machine_first::asked(root, &["show", "main:AGENTS.md"]).map(drop),
            |root| files::read_git(root, &["status", "--porcelain"]).map(drop),
        ];
        let root = tempfile::tempdir().unwrap();
        files::tests::git(root.path(), &["init", "-q"]).unwrap();
        let ran = |step: Step| run_steps(root.path(), QUICK, &[step], None);
        for reads in reads_commits {
            let refused = ran(Step::reads("made-up lint", reads)).unwrap_err();
            assert!(
                refused.to_string().contains("Step::reads_commits_too"),
                "{refused}"
            );
            ran(Step::reads_commits_too("made-up lint", reads)).unwrap();
        }
        ran(Step::reads("made-up lint", |root| {
            files::with_extension(root, "rs").map(drop)
        }))
        .unwrap();
    }

    const SAMPLE: &[Step] = &[
        Step::reads("docs lint", passes),
        Step::reads("comment lint", passes),
        Step::tests_without_a_build("bridge test", leaves_a_build),
        Step::builds("cargo clippy", leaves_a_build),
        Step::builds("tests", leaves_a_build),
    ];

    #[test]
    fn the_lint_verb_runs_every_step_that_only_reads_and_starts_no_build_or_test() {
        let names: Vec<&str> = only_reading(SAMPLE).map(|step| step.name).collect();
        assert_eq!(names, ["docs lint", "comment lint"]);
        let root = tempfile::tempdir().unwrap();
        let built = || root.path().join(LEFT_BY_A_BUILD).exists();
        run_steps(root.path(), LINT, only_reading(SAMPLE), None).unwrap();
        assert!(!built(), "{LINT} must start no build or test");
        run_steps(root.path(), CHECK, SAMPLE, None).unwrap();
        assert!(built(), "{CHECK} must go on to the builds");
    }

    #[test]
    fn clippy_and_every_test_are_no_part_of_the_lint_verb() {
        let left_out: Vec<&str> = STEPS
            .iter()
            .map(|step| step.name)
            .filter(|name| !only_reading(STEPS).any(|step| step.name == *name))
            .collect();
        assert_eq!(
            left_out,
            ["wf-t3 bridge test", "cargo clippy", "tests"],
            "mark a step with Step::reads only when it does nothing but read files: cargo xtask {LINT} runs each of those and must end in seconds"
        );
    }

    #[test]
    fn only_a_failed_lint_ends_by_naming_the_lint_verb() {
        let lint_verb = format!("cargo xtask {LINT}");
        assert!(
            usage(VERBS)
                .split(" | ")
                .any(|verb| verb.ends_with(&lint_verb))
        );
        for (lint, said) in [
            (fails_a_lint as fn(&Path) -> _, "docs lint: line 3"),
            (cannot_start, "docs lint: cannot run"),
        ] {
            let steps = [
                Step::reads("docs lint", lint),
                Step::builds("tests", leaves_a_build),
            ];
            let root = tempfile::tempdir().unwrap();
            for error in [
                run_steps(root.path(), CHECK, &steps, None).unwrap_err(),
                run_steps(root.path(), LINT, only_reading(&steps), None).unwrap_err(),
            ] {
                let told = told(&error);
                assert!(told.contains(said), "{told}");
                assert!(
                    told.lines()
                        .last()
                        .is_some_and(|last| last.contains(&lint_verb)),
                    "{told}"
                );
            }
        }
        for test in [
            Step::builds("tests", fails_to_build),
            Step::tests_without_a_build("tests", fails_to_build),
        ] {
            let (error, _) = ran(&[Step::reads("docs lint", passes), test]);
            let told = told(&error.unwrap());
            assert!(
                told.starts_with("Error: tests: the build is broken"),
                "{told}"
            );
            assert!(!told.contains(&lint_verb), "{told}");
        }
    }

    const FAILED_LINT: &str = "src/failed_lint.txt";

    #[test]
    fn a_failed_lint_still_prints_the_sample_the_failure_report_is_tried_on() {
        fn finds_a_long_guide(_: &Path) -> anyhow::Result<()> {
            let agents = "word ".repeat(docs_lint::AGENTS_MAX_WORDS + 1);
            bail!("{}", docs_lint::agents_over_limit(&agents).unwrap())
        }
        let (error, _) = ran(&[Step::reads("docs lint", finds_a_long_guide)]);
        let written = format!("xtask {CHECK}: docs lint\n{}\n", told(&error.unwrap()));
        let sample =
            std::fs::read_to_string(workspace_root().unwrap().join("xtask").join(FAILED_LINT))
                .unwrap_or_default();
        assert!(
            written == sample,
            "a failed lint no longer prints what xtask/{FAILED_LINT} holds, and the report of what sends work back is tried on that file: write this to it, then run cargo test -p mining --test sent_back\n{written}"
        );
    }

    #[test]
    fn a_test_that_needs_no_build_runs_beside_a_failed_lint() {
        let (error, ran_the_test) = ran(&[
            Step::reads("docs lint", fails_a_lint),
            Step::tests_without_a_build("bridge test", leaves_a_build),
        ]);
        assert!(error.is_some() && ran_the_test, "{error:?}");
    }

    #[test]
    fn a_test_that_needs_no_build_runs_beside_the_first_build_and_its_failure_stops_the_next() {
        static BUILD_BEGAN: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
        fn build_begins(_: &Path) -> anyhow::Result<()> {
            *BUILD_BEGAN.0.lock().unwrap() = true;
            BUILD_BEGAN.1.notify_all();
            Ok(())
        }
        fn fails_once_the_build_began(_: &Path) -> anyhow::Result<()> {
            let began = BUILD_BEGAN.0.lock().unwrap();
            let (began, _) = BUILD_BEGAN
                .1
                .wait_timeout_while(began, Duration::from_secs(20), |began| !*began)
                .unwrap();
            if *began {
                bail!("the bridge is broken")
            }
            bail!("no build began beside the test")
        }
        let (error, tests_ran) = ran(&[
            Step::tests_without_a_build("bridge test", fails_once_the_build_began),
            Step::builds("cargo clippy", build_begins),
            Step::builds("tests", leaves_a_build),
        ]);
        let error = error.unwrap().to_string();
        assert!(
            error.contains("bridge test: the bridge is broken"),
            "{error}"
        );
        assert!(!tests_ran, "the tests ran after a failed bridge test");
    }

    #[test]
    fn failures_together_give_no_verdict_only_when_none_of_them_is_a_finding() {
        let missing = Step::reads("wf-t3 bridge test", cannot_start);
        let (error, _) = ran(&[missing, Step::reads("machines list", cannot_start)]);
        let error = error.unwrap();
        assert_eq!(error_exit(&error), ExitCode::from(75), "{error:?}");
        assert!(
            error.to_string().contains("machines list: cannot run"),
            "{error}"
        );
        let (error, _) = ran(&[
            Step::reads("wf-t3 bridge test", cannot_start),
            Step::reads("docs lint", fails_a_lint),
        ]);
        let error = error.unwrap();
        assert_eq!(error_exit(&error), ExitCode::FAILURE, "{error:?}");
        assert!(
            error.to_string().contains("install the interpreter"),
            "{error}"
        );
    }

    #[test]
    fn missing_python_gives_no_verdict_but_a_failed_bridge_does() -> anyhow::Result<()> {
        let bin = tempfile::tempdir()?;
        let bridge = || {
            check_bridge(bin.path(), Command::new("python3").env("PATH", bin.path()))
                .err()
                .context("the synthetic bridge must not pass")
        };
        let missing = bridge()?;
        assert!(
            missing.is::<CouldNotStart>(),
            "classify a missing interpreter at spawn"
        );
        assert_eq!(error_exit(&missing), ExitCode::from(75));
        assert!(missing.to_string().contains("install python3"));

        os::write_program(
            bin.path().join("python3"),
            "#!/bin/sh\necho 'cannot run python3' >&2\nexit 1\n",
        )?;
        let failed = bridge()?;
        assert_eq!(
            error_exit(&failed),
            ExitCode::FAILURE,
            "a started interpreter can report a failed test"
        );
        assert_eq!(
            error_exit(&failed.context("cannot run python3")),
            ExitCode::FAILURE,
            "classify errors by type even when the diagnostic says cannot run"
        );
        Ok(())
    }

    #[test]
    fn a_lint_finding_fails_the_gate() -> anyhow::Result<()> {
        let repo = tempfile::tempdir()?;
        let root = repo.path();
        anyhow::ensure!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(root)
                .status()?
                .success(),
            "initialize the lint fixture"
        );
        std::fs::write(root.join("example.rs"), "// cannot run\n")?;
        let error = comment_lint::check(root)
            .err()
            .context("reject the fixture comment")?;
        assert_eq!(error.to_string(), comment_lint::MESSAGE);
        assert_eq!(
            error_exit(&error),
            ExitCode::FAILURE,
            "report lint findings as failures"
        );
        Ok(())
    }
}
