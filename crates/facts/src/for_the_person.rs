use std::collections::{BTreeMap, BTreeSet, HashMap};

use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use wf::Hand;

use crate::changes::{
    Change, Held, LinkedChanges, Rivals, Worked, held_by_commits, linked_changes, on_one_line,
    rivals,
};
use crate::facts::{Facts, Source};
use crate::harness::short;
use crate::sessions::Sessions;
use crate::week::WEEK;

const MAY_STILL_GO_ON: SignedDuration = SignedDuration::from_hours(24);
const NO_TIME: &str = "no time known";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Accepted,
    Corrected,
    LeftUnfinished,
    NotKnown,
    TooEarlyToSay,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Named {
    pub pull_request: Option<u64>,
    pub commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Why {
    Landed { changes: Vec<Named> },
    RefusedWithAReason { times: u64 },
    LinesChangedByAnother { session: String, before: Named },
    EditedLaterByAnother { session: String, before: Named },
    InNoCommitAWeekLater,
    InACommitThatIsLinkedToNoChange,
    ItsLinesAreNotKnown,
    EditedNothing,
    TranscriptNotRead,
    ChangesNotRead { why: String },
    RanWithinADay,
    EditedWithinAWeek,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ForThePerson {
    pub answer: Answer,
    #[serde(flatten)]
    pub why: Why,
    pub interruptions: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub from: Option<Timestamp>,
    pub to: Option<Timestamp>,
    pub sessions: usize,
    pub accepted: usize,
    pub corrected: usize,
    pub left_unfinished: usize,
    pub not_known: usize,
    pub too_early_to_say: usize,
}

pub struct HowTheyEnded {
    pub of: Vec<ForThePerson>,
    pub weeks: Vec<Counts>,
    pub github_not_read: Option<String>,
    pub history_is_cut_short: bool,
}

struct Known<'a> {
    now: Timestamp,
    changes: &'a [Change],
    rivals: BTreeMap<&'a str, Rivals<'a>>,
    worked: HashMap<&'a str, &'a Worked>,
    held: BTreeMap<&'a str, Held>,
}

impl std::fmt::Display for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Answer::Accepted => "accepted",
            Answer::Corrected => "corrected",
            Answer::LeftUnfinished => "left unfinished",
            Answer::NotKnown => "not known",
            Answer::TooEarlyToSay => "too early to say",
        })
    }
}

impl std::fmt::Display for Named {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.pull_request, &self.commit) {
            (Some(number), _) => write!(f, "pull request #{number}"),
            (None, Some(commit)) => write!(f, "commit {}", short(commit)),
            (None, None) => f.write_str("a change"),
        }
    }
}

impl From<&Change> for Named {
    fn from(change: &Change) -> Named {
        Named {
            pull_request: change.pull_request,
            commit: change.commit.clone(),
        }
    }
}

fn times(count: u64) -> String {
    match count {
        1 => String::from("once"),
        count => format!("{count} times"),
    }
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Why::Landed { changes } => match changes.as_slice() {
                [first] => write!(f, "{first} landed"),
                [first, others @ ..] => write!(f, "{first} and {} more landed", others.len()),
                [] => f.write_str("it landed"),
            },
            Why::RefusedWithAReason { times: count } => {
                write!(
                    f,
                    "the person refused a call and said why, {}",
                    times(*count)
                )
            }
            Why::LinesChangedByAnother { session, before } => write!(
                f,
                "session {session} changed lines it wrote before {before} landed"
            ),
            Why::EditedLaterByAnother { session, before } => write!(
                f,
                "session {session} edited after it before {before} landed, and nothing read here shows that it changed the same lines"
            ),
            Why::InNoCommitAWeekLater => {
                f.write_str("no commit still here and no change held its edits a week later")
            }
            Why::InACommitThatIsLinkedToNoChange => {
                f.write_str("a commit holds its edits, but no change that landed is linked to it")
            }
            Why::ItsLinesAreNotKnown => f.write_str(
                "its transcript does not show the lines it wrote, and later commits changed the same files, so whether they hold its edits cannot be told",
            ),
            Why::EditedNothing => f.write_str("it edited no file of this checkout"),
            Why::TranscriptNotRead => f.write_str("its transcript could not be read now"),
            Why::ChangesNotRead { why } => write!(f, "the changes could not be read: {why}"),
            Why::RanWithinADay => f.write_str("it ran less than a day ago"),
            Why::EditedWithinAWeek => {
                f.write_str("it edited less than a week ago, and that has not landed")
            }
        }
    }
}

impl ForThePerson {
    pub fn in_words(&self) -> String {
        let interrupted = match self.interruptions {
            None | Some(0) => String::new(),
            Some(count) => format!("; interrupted {}", times(count)),
        };
        format!("{}: {}{interrupted}", self.answer, self.why)
    }
}

impl Counts {
    pub const COLUMNS: [&str; 8] = [
        "FROM",
        "TO",
        "SESSIONS",
        "ACCEPTED",
        "CORRECTED",
        "LEFT UNFINISHED",
        "NOT KNOWN",
        "TOO EARLY TO SAY",
    ];

    pub fn row(&self) -> Vec<String> {
        let day = |at: Option<Timestamp>| {
            at.map_or_else(
                || String::from(NO_TIME),
                |at| at.strftime("%Y-%m-%d").to_string(),
            )
        };
        let counts = [
            self.sessions,
            self.accepted,
            self.corrected,
            self.left_unfinished,
            self.not_known,
            self.too_early_to_say,
        ];
        [day(self.from), day(self.to)]
            .into_iter()
            .chain(counts.map(|count| count.to_string()))
            .collect()
    }

    fn count(&mut self, answer: Answer) {
        self.sessions += 1;
        *match answer {
            Answer::Accepted => &mut self.accepted,
            Answer::Corrected => &mut self.corrected,
            Answer::LeftUnfinished => &mut self.left_unfinished,
            Answer::NotKnown => &mut self.not_known,
            Answer::TooEarlyToSay => &mut self.too_early_to_say,
        } += 1;
    }
}

fn last_seen(facts: &Facts) -> Option<Timestamp> {
    facts.last_event.or(facts.first_event)
}

fn is_within(now: Timestamp, at: Timestamp, period: SignedDuration) -> bool {
    now.duration_since(at) < period
}

fn by_week(
    now: Timestamp,
    listed: &[Facts],
    answers: &[ForThePerson],
) -> anyhow::Result<Vec<Counts>> {
    let mut weeks: BTreeMap<Option<i32>, Counts> = BTreeMap::new();
    for (facts, answer) in listed.iter().zip(answers) {
        let ago = last_seen(facts)
            .map(|at| {
                let ago = now.duration_since(at).max(SignedDuration::ZERO);
                i32::try_from(ago.as_secs() / WEEK.as_secs())
            })
            .transpose()?;
        weeks.entry(ago).or_default().count(answer.answer);
    }
    let without_a_time = weeks.remove(&None);
    let mut told = Vec::new();
    for (ago, counts) in weeks {
        let to = ago.map(|ago| now.checked_sub(WEEK * ago)).transpose()?;
        let from = to.map(|to| to.checked_sub(WEEK)).transpose()?;
        told.push(Counts { from, to, ..counts });
    }
    told.extend(without_a_time);
    Ok(told)
}

impl Known<'_> {
    fn decide(&self, facts: &Facts) -> (Answer, Why) {
        let worked = self.worked.get(facts.session.as_str());
        let last = last_seen(facts).max(worked.and_then(|worked| worked.last));
        if last.is_some_and(|last| is_within(self.now, last, MAY_STILL_GO_ON)) {
            return (Answer::TooEarlyToSay, Why::RanWithinADay);
        }
        let Some(worked) = worked else {
            return (Answer::NotKnown, Why::TranscriptNotRead);
        };
        if worked.refusals_with_a_reason > 0 {
            let times = worked.refusals_with_a_reason;
            return (Answer::Corrected, Why::RefusedWithAReason { times });
        }
        if let Some(rivals) = self.rivals.get(facts.session.as_str()) {
            let before = |change: usize| Named::from(&self.changes[change]);
            if let Some(by) = rivals.changed_its_lines {
                let why = Why::LinesChangedByAnother {
                    session: by.session.to_owned(),
                    before: before(by.change),
                };
                return (Answer::Corrected, why);
            }
            if let Some(by) = rivals.edited_after_it {
                let why = Why::EditedLaterByAnother {
                    session: by.session.to_owned(),
                    before: before(by.change),
                };
                return (Answer::NotKnown, why);
            }
            let changes = rivals.landed.iter().copied().map(before).collect();
            return (Answer::Accepted, Why::Landed { changes });
        }
        let Some(last_edit) = worked.edits.iter().map(|edit| edit.at).max() else {
            return (Answer::NotKnown, Why::EditedNothing);
        };
        if is_within(self.now, last_edit, WEEK) {
            return (Answer::TooEarlyToSay, Why::EditedWithinAWeek);
        }
        match self.held.get(facts.session.as_str()) {
            Some(Held::ByACommit) => (Answer::NotKnown, Why::InACommitThatIsLinkedToNoChange),
            Some(Held::CannotBeTold) => (Answer::NotKnown, Why::ItsLinesAreNotKnown),
            Some(Held::ByNone) | None => (Answer::LeftUnfinished, Why::InNoCommitAWeekLater),
        }
    }
}

fn answers_from(
    now: Timestamp,
    read: &LinkedChanges,
    listed: &[Facts],
) -> anyhow::Result<Vec<ForThePerson>> {
    let rivals = rivals(&read.landed, &read.links, &read.worked);
    let asked_for: BTreeSet<&str> = listed.iter().map(|facts| facts.session.as_str()).collect();
    let linked_to_nothing: Vec<&Worked> = read
        .worked
        .iter()
        .filter(|worked| {
            let session = worked.session.as_str();
            asked_for.contains(session) && !rivals.contains_key(session)
        })
        .collect();
    let known = Known {
        now,
        changes: &read.landed,
        held: held_by_commits(&read.tree, &read.tip.reference, &linked_to_nothing)?,
        rivals,
        worked: read
            .worked
            .iter()
            .map(|worked| (worked.session.as_str(), worked))
            .collect(),
    };
    Ok(listed
        .iter()
        .map(|facts| {
            let (answer, why) = known.decide(facts);
            let worked = known.worked.get(facts.session.as_str());
            ForThePerson {
                answer,
                why,
                interruptions: worked.map(|worked| worked.interruptions),
            }
        })
        .collect())
}

fn without_the_changes(now: Timestamp, facts: &Facts, why: &str) -> ForThePerson {
    let ran_within_a_day =
        last_seen(facts).is_some_and(|last| is_within(now, last, MAY_STILL_GO_ON));
    let (answer, why) = if ran_within_a_day {
        (Answer::TooEarlyToSay, Why::RanWithinADay)
    } else {
        let why = why.to_owned();
        (Answer::NotKnown, Why::ChangesNotRead { why })
    };
    ForThePerson {
        answer,
        why,
        interruptions: None,
    }
}

pub fn how_they_ended(
    hand: &Hand<'_, ()>,
    sessions: &Sessions,
    listed: &[Facts],
    since: Option<Timestamp>,
) -> anyhow::Result<HowTheyEnded> {
    let now = hand.now();
    let began = listed
        .iter()
        .filter(|facts| facts.read_from == Source::Transcript)
        .filter_map(|facts| facts.first_event)
        .chain(since)
        .min()
        .unwrap_or(now);
    let read = linked_changes(hand, sessions, began).and_then(|read| {
        let answers = answers_from(now, &read, listed)?;
        Ok((read, answers))
    });
    let (of, github_not_read, history_is_cut_short) = match read {
        Ok((read, answers)) => (answers, read.github_not_read, read.history_is_cut_short),
        Err(error) => {
            let why = on_one_line(&format!("{error:#}"));
            let without = |facts| without_the_changes(now, facts, &why);
            (listed.iter().map(without).collect(), None, false)
        }
    };
    Ok(HowTheyEnded {
        weeks: by_week(now, listed, &of)?,
        of,
        github_not_read,
        history_is_cut_short,
    })
}

impl HowTheyEnded {
    pub fn what_may_be_missing(&self) -> Option<String> {
        let github = self.github_not_read.as_ref().map(|why| {
            format!(
                "\nGitHub could not be read, so what landed is from git alone, as last fetched. A session whose pull request was squashed or rebased may be not known or too early to say here, though it was accepted. {why}"
            )
        });
        let cut_short = self.history_is_cut_short.then(|| {
            String::from(
                "\nThis clone is shallow, so changes before its first commit are missing: git fetch --unshallow gets them",
            )
        });
        (github.is_some() || cut_short.is_some())
            .then(|| github.into_iter().chain(cut_short).collect())
    }
}
