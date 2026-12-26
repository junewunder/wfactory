mod case;
mod copy;

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{bail, ensure};
use serde::Serialize;
use serde_json::json;
use wf::{CheckOnACopy, Hand, Judged, OnACopy, SessionOnACopy};

use self::case::Case;
use self::copy::{Copy, Served, served};
use crate::checkout::{InCheckout, file_of, files_and_links_in, in_checkout, tree_around};
use crate::given;
use crate::guide::Guide;

const COMMAND: &str = "guides test";
const CASE_FOLDER_ENV: &str = "GUIDE_CASE";
const NEVER_REACHED: &str = "the guide never reached the session";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Shows {
    Helps,
    ProvesNothing,
    NoBetter,
    ControlPasses,
    ControlFails,
    Unknown,
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
struct Side {
    passed: u32,
    failed: u32,
    no_verdict: u32,
}

#[derive(Debug, Serialize)]
struct Compared {
    case: String,
    control: bool,
    with_guide: Side,
    without_guide: Side,
    shows: Shows,
}

impl Side {
    fn count(&mut self, judged: &Judged) {
        match judged {
            Judged::Pass => self.passed += 1,
            Judged::Fail { .. } => self.failed += 1,
            Judged::NoVerdict { .. } => self.no_verdict += 1,
        }
    }

    fn all_passed(self) -> bool {
        self.failed == 0 && self.no_verdict == 0
    }

    fn in_words(self) -> String {
        let runs = self.passed + self.failed + self.no_verdict;
        let unknown = match self.no_verdict {
            0 => String::new(),
            count => format!(" ({count} with no verdict)"),
        };
        format!("{} of {runs}{unknown}", self.passed)
    }
}

impl Shows {
    fn of(control: bool, with: Side, without: Side) -> Shows {
        if !control && without.all_passed() {
            return Shows::ProvesNothing;
        }
        if control && with.failed + without.failed > 0 {
            return Shows::ControlFails;
        }
        if with.no_verdict + without.no_verdict > 0 {
            return Shows::Unknown;
        }
        match (control, with.passed > without.passed) {
            (true, _) => Shows::ControlPasses,
            (false, true) => Shows::Helps,
            (false, false) => Shows::NoBetter,
        }
    }

    fn is_as_it_should_be(self) -> bool {
        matches!(self, Shows::Helps | Shows::ControlPasses)
    }

    fn in_words(self) -> &'static str {
        match self {
            Shows::Helps => "sessions with the guide did better",
            Shows::ProvesNothing => {
                "the case proves nothing, since sessions pass it without the guide: give it a task they get wrong"
            }
            Shows::NoBetter => "sessions with the guide did no better",
            Shows::ControlPasses => "the control passes both ways",
            Shows::ControlFails => "the control must pass both ways, and does not",
            Shows::Unknown => "a run has no verdict, so nothing can be compared",
        }
    }
}

impl Compared {
    fn in_words(&self) -> String {
        format!(
            "{}: {} with the guide against {} without it: {}",
            self.case,
            self.with_guide.in_words(),
            self.without_guide.in_words(),
            self.shows.in_words()
        )
    }
}

struct Test<'a> {
    top: &'a Path,
    guide: &'a str,
    served: &'a [Served],
    on_a_copy: &'a OnACopy,
}

pub fn run(name: &str, runs: u32, yes: bool, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let tree = tree_around(hand.root()?)?;
    let top = tree.folder();
    let guides = guides_named(name, top)?;
    let file = guides[0].file();
    let cases = case::beside(file, top, &files_and_links_in(&tree)?)?;
    ensure!(
        cases.iter().any(|case| !case.written.control),
        "the guide {name} has no case that could show it helps: write {}/A-NAME/{}, as {COMMAND} --help says, without control = true",
        file.with_extension("").display(),
        case::CASE_FILE
    );
    let sessions = u64::try_from(cases.len())? * u64::from(runs) * 2;
    let plan = format!(
        "{sessions} sessions: {} of {name}, {runs} with the guide and {runs} without it for each",
        match cases.len() {
            1 => String::from("1 case"),
            count => format!("{count} cases"),
        }
    );
    if !yes {
        bail!("this would start {plan}. None was started: pass --yes to start them");
    }
    hand.show(
        &format!("Starting {plan}"),
        &json!({ "guide": name, "sessions": sessions }),
    )?;
    let on_a_copy = hand.on_a_copy(COMMAND)?;
    let test = Test {
        top,
        guide: name,
        served: &served(&guides),
        on_a_copy: &on_a_copy,
    };
    let mut compared = Vec::new();
    for case in &cases {
        compared.push(test.compare(case, runs, hand)?);
    }
    let lines: Vec<String> = compared.iter().map(Compared::in_words).collect();
    hand.show(
        &lines.join("\n"),
        &json!({ "guide": name, "cases": compared }),
    )?;
    let wrong: Vec<&str> = compared
        .iter()
        .filter(|it| !it.shows.is_as_it_should_be())
        .map(|it| it.case.as_str())
        .collect();
    ensure!(
        wrong.is_empty(),
        "the guide {name} is not shown to help: see {}",
        wrong.join(", ")
    );
    Ok(())
}

fn guides_named(name: &str, top: &Path) -> anyhow::Result<Vec<Guide>> {
    let InCheckout { mut guides, faults } = in_checkout(top)?;
    guides.retain(|guide| guide.name == name);
    let files: BTreeSet<&Path> = guides.iter().map(Guide::file).collect();
    match files.len() {
        1 => Ok(guides),
        0 => {
            let file = file_of(name).display().to_string();
            match faults.iter().find(|fault| fault.contains(&file)) {
                Some(fault) => bail!("the guide {name} is not whole: {fault}"),
                None => {
                    bail!("this checkout has no guide {name}: guides list names those there are")
                }
            }
        }
        _ => bail!("more than one guide here is named {name}: rename all but one"),
    }
}

impl Test<'_> {
    fn compare(&self, case: &Case, runs: u32, hand: &mut Hand<'_>) -> anyhow::Result<Compared> {
        let (mut with, mut without) = (Side::default(), Side::default());
        for nth in 1..=runs {
            for (with_guide, side) in [(true, &mut with), (false, &mut without)] {
                side.count(&self.run(case, nth, with_guide, hand)?);
            }
        }
        Ok(Compared {
            case: case.name.clone(),
            control: case.written.control,
            with_guide: with,
            without_guide: without,
            shows: Shows::of(case.written.control, with, without),
        })
    }

    fn run(
        &self,
        case: &Case,
        nth: u32,
        with_guide: bool,
        hand: &mut Hand<'_>,
    ) -> anyhow::Result<Judged> {
        let span = tracing::info_span!(
            "guide_case",
            guide = self.guide,
            case = case.name,
            nth,
            with_guide
        );
        let _entered = span.enter();
        let served = if with_guide { self.served } else { &[] };
        let copy = Copy::of(case, self.top, served)?;
        let time_limit = case.written.time_limit;
        let session = self.on_a_copy.session(
            hand,
            &SessionOnACopy {
                prompt: &case.written.prompt,
                copy: &copy.tree,
                state_dir: &copy.state_dir,
                time_limit,
            },
        )?;
        let judged = match session.judged {
            Judged::Pass if with_guide && !given::has_delivered(&copy.state_dir, self.guide)? => {
                Judged::NoVerdict {
                    why: String::from(NEVER_REACHED),
                }
            }
            Judged::Pass => {
                copy.take_out_the_guide()?;
                let folder = self.top.join(&case.folder);
                let checked = self.on_a_copy.check(
                    hand,
                    &CheckOnACopy {
                        command: &case.written.check,
                        copy: &copy.tree,
                        env: &[(
                            CASE_FOLDER_ENV.to_owned(),
                            folder.to_string_lossy().into_owned(),
                        )],
                        time_limit,
                    },
                )?;
                match checked.judged {
                    Judged::NoVerdict { why } => Judged::NoVerdict {
                        why: format!("its check gave none: {why}"),
                    },
                    judged => judged,
                }
            }
            judged => judged,
        };
        let (verdict, why) = match &judged {
            Judged::Pass => ("pass", None),
            Judged::Fail { why, .. } => ("fail", Some(why)),
            Judged::NoVerdict { why } => ("no_verdict", Some(why)),
        };
        tracing::info!(
            name: "guide.case_ran",
            guide = self.guide,
            case = case.name,
            nth,
            with_guide,
            job = session.job.0,
            verdict,
            "guide.case_ran"
        );
        let how = if with_guide { "with" } else { "without" };
        let because = why.map_or_else(String::new, |why| format!(" ({why})"));
        hand.show(
            &format!(
                "{}, run {nth} {how} the guide: {}{because}, session in {}",
                case.name,
                verdict.replace('_', " "),
                session.output.display()
            ),
            &json!({
                "case": case.name,
                "run": nth,
                "with_guide": with_guide,
                "verdict": verdict,
                "why": why,
                "job": session.job,
                "output": session.output,
            }),
        )?;
        Ok(judged)
    }
}

#[cfg(test)]
mod tests {
    use super::{Shows, Side};

    fn side(passed: u32, failed: u32, no_verdict: u32) -> Side {
        Side {
            passed,
            failed,
            no_verdict,
        }
    }

    #[test]
    fn a_case_helps_only_when_every_run_is_judged_and_more_pass_with_the_guide() {
        for (control, with, without, shows) in [
            (false, side(3, 0, 0), side(0, 3, 0), Shows::Helps),
            (false, side(2, 1, 0), side(1, 2, 0), Shows::Helps),
            (false, side(1, 2, 0), side(1, 2, 0), Shows::NoBetter),
            (false, side(0, 3, 0), side(1, 2, 0), Shows::NoBetter),
            (false, side(3, 0, 0), side(3, 0, 0), Shows::ProvesNothing),
            (false, side(0, 0, 3), side(3, 0, 0), Shows::ProvesNothing),
            (false, side(2, 0, 1), side(0, 3, 0), Shows::Unknown),
            (false, side(3, 0, 0), side(2, 0, 1), Shows::Unknown),
            (true, side(3, 0, 0), side(3, 0, 0), Shows::ControlPasses),
            (true, side(2, 1, 0), side(3, 0, 0), Shows::ControlFails),
            (true, side(3, 0, 0), side(2, 1, 0), Shows::ControlFails),
            (true, side(2, 0, 1), side(3, 0, 0), Shows::Unknown),
        ] {
            assert_eq!(
                Shows::of(control, with, without),
                shows,
                "{control} {with:?} {without:?}"
            );
        }
    }
}
