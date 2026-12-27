mod candidate;
mod friction;
mod guard;
mod leak;
pub(crate) mod log;
mod one_change;
mod place;
pub mod room;
mod tidy;

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use cases::{ASSIGNMENT_DIR, Asked, Candidate, NotStopped, REPO_DIR, Resumed, TrialEnded, Use};
use experiments::{Arm, Ending, Id, Record, Records, Slot, Trials, Verdict, Worker};
use wf::anyhow::{Context, Result, ensure};
use wf::clap::{self, ArgMatches, Args, Command, FromArgMatches, Subcommand};
use wf::{Factory, Hand, Judged, Timestamp, UnitState, json};

use crate::chosen_tests::{CheckedBy, ChosenTests};
use crate::issue_work::ASSIGNMENT;
use crate::issue_work::rounds::{
    ACCEPTANCE_FAILED, GATE_FAILED, NEW_TESTS_FAILED, NO_PLAN, NO_TESTS_CHOSEN, REVIEW_ROUNDS,
    SESSION_ENDED,
};
use crate::trial_run::candidate::{Built, CandidateBranch};
use crate::trial_run::guard::Spends;
use crate::trial_run::log::Told;
use crate::trial_run::one_change::ARMS_DIFFER_IN;
use crate::trial_run::place::Place;
use crate::trial_run::tidy::Tidy;
use crate::{arm, trial, worker};

const NAME: &str = "trial";
const WORLDS_DIR: &str = "trial-worlds";
const CASE_DIR: &str = "case";
const WORLD_DIR: &str = "world";
const AT_THE_BASE: &str = "HEAD";

const OUTSIDE_ANY_EXPERIMENT: &str = "no-experiment";
const FINGERPRINT_SHOWN: usize = 12;

const ASKED_UNANSWERED: &str = "asked_unanswered";
const QUESTIONS: &str = "questions";
const CANDIDATE: &str = "candidate";
const HANDED_IN: &str = "handed_in";
const SEALED_VERDICT: &str = "sealed_verdict";
const LEAKS: &str = "leaks";
const CANT: &str = "cant";
const HANDED_BACK: &str = "handed_back";
const CANNOT_RESUME: &str = "cannot_resume";

#[derive(Subcommand)]
enum Trial {
    Run(Run),
    Tidy(Tidy),
}

#[derive(Args)]
#[command(
    about = "Run one arm on one case in a repository of its own and record what the case's sealed check says",
    long_about = "Run one arm on one case in a repository of its own, made from the case's base and assignment, which cannot push or reach gh. When the case keeps the texts its issue refers to, github_read answers with those alone. The unit gets one attempt. A synthetic case's work is gated by the command its file names as gate, any other's by the factory's own gate. With WFACTORY_CHOSEN_TESTS=all the work is handed over as a lane's is then, after the lints, Clippy and the tests its session chose, where a synthetic case's gate stands for the lints and Clippy, and otherwise after the whole check. An arm with chosen-tests or whole-check says so itself, whatever the setting. An arm that gives a guide at an edit needs that guide's file and the hook that gives it in the case's base: without them the trial starts no session and records no verdict. The record's fact checked_by names the rule, and the case's sealed check judges the work under either. Then run the case's sealed check on the commit handed in and append one trial record, and reduce the trial to its evidence as trial tidy does.\n\nWhen the worker asks the operator and ends its session for the answer, the record's facts list the question and the paths changed in the work tree by the time its session ended. If the case has a recorded_answer, it is given once and the unit goes on. A second question, several at once, options that lack the recorded one, no recorded answer, or a question asked after the unit used up its waits (on jobs or answers) ends the trial as asked_unanswered.\n\nA whole check in a trial takes a place in the same slot as a lane's, and job room names the trial that holds it. The time in which a job of the trial waited for a place or for memory is no part of what it worked: the record has it as waited_for_room_ms, and a trial that an experiment's unit runs has it left out of its time limit.\n\nWith no commit handed in, the verdict is fail when the worker said it cannot or its rounds ran out, and no verdict however else it ended: the session was lost, silent or stopped by a usage limit, it asked the operator and got no answer, or a check or review gave no verdict.\n\nThe case, the arm, the experiment and the repeat name a trial, and an arm that has changed is another arm. Run again for a trial whose runner died, the command goes on where its unit was, so no session is paid for twice, and records it once. If what is left cannot be resumed, it stops every session and job named in the trial's own log that still runs, clears those that failed, and records no verdict. It names each one it could not stop. For a trial already recorded it runs nothing and prints the record. While one runner works a trial, a second is refused.\n\nOnce the experiment's recorded trials have used its session budget, no new trial starts. One that has begun goes on and is recorded, even if it passes the budget. Nor does a new trial start under the changed arm on a case that the baseline arm passed every time, or on any case once too few are left to show a difference, as experiment plan tells.\n\nThe record's usage is what the sessions and reviews in the trial's own log reported. It has none when none of them did.\n\nWith --candidate the trial's sessions run under the factory a branch builds, and --arm is looked up in that factory. This build still writes the case, runs the sealed check and writes the record. A branch that changes what a trial is judged by is refused, naming the paths: the experiment records, the cases, the case's sealed files, and the sources of trial run, of the friction count and of the comparison. The branch's commit is built once, as a job, and kept in trial-candidates/ under the state directory. The record names the arm ARM@COMMIT, with the commit's first 12 digits, so it is never taken for this build's arm of that name, and a new commit on the branch is another arm. An experiment opens a held-out case to it only when its record names it in full, commit included. An arm the branch's factory does not have gives no verdict.\n\nWhen the experiment's record names a friction, as friction list gives it, the facts say how many of the worker sessions' tool calls in the trial's own log matched it (friction_calls) and how many calls they made (worker_calls). A reviewer's calls are not counted. Each is null, for unknown, when the log cannot tell: the sessions logged no calls, or some are missing or cut short. An experiment whose friction is no such name is refused.\n\nOnce the unit has settled, the rules of case leaks are applied to the worker sessions' calls in the trial's own log. A call that names a path in the factory's checkout, or in its state directory outside the trial's own world, reached past the take, as does one that went to GitHub. One that the trial refused as a whole does not, when the log holds the refusal, and neither does a github_read of a text the case keeps. A trial with a call that did is recorded with no verdict, whose reason names the first, and what the sealed check said is kept in the facts as sealed_verdict. The fact leaks holds the answer (leaked, clean or unknown), how many calls were read, how many the log had cut short, how many leaked, the first of those, and how many were refused (refused_calls). It is unknown, and the verdict stands, when the log cannot be read or the sessions logged no calls. This detects a reach and prevents none: the network stays open.\n\nA trial with a model worker spends usage. Outside any unit it runs and says so. Inside one, which WF_UNIT names, it runs only when that unit works its experiment and the experiment's plan holds it. The log then says how many trials with a model worker the records hold, in that experiment and in the last seven days (trial.model_trials_counted). A trial is scripted instead when WFACTORY_TRIAL_WORKER names a program to stand in for Claude and WFACTORY_CODEX_MODEL is not set: it is neither counted nor refused. The tool calls that program prints, one JSON line each as Claude Code prints them, are logged as its session's calls, and nothing else it prints is read. If it prints none, its friction and leaks are unknown.\n\nThe two arms an experiment's record names may differ in one part of what they give a session, whatever they are called: one job, one check, one guide, one hidden tool, the plan tool, the first inputs, the ground rules, the prompt, the worker, the time limit, the checks it is handed over after, or the factory build when one is a candidate's. More parts, or none, are refused before any repository is made. What a candidate's branch changes counts as that one part, and its arm is otherwise compared as this build has it. With compare_whole_arms = true under [arms] in the record, any two arms run. The facts list the parts that differ (arms_differ_in), or null when this build has no such arm. A record that names no arms, and a trial outside any experiment, are not checked.\n\nExits 0 once the trial has a record, whatever its verdict, and says so if the trial could not be reduced. The record's evidence is the directory that keeps the assignment, the commit handed in and the trial's own state and log."
)]
struct Run {
    #[arg(
        long,
        help = "The case's id: the name of its file in cases/ without .toml"
    )]
    case: String,
    #[arg(long, help = format!("The arm its sessions run under: {}", arm::how_to_name()))]
    arm: String,
    #[arg(
        long,
        help = "The running experiment the trial belongs to, such as E-001. A case its record names, under an arm its record names, is opened for evaluation, any other for development, which refuses a held-out one. The first trial it records under an arm fixes that arm: once changed, the arm needs a new experiment"
    )]
    experiment: Option<Id>,
    #[arg(
        long,
        default_value = "1",
        help = "Which run of this arm on this case it is, from 1, counted apart in each experiment and outside any. Give the next number to try the arm on the case again"
    )]
    repeat: NonZeroU32,
    #[arg(
        long,
        value_name = "BRANCH",
        help = "Run the trial's sessions under the factory built from this branch of the checkout or its remote, and judge them with this build"
    )]
    candidate: Option<String>,
}

pub fn register(factory: Factory) -> Factory {
    factory
        .command(command(), run)
        .names_factories_within(trials_by_their_jobs)
}

fn trials_by_their_jobs(state_dir: &Path) -> BTreeMap<String, String> {
    let Ok(worlds) = std::fs::read_dir(state_dir.join(WORLDS_DIR)) else {
        return BTreeMap::new();
    };
    worlds
        .flatten()
        .filter_map(|world| {
            let its_own = cases::state_dir_in(&world.path().join(WORLD_DIR));
            let store = store::Store::open_to_read(&its_own.join(wf::DATABASE_FILE)).ok()?;
            Some((
                jobs::name_prefix(&store.id().to_string()),
                format!("trial {}", world.file_name().to_string_lossy()),
            ))
        })
        .collect()
}

fn command() -> Command {
    Trial::augment_subcommands(Command::new(NAME).about("Try an arm on a past assignment"))
        .subcommand_required(true)
        .arg_required_else_help(true)
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> Result<()> {
    let asked = match Trial::from_arg_matches(matches)? {
        Trial::Run(asked) => asked,
        Trial::Tidy(asked) => return asked.run(hand),
    };
    let span = tracing::info_span!(
        "trial_run",
        case = asked.case,
        arm = asked.arm,
        experiment = asked.experiment.map(tracing::field::display),
        repeat = asked.repeat,
        candidate = asked.candidate,
    );
    let _entered = span.enter();
    let spends = Spends::of_this_process(hand)?;
    asked.run(hand, &spends)
}

impl Run {
    fn run(self, hand: &Hand<'_>, spends: &Spends) -> Result<()> {
        let root = hand.root()?;
        let records = Records::of_checkout(root);
        let trials = Trials::of_state_dir(hand.state_dir());
        let title = cases::known_title(root, &self.case)?;
        let candidate = self
            .candidate
            .as_deref()
            .map(|branch| CandidateBranch::of(root, branch))
            .transpose()?;
        let slot = self.slot(candidate.as_ref())?;
        let named = self.named(&title);
        let shows_a_recorded = || -> Result<bool> {
            let Some((path, trial)) = trials.recorded(self.experiment, &slot)? else {
                return Ok(false);
            };
            hand.show(
                &format!(
                    "{named}: {}\nalready recorded in {}, so it was not run again",
                    trial.verdict,
                    path.display()
                ),
                &json!({ "title": title, "path": path, "trial": trial, "already_recorded": true }),
            )?;
            Ok(true)
        };
        if shows_a_recorded()? {
            return Ok(());
        }
        let experiment = self
            .experiment
            .map(|id| trials.takes(id, &slot, &records))
            .transpose()?;
        spends.refuse_unadmitted(experiment.as_ref(), &slot, &trials, hand.now())?;
        let purpose = self.purpose(root, &slot, experiment.as_ref())?;
        let arms_differ_in = experiment
            .as_ref()
            .map(one_change::hold_to_one_change)
            .transpose()?
            .flatten();
        let targeted = experiment
            .as_ref()
            .map(friction::targeted_by)
            .transpose()?
            .flatten();
        if let Some(candidate) = &candidate {
            let sealed = cases::sealed_paths(root, &self.case, purpose)?;
            candidate.refuse_what_the_evaluator_reads(root, &sealed)?;
        }
        let gate = cases::trial_gate(root, &self.case, purpose)?;
        let bounds = cases::bounds_of(root, hand.state_dir(), &self.case)?;

        let worlds = worlds_in(hand.state_dir())?;
        let world_name = self.world_name(&slot);
        let refuse_past_the_budget = || -> Result<()> {
            let has_begun = cases::begun(&worlds.join(&world_name).join(WORLD_DIR))?.is_some();
            if let Some(experiment) = experiment.as_ref().filter(|_| !has_begun) {
                trials.starts_another(experiment, &slot)?;
            }
            Ok(())
        };
        refuse_past_the_budget()?;
        let place = Place::hold(&worlds, &world_name, &named)?;
        if shows_a_recorded()? {
            return Ok(());
        }
        if matches!(spends, Spends::UsageOutsideAnyUnit) {
            eprintln!("{named} has a model worker, so it spends usage");
        }
        let built = candidate
            .as_ref()
            .map(|candidate| candidate.build(root, hand.state_dir()))
            .transpose()?;
        refuse_past_the_budget()?;
        let (started, worked) = self.work(hand, root, &place, purpose, gate.as_deref(), built.as_ref()).with_context(|| {
            format!(
                "no trial is recorded; what it left is in {}, and the same command goes on from there",
                place.at.display()
            )
        })?;
        let ended = hand.now();
        let (trials_own_state_dir, not_stopped) = match &worked {
            Resumed::Ended(ended) => (ended.state_dir.clone(), Vec::new()),
            Resumed::CannotResume {
                state_dir,
                not_stopped,
                ..
            } => (state_dir.clone(), not_stopped.clone()),
        };
        let Scored {
            mut told,
            ending,
            verdict: before_leaks,
        } = self
            .score(root, hand.state_dir(), worked, &slot.arm, purpose)
            .with_context(|| {
                format!(
                    "no trial is recorded, since how it ended cannot be read in {}",
                    place.at.display()
                )
            })?;
        let looked = leak::look(&place.at.join(WORLD_DIR), bounds.leaving_open(&place.at));
        told.facts.insert(LEAKS.into(), looked.as_fact());
        if looked.leaked() && told.facts.contains_key(HANDED_IN) {
            told.facts
                .insert(SEALED_VERDICT.into(), json!(before_leaks));
        }
        let verdict = looked.stands_over(before_leaks);
        if let Some(targeted) = &targeted {
            let count = friction::count(&trials_own_state_dir, targeted);
            told.facts.extend(count.facts()?);
        }
        if let Some(parts) = arms_differ_in {
            told.facts.insert(ARMS_DIFFER_IN.into(), parts);
        }
        if let (Some(candidate), Some(built)) = (&candidate, &built) {
            told.facts
                .insert(CANDIDATE.into(), candidate.as_fact(built));
        }
        let trial = experiments::Trial {
            experiment: self.experiment,
            case: self.case,
            case_fingerprint: None,
            arm: told.arm,
            repeat: self.repeat,
            worker: Worker {
                scripted: matches!(spends, Spends::NothingWithAScript)
                    && told.worker.model.is_none(),
                ..told.worker
            },
            factory_build: os::Build::running()?.hex().to_owned(),
            sessions: told.sessions,
            started,
            ended,
            waited_for_room_ms: room::waited(&trials_own_state_dir, started, ended)
                .map(|waited| waited.as_millis() as i64),
            ending,
            verdict,
            usage: told.usage,
            evidence: place.at.display().to_string(),
            facts: told.facts,
        };
        let path = trials.append(&trial, &records)?;
        let (gave_back, freed, not_tidied) = match tidy::reduce(&place.at, &trial) {
            Ok(freed) => (
                format!("freed {}", jobs::bytes_in_words(freed)),
                Some(freed),
                None,
            ),
            Err(error) => (
                format!(
                    "it still holds its work trees and builds: {error:#}; correct that and run trial tidy"
                ),
                None,
                Some(format!("{error:#}")),
            ),
        };
        let left_running: String = not_stopped.iter().map(may_still_run).collect();
        hand.show(
            &format!(
                "{named}: {}\n{}{}\nwrote {}\n{gave_back}{left_running}",
                trial.verdict,
                checked_with(&trial.facts),
                room::told(&trial),
                path.display()
            ),
            &json!({
                "title": title,
                "path": path,
                "trial": trial,
                "already_recorded": false,
                "freed_bytes": freed,
                "not_tidied": not_tidied,
                "not_stopped": not_stopped,
            }),
        )
    }

    fn work(
        &self,
        hand: &Hand<'_>,
        root: &Path,
        place: &Place,
        purpose: Use,
        gate: Option<&[String]>,
        candidate: Option<&Built>,
    ) -> Result<(Timestamp, Resumed)> {
        let case_at = place.at.join(CASE_DIR);
        let world = place.at.join(WORLD_DIR);
        let recorded_answer = cases::recorded_answer(root, &self.case, purpose)?;
        let kept = cases::kept_texts(root, &self.case, purpose)?;
        let factory = match candidate {
            Some(built) => built.program.clone(),
            None => os::executable()?,
        };
        let trial = cases::Trial {
            factory: &factory,
            repository: &case_at.join(REPO_DIR),
            base: AT_THE_BASE,
            assignment: &case_at.join(ASSIGNMENT_DIR).join(ASSIGNMENT),
            arm: Some(&self.arm),
            gate,
            world: &world,
            recorded_answer: recorded_answer.as_ref(),
            kept: kept.as_ref(),
            caller_env: std::env::vars_os().collect(),
        };
        if let Some(begun) = cases::begun(&world)? {
            return Ok((begun.started, trial.resume(&begun, &*jobs::job_runner()?)?));
        }
        place.clear()?;
        let case = cases::materialize_at(root, hand.state_dir(), &case_at, &self.case, purpose)?;
        ensure!(
            case.files.iter().any(|name| name == ASSIGNMENT),
            "{} ({}) has no {ASSIGNMENT} among the files its worker was given ({}), so no trial can hand it on: choose an attempt that gathered one",
            case.title,
            self.case,
            case.files.join(", ")
        );
        let started = hand.now();
        Ok((started, Resumed::Ended(trial.run(started)?)))
    }

    fn score(
        &self,
        root: &Path,
        state_dir: &Path,
        worked: Resumed,
        asked: &Arm,
        purpose: Use,
    ) -> Result<Scored> {
        let ended = match worked {
            Resumed::Ended(ended) => ended,
            Resumed::CannotResume { why, state_dir, .. } => {
                return Ok(Scored {
                    told: match self.candidate {
                        Some(_) => Told::by_a_candidate(&state_dir, asked),
                        None => Told::by_what_is_left(&state_dir, asked),
                    },
                    ending: Ending {
                        how: CANNOT_RESUME.to_owned(),
                        why: None,
                    },
                    verdict: Verdict::NoVerdict { reason: why },
                });
            }
        };
        let mut told = if self.candidate.is_some() {
            Told::by_a_candidate(&ended.state_dir, asked)
        } else {
            Told::by(&ended.state_dir, asked)
                .with_context(|| format!("it ended {} ({})", ended.state, ended.note))?
        };
        let how = how_it_ended(&ended, &told);
        if !ended.asked.is_empty() {
            told.facts.insert(QUESTIONS.into(), json!(ended.asked));
        }
        let verdict = match &ended.handed_in {
            Some(commit) => {
                told.facts.insert(HANDED_IN.into(), json!(commit));
                let judged = self.sealed_check(root, state_dir, &ended.repo, commit, purpose);
                if let Judged::Fail { why, .. } = &judged {
                    told.facts.insert("sealed_check".into(), json!(why));
                }
                verdict_of(judged)
            }
            None => without_a_commit(&ended, &told, &how),
        };
        Ok(Scored {
            told,
            ending: Ending {
                how,
                why: ended.handed_in.is_none().then_some(ended.note),
            },
            verdict,
        })
    }

    fn named(&self, title: &str) -> String {
        let of = self
            .experiment
            .map(|id| format!(" of {id}"))
            .unwrap_or_default();
        let from = self
            .candidate
            .as_ref()
            .map(|branch| format!(" of the branch {branch}"))
            .unwrap_or_default();
        format!(
            "{title} ({}) under arm {}{from}, repeat {}{of}",
            self.case, self.arm, self.repeat
        )
    }

    fn world_name(&self, slot: &Slot) -> String {
        let experiment = self
            .experiment
            .map_or_else(|| OUTSIDE_ANY_EXPERIMENT.to_owned(), |id| id.to_string());
        let fingerprint: String = slot
            .arm
            .fingerprint
            .chars()
            .take(FINGERPRINT_SHOWN)
            .collect();
        format!(
            "{experiment}.{}.{}-{fingerprint}.{}",
            slot.case, slot.arm.name, slot.repeat
        )
    }

    fn slot(&self, candidate: Option<&CandidateBranch>) -> Result<Slot> {
        let chosen_tests = ChosenTests::from_env().map_err(wf::anyhow::Error::msg)?;
        let arm = match candidate {
            Some(candidate) => candidate.arm(&self.arm, chosen_tests)?,
            None => Arm {
                name: self.arm.clone(),
                fingerprint: trial::arm_as_set(Some(self.arm.clone()), chosen_tests)
                    .map_err(wf::anyhow::Error::msg)?
                    .fingerprint(&worker::claude()),
            },
        };
        Ok(Slot {
            case: self.case.clone(),
            arm,
            repeat: self.repeat,
        })
    }

    fn purpose(&self, root: &Path, slot: &Slot, experiment: Option<&Record>) -> Result<Use> {
        let purpose = match experiment {
            Some(experiment) if experiment.evaluates(&slot.case, &slot.arm.name) => Use::Evaluation,
            Some(_) | None => Use::Development,
        };
        cases::refuse_held_out(root, &self.case, purpose)
            .with_context(|| how_a_held_out_case_opens(slot, experiment))?;
        Ok(purpose)
    }

    fn sealed_check(
        &self,
        root: &Path,
        state_dir: &Path,
        repo: &Path,
        commit: &str,
        purpose: Use,
    ) -> Judged {
        let candidate = Candidate {
            repo,
            revision: commit,
        };
        cases::check(root, state_dir, &self.case, &candidate, purpose).map_or_else(
            |error| Judged::NoVerdict {
                why: format!("{error:#}"),
            },
            |checked| checked.judged,
        )
    }
}

fn how_a_held_out_case_opens(slot: &Slot, experiment: Option<&Record>) -> String {
    let Some(experiment) = experiment else {
        return "a trial outside any experiment runs on development cases only: for a held-out one, give --experiment with a running experiment whose record names the case and the arm".to_owned();
    };
    let title = experiment.title();
    if !experiment.names_case(&slot.case) {
        return format!(
            "{title} does not name the case {}: give an experiment that does",
            slot.case
        );
    }
    let its_arms = experiment.arms.as_ref().map_or_else(
        || "it names no arms".to_owned(),
        |arms| format!("its arms are {} and {}", arms.baseline, arms.changed),
    );
    format!(
        "{title} does not name the arm {}, and {its_arms}: give one it names, or an experiment started with this one as --baseline-arm or --changed-arm",
        slot.arm.name
    )
}

fn checked_with(facts: &serde_json::Map<String, wf::Value>) -> &'static str {
    match facts.get(log::CHECKED_BY).and_then(wf::Value::as_str) {
        Some(by) if by == CheckedBy::ChosenTests.name() => {
            "handed over after the lints, Clippy and the tests its session chose\n"
        }
        Some(_) => "handed over after the whole check\n",
        None => "",
    }
}

fn may_still_run(NotStopped { services, why }: &NotStopped) -> String {
    if services.is_empty() {
        return format!(
            "\na session or job it started may still run: {why}; look for it with systemctl --user list-units 'wf-*'"
        );
    }
    let services: Vec<String> = services.iter().map(os::JobName::systemd_unit).collect();
    let services = services.join(" ");
    format!(
        "\ncould not stop {services}, which may still run: {why}; run systemctl --user stop {services}"
    )
}

fn worlds_in(state_dir: &Path) -> Result<PathBuf> {
    Ok(state_dir
        .canonicalize()
        .with_context(|| format!("cannot find {}", state_dir.display()))?
        .join(WORLDS_DIR))
}

pub fn its_state_dir(
    state_dir: &Path,
    experiment: Id,
    case: &str,
    arm: &str,
    repeat: NonZeroU32,
) -> Result<PathBuf> {
    let trial = Run {
        case: case.to_owned(),
        arm: arm.to_owned(),
        experiment: Some(experiment),
        repeat,
        candidate: None,
    };
    let named = worlds_in(state_dir)?.join(trial.world_name(&trial.slot(None)?));
    Ok(cases::state_dir_in(&named.join(WORLD_DIR)))
}

struct Scored {
    told: Told,
    ending: Ending,
    verdict: Verdict,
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
    if ended.handed_in.is_some() {
        return HANDED_IN.to_owned();
    }
    let Some(outcome) = told.outcome.as_deref() else {
        return ended.state.to_string();
    };
    match (outcome, told.cause.as_deref()) {
        (
            CANT,
            Some(
                rounds @ (NO_PLAN | NO_TESTS_CHOSEN | GATE_FAILED | ACCEPTANCE_FAILED
                | NEW_TESTS_FAILED | REVIEW_ROUNDS),
            ),
        ) => rounds,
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
        && told.outcome.as_deref() == Some(CANT)
        && matches!(
            told.cause.as_deref(),
            Some(
                NO_PLAN
                    | NO_TESTS_CHOSEN
                    | GATE_FAILED
                    | ACCEPTANCE_FAILED
                    | NEW_TESTS_FAILED
                    | REVIEW_ROUNDS
                    | SESSION_ENDED
            )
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

    fn judged(state: UnitState, outcome: Option<&str>, cause: Option<&str>) -> (String, bool) {
        let told = Told {
            arm: Arm {
                name: String::from("current"),
                fingerprint: String::from("made-up"),
            },
            worker: Worker {
                name: String::from("made-up"),
                model: None,
                settings: Default::default(),
                scripted: false,
            },
            sessions: Vec::new(),
            outcome: outcome.map(String::from),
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
            (Stuck, Some("cant"), Some(SESSION_ENDED), "cant", true),
            (Stuck, Some("cant"), Some(NO_PLAN), NO_PLAN, true),
            (
                Stuck,
                Some("cant"),
                Some(NO_TESTS_CHOSEN),
                NO_TESTS_CHOSEN,
                true,
            ),
            (Stuck, Some("cant"), Some(GATE_FAILED), GATE_FAILED, true),
            (
                Stuck,
                Some("cant"),
                Some(ACCEPTANCE_FAILED),
                ACCEPTANCE_FAILED,
                true,
            ),
            (
                Stuck,
                Some("cant"),
                Some(NEW_TESTS_FAILED),
                NEW_TESTS_FAILED,
                true,
            ),
            (
                Stuck,
                Some("cant"),
                Some(REVIEW_ROUNDS),
                REVIEW_ROUNDS,
                true,
            ),
            (Stuck, Some("cant"), None, "cant", false),
            (Queued, Some("cant"), Some(SESSION_ENDED), "cant", false),
            (
                Queued,
                Some("handed_back"),
                Some(SESSION_ENDED),
                "lost",
                false,
            ),
            (Queued, Some("handed_back"), None, "handed_back", false),
            (Queued, Some("called_off"), None, "called_off", false),
            (Stuck, Some("needs"), Some(SESSION_ENDED), "needs", false),
            (
                Stuck,
                Some("sessions_used_up"),
                None,
                "sessions_used_up",
                false,
            ),
            (Stuck, None, None, "stuck", false),
            (Waiting, Some("suspended"), None, "suspended", false),
        ] {
            assert_eq!(
                judged(state, outcome, cause),
                (how.to_owned(), fails),
                "{state} {outcome:?} {cause:?}"
            );
        }
    }
}
