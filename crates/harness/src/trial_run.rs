mod log;

use std::num::NonZeroU32;
use std::path::Path;

use cases::{ASSIGNMENT_DIR, Asked, Candidate, REPO_DIR, TrialEnded, Use};
use experiments::{Arm, Ending, Id, Records, Slot, Trials, Verdict};
use wf::anyhow::{Context, Result, ensure};
use wf::clap::{self, ArgMatches, Args, Command, FromArgMatches, Subcommand};
use wf::{Factory, Hand, Judged, UnitState, json};

use crate::trial_run::log::Told;
use crate::{ASSIGNMENT, GATE_FAILED, REVIEW_ROUNDS, SESSION_ENDED, arm, worker};

const NAME: &str = "trial";
const WORLDS_DIR: &str = "trial-worlds";
const CASE_DIR: &str = "case";
const WORLD_DIR: &str = "world";
const AT_THE_BASE: &str = "HEAD";

const FINISHED: &str = "finished";
const ASKED_UNANSWERED: &str = "asked_unanswered";
const QUESTIONS: &str = "questions";
const HANDED_IN: &str = "handed_in";
const CANT: &str = "cant";
const HANDED_BACK: &str = "handed_back";

#[derive(Subcommand)]
enum Trial {
    Run(Run),
}

#[derive(Args)]
#[command(
    about = "Run one arm on one case in a repository of its own and record what the case's sealed check says",
    long_about = "Run one arm on one case in a repository of its own, made from the case's base and assignment, which cannot push or reach gh. The unit gets one attempt. Then run the case's sealed check on the commit handed in and append one trial record.\n\nWhen the worker asks the owner and ends its session for the answer, the record's facts list the question and the paths changed in the work tree by the time its session ended. If the case has a recorded_answer, it is given once and the unit goes on. A second question, several at once, options that lack the recorded one, no recorded answer, or a question asked after the unit used up its waits (on jobs or answers) ends the trial as asked_unanswered.\n\nWith no commit handed in, the verdict is fail when the worker said it cannot or its rounds ran out, and no verdict however else it ended: the session was lost, silent or stopped by a usage limit, it asked the owner and got no answer, or a check or review gave no verdict.\n\nExits 0 once a record is appended, whatever its verdict. The record's evidence is the directory that keeps the case, the repository and the trial's own state and log."
)]
struct Run {
    #[arg(
        long,
        help = "The case's id: the name of its file in cases/ without .toml"
    )]
    case: String,
    #[arg(long, help = "The arm its sessions run under")]
    arm: String,
    #[arg(
        long,
        help = "The running experiment the trial belongs to, such as E-001. A case its record names is opened for evaluation, any other for development, which refuses a held-out one"
    )]
    experiment: Option<Id>,
    #[arg(
        long,
        default_value = "1",
        requires = "experiment",
        help = "Which run of this arm on this case it is in the experiment, from 1"
    )]
    repeat: NonZeroU32,
}

pub fn register(factory: Factory) -> Factory {
    factory.command(command(), run)
}

fn command() -> Command {
    Trial::augment_subcommands(Command::new(NAME).about("Try an arm on a past assignment"))
        .subcommand_required(true)
        .arg_required_else_help(true)
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> Result<()> {
    let Trial::Run(asked) = Trial::from_arg_matches(matches)?;
    let span = tracing::info_span!(
        "trial_run",
        case = asked.case,
        arm = asked.arm,
        experiment = asked.experiment.map(tracing::field::display),
        repeat = asked.repeat,
    );
    let _entered = span.enter();
    asked.run(hand)
}

impl Run {
    fn run(self, hand: &Hand<'_>) -> Result<()> {
        let root = hand.root()?;
        let records = Records::of_checkout(root);
        let trials = Trials::of_state_dir(hand.state_dir());
        cases::refuse_unknown(root, &self.case)?;
        let purpose = self.purpose(&trials, &records)?;

        let place = hand
            .state_dir()
            .canonicalize()
            .with_context(|| format!("cannot find {}", hand.state_dir().display()))?
            .join(WORLDS_DIR)
            .join(uuid::Uuid::now_v7().to_string());
        let case = cases::materialize_at(
            root,
            hand.state_dir(),
            &place.join(CASE_DIR),
            &self.case,
            purpose,
        )?;
        ensure!(
            case.files.iter().any(|name| name == ASSIGNMENT),
            "{} ({}) has no {ASSIGNMENT} among the files its worker was given ({}), so no trial can hand it on: choose an attempt that gathered one",
            case.title,
            self.case,
            case.files.join(", ")
        );
        let started = hand.now();
        let ended = cases::Trial {
            factory: &os::executable()?,
            repository: &case.at.join(REPO_DIR),
            base: AT_THE_BASE,
            assignment: &case.at.join(ASSIGNMENT_DIR).join(ASSIGNMENT),
            arm: Some(&self.arm),
            world: &place.join(WORLD_DIR),
            recorded_answer: case.recorded_answer.as_ref(),
            caller_env: std::env::vars_os().collect(),
        }
        .run()
        .with_context(|| {
            format!(
                "no trial is recorded; what it left is in {}",
                place.display()
            )
        })?;
        let ended_at = hand.now();
        let told = Told::by(&ended.state_dir).with_context(|| {
            format!(
                "no trial is recorded, since its log does not say enough; it ended {} ({}) in {}",
                ended.state,
                ended.note,
                place.display()
            )
        })?;

        let how = how_it_ended(&ended, &told);
        let mut facts = told.facts.clone();
        if !ended.asked.is_empty() {
            facts.insert(QUESTIONS.into(), json!(ended.asked));
        }
        let verdict = match &ended.handed_in {
            Some(commit) => {
                facts.insert(HANDED_IN.into(), json!(commit));
                let judged = self.sealed_check(root, &ended.repo, commit, purpose);
                if let Judged::Fail { why, .. } = &judged {
                    facts.insert("sealed_check".into(), json!(why));
                }
                verdict_of(judged)
            }
            None => without_a_commit(&ended, &told, &how),
        };
        let trial = experiments::Trial {
            experiment: self.experiment,
            case: self.case,
            case_fingerprint: None,
            arm: told.arm,
            repeat: self.repeat,
            worker: told.worker,
            factory_build: os::Build::running()?.hex().to_owned(),
            sessions: told.sessions,
            started,
            ended: ended_at,
            ending: Ending {
                how,
                why: ended.handed_in.is_none().then_some(ended.note),
            },
            verdict,
            usage: told.usage,
            evidence: place.display().to_string(),
            facts,
        };
        let path = trials.append(&trial, &records)?;
        hand.show(
            &format!(
                "{} ({}) under arm {}: {}\nwrote {}",
                case.title,
                trial.case,
                trial.arm.name,
                trial.verdict,
                path.display()
            ),
            &json!({ "title": case.title, "path": path, "trial": trial }),
        )
    }

    fn purpose(&self, trials: &Trials, records: &Records) -> Result<Use> {
        let arm = arm::arms()
            .into_iter()
            .find(|arm| arm.name == self.arm)
            .with_context(|| {
                format!(
                    "this factory has no arm {:?}: name one of its arms: {}",
                    self.arm,
                    arm::known()
                )
            })?;
        let Some(id) = self.experiment else {
            return Ok(Use::Development);
        };
        let slot = Slot {
            case: self.case.clone(),
            arm: Arm {
                name: self.arm.clone(),
                fingerprint: arm.fingerprint(&worker::claude()),
            },
            repeat: self.repeat,
        };
        let experiment = trials.takes(id, &slot, records)?;
        Ok(match experiment.cases.contains(&self.case) {
            true => Use::Evaluation,
            false => Use::Development,
        })
    }

    fn sealed_check(&self, root: &Path, repo: &Path, commit: &str, purpose: Use) -> Judged {
        let candidate = Candidate {
            repo,
            revision: commit,
        };
        cases::check(root, &self.case, &candidate, purpose).map_or_else(
            |error| Judged::NoVerdict {
                why: format!("{error:#}"),
            },
            |checked| checked.judged,
        )
    }
}

fn verdict_of(judged: Judged) -> Verdict {
    match judged {
        Judged::Pass => Verdict::Pass,
        Judged::Fail { .. } => Verdict::Fail,
        Judged::NoVerdict { why } => Verdict::NoVerdict { reason: why },
    }
}

fn left_unanswered(ended: &TrialEnded) -> Option<(&Asked, &str)> {
    let last = ended.asked.last()?;
    Some((last, last.unanswered()?))
}

fn how_it_ended(ended: &TrialEnded, told: &Told) -> String {
    if left_unanswered(ended).is_some() {
        return ASKED_UNANSWERED.to_owned();
    }
    match (told.outcome.as_str(), told.cause.as_deref()) {
        (FINISHED, _) => HANDED_IN,
        (CANT, Some(rounds @ (GATE_FAILED | REVIEW_ROUNDS))) => rounds,
        (HANDED_BACK, Some(SESSION_ENDED)) => told.last_said.as_deref().unwrap_or(HANDED_BACK),
        (outcome, _) => outcome,
    }
    .to_owned()
}

fn without_a_commit(ended: &TrialEnded, told: &Told, how: &str) -> Verdict {
    if let Some((asked, why)) = left_unanswered(ended) {
        return Verdict::NoVerdict {
            reason: format!("it asked {:?} and got no answer: {why}", asked.question),
        };
    }
    let gave_up = ended.state == UnitState::Stuck
        && told.outcome == CANT
        && matches!(
            told.cause.as_deref(),
            Some(GATE_FAILED | REVIEW_ROUNDS | SESSION_ENDED)
        );
    if gave_up {
        return Verdict::Fail;
    }
    Verdict::NoVerdict {
        reason: format!(
            "no commit was handed in, and it ended {how}: {}",
            ended.note
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn judged(state: UnitState, outcome: &str, cause: Option<&str>) -> (String, bool) {
        let told = Told {
            arm: Arm {
                name: String::from("current"),
                fingerprint: String::from("made-up"),
            },
            worker: experiments::Worker {
                name: String::from("made-up"),
                model: None,
                settings: Default::default(),
            },
            sessions: Vec::new(),
            outcome: outcome.to_owned(),
            cause: cause.map(String::from),
            last_said: Some(String::from("lost")),
            usage: experiments::Usage::UNREPORTED,
            facts: Default::default(),
        };
        let ended = TrialEnded {
            state,
            note: String::from("made-up note"),
            handed_in: None,
            asked: Vec::new(),
            repo: Default::default(),
            state_dir: Default::default(),
        };
        let how = how_it_ended(&ended, &told);
        let fails = without_a_commit(&ended, &told, &how) == Verdict::Fail;
        (how, fails)
    }

    #[test]
    fn only_a_worker_that_cannot_and_rounds_that_ran_out_fail_without_a_commit() {
        use UnitState::{Queued, Stuck, Waiting};
        for (state, outcome, cause, how, fails) in [
            (Stuck, "cant", Some(SESSION_ENDED), "cant", true),
            (Stuck, "cant", Some(GATE_FAILED), GATE_FAILED, true),
            (Stuck, "cant", Some(REVIEW_ROUNDS), REVIEW_ROUNDS, true),
            (Stuck, "cant", None, "cant", false),
            (Queued, "cant", Some(SESSION_ENDED), "cant", false),
            (Queued, "handed_back", Some(SESSION_ENDED), "lost", false),
            (Queued, "handed_back", None, "handed_back", false),
            (Queued, "called_off", None, "called_off", false),
            (Stuck, "needs", Some(SESSION_ENDED), "needs", false),
            (Stuck, "sessions_used_up", None, "sessions_used_up", false),
            (Waiting, "suspended", None, "suspended", false),
        ] {
            assert_eq!(
                judged(state, outcome, cause),
                (how.to_owned(), fails),
                "{state} {outcome} {cause:?}"
            );
        }
    }
}
