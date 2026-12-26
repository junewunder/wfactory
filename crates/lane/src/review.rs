use std::path::Path;

use jiff::SignedDuration;
use serde::{Deserialize, Serialize};

use crate::env_files::secrets_near;
use crate::findings::{KINDS_FOR_COMMANDS, KINDS_FOR_TOOLS};
use crate::gather::{GATHERED_DIR, Gathered, read_first_section, write_gathered};
use crate::git::Git;
use crate::lost_tools::REVIEWER_CHANGED_THE_TREE;
use crate::reviewed_before::UnderReview;
use crate::session::{
    Ask, Candidate, Conversation, DEFAULT_SILENT_AFTER, PickedBy, SessionRef, Transcript, Worked,
    WorkerAsk, WorkerChoice, shell_join, tools_ran_in,
};
use crate::submit::Submitted;
use crate::tools::{SUBMIT_TOOL, served_name};
use crate::wait::ended_in_words;
use crate::what_else::WhatElse;
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewAsk {
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_first: Vec<Gathered>,
    pub time_limit: SignedDuration,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<WorkerChoice>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asks_what_else: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub another_approach: Option<AnotherApproach>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnotherApproach {
    pub must_choose_after_fixes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReviewStep {
    #[serde(flatten)]
    pub ask: ReviewAsk,
    pub commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continues: Option<SessionRef>,
}

pub const REVIEW_STEP: &str = "review";

impl ReviewStep {
    pub fn as_ask(&self) -> Ask {
        Ask {
            prompt: self.ask.prompt.clone(),
            time_limit: self.ask.time_limit,
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            may_run: Vec::new(),
            may_start: Vec::new(),
            may_prove: Vec::new(),
            read_first: self.ask.read_first.clone(),
            worker: Some(self.choice()),
            continues: self.continues.clone(),
            silent_after: None,
            asks_once_for: Vec::new(),
        }
    }

    pub(crate) fn choice(&self) -> WorkerChoice {
        self.ask.worker.clone().unwrap_or_default().read_only()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reviewed", rename_all = "snake_case")]
pub enum Reviewed {
    Pass { report: String },
    Fix { findings: String },
    AnotherApproach { why: String },
    NoVerdict { why: String },
}

impl Reviewed {
    pub fn name(&self) -> &'static str {
        match self {
            Reviewed::Pass { .. } => "pass",
            Reviewed::Fix { .. } => "fix",
            Reviewed::AnotherApproach { .. } => "another_approach",
            Reviewed::NoVerdict { .. } => "no_verdict",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReviewRecord {
    #[serde(flatten)]
    pub(crate) reviewed: Reviewed,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) job: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) diffed_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) owner: Option<Box<Conversation>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) what_else: Option<WhatElse>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) lost_tools: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) round: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) set_aside: Vec<String>,
}

impl ReviewRecord {
    pub(crate) fn without_a_reviewer(reviewed: Reviewed) -> ReviewRecord {
        ReviewRecord {
            reviewed,
            job: None,
            diffed_from: None,
            session: None,
            owner: None,
            what_else: None,
            lost_tools: false,
            round: None,
            set_aside: Vec::new(),
        }
    }

    pub(crate) fn of_a_reviewer(reviewed: Reviewed, worked: &Worked) -> ReviewRecord {
        ReviewRecord {
            job: Some(worked.waited.job.id.0),
            session: Some(worked.session.id().to_owned()),
            owner: worked.session.owner.clone(),
            ..ReviewRecord::without_a_reviewer(reviewed)
        }
    }

    pub(crate) fn conversation(&self) -> SessionRef {
        SessionRef {
            id: self.session.clone().unwrap_or_default().into(),
            owner: self.owner.clone(),
        }
    }
}

pub const REVIEW_FOOTER: &str = "

---
Avoid running `gh` in the shell. It bypasses the wait every factory shares when GitHub limits calls.
You are reviewing this work, not changing it: you cannot edit files, and a change you make anyway is undone and the review counts for nothing. When you have read the change, end the review by running exactly one of these commands, then stop:
- `{submit} --outcome pass --report \"<what you checked>\"` if the work is right as it is.
- `{submit} --outcome fix --finding \"<kind>: <where, what is wrong, and why>\"` if it needs changes before it lands, with a --finding of its own for each finding. {kinds}
{another}Submitting ends the review: once you have submitted, do nothing more and stop.";

pub const REVIEW_TOOLS_FOOTER: &str = "

---
You are reviewing this work, not changing it: you cannot edit files, and a change you make anyway is undone and the review counts for nothing. When you have read the change, end the review by calling the `submit` tool ({submit_tool}) once, then stop. Its `outcome` is one of:
- `pass` if the work is right as it is; `report` says what you checked.
- `fix` if it needs changes before it lands; `findings` gives each finding by itself, with where, what is wrong, and why. {kinds}
{another}Submitting ends the review: once you have submitted, do nothing more and stop.";

const ANOTHER_APPROACH_WITH_TOOLS: &str =
    "- `another_approach` if the design is wrong; `report` says {what_it_says}\n";
const ANOTHER_APPROACH_WITH_COMMANDS: &str = "- `{submit} --outcome another-approach --report \"<reasons>\"` if the design is wrong. The reasons say {what_it_says}\n";
const WHAT_ANOTHER_APPROACH_SAYS: &str = "why repairing this code will not do, and what a new try has to do differently. The work then starts over from the base branch in a new session, which gets your words and not this code. A list of small faults, however long, is a `fix`.";
const MUST_CHOOSE: &str = "Reviews have sent this work back {times} times. If you would send it back again, choose. Either name, as a `fix`, the last fixes that finish it: all of them, since they are the last. Or ask for another approach, and say why.\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewChoice {
    PassOrFix,
    AnotherApproachToo,
    MustChooseAfter { fixes: usize },
}

impl ReviewChoice {
    fn told(self, one_of_the_outcomes: &str) -> String {
        let offered = one_of_the_outcomes.replace("{what_it_says}", WHAT_ANOTHER_APPROACH_SAYS);
        match self {
            ReviewChoice::PassOrFix => String::new(),
            ReviewChoice::AnotherApproachToo => offered,
            ReviewChoice::MustChooseAfter { fixes } => {
                offered + &MUST_CHOOSE.replace("{times}", &fixes.to_string())
            }
        }
    }
}

pub(crate) fn review_footer(
    choice: ReviewChoice,
    tools: bool,
    submit_command: &[String],
) -> String {
    match tools {
        true => REVIEW_TOOLS_FOOTER
            .replace("{another}", &choice.told(ANOTHER_APPROACH_WITH_TOOLS))
            .replace("{submit_tool}", &served_name(SUBMIT_TOOL))
            .replace("{kinds}", KINDS_FOR_TOOLS),
        false => REVIEW_FOOTER
            .replace("{another}", &choice.told(ANOTHER_APPROACH_WITH_COMMANDS))
            .replace("{submit}", &shell_join(submit_command))
            .replace("{kinds}", KINDS_FOR_COMMANDS),
    }
}

pub fn review_prompt(
    asked: &str,
    change: &str,
    choice: ReviewChoice,
    tools: bool,
    submit_command: &[String],
) -> String {
    let footer = review_footer(choice, tools, submit_command);
    format!("{asked}{change}{footer}")
}

pub const DIFF_IN_PROMPT_MAX: usize = 64 * 1024;
pub const REVIEW_DIFF: &str = "review.diff";
pub const REVIEWS_DIR: &str = "reviews";

pub fn change_section(commit: &str, diffed_from: &str, shown: &str) -> String {
    format!(
        "\n\n## The change under review\n\nCommit {commit}, against {diffed_from}, where it meets the branch it lands on. The work tree you are in holds it.\n\n{shown}\n"
    )
}

pub(crate) struct WholeChange<'a> {
    pub(crate) root: &'a Path,
    pub(crate) read_in: &'a Path,
    pub(crate) diffed_from: &'a str,
    pub(crate) commit: &'a str,
    pub(crate) diff: &'a str,
}

impl WholeChange<'_> {
    pub(crate) fn section(&self, git: &Git<'_>) -> Result<String, Error> {
        let WholeChange {
            diffed_from,
            commit,
            diff,
            ..
        } = self;
        let shown = match diff.len() <= DIFF_IN_PROMPT_MAX {
            true => format!("```diff\n{diff}\n```"),
            false => {
                write_gathered(self.read_in, REVIEW_DIFF, diff)?;
                let stat = git.run(self.root, &["diff", "--stat", diffed_from, commit])?;
                format!(
                    "The diff is {} bytes, too long to show here: read it at `{}/{REVIEW_DIFF}`. What it changes:\n\n```\n{stat}\n```",
                    diff.len(),
                    GATHERED_DIR
                )
            }
        };
        Ok(change_section(commit, diffed_from, &shown))
    }
}

pub(crate) fn changed_from(
    git: &Git<'_>,
    dir: &Path,
    commit: &str,
) -> Result<Option<String>, Error> {
    let mut changed = git.run(dir, &["status", "--porcelain"])?;
    let head = git.head(dir)?;
    if head != commit {
        changed.push_str(&format!("\nHEAD moved from {commit} to {head}"));
    }
    Ok((!changed.trim().is_empty()).then_some(changed))
}

pub const NOT_AT_THE_CANDIDATE: &str =
    "the work tree is not clean at the candidate, so a reviewer would read something else";

impl Cx<'_> {
    pub fn review(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        ask: &ReviewAsk,
    ) -> Result<Reviewed, Stop> {
        let mut step = ReviewStep {
            ask: ask.clone(),
            commit: candidate.commit().to_owned(),
            continues: None,
        };
        let worker = self.resolve(&step.choice())?;
        self.add_later_input(workspace, &mut step.ask.read_first)?;
        self.add_what_merges_left_out(workspace, candidate.commit(), &mut step.ask.read_first)?;
        let selected = self.selected(step, worker)?;
        let selected = self.as_begun_by_another_build(REVIEW_STEP, selected)?;
        let mut record: ReviewRecord = self.step(REVIEW_STEP, &selected, |cx, in_flight| {
            cx.run_review(workspace, &selected.input, worker, in_flight)
        })?;
        self.unless_not_counted()?;
        let (worker, step) = self.reviewed_by(&record, worker, selected.input)?;
        if record.lost_tools {
            record = self.review_with_its_tools_back(workspace, &step, worker, &record)?;
            self.unless_not_counted()?;
        }
        match record.reviewed {
            Reviewed::Fix { ref findings } if step.ask.asks_what_else => {
                self.ask_what_else(workspace, &step, worker, &record, findings)
            }
            Reviewed::Pass { report } => {
                self.file_what_was_set_aside(workspace)?;
                Ok(Reviewed::Pass { report })
            }
            reviewed => Ok(reviewed),
        }
    }
}

impl<'a> Cx<'a> {
    fn reviewed_by(
        &self,
        record: &ReviewRecord,
        worker: &'a dyn crate::Worker,
        mut step: ReviewStep,
    ) -> Result<(&'a dyn crate::Worker, ReviewStep), Error> {
        let session = record.conversation();
        let (worker, choice) = self.who_held(&session, (worker, step.choice()))?;
        if session.worker_a_setting_gave_it_to().is_some() {
            step.ask.worker = Some(choice);
        }
        Ok((worker, step))
    }

    pub(crate) fn is_at(&self, dir: &Path, commit: &str) -> Result<bool, Error> {
        Ok(self.git().head(dir)? == commit && self.git().is_clean(dir)?)
    }

    fn run_review(
        &mut self,
        workspace: &Workspace,
        step: &ReviewStep,
        worker: &'a dyn crate::Worker,
        in_flight: crate::journal::InFlight,
    ) -> Result<ReviewRecord, Stop> {
        let dir = &workspace.path;
        if !in_flight.resuming && !self.is_at(dir, &step.commit)? {
            let record = ReviewRecord::without_a_reviewer(Reviewed::NoVerdict {
                why: String::from(NOT_AT_THE_CANDIDATE),
            });
            self.log_review(&record, in_flight.effect, None);
            return Ok(record);
        }
        let diffed_from = self.own_changes_start(&workspace.base, &step.commit)?;
        let git = self.git();
        let diff = git
            .run(&self.repo.root, &["diff", &diffed_from, &step.commit])
            .map_err(Error::from)?;
        let asked = format!(
            "{}{}",
            step.ask.prompt,
            read_first_section(&step.ask.read_first)
        );
        let whole_change = || {
            WholeChange {
                root: &self.repo.root,
                read_in: dir,
                diffed_from: &diffed_from,
                commit: &step.commit,
                diff: &diff,
            }
            .section(&git)
        };
        let change = match self.earlier_review(in_flight.seq)? {
            None => whole_change()?,
            Some(earlier) => earlier.section(
                &git,
                self.files_further.is_some(),
                &UnderReview {
                    root: &self.repo.root,
                    work_tree: dir,
                    commit: &step.commit,
                    diffed_from: &diffed_from,
                    whole_diff: &diff,
                },
                whole_change,
            )?,
        };
        let submit_command = self.settings.submit_command.clone();
        let choice = self.choice_of(&step.ask)?;
        let ask = WorkerAsk {
            worker,
            picked_by: PickedBy::of(&step.choice()),
            prompt: &|tools| review_prompt(&asked, &change, choice, tools, &submit_command),
            time_limit: step.ask.time_limit,
            memory_max: None,
            memory_needed: None,
            slots: &[],
            may_run: &[],
            may_start: &[],
            silent_after: DEFAULT_SILENT_AFTER,
            choice: step.choice(),
            continues: None,
            attempt_goes_on_unserved: false,
        };
        let worked: Worked = self.run_worker(dir, &ask, in_flight)?;
        let never_resumed = self
            .reviewer_changed(dir, &step.commit, in_flight.seq)?
            .map(|_| REVIEWER_CHANGED_THE_TREE);
        let lost_tools =
            self.lost_its_tools(dir, &ask, &worked, in_flight.effect, never_resumed)?;
        let reviewed =
            self.submitted_by_reviewer(dir, step, &worked, step.ask.time_limit, in_flight.seq)?;
        let record = ReviewRecord {
            diffed_from: Some(diffed_from),
            lost_tools,
            ..self.sorted_review(reviewed, &worked, None, in_flight)?
        };
        self.log_review(&record, in_flight.effect, Some(&worked));
        Ok(record)
    }

    pub(crate) fn choice_of(&self, ask: &ReviewAsk) -> Result<ReviewChoice, Error> {
        let Some(another) = ask.another_approach else {
            return Ok(ReviewChoice::PassOrFix);
        };
        let fixes = self.fix_rounds()?.len();
        Ok(if fixes < another.must_choose_after_fixes as usize {
            ReviewChoice::AnotherApproachToo
        } else {
            ReviewChoice::MustChooseAfter { fixes }
        })
    }

    pub(crate) fn has_named_the_last_fixes(&self, ask: &ReviewAsk) -> Result<bool, Error> {
        let Some(another) = ask.another_approach else {
            return Ok(false);
        };
        Ok(self.fix_rounds()?.len() > another.must_choose_after_fixes as usize)
    }

    pub(crate) fn submitted_by_reviewer(
        &mut self,
        dir: &Path,
        step: &ReviewStep,
        worked: &Worked,
        time_limit: SignedDuration,
        seq: u32,
    ) -> Result<Reviewed, Stop> {
        let commit = step.commit.as_str();
        let changed = self.reviewer_changed(dir, commit, seq)?;
        Ok(if let Some(changed) = changed {
            let trees = self.hold_tree_while_claimed()?;
            self.git().restore(dir, commit).map_err(Error::from)?;
            drop(trees);
            Reviewed::NoVerdict {
                why: format!(
                    "the reviewer changed the work tree, which a review only reads, so its changes were undone:\n{changed}"
                ),
            }
        } else {
            match worked
                .submitted
                .as_ref()
                .map(|submitted| (submitted.outcome, &submitted.report))
            {
                Some((Submitted::Pass, report)) => Reviewed::Pass {
                    report: report.clone(),
                },
                Some((Submitted::Fix, findings)) => Reviewed::Fix {
                    findings: findings.clone(),
                },
                Some((Submitted::AnotherApproach, why)) if step.ask.another_approach.is_some() => {
                    Reviewed::AnotherApproach { why: why.clone() }
                }
                Some((other, _)) => Reviewed::NoVerdict {
                    why: format!("the reviewer submitted {}, not pass or fix", other.stored()),
                },
                None => Reviewed::NoVerdict {
                    why: match &worked.unserved {
                        Some(unserved) => unserved.to_string(),
                        None if worked.waited.silent => {
                            String::from("the reviewer fell silent without submitting pass or fix")
                        }
                        None if worked.ended_well() => {
                            String::from("the reviewer ended without submitting pass or fix")
                        }
                        None => worked
                            .transcript
                            .failure
                            .clone()
                            .unwrap_or_else(|| ended_in_words(&worked.waited, time_limit)),
                    },
                },
            }
        })
    }

    fn reviewer_changed(
        &self,
        dir: &Path,
        commit: &str,
        seq: u32,
    ) -> Result<Option<String>, Error> {
        let marker = self
            .state_dir
            .join(REVIEWS_DIR)
            .join(format!("{}.changed", self.tag(seq)));
        let io = |what: &'static str, path: &Path| {
            let path = path.to_path_buf();
            move |source| Error::Io { what, path, source }
        };
        match std::fs::read_to_string(&marker) {
            Ok(changed) => return Ok(Some(changed)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => return Err(io("read", &marker)(source)),
        }
        let Some(changed) = changed_from(&self.git(), dir, commit)? else {
            return Ok(None);
        };
        if let Some(parent) = marker.parent() {
            std::fs::create_dir_all(parent).map_err(io("create", parent))?;
        }
        std::fs::write(&marker, &changed).map_err(io("write", &marker))?;
        Ok(Some(changed))
    }

    pub(crate) fn log_review(&self, record: &ReviewRecord, effect: i64, worked: Option<&Worked>) {
        log_review_ended(&ReviewEnded {
            unit: self.unit.id,
            attempt: self.attempt,
            effect,
            reviewed: &record.reviewed,
            session: record.session.as_deref(),
            diffed_from: record.diffed_from.as_deref(),
            what_else: record.what_else.as_ref(),
            reviewer: worked.map(|worked| Reviewer {
                job: worked.waited.job.id,
                workspace: &worked.waited.job.spec.dir,
                submit_command: &self.settings.submit_command,
                transcript: &worked.transcript,
            }),
        });
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Reviewer<'a> {
    pub job: jobs::JobId,
    pub workspace: &'a Path,
    pub submit_command: &'a [String],
    pub transcript: &'a Transcript,
}

#[derive(Debug, Clone, Copy)]
pub struct ReviewEnded<'a> {
    pub unit: tracker::UnitId,
    pub attempt: u32,
    pub effect: i64,
    pub reviewed: &'a Reviewed,
    pub session: Option<&'a str>,
    pub diffed_from: Option<&'a str>,
    pub what_else: Option<&'a WhatElse>,
    pub reviewer: Option<Reviewer<'a>>,
}

pub fn log_review_ended(ended: &ReviewEnded<'_>) {
    let reviewer = ended.reviewer;
    let transcript = reviewer.map(|reviewer| reviewer.transcript);
    tracing::info!(
        name: "review.ended",
        provider = transcript.map(|t| t.provider.as_str()),
        worker = transcript.map(|t| t.worker.as_deref().unwrap_or("default")),
        reported_model = transcript.and_then(|t| t.reported_model.as_deref()),
        unit = ended.unit.0,
        attempt = ended.attempt,
        effect = ended.effect,
        reviewed = ended.reviewed.name(),
        job = reviewer.map(|reviewer| reviewer.job.0),
        session = ended.session,
        diffed_from = ended.diffed_from,
        what_else = ended.what_else.map(WhatElse::name),
        why_no_answer = ended.what_else.and_then(WhatElse::why_no_answer),
        workspace = reviewer.map(|reviewer| reviewer.workspace.display().to_string()),
        submit = reviewer.map(|reviewer| shell_join(reviewer.submit_command)),
        cost_micro_usd = transcript.and_then(|transcript| transcript.cost_micro_usd),
        input_tokens = transcript.and_then(|t| t.input_tokens),
        cached_input_tokens = transcript.and_then(|t| t.cached_input_tokens),
        output_tokens = transcript.and_then(|t| t.output_tokens),
        tokens_are_partial = transcript.and_then(|t| t.tokens_are_partial.then_some(true)),
        turns = transcript.and_then(|transcript| transcript.turns),
        duration_ms = transcript.and_then(|transcript| transcript.duration_ms),
        tool_calls = transcript.map(|transcript| transcript.tools.len()),
        "review.ended"
    );
    let Some(reviewer) = reviewer else {
        return;
    };
    let tools = &reviewer.transcript.tools;
    let secrets = secrets_near(tools_ran_in(tools, reviewer.workspace));
    for (n, tool) in tools.iter().enumerate() {
        tracing::debug!(
            name: "review.tool",
            unit = ended.unit.0,
            attempt = ended.attempt,
            job = reviewer.job.0,
            n,
            tool = tool.name,
            input = tool.input_to_keep(&secrets),
            "review.tool"
        );
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use tracker::{Place, Tracker};

    use super::{ReviewChoice, ReviewRecord, Reviewed, change_section, review_prompt};
    use crate::session::SaidRecord;

    #[test]
    fn find_reads_what_a_session_or_review_handed_in_and_nothing_wf_wrote_of_its_end() {
        let text = |text: &str| text.to_owned();
        let session = |said: SaidRecord| ("session", serde_json::to_string(&said).unwrap());
        let review = |reviewed: Reviewed, set_aside: &[&str]| {
            let record = ReviewRecord {
                set_aside: set_aside.iter().map(|one| text(one)).collect(),
                ..ReviewRecord::without_a_reviewer(reviewed)
            };
            ("review", serde_json::to_string(&record).unwrap())
        };
        let steps = [
            session(SaidRecord::Done {
                commit: text("c0ffee"),
                report: text("quokka one"),
            }),
            session(SaidRecord::Cant {
                why: text("quokka two"),
            }),
            session(SaidRecord::Needs {
                question: text("quokka three"),
                asked: Vec::new(),
            }),
            session(SaidRecord::HandsBack {
                why: text("quokka four"),
            }),
            session(SaidRecord::Lost {
                how: text("numbat"),
            }),
            review(
                Reviewed::Pass {
                    report: text("quokka five"),
                },
                &[],
            ),
            review(
                Reviewed::AnotherApproach {
                    why: text("quokka six"),
                },
                &[],
            ),
            review(
                Reviewed::Fix {
                    findings: text("bilby"),
                },
                &["bilby", "bilby"],
            ),
            review(
                Reviewed::NoVerdict {
                    why: text("numbat"),
                },
                &[],
            ),
        ];
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            store::Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
        Tracker::new(&mut store)
            .add("mend it", "", "unit", Timestamp::UNIX_EPOCH)
            .unwrap();
        for (seq, (kind, result)) in (0_i64..).zip(&steps) {
            let sql = store.sql().unwrap();
            sql.execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, ?1, ?2, '{}', 0)",
                rusqlite::params![seq, kind],
            )
            .unwrap();
            sql.execute(
                "UPDATE effect SET result = ?1, ended_at = 1 WHERE seq = ?2",
                rusqlite::params![result, seq],
            )
            .unwrap();
        }
        let tracker = Tracker::new(&mut store);
        let texts = |word: &str, place: Place| {
            let found = tracker.find(word, Some(place)).unwrap().found;
            found.first().map_or(0, |found| found.texts)
        };
        assert_eq!(texts("quokka", Place::Report), 6);
        assert_eq!(texts("bilby", Place::Finding), 3);
        assert_eq!(tracker.find("numbat", None).unwrap().found, []);
    }

    #[test]
    fn the_review_prompt_offers_only_pass_and_fix_and_says_it_only_reads() {
        let change = change_section("abc", "def", "```diff\n+x\n```");
        let tools = review_prompt("Review it.", &change, ReviewChoice::PassOrFix, true, &[]);
        assert!(
            tools.contains("calling the `submit` tool (mcp__wf__submit)"),
            "{tools}"
        );
        assert!(
            tools.contains("`pass`") && tools.contains("`fix`"),
            "{tools}"
        );
        assert!(!tools.contains("`done`"), "{tools}");
        assert!(!tools.contains("another"), "{tools}");
        assert!(tools.contains("```diff\n+x\n```"), "{tools}");
        let words = vec![String::from("wf"), String::from("submit")];
        let command = review_prompt(
            "Review it.",
            &change,
            ReviewChoice::PassOrFix,
            false,
            &words,
        );
        assert!(
            command.contains("`wf submit --outcome fix --finding"),
            "{command}"
        );
        assert!(command.contains("not changing it"), "{command}");
        assert!(!command.contains('{'), "{command}");
    }

    #[test]
    fn a_review_that_must_choose_is_told_how_often_the_work_was_sent_back() {
        let words = vec![String::from("wf"), String::from("submit")];
        for (tools, names_it) in [
            (true, "`another_approach` if the design is wrong"),
            (
                false,
                "`wf submit --outcome another-approach --report \"<reasons>\"`",
            ),
        ] {
            let may = review_prompt(
                "Review it.",
                "",
                ReviewChoice::AnotherApproachToo,
                tools,
                &words,
            );
            assert!(may.contains(names_it), "{may}");
            assert!(!may.contains("sent this work back"), "{may}");
            let must = ReviewChoice::MustChooseAfter { fixes: 2 };
            let must = review_prompt("Review it.", "", must, tools, &words);
            assert!(must.contains(names_it), "{must}");
            assert!(must.contains("sent this work back 2 times"), "{must}");
            assert!(!must.contains('{'), "{must}");
        }
    }
}
