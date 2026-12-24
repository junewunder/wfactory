use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, bail, ensure};
use jiff::SignedDuration;
use lane::NamePattern;
use proof::HeldSignals;
use wf::clap::{Arg, ArgMatches, Command, value_parser};
use wf::{Hand, Judged, json};

use crate::check::{Candidate, Ended, carry_out};
use crate::git;
use crate::manifest::{Manifest, Past, SealedCheck, Written};
use crate::materialize::{ID, id};
use crate::named_results::NamedResults;
use crate::test_paths::{DEFAULT_TEST_PATH, TestPaths};

const COMMAND: &str = "command";
const TIME_LIMIT: &str = "time-limit";
const PASSED: &str = "passed";
const FAILED: &str = "failed";
const CARGO_TEST_PASSED: &str = r"^test (\S+)(?: - should panic)? \.\.\. ok$";
const CARGO_TEST_FAILED: &str = r"^test (\S+)(?: - should panic)? \.\.\. FAILED$";

struct Asked {
    command: Vec<String>,
    time_limit: SignedDuration,
    passed: NamePattern,
    failed: NamePattern,
}

struct LandedTests {
    own: Vec<String>,
    also_changed_by_others: Vec<String>,
}

struct Derived {
    check: SealedCheck,
    left_out: Vec<String>,
    names: Vec<String>,
    not_passed_at_base: Vec<String>,
    base_failed_with: String,
}

pub(crate) fn command() -> Command {
    Command::new("seal")
        .about("Write a case's sealed check from the tests its landed revision added or changed, if they fail at the base and pass once landed")
        .long_about(format!("Take the test files of the landed work: those the landed revision added or changed since the base, or, when it is a merge, since the branch it merged into. A test file is one whose path matches test_paths in the case's file (a list of globs from the top of the repository, [\"{DEFAULT_TEST_PATH}\"] when it is not there). One that other work changed too between the base and that branch is left out and named. Run the command with those files on the landed revision and then on the base, each in a fresh checkout as case check does. The command's output goes to stderr.\n\nWhen the landed revision passes and the base fails, a table sealed_check is added at the end of the case's file, naming those files and every result the landed run reported as passed. In every other case the file stays as it was and the reason is given: the landed revision is missing or does not descend from the base, no changed file matches or other work changed each that does, the landed revision does not pass or reports no result, the base passes or gives no verdict, none of the results is reported at the base, as when the tests do not compile there, every result passes at the base too, or the case has a sealed check already.\n\nThe defaults read what cargo test prints. When the command runs several test binaries, have it go on after a failure with --no-fail-fast."))
        .arg(id())
        .arg(
            Arg::new(TIME_LIMIT)
                .long(TIME_LIMIT)
                .value_name("DURATION")
                .default_value("30m")
                .value_parser(value_parser!(SignedDuration))
                .help("How long the command may run, here and in every later check of the case"),
        )
        .arg(
            Arg::new(PASSED)
                .long(PASSED)
                .value_name("REGEX")
                .default_value(CARGO_TEST_PASSED)
                .help("Matched against each line of the output; its first group, or else whole match, is a result that passed"),
        )
        .arg(
            Arg::new(FAILED)
                .long(FAILED)
                .value_name("REGEX")
                .default_value(CARGO_TEST_FAILED)
                .help("The same for a result that failed"),
        )
        .arg(
            Arg::new(COMMAND)
                .value_name("COMMAND")
                .required(true)
                .num_args(1..)
                .last(true)
                .help("The command that runs the landed tests and its arguments, run at the top of the checkout with no input"),
        )
}

fn asked(matches: &ArgMatches) -> anyhow::Result<Asked> {
    let pattern = |name| -> anyhow::Result<NamePattern> {
        let given = matches
            .get_one::<String>(name)
            .with_context(|| format!("seal needs --{name}"))?;
        NamePattern::try_from(given.clone()).with_context(|| format!("cannot use --{name}"))
    };
    Ok(Asked {
        command: matches
            .get_many::<String>(COMMAND)
            .into_iter()
            .flatten()
            .cloned()
            .collect(),
        time_limit: *matches
            .get_one::<SignedDuration>(TIME_LIMIT)
            .context("seal needs --time-limit")?,
        passed: pattern(PASSED)?,
        failed: pattern(FAILED)?,
    })
}

pub(crate) fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let id = matches.get_one::<String>(ID).context("name a case")?;
    let root = hand.root()?;
    let asked = asked(matches)?;
    let (manifest, written) = Manifest::as_written(root, id)?;
    let span = tracing::info_span!("case", case = id, key = manifest.unit());
    let _entered = span.enter();
    let derived = seal(root, &manifest, &written, asked)
        .with_context(|| format!("cannot seal {} ({id})", manifest.title))?;
    tracing::info!(
        name: "case.sealed",
        case = id,
        base = manifest.past().map(|past| past.base.as_str()),
        landed = manifest.past().and_then(|past| past.landed.as_deref()),
        files = ?derived.check.files,
        left_out = ?derived.left_out,
        results = derived.names.len(),
        "case.sealed"
    );
    let left_out = match &derived.left_out[..] {
        [] => String::new(),
        paths => format!(
            "\nleft out, since other work changed them after its base too: {}",
            paths.join(", ")
        ),
    };
    hand.show(
        &format!(
            "{} ({id}) is sealed by {}: the landed revision passes with {} named results, and the base fails ({}) without {}{left_out}",
            manifest.title,
            derived.check.files.join(", "),
            derived.names.len(),
            derived.base_failed_with,
            derived.not_passed_at_base.join(", ")
        ),
        &json!({
            "id": id,
            "title": manifest.title,
            "files": derived.check.files,
            "left_out": derived.left_out,
            "names": derived.names,
            "not_passed_at_base": derived.not_passed_at_base,
            "base_failed_with": derived.base_failed_with,
        }),
    )?;
    Ok(ExitCode::SUCCESS)
}

fn seal(
    root: &Path,
    manifest: &Manifest,
    written: &Written,
    asked: Asked,
) -> anyhow::Result<Derived> {
    ensure!(
        manifest.sealed_check.is_none(),
        "it has a sealed check already: remove the table sealed_check from its file to derive one"
    );
    let past = manifest.past().context(
        "it is synthetic, so no landed tests can seal it: put the sealed files in its directory sealed/ and name them in a table sealed_check in its file",
    )?;
    let tests = landed_tests(root, manifest, past)?;
    let derived = derive(root, manifest, past, tests, asked)?;
    written.add_sealed_check(&derived.check)?;
    Ok(derived)
}

fn landed_tests(root: &Path, manifest: &Manifest, past: &Past) -> anyhow::Result<LandedTests> {
    manifest.refuse_short_revisions()?;
    let (base, landed) = (&past.base, past.landed()?);
    git::refuse_missing(root, "base", base)?;
    git::refuse_missing(root, "landed revision", landed)?;
    ensure!(
        git::descends_from(root, base, landed)?,
        "its landed revision {landed} does not descend from its base {base}, so what changed between them is not the landed work: correct the revisions in its file"
    );
    let default;
    let test_paths = match &past.test_paths {
        Some(given) => given,
        None => {
            default = TestPaths::by_default()?;
            &default
        }
    };
    let merged_into = git::branch_it_merged_into(root, landed)?;
    let before = merged_into.as_deref().unwrap_or(base);
    let mut own = git::added_or_changed(root, before, landed)?;
    own.retain(|path| test_paths.matches(path));
    ensure!(
        !own.is_empty(),
        "its landed revision added or changed no file that matches {}: list the globs of its tests as test_paths in its file, or write its sealed_check by hand",
        test_paths.patterns().join(", ")
    );
    let others = git::added_or_changed(root, base, before)?;
    let (also_changed_by_others, own): (Vec<_>, Vec<_>) =
        own.into_iter().partition(|path| others.contains(path));
    ensure!(
        !own.is_empty(),
        "other work that landed after its base changed every test file its landed revision did ({}), so none holds its tests alone: write its sealed_check by hand",
        also_changed_by_others.join(", ")
    );
    Ok(LandedTests {
        own,
        also_changed_by_others,
    })
}

fn derive(
    root: &Path,
    manifest: &Manifest,
    past: &Past,
    tests: LandedTests,
    asked: Asked,
) -> anyhow::Result<Derived> {
    let tests_of_others = tests.also_changed_by_others;
    let mut check = SealedCheck {
        command: asked.command,
        time_limit: asked.time_limit,
        files: tests.own,
        revision: None,
        results: Some(NamedResults::none_named_yet(asked.passed, asked.failed)),
    };
    let mut signals = HeldSignals::hold()?;
    let mut ran_on = |check: &SealedCheck, revision: &str| {
        let candidate = Candidate {
            repo: root,
            revision,
        };
        carry_out(root, manifest, check, &candidate, &mut signals)
    };

    let Ended { judged, output } =
        ran_on(&check, past.landed()?).context("cannot check the landed revision")?;
    refuse_unless_landed_passes(judged)?;
    let (Some(results), Some(mut output)) = (&mut check.results, output) else {
        bail!("the output of the command on the landed revision was not kept");
    };
    results.name_all_passed_in(&mut output)?;
    ensure!(
        !results.names().is_empty(),
        "its landed revision passes, but no line of the output matches --{PASSED} {:?}, so exit 0 may mean that no test ran: correct the command, or give the pattern its results match",
        results.passed().pattern()
    );
    refuse_unless_landed_passes(results.judge_exit_0(&mut output)?)?;
    let names = results.names().iter().cloned().collect();

    let Ended { judged, output } = ran_on(&check, &past.base).context("cannot check the base")?;
    let tests = check.files.join(", ");
    let base_failed_with = match judged {
        Judged::Fail { why, .. } => why,
        Judged::Pass => bail!(
            "its base passes with the landed {tests} written over it, so they cannot tell done from not done: either they hold the fix as well, or they passed before the work. Narrow test_paths in its file, or write its sealed_check by hand"
        ),
        Judged::NoVerdict { why } => {
            bail!("its base with the landed {tests} written over it gives no verdict: {why}")
        }
    };
    let (Some(results), Some(mut output)) = (&check.results, output) else {
        bail!("the output of the command on the base was not kept");
    };
    ensure!(
        results.reports_any_in(&mut output)?,
        "its base fails ({base_failed_with}) and reports none of the landed results, so the landed {tests} never ran there. If they do not compile against the base, they name what the landed change introduced, and would refuse other correct work that named it differently: write its sealed_check by hand from tests that run on the base"
    );
    let not_passed_at_base = results.not_passed_in(&mut output)?;
    ensure!(
        !not_passed_at_base.is_empty(),
        "its base fails ({base_failed_with}), yet every result the landed revision passes passes there too with the landed {tests} written over it, so none of them tells done from not done. Narrow the command to the landed tests, or write its sealed_check by hand"
    );
    Ok(Derived {
        check,
        left_out: tests_of_others,
        names,
        not_passed_at_base,
        base_failed_with,
    })
}

fn refuse_unless_landed_passes(judged: Judged) -> anyhow::Result<()> {
    match judged {
        Judged::Pass => Ok(()),
        Judged::Fail { why, .. } => bail!(
            "its landed revision fails the command ({why}), so the check would refuse the work that landed: give a command it passes"
        ),
        Judged::NoVerdict { why } => {
            bail!("its landed revision gets no verdict from the command: {why}")
        }
    }
}
