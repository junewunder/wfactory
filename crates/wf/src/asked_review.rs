use std::path::Path;
use std::process::ExitCode;

use clap::ValueEnum;
use jiff::{SignedDuration, Timestamp};
use lane::{
    AskedReview, DEFAULT_CHECK_WAIT, FINDINGS_TOOL, FindingAnswer, FoundInReview, HandedIn,
    MAX_CHECK_WAIT, REVIEW_TOOL, ReviewAsked, ReviewNow, ReviewReader, Reviewed, ReviewerOffer,
    Settings, Worker, WorkerChoice,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mcp::{Beside, Followed, HarnessTool, Place, Served, Server};
use crate::review_findings::after_a_review;
use crate::tool_answer::Answer;

pub const SUBMIT_REVIEW: &str = "submit-review";
pub const REVIEW_RECORDED: &str =
    "The verdict is recorded and the review is over: do nothing more and stop.";
const DEFAULT_REVIEW_LIMIT: SignedDuration = SignedDuration::from_mins(30);

pub(crate) const TOOL: HarnessTool = HarnessTool {
    name: REVIEW_TOOL,
    says: "Have a fresh reviewer read this checkout's change as it stands, and get its verdict.",
    lanes_sessions: false,
    owners_sessions: |owners| owners.offers_reviews,
    waits: true,
    beside: Beside::CallsThatWait,
    place: |_| Place::AfterTheFactorys,
    offer: |server| match (&server.session, &server.reviewing) {
        (Served::Owner(_), Some(_)) => Some(tool()),
        _ => None,
    },
    call: |server, arguments| server.ask_review(arguments),
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreshReviewer {
    pub prompt: String,
    pub worker: WorkerChoice,
    pub time_limit: SignedDuration,
}

impl FreshReviewer {
    pub fn new(prompt: &str) -> FreshReviewer {
        FreshReviewer {
            prompt: prompt.to_owned(),
            worker: WorkerChoice::default(),
            time_limit: DEFAULT_REVIEW_LIMIT,
        }
    }

    pub fn worker(self, worker: WorkerChoice) -> FreshReviewer {
        FreshReviewer { worker, ..self }
    }

    pub fn time_limit(self, time_limit: SignedDuration) -> FreshReviewer {
        FreshReviewer { time_limit, ..self }
    }

    pub(crate) fn refused(&self) -> Option<&'static str> {
        if self.prompt.trim().is_empty() {
            return Some("its prompt is blank: say what the reviewer looks for");
        }
        (self.time_limit <= SignedDuration::ZERO)
            .then_some("its time limit is not above zero: give the reviewer time to read")
    }
}

#[derive(Clone)]
pub struct Reviewing<'a> {
    pub reviewer: &'a FreshReviewer,
    pub worker: &'a (dyn Worker + Send + Sync),
    pub submit_command: Vec<String>,
    pub tools_command: Option<Vec<String>>,
    pub settings: Settings,
}

impl Reviewing<'_> {
    pub(crate) fn reader(&self) -> ReviewReader<'_> {
        ReviewReader {
            worker: self.worker,
            choice: &self.reviewer.worker,
            settings: &self.settings,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ReviewVerdict {
    #[value(help = "The work is right as it is")]
    Pass,
    #[value(help = "The work needs the findings fixed")]
    Fix,
}

#[derive(Debug, Clone, clap::Args)]
pub struct SubmitReviewArgs {
    #[arg(long, value_name = "ID", help = "The review, as its prompt names it")]
    pub review: i64,
    #[arg(long, value_enum, help = "What the review came to")]
    pub outcome: ReviewVerdict,
    #[arg(long, help = "For pass only: what the review checked")]
    pub report: Option<String>,
    #[arg(
        long,
        value_name = "FILE: SENTENCE",
        conflicts_with = "report",
        help = "For fix, once for each new finding: the file, and what is wrong and why in one sentence"
    )]
    pub finding: Vec<FoundInReview>,
    #[arg(
        long,
        value_name = "NUMBER: ANSWER: REASON",
        help = "Once for each earlier finding the prompt lists: its number, settled or still_open, and why"
    )]
    pub answer: Vec<FindingAnswer>,
}

pub fn submit_review(
    state_dir: &Path,
    args: &SubmitReviewArgs,
    now: Timestamp,
) -> anyhow::Result<ExitCode> {
    let handed_in = match (args.outcome, &args.report) {
        (ReviewVerdict::Pass, Some(report)) => HandedIn::Pass {
            report: report.clone(),
            answers: args.answer.clone(),
        },
        (ReviewVerdict::Fix, None) => HandedIn::Fix {
            findings: args.finding.clone(),
            answers: args.answer.clone(),
        },
        (ReviewVerdict::Pass, None) => {
            anyhow::bail!("pass takes --report, what you checked, and no --finding")
        }
        (ReviewVerdict::Fix, Some(_)) => {
            anyhow::bail!("fix takes no --report: give each thing to fix as a --finding of its own")
        }
    };
    let mut store = crate::commands::open_store(state_dir, now)?;
    lane::hand_in_review(&mut store, args.review, handed_in, now)?;
    crate::output::Output::of(false).show(&Recorded)?;
    Ok(ExitCode::SUCCESS)
}

#[derive(serde::Serialize)]
struct Recorded;

impl crate::output::Render for Recorded {
    fn human(&self) -> String {
        format!("{REVIEW_RECORDED}\n")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewArgs {
    #[serde(default)]
    change_is_for: Option<String>,
    #[serde(default)]
    wait_seconds: Option<u64>,
    #[serde(default)]
    restart: bool,
}

fn tool() -> Value {
    json!({
        "name": REVIEW_TOOL,
        "description": "Have a fresh reviewer read this checkout's change as it stands, and get its verdict: pass, or fix with its findings, each with a number. The change is everything since the branch started, uncommitted files included. The reviewer only reads, in a work tree of its own that holds the files as they stand now, so go on working meanwhile. One review runs at a time. If it is still running, call ask_review again to keep waiting: that never starts a second one. Never poll with sleep in Bash. A verdict on the files as they stand is given again without a new review. Left without change_is_for, it waits for the review under way or tells the last verdict. Before you ask for another review, say with review_findings what you did about each finding of the last: the reviewer answers those first, and only a review or a person settles one.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "change_is_for": {
                    "type": "string",
                    "description": "What the change is for, in your words: what it should do, and what it leaves out on purpose. The reviewer judges the change against this and sees nothing else of this session. A new review needs it"
                },
                "wait_seconds": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CHECK_WAIT.as_secs(),
                    "default": DEFAULT_CHECK_WAIT.as_secs(),
                    "description": "How long to wait for the verdict before answering; 0 starts the review and answers at once"
                },
                "restart": {
                    "type": "boolean",
                    "default": false,
                    "description": "Stop the review under way, or pass over the last verdict, and have the files reviewed as they are now. What a review handed in before that stays, and the new one answers it. Leave false to keep waiting"
                }
            },
            "additionalProperties": false
        }
    })
}

impl Server<'_> {
    pub(crate) fn ask_review(&mut self, arguments: Value) -> Answer {
        if let Err(refused) = self.holds_no_unit(REVIEW_TOOL) {
            return refused;
        }
        self.lending_what_it_follows(|server, followed| server.review_asked(followed, arguments))
            .unwrap_or_else(Answer::refused)
    }

    fn review_asked(
        &mut self,
        followed: &mut Followed,
        arguments: Value,
    ) -> Result<Answer, String> {
        let shape = format!(
            "{REVIEW_TOOL} takes change_is_for, what the change is for in your words; wait_seconds, from 0 to {}; and restart, true or false",
            MAX_CHECK_WAIT.as_secs()
        );
        let args: ReviewArgs =
            serde_json::from_value(arguments).map_err(|error| format!("{shape}: {error}"))?;
        let wait = crate::owner_take::waited(args.wait_seconds, &shape)?;
        let change_is_for = args.change_is_for.as_deref().map(str::trim);
        if change_is_for == Some("") {
            return Err(format!("{shape}: change_is_for is blank"));
        }
        if args.restart && change_is_for.is_none() {
            return Err(format!(
                "{shape}: restart starts a new review, so say in change_is_for what the change is for"
            ));
        }
        let Served::Owner(owner) = &self.session else {
            return Err(format!("{REVIEW_TOOL} is for a session with no unit"));
        };
        let (scope, repo) = (owner.scope.clone(), owner.repo.clone());
        let Some(reviewing) = self.reviewing.take() else {
            return Err(format!("{REVIEW_TOOL} is not offered to this session"));
        };
        let asked = scope.ask_review(
            &mut self.runner(),
            (&repo, &reviewing.settings),
            &ReviewerOffer {
                prompt: &reviewing.reviewer.prompt,
                worker: reviewing.worker,
                choice: &reviewing.reviewer.worker,
                time_limit: reviewing.reviewer.time_limit,
                submit_command: &reviewing.submit_command,
                tools_command: reviewing.tools_command.as_deref(),
            },
            &ReviewAsked {
                change_is_for,
                wait,
                restart: args.restart,
            },
            &mut followed.copies,
            &mut followed.unanswered,
        );
        self.reviewing = Some(reviewing);
        let now = asked.map_err(|error| error.to_string())?;
        if let ReviewNow::Running { job, .. } = &now {
            self.remember_started(REVIEW_TOOL, *job);
        }
        Ok(match &now {
            ReviewNow::Paused { .. } | ReviewNow::NothingChanged { .. } | ReviewNow::NoneYet => {
                Answer::refused(in_words(&now))
            }
            _ => Answer::ok(in_words(&now)),
        })
    }
}

const EARLIER_FILES: &str =
    "This verdict is about earlier files: they have changed since the reviewer's copy was made at";

fn about(review: &AskedReview, files_changed: bool) -> String {
    let tree = &review.files;
    match files_changed {
        true => format!(
            "{EARLIER_FILES} {} (tree {tree}). To have them reviewed as they stand now, call {REVIEW_TOOL} again with change_is_for.",
            review.started_at
        ),
        false => format!("This verdict is about the files as they stand (tree {tree})."),
    }
}

fn in_words(now: &ReviewNow) -> String {
    match now {
        ReviewNow::Ended {
            review,
            reviewed,
            findings,
            files_changed,
            told_before,
        } => {
            let listed = after_a_review(review.id, findings);
            let and_listed = match listed.is_empty() {
                true => String::new(),
                false => format!("\n\n{listed}"),
            };
            let about = about(review, *files_changed);
            let again = match (told_before, files_changed) {
                (true, false) => {
                    " It was given before, and nothing was reviewed again: restart: true has the same files reviewed once more."
                }
                _ => "",
            };
            match reviewed {
                Reviewed::Pass { report } => {
                    format!(
                        "The review passed the change. {about}{again}\n\nWhat the reviewer checked:\n{report}{and_listed}"
                    )
                }
                Reviewed::Fix { findings: said } if findings.is_empty() => {
                    format!(
                        "The review asked for a fix, and nothing it found is left to settle. {about}{again}\n\nWhat it said:\n{said}"
                    )
                }
                Reviewed::Fix { .. } => {
                    format!("The review asks for a fix. {about}{again}\n\n{listed}")
                }
                Reviewed::AnotherApproach { why } | Reviewed::NoVerdict { why } => format!(
                    "The review gave no verdict, so it says nothing of the change: {why}\n\nCall {REVIEW_TOOL} with change_is_for to have the files as they stand reviewed.{and_listed}"
                ),
            }
        }
        ReviewNow::Running {
            review,
            files_changed,
            job,
            ran,
            time_limit,
            output,
        } => {
            let changed = match files_changed {
                true => {
                    " The files have changed since the reviewer's copy was made, and its verdict will be about the earlier ones."
                }
                false => "",
            };
            let given = match review.given.len() {
                0 => String::new(),
                1 => format!(
                    " It first answers 1 finding not settled yet, which {FINDINGS_TOOL} lists."
                ),
                many => format!(
                    " It first answers {many} findings not settled yet, which {FINDINGS_TOOL} lists."
                ),
            };
            format!(
                "The review is still running, on the files as they stood at {}: it has run {:#}, and is stopped at its limit of {time_limit:#}, or when this session ends.{changed}{given} Call {REVIEW_TOOL} again to keep waiting; do not poll it with sleep in Bash. Full output for job {job} is in {}.",
                review.started_at,
                SignedDuration::from_secs(ran.as_secs()),
                output.display()
            )
        }
        ReviewNow::WaitingForRoom { no_room } => {
            format!("No review has started: {no_room}. Call {REVIEW_TOOL} again to try again.")
        }
        ReviewNow::StartedByAnotherCall { since } => format!(
            "The review has not started yet: another call of this session asked for it at {since} and waits for room for its reviewer. Call {REVIEW_TOOL} again to keep waiting; that starts no second one."
        ),
        ReviewNow::Paused { pause } => format!(
            "No review has started: the reviewer's plan is paused. {pause}. Call {REVIEW_TOOL} again after that."
        ),
        ReviewNow::NothingChanged { since } => format!(
            "No review has started: the files are the same as in {since}, where this branch started, so there is no change to read."
        ),
        ReviewNow::NoneYet => format!(
            "This session has no review yet: call {REVIEW_TOOL} with change_is_for, what the change is for in your words, to start one."
        ),
    }
}
