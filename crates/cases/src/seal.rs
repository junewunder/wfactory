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
    may_hold_others: bool,
}

impl LandedTests {
    fn left_out(&self) -> String {
        match &self.also_changed_by_others[..] {
            [] => String::new(),
            paths => format!(
                "\nleft out, since other work changed them after its base too: {}",
                paths.join(", ")
            ),
        }
    }

    fn doubt(&self) -> &'static str {
        match self.may_hold_others {
            true => {
                "\nits landed revision neither follows its base directly nor merges into a branch that holds it, so tests of other work that landed in between may be among these: check them, and narrow test_paths in its file"
            }
            false => "",
        }
    }
}

struct Derived {
    check: SealedCheck,
    tests: LandedTests,
    names: Vec<String>,
    failed_at_base: Vec<String>,
    never_reported_at_base: Vec<String>,
    base_failed_with: String,
}

pub(crate) fn command() -> Command {
    Command::new("seal")
        .about("Write a case's sealed check from the tests its landed revision added or changed, if they fail at the base and pass once landed")
        .long_about(format!("Take the test files of the landed work: those the landed revision added or changed since the base, or, when it is a merge, since the branch it merged into. When it is no merge and does not follow the base directly, as a squash onto a branch that moved on, tests of other work may be among them, and the answer says so. A test file is one whose path matches test_paths in the case's file (a list of globs from the top of the repository, [\"{DEFAULT_TEST_PATH}\"] when it is not there). One that other work changed too between the base and that branch is left out and named. Run the command with those files on the landed revision and then on the base, each in a fresh checkout as case check does. The command's output goes to stderr.\n\nWhen the landed revision passes and the base fails, a table sealed_check is added at the end of the case's file, naming those files and every result the landed run reported as passed that the base reports too, passed or failed. In every other case the file stays as it was and the reason is given: the landed revision is missing or does not descend from the base, no changed file matches or other work changed each that does, the landed revision does not pass or reports no result, the base passes or gives no verdict, the base reports none of the results, as when the tests do not compile there, or reports none as failed, or the case has a sealed check already.\n\nThe defaults read what cargo test prints. When the command runs several test binaries, have it go on after a failure with --no-fail-fast."))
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
        left_out = ?derived.tests.also_changed_by_others,
        may_hold_others = derived.tests.may_hold_others,
        never_reported_at_base = ?derived.never_reported_at_base,
        results = derived.names.len(),
        "case.sealed"
    );
    let unnamed = match &derived.never_reported_at_base[..] {
        [] => String::new(),
        names => format!(
            "\nnot named, since the base never reports them, as with tests of other work or ones that do not compile or finish there: {}",
            names.join(", ")
        ),
    };
    hand.show(
        &format!(
            "{} ({id}) is sealed by {}: the landed revision passes with {} named results, and the base fails ({}) with {}{unnamed}{}{}",
            manifest.title,
            derived.check.files.join(", "),
            derived.names.len(),
            derived.base_failed_with,
            derived.failed_at_base.join(", "),
            derived.tests.left_out(),
            derived.tests.doubt()
        ),
        &json!({
            "id": id,
            "title": manifest.title,
            "files": derived.check.files,
            "left_out": derived.tests.also_changed_by_others,
            "may_hold_others": derived.tests.may_hold_others,
            "names": derived.names,
            "failed_at_base": derived.failed_at_base,
            "never_reported_at_base": derived.never_reported_at_base,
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
    let context = format!("{}{}", tests.left_out(), tests.doubt());
    let derived =
        derive(root, manifest, past, tests, asked).map_err(|why| match context.is_empty() {
            true => why,
            false => anyhow::anyhow!("{why:#}{context}"),
        })?;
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
    let parents = git::parents_of(root, landed)?;
    let merged_into = match &parents[..] {
        [first, _, ..] if git::descends_from(root, base, first)? => Some(first),
        _ => None,
    };
    let before = merged_into.unwrap_or(base);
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
        may_hold_others: merged_into.is_none() && parents != [base.as_str()],
    })
}

fn derive(
    root: &Path,
    manifest: &Manifest,
    past: &Past,
    tests: LandedTests,
    asked: Asked,
) -> anyhow::Result<Derived> {
    let mut check = SealedCheck {
        command: asked.command,
        time_limit: asked.time_limit,
        files: tests.own.clone(),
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
    let Ended { judged, output } = ran_on(&check, &past.base).context("cannot check the base")?;
    let files = check.files.join(", ");
    let base_failed_with = match judged {
        Judged::Fail { why, .. } => why,
        Judged::Pass => bail!(
            "its base passes with the landed {files} written over it, so they cannot tell done from not done: either they hold the fix as well, or they passed before the work. Narrow test_paths in its file, or write its sealed_check by hand"
        ),
        Judged::NoVerdict { why } => {
            bail!("its base with the landed {files} written over it gives no verdict: {why}")
        }
    };
    let (Some(results), Some(mut output)) = (&mut check.results, output) else {
        bail!("the output of the command on the base was not kept");
    };
    let at_base = results.keep_only_reported_in(&mut output)?;
    ensure!(
        !results.names().is_empty(),
        "its base fails ({base_failed_with}) and reports none of the landed results with the landed {files} written over it. If they do not compile there, they name what the landed change introduced and would refuse other correct work that named it differently, or they need a file that is not among them. If one hangs or kills its run, or no line matches --{FAILED} {:?}, nothing told either. Correct the command or the pattern, or write its sealed_check by hand from tests that report at the base",
        results.failed().pattern()
    );
    ensure!(
        !at_base.failed.is_empty(),
        "its base fails ({base_failed_with}), yet every result it reports of the landed ones passes there too with the landed {files} written over it, so none of them tells done from not done.{} Narrow the command to the landed tests, or write its sealed_check by hand",
        match &at_base.never[..] {
            [] => String::new(),
            never => format!(
                " It never reports {}: they may not compile or finish there, or print a failure no line of which matches --{FAILED} {:?}.",
                never.join(", "),
                results.failed().pattern()
            ),
        }
    );
    let names = results.names().iter().cloned().collect();
    Ok(Derived {
        check,
        tests,
        names,
        failed_at_base: at_base.failed,
        never_reported_at_base: at_base.never,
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
