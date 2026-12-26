use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use wf::{
    Ask, Check, Cx, Gathered, MustRunTests, NewUnit, On, Outcome, ReviewAsk, Reviewed, RunCheck,
    Said, SignedDuration, Standing, Stands, Stop, Unit, UnitId, Verdict, Wait, Workspace,
    anyhow::{self, Context},
    json,
};

use crate::drift::{Drift, DueClaim, Reads, due};
use crate::record::{EXAMPLE, RENEWED_EXAMPLE, SPLIT_EXAMPLE, is_record_path, record_path};
use crate::searches::searches_help;
use crate::snapshot::Snapshot;

pub const KIND: &str = "question";
pub const PAYLOAD_EXAMPLE: &str = r#"{"name": "bad-prices", "asks": "What does the till do with text that is no price?", "splits_into": [{"name": "parsing", "asks": "What does parse_price do with text that is no price?"}, {"name": "till", "asks": "What does the till do when parse_price gives nothing?"}]}"#;

const ROUNDS: usize = 4;
const SMALLER_RECORDS: &str = "smaller-questions.md";
const EVIDENCE_CHECK: &str = "evidence";
const RENEWS_CHECK: &str = "renews";
const CHANGED_CLAIMS: &str = "changed-claims";
const ANSWERS_CHECK: &str = "answers";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub name: String,
    pub asks: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub splits_into: Vec<Question>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks_again: Vec<DueClaim>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waits_for: Vec<UnitId>,
}

impl Question {
    pub fn path(&self) -> String {
        record_path(&self.name)
    }

    fn with_smaller(&self) -> Vec<&Question> {
        let mut all = vec![self];
        all.extend(self.splits_into.iter().flat_map(Question::with_smaller));
        all
    }

    fn refusal(&self) -> Option<String> {
        let mut names = BTreeSet::new();
        self.with_smaller().into_iter().find_map(|question| {
            let Question { name, asks, .. } = question;
            let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
            let again = !question.asks_again.is_empty();
            if again && !question.splits_into.is_empty() {
                Some(format!(
                    "the question {name} asks again about some claims and splits into smaller questions: do one, since a record that is asked again keeps its other claims"
                ))
            } else if again && !is_record_path(&question.path()) {
                Some(format!(
                    "the question {name:?} asks again about a record, and {} is no record's path",
                    question.path()
                ))
            } else if !again && (name.is_empty() || !name.chars().all(plain)) {
                Some(format!(
                    "a question is named {name:?}: its record's file has that name, so use lowercase letters, digits and dashes"
                ))
            } else if asks.trim().is_empty() || asks.contains(['\n', '\r']) {
                Some(format!("the question {name} asks {asks:?}: ask it on one line"))
            } else if !names.insert(name) {
                Some(format!(
                    "two questions are named {name}, and would write one record: give each its own name"
                ))
            } else {
                None
            }
        })
    }
}

struct Smaller<'q> {
    question: &'q Question,
    came_to: CameTo,
}

enum CameTo {
    Landed { commit: String },
    NoAnswer { why: String },
}

pub fn answer(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let question: Question = unit.payload()?;
    if let Some(why) = question.refusal() {
        return Ok(Outcome::Cant { why });
    }
    cx.wait_for_all(question.waits_for.iter().copied().map(On::Unit))?;
    if !question.asks_again.is_empty() {
        return answer_again(cx, &question);
    }
    let smaller = answers_to_smaller(cx, unit, &question)?;
    let workspace = cx.workspace()?;
    let read_first = if smaller.is_empty() {
        Vec::new()
    } else {
        vec![cx.gather(&workspace, SMALLER_RECORDS, |workspace| {
            smaller_records(workspace, &smaller)
        })?]
    };
    let work = Work {
        prompt: prompt(&question, unit, &smaller, &workspace.base),
        checks: record_checks(&question, &smaller, &workspace.base)?,
        review: review_ask(&question, &read_first),
        read_first,
    };
    land_a_record(cx, &question, &workspace, &work)
}

#[derive(Debug, Serialize, Deserialize)]
struct Changed {
    due: Vec<ChangedClaim>,
    unknown: usize,
}

#[derive(Debug, Serialize, Deserialize)]
struct ChangedClaim {
    name: String,
    why: String,
    toml: String,
}

fn answer_again(cx: &mut Cx<'_>, question: &Question) -> Result<Outcome, Stop> {
    let path = question.path();
    let workspace = cx.workspace()?;
    let changed = cx.observe(&workspace, CHANGED_CLAIMS, |workspace| {
        changed_claims(workspace, &path).map_err(|error| format!("{error:#}"))
    })?;
    if changed.due.is_empty() {
        let base = &workspace.base;
        return Ok(Outcome::finished(match changed.unknown {
            0 => format!("nothing to ask again: every claim in {path} holds at {base}"),
            unknown => format!(
                "nothing to ask again: no claim in {path} is due at {base}, and {unknown} could not be checked there"
            ),
        }));
    }
    let work = Work {
        prompt: prompt_again(question, &changed.due, &workspace.base),
        checks: vec![
            evidence_check(question)?,
            record_command(
                RENEWS_CHECK,
                vec![
                    String::from("renews"),
                    path.clone(),
                    format!("--at={}", workspace.base),
                ],
            )?,
        ],
        review: review_again(question, &changed.due),
        read_first: Vec::new(),
    };
    land_a_record(cx, question, &workspace, &work)
}

fn changed_claims(workspace: &Workspace, path: &str) -> anyhow::Result<Changed> {
    let mut drift = Drift::at(&workspace.path, &workspace.base)?;
    let record = drift
        .record(path)?
        .map_err(|why| anyhow::anyhow!("cannot ask again about {why}"))?;
    let read = drift.claims_read(&record);
    let unknown = read
        .values()
        .filter(|reads| matches!(reads, Reads::Unknown(_)))
        .count();
    let due = due(read)
        .into_iter()
        .map(|due| {
            let claim = record
                .claims()
                .find(|claim| claim.name() == due.claim)
                .with_context(|| format!("{path} holds no claim {:?}", due.claim))?;
            Ok(ChangedClaim {
                toml: claim.as_toml()?,
                name: due.claim,
                why: due.why,
            })
        })
        .collect::<anyhow::Result<_>>()?;
    Ok(Changed { due, unknown })
}

struct Work {
    prompt: String,
    read_first: Vec<Gathered>,
    checks: Vec<RunCheck>,
    review: ReviewAsk,
}

fn land_a_record(
    cx: &mut Cx<'_>,
    question: &Question,
    workspace: &Workspace,
    work: &Work,
) -> Result<Outcome, Stop> {
    let mut gate = vec![Check::may_change([question.path()])?];
    gate.extend(work.checks.iter().cloned().map(Check::Run));
    let mut feedback = String::new();
    let mut continues = None;
    for _ in 0..ROUNDS {
        let ask = Ask {
            prompt: format!("{}{feedback}", work.prompt),
            time_limit: SignedDuration::from_mins(30),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            may_run: work.checks.clone(),
            may_start: Vec::new(),
            may_prove: Vec::new(),
            read_first: work.read_first.clone(),
            worker: None,
            continues: continues.take(),
            silent_after: None,
            asks_once_for: Vec::new(),
        };
        let candidate = match cx.session_until_settled(workspace, &ask, 2)? {
            Said::Done {
                candidate, session, ..
            } => {
                continues = Some(session);
                candidate
            }
            Said::Cant { why, .. } => return Ok(Outcome::Cant { why }),
            Said::Needs { question, .. } => return Ok(Outcome::Needs { question }),
            Said::HandsBack { why, .. } | Said::Waits { report: why, .. } => {
                return Ok(Outcome::HandedBack { why });
            }
            Said::Silent => {
                return Ok(Outcome::HandedBack {
                    why: String::from("the session ended without submitting"),
                });
            }
            Said::Lost { how } => return Ok(Outcome::HandedBack { why: how }),
        };
        let checked = match cx.check(workspace, &candidate, &gate)? {
            Verdict::Pass(checked) => checked,
            Verdict::Fail(findings) => {
                feedback = format!("\n\nThe last try did not pass: {findings}");
                continue;
            }
            Verdict::NoVerdict { check, why } => {
                return Ok(Outcome::HandedBack {
                    why: format!("{check} gave no verdict: {why}"),
                });
            }
        };
        match cx.review(workspace, &candidate, &work.review)? {
            Reviewed::Pass { .. } => {}
            Reviewed::Fix { findings } | Reviewed::AnotherApproach { why: findings } => {
                feedback = format!(
                    "\n\nThe last try passed the checks, and a reviewer who read its evidence asks for these fixes:\n{findings}"
                );
                continue;
            }
            Reviewed::NoVerdict { why } => {
                return Ok(Outcome::HandedBack {
                    why: format!("the review gave no verdict: {why}"),
                });
            }
        }
        let landing = [Check::Run(evidence_check(question)?)];
        return Ok(match cx.land(workspace, checked, &landing)? {
            Ok(landed) => Outcome::Landed(landed),
            Err(refusal) => Outcome::HandedBack {
                why: format!("the record did not land: {}", refusal.describe()),
            },
        });
    }
    Ok(Outcome::Needs {
        question: format!(
            "{ROUNDS} rounds gave no record that passes the checks and the review. Ask it another way, or split it?{feedback}"
        ),
    })
}

fn answers_to_smaller<'q>(
    cx: &mut Cx<'_>,
    unit: &Unit,
    question: &'q Question,
) -> Result<Vec<Smaller<'q>>, Stop> {
    let mut asked = Vec::new();
    for smaller in &question.splits_into {
        let id = cx.add_unit(
            &smaller.name,
            &NewUnit {
                title: &smaller.asks,
                body: &format!(
                    "One of the smaller questions that this one was split into: {}",
                    question.asks
                ),
                kind: KIND,
                payload: Some(&json!(smaller)),
                labels: &unit.labels,
                priority: unit.priority,
                ..NewUnit::default()
            },
        )?;
        asked.push((On::Unit(id), smaller));
    }
    let mut left: Vec<On> = asked.iter().map(|(on, _)| on.clone()).collect();
    let mut settled: Vec<Standing> = Vec::new();
    while !left.is_empty() {
        let woke = cx.wait_on(Wait {
            on: left,
            wake_on_stalled: true,
            give_up_after: None,
        })?;
        let (going, ended): (Vec<_>, Vec<_>) = woke
            .things
            .into_iter()
            .partition(|thing| matches!(thing.stands, Stands::Going { .. }));
        settled.extend(ended);
        left = going.into_iter().map(|thing| thing.on).collect();
    }
    Ok(asked
        .into_iter()
        .filter_map(|(on, question)| {
            let standing = settled.iter().find(|thing| thing.on == on)?;
            Some(Smaller {
                question,
                came_to: CameTo::of(&standing.stands),
            })
        })
        .collect())
}

impl CameTo {
    fn of(stands: &Stands) -> CameTo {
        match stands {
            Stands::Done {
                landed: Some(commit),
                ..
            } => CameTo::Landed {
                commit: commit.clone(),
            },
            other => CameTo::NoAnswer {
                why: other.to_string(),
            },
        }
    }
}

fn smaller_records(workspace: &Workspace, smaller: &[Smaller<'_>]) -> anyhow::Result<String> {
    let mut said = String::new();
    for Smaller { question, came_to } in smaller {
        let path = question.path();
        said.push_str(&format!("# {path}: {}\n\n", question.asks));
        match came_to {
            CameTo::Landed { commit } => {
                let text = match Snapshot::at(&workspace.path, commit)? {
                    Some(snapshot) => snapshot.file(&path)?,
                    None => None,
                }
                .with_context(|| {
                    format!("{path} is no file at {commit}, where its question landed")
                })?;
                said.push_str(&format!(
                    "Landed at {commit}:\n\n````toml\n{}\n````\n\n",
                    text.trim_end()
                ));
            }
            CameTo::NoAnswer { why } => {
                said.push_str(&format!("Got no answer: {why}\n\n"));
            }
        }
    }
    Ok(said)
}

fn record_checks(
    question: &Question,
    smaller: &[Smaller<'_>],
    at: &str,
) -> Result<Vec<RunCheck>, Stop> {
    let mut answers = vec![
        String::from("answers"),
        question.path(),
        format!("--asks={}", question.asks),
        format!("--at={at}"),
    ];
    answers.extend(smaller.iter().map(|smaller| {
        let path = smaller.question.path();
        match &smaller.came_to {
            CameTo::Landed { commit } => format!("--landed={path}@{commit}"),
            CameTo::NoAnswer { .. } => format!("--unanswered={path}"),
        }
    }));
    Ok(vec![
        evidence_check(question)?,
        record_command(ANSWERS_CHECK, answers)?,
    ])
}

fn evidence_check(question: &Question) -> Result<RunCheck, Stop> {
    record_command(EVIDENCE_CHECK, vec![String::from("check"), question.path()])
}

fn record_command(name: &str, args: Vec<String>) -> Result<RunCheck, Stop> {
    let this = wf::executable().map_err(|error| Stop::ObserveFailed {
        name: String::from("the factory's own path"),
        why: error.to_string(),
    })?;
    let mut command = vec![this.to_string_lossy().into_owned(), String::from("record")];
    command.extend(args);
    Ok(RunCheck {
        name: name.to_owned(),
        command,
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
    })
}

fn prompt(question: &Question, unit: &Unit, smaller: &[Smaller<'_>], at: &str) -> String {
    let path = question.path();
    let context = match unit.body.trim() {
        "" => String::new(),
        body => format!("\n\n{body}"),
    };
    let mut asked = format!(
        "Find out the answer to this question about this repository, and write down what you found in {path}. Change no other file.\n\n{}{context}\n\nTake all evidence from commit {at}, and give that as the record's `commit`. Write as observed only what a quote or a search shows, name what each inferred claim rests on, and write what you could not find out as an [[unknown]] with what would settle it: a record of unknowns is an answer too. Submit cant only when you can say nothing at all.\n\n{}\n\nThe format, in a record about another repository:\n\n```toml\n{EXAMPLE}```",
        question.asks,
        searches_help(),
    );
    if !smaller.is_empty() {
        asked.push_str(&format!(
            "\n\nThis question was split into smaller ones. What each came to, with its record as it landed, is in the gathered {SMALLER_RECORDS}. Build on them rather than finding it all out again:\n- Cite a claim of theirs with [[cited]]: its `says` word for word, `held_as` as their record holds it, and the commit their record landed at. Rest your own inferred claims on it by the name you give it.\n- Cite something from each that found something.\n- For each that got no answer, or found only unknowns, write an [[unknown]] with its record's path in `left_by`.\n- Where two contradict each other, keep both cited and write an [[unknown]] that names both in `between`. Rest no claim on one side of it.\n\nThe record of a question that was split:\n\n```toml\n{SPLIT_EXAMPLE}```"
        ));
    }
    asked
}

fn review_ask(question: &Question, read_first: &[Gathered]) -> ReviewAsk {
    let mut prompt = format!(
        "Review {}, the record of what an investigation of this question found: {}\n\nChecks already hold that each quote, search result and citation is what the record says it is. Judge what they cannot:\n- For each [[inferred]] claim, read the claims it rests on and their evidence. Does it follow from those alone? If it needs a fact that no claim holds, or says more than they show, ask for a fix that names the claim.\n- Does an [[observed]] or [[absent]] claim say more than its evidence shows?\n- Does the record answer the question, or say in an [[unknown]] what is missing?",
        question.path(),
        question.asks,
    );
    if !read_first.is_empty() {
        prompt.push_str(&format!(
            "\n- It was split into smaller questions, whose records are in the gathered {SMALLER_RECORDS}. Where two of them contradict each other, both claims must be cited, an [[unknown]] must name both in `between`, and no inferred claim may take a side.\n- Does the [[unknown]] for a question that got no answer say what stays open because of it?"
        ));
    }
    prompt.push_str(
        "\n\nIn your report, name each inferred claim and say whether its evidence supports it.",
    );
    ReviewAsk {
        prompt,
        read_first: read_first.to_vec(),
        time_limit: SignedDuration::from_mins(15),
        worker: None,
        asks_what_else: false,
        another_approach: None,
    }
}

fn claims_shown(due: &[ChangedClaim]) -> String {
    let shown: Vec<String> = due
        .iter()
        .map(|claim| {
            format!(
                "Claim {:?} is due: {}\n\n````toml\n{}\n````",
                claim.name,
                claim.why,
                claim.toml.trim_end()
            )
        })
        .collect();
    shown.join("\n\n")
}

fn prompt_again(question: &Question, due: &[ChangedClaim], at: &str) -> String {
    let path = question.path();
    format!(
        "{path} records what an investigation of this question about this repository found:\n\n{}\n\nThe repository changed since. Find out again only what these claims say, and add what holds now to {path}. Change no other file.\n\n{}\n\nNo other claim's evidence was found to have changed, so do not look into those again.\n- Keep all that the record holds word for word, the claims above included, and its `question` and `commit` too.\n- For each claim above, write what holds now as a new claim beside it, with a name of its own and `replaces` naming the old one. When it still holds and only its evidence changed, the new claim says the same with new evidence. When you cannot find out what holds now, an [[unknown]] with `replaces` takes its place.\n- Take all new evidence from commit {at}, and give each new claim that has evidence `at = \"{at}\"`.\n- Rest a new inferred claim on claims that still stand, never on a replaced one.\n- Where a claim cites a record that has replaced what it cites, cite what replaced it, with {at} as the citation's `commit`.\n- Where the cited record holds no claim that replaced what a claim cites, do not cite that again: write a claim with evidence of its own from this repository, or an [[unknown]] when you cannot find out what holds now.\n\n{}\n\nThe format, in a record about another repository whose claims were replaced:\n\n```toml\n{RENEWED_EXAMPLE}```",
        question.asks,
        claims_shown(due),
        searches_help(),
    )
}

fn review_again(question: &Question, due: &[ChangedClaim]) -> ReviewAsk {
    ReviewAsk {
        prompt: format!(
            "Review what was added to {}, the record of what an investigation of this question found: {}\n\nThe evidence of these claims changed, and new ones replace them:\n\n{}\n\nChecks already hold that each old claim is kept as it was, that each of these is replaced, that no new claim is itself due, and that each quote, search result and citation is what the record says it is. Judge only the new claims, and what checks cannot:\n- Does each say what holds now of what the claim it replaces was about?\n- Does each new [[inferred]] claim follow from the claims it rests on alone?\n- Does a new [[observed]] or [[absent]] claim say more than its evidence shows?\n- Is a new [[unknown]] one that the repository could settle?\n\nIn your report, name each new inferred claim and say whether its evidence supports it.",
            question.path(),
            question.asks,
            claims_shown(due),
        ),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(15),
        worker: None,
        asks_what_else: false,
        another_approach: None,
    }
}

#[cfg(test)]
mod tests {
    use super::{PAYLOAD_EXAMPLE, Question};

    fn question(payload: &str) -> Question {
        serde_json::from_str(payload).unwrap()
    }

    #[test]
    fn the_payload_the_help_shows_is_a_question_that_can_be_asked() {
        let example = question(PAYLOAD_EXAMPLE);
        assert_eq!(example.refusal(), None);
        assert_eq!(example.with_smaller().len(), 3);
    }

    #[test]
    fn two_questions_that_would_write_one_record_are_refused_however_deep() {
        let nested = question(
            r#"{"name": "a", "asks": "?", "splits_into": [{"name": "b", "asks": "?", "splits_into": [{"name": "a", "asks": "?"}]}]}"#,
        );
        assert!(
            nested
                .refusal()
                .unwrap()
                .contains("two questions are named a")
        );
    }

    #[test]
    fn a_name_that_is_no_file_name_and_a_question_that_is_blank_are_refused() {
        for (payload, words) in [
            (r#"{"name": "../a", "asks": "?"}"#, "lowercase letters"),
            (r#"{"name": "", "asks": "?"}"#, "lowercase letters"),
            (r#"{"name": "a", "asks": " "}"#, "on one line"),
        ] {
            let refusal = question(payload).refusal().unwrap();
            assert!(refusal.contains(words), "{refusal}");
        }
    }

    #[test]
    fn a_question_asked_again_takes_the_name_its_record_has_and_does_not_split() {
        let again = r#""asks_again": [{"claim": "c", "why": "it moved"}]"#;
        let named = |name: &str, more: &str| {
            question(&format!(
                r#"{{"name": "{name}", "asks": "?", {again}{more}}}"#
            ))
            .refusal()
        };
        assert_eq!(named("Bad_Prices", ""), None);
        assert!(named("../a", "").unwrap().contains("no record's path"));
        let split = r#", "splits_into": [{"name": "b", "asks": "?"}]"#;
        assert!(named("a", split).unwrap().contains("splits into"));
    }
}
