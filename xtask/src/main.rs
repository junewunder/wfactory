mod api_notes;
mod branch_lint;
#[cfg(test)]
mod build_profile;
mod citation_lint;
mod code_words;
mod comment_lint;
mod docs_lint;
mod endless_wait_lint;
mod files;
mod ledger;
mod machine_diagrams;
mod machine_first;
mod machine_list;
mod migration_lint;
mod pinned_texts;
mod program_lint;
mod query_lint;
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

use anyhow::{Context, bail};
use clap::Parser;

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
    Step::reads("comment lint", check_comments),
    Step::reads("branch name lint", check_branch_names),
    Step::reads("state enum lint", state_lint::check),
    Step::reads("fake program lint", check_programs),
    Step::reads("test world lint", check_worlds),
    Step::reads("endless wait lint", check_waits),
    Step::reads("query name lint", check_queries),
    Step::reads("checked-out commit lint", check_revisions),
    Step::reads("store migration lint", check_migrations),
    Step::reads("docs lint", check_docs),
    Step::reads("experiment records", check_experiments),
    Step::reads("guidance citations", citation_lint::check),
    Step::reads("pinned texts", pinned_texts::check),
    Step::reads("test budgets", test_run::budgets::check),
    Step::reads("fault records", |root| {
        ledger::check(root, ledger::PROMISES)
    }),
    Step::reads("machines diagrams", machine_diagrams::check),
    Step::reads("machine first", machine_first::check),
    Step::reads("wf API notes", api_notes::check),
    Step::tests_without_a_build("wf-t3 bridge test", |root| {
        check_bridge(root, &mut Command::new("python3"))
    }),
    Step::builds("cargo clippy", check_clippy),
    Step::builds("tests", test_run::run_what_changed),
];

const EVERY_TEST: Step = Step::builds("tests", test_run::run_every_test);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Does {
    OnlyReads,
    TestsWithoutABuild,
    Builds,
}

struct Step {
    name: &'static str,
    does: Does,
    run: fn(&Path) -> anyhow::Result<()>,
}

impl Step {
    const fn reads(name: &'static str, run: fn(&Path) -> anyhow::Result<()>) -> Step {
        Step {
            name,
            does: Does::OnlyReads,
            run,
        }
    }

    const fn tests_without_a_build(
        name: &'static str,
        run: fn(&Path) -> anyhow::Result<()>,
    ) -> Step {
        Step {
            name,
            does: Does::TestsWithoutABuild,
            run,
        }
    }

    const fn builds(name: &'static str, run: fn(&Path) -> anyhow::Result<()>) -> Step {
        Step {
            name,
            does: Does::Builds,
            run,
        }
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
    after_help = "A test program that passed in this work tree within the last six hours is not run again while its own bytes, the programs it starts and the files of its package are the same. The output lists each one, and each that runs every time because it may read files outside its package.\n\nA test program still running after 10 minutes is ended, and the check fails: it names the tests that had not finished and goes on with the other programs.\n\nEach test file that ran is held to a budget of processor time: 15 seconds, or its number in xtask/test_budgets.toml. A file that takes more than twice its budget fails only the check of a unit that changes the file's package, and only if it does so again when run once more alone. Everywhere else, the merge included, the output says so and nothing fails. A file that takes less than half its number never fails: the output says what to write to keep the saving. The output ends its list of tests with the total and the ten costliest files."
)]
struct AskedToCheck {
    #[arg(long, help = "Run every test program, also those that passed before")]
    every_test: bool,
}

fn check(root: &Path) -> anyhow::Result<()> {
    let asked = AskedToCheck::parse_from(std::env::args_os().skip(1));
    run_steps(root, CHECK, steps_of_a_check(asked.every_test))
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
    run_steps(root, LINT, only_reading(STEPS))
}

fn quick(root: &Path) -> anyhow::Result<()> {
    run_steps(root, QUICK, before_the_tests())?;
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
) -> anyhow::Result<()> {
    let mut failed = Vec::new();
    for step in steps {
        if step.does == Does::Builds && !failed.is_empty() {
            break;
        }
        println!("xtask {verb}: {}", step.name);
        if let Err(error) = (step.run)(root) {
            failed.push((step, error));
        }
    }
    reported_together(failed)?;
    println!("xtask {verb}: all passed");
    Ok(())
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

fn check_comments(root: &Path) -> anyhow::Result<()> {
    let files = files::with_extension(root, "rs")?;
    let found = comment_lint::scan(root, &files)?;
    if found.is_empty() {
        return Ok(());
    }
    for comment in &found {
        eprintln!("{}:{}", comment.path.display(), comment.line);
    }
    bail!(comment_lint::MESSAGE)
}

fn check_branch_names(root: &Path) -> anyhow::Result<()> {
    let files = files::with_extension(root, "rs")?;
    let found = branch_lint::scan(root, &files)?;
    if found.is_empty() {
        return Ok(());
    }
    for built in &found {
        eprintln!("{}:{}: {}", built.path.display(), built.line, built.found);
    }
    bail!(branch_lint::MESSAGE)
}

fn check_programs(root: &Path) -> anyhow::Result<()> {
    let files = files::with_extension(root, "rs")?;
    let found = program_lint::scan(root, &files)?;
    if found.is_empty() {
        return Ok(());
    }
    for written in &found {
        eprintln!("{}:{}", written.path.display(), written.line);
    }
    bail!(program_lint::MESSAGE)
}

fn check_worlds(root: &Path) -> anyhow::Result<()> {
    let files = files::with_extension(root, "rs")?;
    let found = world_lint::scan(root, &files)?;
    if found.is_empty() {
        return Ok(());
    }
    for started in &found {
        eprintln!("{}:{}", started.path.display(), started.line);
    }
    bail!(world_lint::MESSAGE)
}

fn check_waits(root: &Path) -> anyhow::Result<()> {
    let sources = files::with_extension(root, "rs")?;
    let scripts = files::with_extension(root, "sh")?;
    let found = endless_wait_lint::scan(root, &sources, &scripts)?;
    if found.is_empty() {
        return Ok(());
    }
    for waits in &found {
        eprintln!("{}:{}", waits.path.display(), waits.line);
    }
    bail!(endless_wait_lint::MESSAGE)
}

fn check_queries(root: &Path) -> anyhow::Result<()> {
    let files = files::with_extension(root, "rs")?;
    let found = query_lint::scan(root, &files)?;
    if found.is_empty() {
        return Ok(());
    }
    for unnamed in &found {
        eprintln!("{}:{}", unnamed.path.display(), unnamed.line);
    }
    bail!(query_lint::MESSAGE)
}

fn check_revisions(root: &Path) -> anyhow::Result<()> {
    let manifests = files::with_extension(root, "toml")?;
    let sources = files::with_extension(root, "rs")?;
    let found = revision_lint::scan(root, &manifests, &sources)?;
    if found.is_empty() {
        return Ok(());
    }
    for follows in &found {
        eprintln!("{}: {}", follows.path.display(), follows.what);
    }
    bail!(revision_lint::MESSAGE)
}

fn check_migrations(root: &Path) -> anyhow::Result<()> {
    let found = migration_lint::scan(root)?;
    if found.is_empty() {
        return Ok(());
    }
    for problem in &found {
        eprintln!(
            "{}:{}: {}",
            migration_lint::LISTED_IN,
            problem.line,
            problem.why
        );
    }
    bail!(
        "{} problem(s) in the store's list of migrations",
        found.len()
    )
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

fn check_docs(root: &Path) -> anyhow::Result<()> {
    let files = files::with_extension(root, "md")?;
    let disallowed = docs_lint::disallowed(root, &files);
    if !disallowed.is_empty() {
        let refused: Vec<String> = disallowed
            .iter()
            .map(|path| docs_lint::message(path))
            .collect();
        bail!("{}", refused.join("\n"))
    }
    let read = |relative: &str| {
        std::fs::read_to_string(root.join(relative))
            .with_context(|| format!("cannot read {relative}"))
    };
    let mut faults: Vec<String> = docs_lint::agents_over_limit(&read("AGENTS.md")?)
        .into_iter()
        .chain(docs_lint::overseer_over_limit(&read("docs/overseer.md")?))
        .collect();
    for guide in sentence_lines::ONE_SENTENCE_A_LINE {
        faults.extend(sentence_lines::sharing_a_line(guide, &read(guide)?));
    }
    if faults.is_empty() {
        return Ok(());
    }
    bail!("{}", faults.join("\n"))
}

fn check_experiments(root: &Path) -> anyhow::Result<()> {
    experiments::Adoptions::of_checkout(root).all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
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
        let error = run_steps(root.path(), CHECK, steps).err();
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
        run_steps(root.path(), LINT, only_reading(SAMPLE)).unwrap();
        assert!(!built(), "{LINT} must start no build or test");
        run_steps(root.path(), CHECK, SAMPLE).unwrap();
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
                run_steps(root.path(), CHECK, &steps).unwrap_err(),
                run_steps(root.path(), LINT, only_reading(&steps)).unwrap_err(),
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
        let error = check_comments(root)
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

    #[test]
    fn the_experiment_step_passes_without_records_and_reports_every_problem_at_once() {
        let root = tempfile::tempdir().unwrap();
        let step = || {
            STEPS
                .iter()
                .filter(|step| step.name == "experiment records")
                .map(|step| Step::reads(step.name, step.run))
                .collect::<Vec<_>>()
        };
        assert_eq!(step().len(), 1);
        run_steps(root.path(), CHECK, &step()).unwrap();
        let directory = root.path().join(experiments::DIRECTORY);
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(directory.join("E-001.toml"), "id = ").unwrap();
        std::fs::write(
            directory.join("E-003.toml"),
            "id = \"E-004\"\nname = \"Made-up\"\nstatus = \"open\"\ngoal = \"#12\"\nquestion = \"Does it help?\"\n",
        )
        .unwrap();
        let error = run_steps(root.path(), CHECK, &step()).unwrap_err();
        assert_eq!(error_exit(&error), ExitCode::FAILURE);
        let refused = error.to_string();
        for part in [
            "E-001.toml is not an experiment record",
            "E-002.toml is missing",
            "E-003.toml says its id is E-004",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }

    #[test]
    fn the_experiment_step_names_the_arm_whose_verdicts_do_not_add_up() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join(experiments::DIRECTORY);
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("E-001.toml");
        let closed = r##"id = "E-001"
name = "Made-up"
status = "closed"
goal = "#12"
question = "Does it help?"
outcome = "inconclusive"
learned = ["results varied"]
uncertain = "why"
next = "repeat"
sessions_used = 13

[usage]
trials = 10
trials_without_usage = 10

[[trial_counts]]
arm = "plain"
trials = 4
passes = 4
fails = 0
no_verdict = 0
sessions = 5

[[trial_counts]]
arm = "reminded"
trials = 6
passes = 3
fails = 2
no_verdict = 1
sessions = 8
"##;
        std::fs::write(&path, closed).unwrap();
        check_experiments(root.path()).unwrap();
        std::fs::write(&path, closed.replace("trials = 6", "trials = 5")).unwrap();
        let refused = check_experiments(root.path()).unwrap_err().to_string();
        for part in [
            "E-001.toml",
            "reminded",
            "add up",
            "5 trials",
            "Correct trials",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }

    #[test]
    fn the_experiment_step_refuses_a_hand_edit_to_a_running_design() {
        let root = tempfile::tempdir().unwrap();
        let records = experiments::Records::of_checkout(root.path());
        let id = records
            .create(&experiments::New {
                name: String::from("Made-up"),
                question: String::from("Does it help?"),
                goal: "#12".parse().unwrap(),
                parent: None,
                targets: None,
            })
            .unwrap()
            .id();
        let design = experiments::Design {
            baseline: Some(String::from("no reminder")),
            change: Some(String::from("one sentence")),
            session_budget: Some(12),
            stop_rule: Some(String::from("after two failures")),
            ..experiments::Design::default()
        };
        records.start(id, design).unwrap();
        check_experiments(root.path()).unwrap();
        let text = std::fs::read_to_string(records.path(id)).unwrap();
        let raised = text.replace("session_budget = 12", "session_budget = 99");
        assert_ne!(raised, text);
        std::fs::write(records.path(id), raised).unwrap();
        let refused = check_experiments(root.path()).unwrap_err().to_string();
        for part in ["Made-up (E-001)", "Reopen it", "replaces it"] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }

    fn creates_experiment(
        root: &Path,
        name: &str,
        parent: Option<experiments::Parent>,
    ) -> experiments::Id {
        experiments::Records::of_checkout(root)
            .create(&experiments::New {
                name: String::from(name),
                question: String::from("Does it help?"),
                goal: "#12".parse().unwrap(),
                parent,
                targets: None,
            })
            .unwrap()
            .id()
    }

    fn closes_experiment(root: &Path, id: experiments::Id, outcome: &str) {
        let closing = experiments::Closing {
            outcome: String::from(outcome),
            learned: vec![String::from("it was read")],
            uncertain: String::from("nothing"),
            next: String::from("nothing"),
        };
        experiments::Records::of_checkout(root)
            .close(id, &closing, &[])
            .unwrap();
    }

    fn adopts_from_a_supported_experiment(root: &Path) -> experiments::Id {
        std::fs::write(root.join("made-up.md"), "Ask whose choice it is.").unwrap();
        let id = creates_experiment(root, "Made-up", None);
        closes_experiment(root, id, "supported");
        experiments::Adoptions::of_checkout(root)
            .adopt(&experiments::NewAdoption {
                title: String::from("Made-up reminder"),
                scope: vec![experiments::Scope {
                    path: String::from("made-up.md"),
                    text: Some(String::from("whose choice")),
                }],
                replaces: String::from("nothing"),
                evidence: vec![id],
                reopen_when: String::from("a made-up model needs no reminder"),
                issue: None,
                rewords: Vec::new(),
                default_arm: None,
            })
            .unwrap();
        id
    }

    #[test]
    fn the_experiment_step_refuses_an_adoption_whose_text_has_left_its_file() {
        let root = tempfile::tempdir().unwrap();
        adopts_from_a_supported_experiment(root.path());
        check_experiments(root.path()).unwrap();
        std::fs::write(root.path().join("made-up.md"), "Ask.").unwrap();
        let refused = check_experiments(root.path()).unwrap_err().to_string();
        for part in ["A-001.toml", "made-up.md does not contain", "whose choice"] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }

    #[test]
    fn the_experiment_step_passes_while_an_adoption_is_due_for_review() {
        use experiments::Relation::{Contradicts, Replaces};
        for (relation, outcome, is_due) in [
            (Some(Contradicts), None, false),
            (Some(Contradicts), Some("inconclusive"), false),
            (Some(Contradicts), Some("supported"), true),
            (Some(Replaces), None, true),
            (None, None, true),
        ] {
            let root = tempfile::tempdir().unwrap();
            let id = adopts_from_a_supported_experiment(root.path());
            if let Some(relation) = relation {
                let parent = Some(experiments::Parent { id, relation });
                let second = creates_experiment(root.path(), "Made-up second", parent);
                if let Some(outcome) = outcome {
                    closes_experiment(root.path(), second, outcome);
                }
            } else {
                experiments::Records::of_checkout(root.path())
                    .reopen(id, "it wore off")
                    .unwrap();
            }
            check_experiments(root.path()).unwrap();
            let adopted = experiments::Adoptions::of_checkout(root.path())
                .all()
                .unwrap();
            assert_eq!(adopted[0].is_due(), is_due, "{relation:?} {outcome:?}");
        }
    }

    #[test]
    fn the_experiment_step_refuses_a_retirement_until_what_it_retires_is_deleted() {
        let root = tempfile::tempdir().unwrap();
        let tool = root.path().join("made-up.sh");
        let retirements = root.path().join(experiments::RETIREMENTS_DIRECTORY);
        std::fs::write(&tool, "made up").unwrap();
        std::fs::create_dir_all(&retirements).unwrap();
        std::fs::write(
            retirements.join("R-001.toml"),
            "id = \"R-001\"\ntitle = \"Made-up tool\"\nobserved = \"nobody ran it\"\nreturn_when = \"it is missed\"\n[retires]\npath = \"made-up.sh\"\n",
        )
        .unwrap();
        let refused = check_experiments(root.path()).unwrap_err().to_string();
        for part in [
            "Made-up tool (R-001) retires made-up.sh",
            "delete it, or drop the retirement",
            "R-001.toml",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
        std::fs::remove_file(&tool).unwrap();
        check_experiments(root.path()).unwrap();
    }

    #[test]
    fn the_experiment_step_refuses_to_retire_the_old_path_while_one_route_of_three_needs_it() {
        let root = tempfile::tempdir().unwrap();
        let records = experiments::Records::of_checkout(root.path());
        let id = records
            .create(&experiments::New {
                name: String::from("Made-up count"),
                question: String::from("Do both count alike?"),
                goal: "#12".parse().unwrap(),
                parent: None,
                targets: None,
            })
            .unwrap()
            .id();
        let closing = experiments::Closing {
            outcome: String::from("supported"),
            learned: vec![String::from("they do")],
            uncertain: String::from("nothing"),
            next: String::from("nothing"),
        };
        records.close(id, &closing, &[]).unwrap();
        let writes = |directory: &str, name: &str, text: &str| {
            let directory = root.path().join(directory);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join(name), text).unwrap();
        };
        let new = |route: &str| {
            format!(
                "[[route]]\nname = \"{route}\"\nauthoritative = \"new\"\nevidence = [\"E-001\"]\n"
            )
        };
        let old = "[[route]]\nname = \"empty-file\"\nauthoritative = \"old\"\nadvance_when = \"it is counted\"\n";
        let migrates = |last: &str| {
            let text = format!(
                "title = \"Made-up line counter\"\nold = {{ name = \"count-v1\", path = \"v1\" }}\nnew = {{ name = \"count-v2\", path = \"v2\" }}\n{}{}{last}",
                new("ascii"),
                new("crlf")
            );
            writes(experiments::MIGRATIONS_DIRECTORY, "count.toml", &text);
        };
        migrates(old);
        check_experiments(root.path()).unwrap();
        writes(
            experiments::RETIREMENTS_DIRECTORY,
            "R-001.toml",
            "id = \"R-001\"\ntitle = \"Made-up removal\"\nobserved = \"nobody ran it\"\nreturn_when = \"it is missed\"\n[retires]\npath = \"v1\"\n",
        );
        let refused = check_experiments(root.path()).unwrap_err().to_string();
        for part in [
            "Made-up removal (R-001) retires v1",
            "Made-up line counter (count)",
            "for the route empty-file:",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
        migrates(&new("empty-file"));
        check_experiments(root.path()).unwrap();
    }

    #[test]
    fn the_experiment_step_refuses_a_route_moved_without_evidence_and_two_of_one_name() {
        let root = tempfile::tempdir().unwrap();
        let migrations = root.path().join(experiments::MIGRATIONS_DIRECTORY);
        std::fs::create_dir_all(&migrations).unwrap();
        let writes = |routes: &str| {
            let text = format!(
                "title = \"Made-up line counter\"\nold = {{ name = \"count-v1\", path = \"v1\" }}\nnew = {{ name = \"count-v2\", path = \"v2\" }}\n{routes}"
            );
            std::fs::write(migrations.join("count.toml"), text).unwrap();
        };
        let on_old = "[[route]]\nname = \"ascii\"\nauthoritative = \"old\"\nadvance_when = \"it is counted\"\n";
        writes(on_old);
        check_experiments(root.path()).unwrap();
        writes(&format!(
            "{on_old}{on_old}[[route]]\nname = \"crlf\"\nauthoritative = \"new\"\n"
        ));
        let refused = check_experiments(root.path()).unwrap_err().to_string();
        for part in [
            "count.toml lists the route ascii twice",
            "the route crlf on the new side without evidence",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }

    fn with_docs(text: &str) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        files::tests::git(root.path(), &["init", "--quiet"]).unwrap();
        std::fs::create_dir(root.path().join("docs")).unwrap();
        for path in ["AGENTS.md", "docs/harness.md", "docs/overseer.md"] {
            std::fs::write(root.path().join(path), text).unwrap();
        }
        root
    }

    #[test]
    fn the_docs_step_refuses_a_second_sentence_on_a_line_of_a_guide_and_a_long_overseers_guide() {
        let shared = "- One stands. Two stands.\n";
        let root = with_docs(shared);
        let refused = check_docs(root.path()).unwrap_err().to_string();
        assert_eq!(refused.lines().count(), 2, "{refused}");
        for guide in sentence_lines::ONE_SENTENCE_A_LINE {
            assert!(refused.contains(&format!("{guide}:1: ")), "{refused}");
            std::fs::write(
                root.path().join(guide),
                shared.replace("stands. ", "stands.\n  "),
            )
            .unwrap();
        }
        check_docs(root.path()).unwrap();
        let too_long = "word ".repeat(docs_lint::OVERSEER_MAX_WORDS + 1);
        std::fs::write(root.path().join("docs/overseer.md"), too_long).unwrap();
        let refused = check_docs(root.path()).unwrap_err().to_string();
        assert!(
            refused.contains("docs/overseer.md is 1601 words"),
            "{refused}"
        );
    }

    #[test]
    fn the_docs_step_refuses_the_decisions_file_when_it_comes_back() {
        let root = with_docs("One stands.\n");
        check_docs(root.path()).unwrap();
        std::fs::write(root.path().join(docs_lint::DELETED_DECISIONS), "# Why\n").unwrap();
        for tracked in [false, true] {
            if tracked {
                files::tests::git(root.path(), &["add", docs_lint::DELETED_DECISIONS]).unwrap();
            }
            let refused = check_docs(root.path()).unwrap_err().to_string();
            for part in [
                docs_lint::DELETED_DECISIONS,
                "put the reason for a change in its commit message",
            ] {
                assert!(refused.contains(part), "{part}: {refused}");
            }
        }
    }
}
