use std::path::Path;
use std::str::FromStr;

use jiff::Timestamp;
use machines::review_finding::{Event, State};
use rusqlite::{Connection, OptionalExtension, Row, ToSql, params};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::json;
use store::{Change, Store};
use tracker::OWNER_ACTOR;

use crate::Error;
use crate::git::{Git, ToolError};
use crate::owner::OwnerScope;
use crate::tools::SESSION_ACTOR;
use crate::tree_asked::tree_mark;

pub const FINDINGS_TOOL: &str = "review_findings";
pub const SETTLE_FINDING: &str = "settle-finding";

const REVIEW_ACTOR: &str = "review";
const NO_BRANCH: &str = "HEAD";
const COLUMNS: &str = "review_finding.id, review_finding.review, file, finding, review_finding.state, claimed, claim, claimed_at, by_review, answer, answered_at";

fn in_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FoundInReview {
    pub file: String,
    pub finding: String,
}

impl FromStr for FoundInReview {
    type Err = String;

    fn from_str(text: &str) -> Result<FoundInReview, String> {
        text.split_once(": ")
            .map(|(file, finding)| FoundInReview {
                file: in_one_line(file),
                finding: in_one_line(finding),
            })
            .filter(|found| !found.is_blank())
            .ok_or_else(|| {
                format!("write a finding as FILE: SENTENCE, where SENTENCE says what is wrong and why; found {text:?}")
            })
    }
}

impl FoundInReview {
    fn is_blank(&self) -> bool {
        self.file.trim().is_empty() || self.finding.trim().is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingStands {
    Settled,
    StillOpen,
}

impl FindingStands {
    pub const ALL: [FindingStands; 2] = [FindingStands::Settled, FindingStands::StillOpen];

    pub fn name(self) -> &'static str {
        match self {
            FindingStands::Settled => "settled",
            FindingStands::StillOpen => "still_open",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FindingAnswer {
    pub number: i64,
    pub answer: FindingStands,
    pub reason: String,
}

impl FromStr for FindingAnswer {
    type Err = String;

    fn from_str(text: &str) -> Result<FindingAnswer, String> {
        let read = || {
            let mut parts = text.splitn(3, ':').map(str::trim);
            let number = parts.next()?.parse().ok()?;
            let said = parts.next()?;
            let answer = FindingStands::ALL
                .into_iter()
                .find(|answer| answer.name() == said)?;
            let reason = in_one_line(parts.next()?);
            (!reason.is_empty()).then_some(FindingAnswer {
                number,
                answer,
                reason,
            })
        };
        read().ok_or_else(|| {
            format!("write an answer as NUMBER: ANSWER: REASON, where NUMBER is the finding's and ANSWER is settled or still_open; found {text:?}")
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReviewLists {
    pub(crate) found: Vec<FoundInReview>,
    pub(crate) answers: Vec<FindingAnswer>,
}

impl ReviewLists {
    pub(crate) fn leaves_one_open(&self) -> bool {
        self.answers
            .iter()
            .any(|answer| answer.answer == FindingStands::StillOpen)
    }

    pub(crate) fn asks_for_nothing(&self) -> bool {
        self.found.is_empty() && !self.leaves_one_open()
    }

    pub(crate) fn has_a_blank_finding(&self) -> bool {
        self.found.iter().any(FoundInReview::is_blank)
    }

    pub(crate) fn in_words(&self) -> String {
        let found = self.found.iter().map(|found| {
            format!(
                "- {}: {}",
                in_one_line(&found.file),
                in_one_line(&found.finding)
            )
        });
        let still_open = self
            .answers
            .iter()
            .filter(|answer| answer.answer == FindingStands::StillOpen)
            .map(|answer| {
                format!(
                    "- finding {} is still open: {}",
                    answer.number,
                    in_one_line(&answer.reason)
                )
            });
        found.chain(still_open).collect::<Vec<_>>().join("\n")
    }

    pub(crate) fn answers_all_it_was_given(
        &self,
        conn: &Connection,
        given: &[i64],
    ) -> Result<(), Error> {
        for (at, answer) in self.answers.iter().enumerate() {
            let number = answer.number;
            if !given.contains(&number) {
                return Err(Error::FindingNotGiven {
                    number,
                    given: numbers(given),
                });
            }
            if self.answers[..at]
                .iter()
                .any(|other| other.number == number)
            {
                return Err(Error::FindingAnsweredTwice { number });
            }
            if answer.reason.trim().is_empty() {
                return Err(Error::FindingWithoutReason { number });
            }
        }
        let mut left = Vec::new();
        for number in given {
            let is_answered = self.answers.iter().any(|answer| answer.number == *number);
            if !is_answered && load(conn, *number)?.state != State::Settled {
                left.push(*number);
            }
        }
        match left.is_empty() {
            true => Ok(()),
            false => Err(Error::FindingsNotAnswered {
                left: numbers(&left),
            }),
        }
    }
}

pub(crate) fn numbers(of: &[i64]) -> String {
    match of {
        [] => String::from("none"),
        _ => of.iter().map(i64::to_string).collect::<Vec<_>>().join(", "),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimKind {
    Fixed,
    Disputed,
}

impl ClaimKind {
    pub const ALL: [ClaimKind; 2] = [ClaimKind::Fixed, ClaimKind::Disputed];

    pub fn name(self) -> &'static str {
        match self {
            ClaimKind::Fixed => "fixed",
            ClaimKind::Disputed => "disputed",
        }
    }

    fn event(self) -> Event {
        match self {
            ClaimKind::Fixed => Event::SessionClaimsFixed,
            ClaimKind::Disputed => Event::SessionDisputes,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FindingClaim {
    pub number: i64,
    pub claim: ClaimKind,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionsClaim {
    pub claim: ClaimKind,
    pub reason: String,
    pub at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LastAnswer {
    pub review: Option<i64>,
    pub reason: String,
    pub at: Timestamp,
}

fn by_its_name<S: Serializer>(state: &State, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(state)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewFinding {
    pub number: i64,
    pub review: i64,
    pub file: String,
    pub finding: String,
    #[serde(serialize_with = "by_its_name")]
    pub state: State,
    pub claim: Option<SessionsClaim>,
    pub answer: Option<LastAnswer>,
}

impl ReviewFinding {
    pub fn is_settled(&self) -> bool {
        self.state == State::Settled
    }

    pub(crate) fn waits_for_a_review(&self) -> bool {
        matches!(self.state, State::ClaimedFixed | State::Disputed)
    }

    pub fn in_words(&self) -> String {
        let stands = match self.state {
            State::Open => "open",
            State::ClaimedFixed => "claimed fixed, until a review or a person says so",
            State::Disputed => "disputed, until a review or a person settles it",
            State::Settled => "settled",
        };
        let claim = self.claim.as_ref().map(|said| {
            let claimed = match said.claim {
                ClaimKind::Fixed => "said it is fixed",
                ClaimKind::Disputed => "disputed it",
            };
            (said.at, format!("The session {claimed}: {}", said.reason))
        });
        let answer = self.answer.as_ref().map(|said| {
            let who = match said.review {
                Some(review) => format!("Review {review}"),
                None => String::from("A person"),
            };
            let read_before_the_claim = self.waits_for_a_review()
                && self.claim.as_ref().is_some_and(|claim| said.at > claim.at);
            let answered = match (self.is_settled(), read_before_the_claim) {
                (true, _) => "settled it",
                (false, true) => "read the files from before that and left it open",
                (false, false) => "left it open",
            };
            (said.at, format!("{who} {answered}: {}", said.reason))
        });
        let mut said: Vec<(Timestamp, String)> = claim.into_iter().chain(answer).collect();
        said.sort_by_key(|(at, _)| *at);
        let said: String = said
            .into_iter()
            .map(|(_, words)| format!("\n  {words}"))
            .collect();
        format!(
            "- Finding {}, {} ({stands}): {}{said}",
            self.number, self.file, self.finding
        )
    }
}

pub fn findings_in_words<'f>(findings: impl IntoIterator<Item = &'f ReviewFinding>) -> String {
    findings
        .into_iter()
        .map(ReviewFinding::in_words)
        .collect::<Vec<_>>()
        .join("\n")
}

struct StoredFinding {
    finding: ReviewFinding,
    state: String,
}

pub(crate) fn at(ms: i64) -> Timestamp {
    Timestamp::from_millisecond(ms).unwrap_or_default()
}

impl StoredFinding {
    fn read(row: &Row<'_>) -> rusqlite::Result<StoredFinding> {
        let claimed: Option<String> = row.get(5)?;
        let claim = ClaimKind::ALL
            .into_iter()
            .find(|claim| claimed.as_deref() == Some(claim.name()));
        let claim = match claim {
            Some(claim) => Some(SessionsClaim {
                claim,
                reason: row.get(6)?,
                at: at(row.get(7)?),
            }),
            None => None,
        };
        let answer = match row.get::<_, Option<String>>(9)? {
            Some(reason) => Some(LastAnswer {
                review: row.get(8)?,
                reason,
                at: at(row.get(10)?),
            }),
            None => None,
        };
        Ok(StoredFinding {
            finding: ReviewFinding {
                number: row.get(0)?,
                review: row.get(1)?,
                file: row.get(2)?,
                finding: row.get(3)?,
                state: State::Open,
                claim,
                answer,
            },
            state: row.get(4)?,
        })
    }

    fn into_finding(self) -> Result<ReviewFinding, Error> {
        let number = self.finding.number;
        let state = State::from_str(&self.state).map_err(|_| Error::NoSuchFinding { number })?;
        Ok(ReviewFinding {
            state,
            ..self.finding
        })
    }
}

fn load(conn: &Connection, number: i64) -> Result<ReviewFinding, Error> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM review_finding WHERE id = ?1"),
        params![number],
        StoredFinding::read,
    )
    .optional()?
    .ok_or(Error::NoSuchFinding { number })?
    .into_finding()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReviewedPlace {
    pub(crate) work_tree: String,
    pub(crate) branch: String,
}

impl ReviewedPlace {
    pub(crate) fn of(git: &Git<'_>, checkout: &Path) -> Result<ReviewedPlace, ToolError> {
        let on = git.ran(checkout, &["symbolic-ref", "--short", "--quiet", "HEAD"])?;
        let branch = on.stdout.trim();
        Ok(ReviewedPlace {
            work_tree: tree_mark(checkout),
            branch: match on.code {
                Some(0) if !branch.is_empty() => branch.to_owned(),
                _ => String::from(NO_BRANCH),
            },
        })
    }

    fn findings(
        &self,
        conn: &Connection,
        which: &str,
        with: &[&dyn ToSql],
    ) -> Result<Vec<ReviewFinding>, Error> {
        let mut values: Vec<&dyn ToSql> = vec![&self.work_tree, &self.branch];
        values.extend(with);
        conn.prepare(&format!(
            "SELECT {COLUMNS} FROM review_finding
             JOIN asked_review ON asked_review.id = review_finding.review
             WHERE work_tree = ?1 AND branch = ?2 AND ({which})
             ORDER BY review_finding.id"
        ))?
        .query_map(&values[..], StoredFinding::read)?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(StoredFinding::into_finding)
        .collect()
    }

    pub(crate) fn not_settled(&self, conn: &Connection) -> Result<Vec<ReviewFinding>, Error> {
        self.findings(conn, "review_finding.state != 'settled'", &[])
    }

    pub(crate) fn not_settled_or_answered_by(
        &self,
        conn: &Connection,
        review: i64,
    ) -> Result<Vec<ReviewFinding>, Error> {
        self.findings(
            conn,
            "review_finding.state != 'settled' OR by_review = ?3",
            &[&review],
        )
    }
}

pub(crate) fn keep_what_a_review_listed(
    change: &mut Change<'_>,
    (review, started_at): (i64, Timestamp),
    lists: &ReviewLists,
    now: Timestamp,
) -> Result<(), Error> {
    for answer in &lists.answers {
        let finding = load(change.sql(), answer.number)?;
        if finding.is_settled() {
            continue;
        }
        let claimed_since = finding.waits_for_a_review()
            && finding
                .claim
                .as_ref()
                .is_some_and(|claim| claim.at > started_at);
        let event = match answer.answer {
            FindingStands::Settled => Event::ReviewSettles,
            FindingStands::StillOpen if claimed_since => Event::ReviewLeavesClaim,
            FindingStands::StillOpen => Event::ReviewReopens,
        };
        let by = AnsweredBy {
            review: Some(review),
            actor: REVIEW_ACTOR,
        };
        answered(
            change,
            (finding.number, finding.state),
            event,
            (by, &answer.reason),
            now,
        )?;
    }
    for found in &lists.found {
        change.sql().execute(
            "INSERT INTO review_finding (review, file, finding, state) VALUES (?1, ?2, ?3, ?4)",
            params![
                review,
                in_one_line(&found.file),
                in_one_line(&found.finding),
                <State as machines::Machine>::INITIAL.to_string()
            ],
        )?;
    }
    Ok(())
}

struct AnsweredBy {
    review: Option<i64>,
    actor: &'static str,
}

fn answered(
    change: &mut Change<'_>,
    (number, from): (i64, State),
    event: Event,
    (by, reason): (AnsweredBy, &str),
    now: Timestamp,
) -> Result<(), Error> {
    let reason = in_one_line(reason);
    let detail = json!({ "review": by.review });
    let to = change.transition(number, from, event, by.actor, &reason, detail, now)?;
    change.sql().execute(
        "UPDATE review_finding SET state = ?2, by_review = ?3, answer = ?4, answered_at = ?5 WHERE id = ?1",
        params![number, to.to_string(), by.review, reason, now.as_millisecond()],
    )?;
    Ok(())
}

pub fn settle_finding(
    store: &mut Store,
    number: i64,
    reason: &str,
    now: Timestamp,
) -> Result<ReviewFinding, Error> {
    if reason.trim().is_empty() {
        return Err(Error::FindingWithoutReason { number });
    }
    let mut change = store.change()?;
    let finding = load(change.sql(), number)?;
    if finding.is_settled() {
        return Err(Error::FindingIsSettled { number });
    }
    let by = AnsweredBy {
        review: None,
        actor: OWNER_ACTOR,
    };
    answered(
        &mut change,
        (number, finding.state),
        Event::PersonSettles,
        (by, reason),
        now,
    )?;
    let settled = load(change.sql(), number)?;
    change.commit()?;
    Ok(settled)
}

impl OwnerScope {
    pub fn review_findings(&self, store: &Store) -> Result<Vec<ReviewFinding>, Error> {
        let git = Git::limited_to(crate::DEFAULT_GIT_LIMIT);
        ReviewedPlace::of(&git, &self.checkout)?.not_settled(store.sql()?)
    }

    pub fn claim_findings(
        &self,
        store: &mut Store,
        claims: &[FindingClaim],
        now: Timestamp,
    ) -> Result<(), Error> {
        let git = Git::limited_to(crate::DEFAULT_GIT_LIMIT);
        let place = ReviewedPlace::of(&git, &self.checkout)?;
        let mut change = store.change()?;
        for claimed in claims {
            let number = claimed.number;
            let reason = in_one_line(&claimed.reason);
            if reason.is_empty() {
                return Err(Error::FindingWithoutReason { number });
            }
            let here = place.not_settled(change.sql())?;
            let Some(finding) = here.iter().find(|finding| finding.number == number) else {
                let here: Vec<i64> = here.iter().map(|finding| finding.number).collect();
                return Err(Error::NoFindingToClaim {
                    number,
                    here: numbers(&here),
                });
            };
            let to = change.transition(
                number,
                finding.state,
                claimed.claim.event(),
                SESSION_ACTOR,
                &reason,
                json!({}),
                now,
            )?;
            change.sql().execute(
                "UPDATE review_finding SET state = ?2, claimed = ?3, claim = ?4, claimed_at = ?5 WHERE id = ?1",
                params![
                    number,
                    to.to_string(),
                    claimed.claim.name(),
                    reason,
                    now.as_millisecond()
                ],
            )?;
        }
        change.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{FindingAnswer, FindingStands, FoundInReview};

    #[test]
    fn a_finding_is_read_from_its_file_and_its_sentence() {
        let found: FoundInReview = "src/bell.rs:3: it rings:\n twice".parse().unwrap();
        assert_eq!(
            (found.file.as_str(), found.finding.as_str()),
            ("src/bell.rs:3", "it rings: twice")
        );
        for refused in ["it rings", "src/bell.rs: ", ": it rings"] {
            let why = refused.parse::<FoundInReview>().unwrap_err();
            assert!(why.contains("FILE: SENTENCE"), "{why}");
        }
    }

    #[test]
    fn an_answer_is_read_from_its_number_its_word_and_its_reason() {
        assert_eq!(
            "12: still_open: it rings: twice".parse(),
            Ok(FindingAnswer {
                number: 12,
                answer: FindingStands::StillOpen,
                reason: String::from("it rings: twice"),
            })
        );
        for refused in [
            "12: settled",
            "12: settled: ",
            "12: fixed: x",
            "a: settled: x",
        ] {
            let why = refused.parse::<FindingAnswer>().unwrap_err();
            assert!(why.contains("NUMBER: ANSWER: REASON"), "{why}");
        }
    }
}
