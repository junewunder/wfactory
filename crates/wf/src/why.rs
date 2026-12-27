use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use strum::IntoEnumIterator;
use tracker::UnitId;

use crate::output::Render;
use crate::status::InLine;

const AHEAD_SHOWN: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, strum::Display, strum::EnumIter)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Reason {
    Done,
    Dropped,
    Taken,
    Waiting,
    Stuck,
    Parked,
    Closed,
    Unlabelled,
    NotListed,
    PastTheListing,
    ListingNotRead,
    Prerequisite,
    OthersWords,
    LabelNotCounted,
    FactoryHold,
    HeldElsewhere,
    ClosingDraft,
    LeftRunning,
    KeptForItsSession,
    NoRun,
    NoLane,
    OtherLabels,
    ApprovedByOthers,
    StopTime,
    LanesDown,
    HeldByHand,
    HeldByUp,
    OutsideHours,
    Finishing,
    RunMoves,
    LandingQueueFull,
    WontFit,
    UsagePause,
    GithubOutage,
    GithubLimit,
}

impl Reason {
    pub fn words() -> String {
        Reason::iter()
            .map(|reason| reason.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lasts {
    Until(Timestamp),
    WhileOthersWork,
    UntilSomeoneActs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Held {
    pub reason: Reason,
    pub why: String,
    pub ends_when: String,
    pub until: Option<Timestamp>,
    #[serde(skip)]
    lasts: Lasts,
}

impl Held {
    pub fn new(
        reason: Reason,
        lasts: Lasts,
        why: impl Into<String>,
        ends_when: impl Into<String>,
    ) -> Held {
        Held {
            reason,
            why: why.into(),
            ends_when: ends_when.into(),
            until: match lasts {
                Lasts::Until(until) => Some(until),
                Lasts::WhileOthersWork | Lasts::UntilSomeoneActs => None,
            },
            lasts,
        }
    }

    pub fn longest_first(held: &mut [Held], work_takes: SignedDuration, now: Timestamp) {
        held.sort_by_key(|held| {
            std::cmp::Reverse(match held.lasts {
                Lasts::Until(until) => until,
                Lasts::WhileOthersWork => now.saturating_add(work_takes).unwrap_or(now),
                Lasts::UntilSomeoneActs => Timestamp::MAX,
            })
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListingRead {
    pub repo: String,
    pub label: String,
    pub at: Timestamp,
    pub age_seconds: i64,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Why {
    pub asked: String,
    pub title: Option<String>,
    pub unit: Option<UnitId>,
    pub state: Option<String>,
    pub held_by: Vec<Held>,
    pub ahead: Option<Vec<InLine>>,
    pub listed: Vec<ListingRead>,
    pub notes: Vec<String>,
}

pub fn minute(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

fn place(ahead: Option<&[InLine]>) -> String {
    let Some(ahead) = ahead else {
        return String::from("nothing holds it back, and how many are ahead of it is not known\n");
    };
    let mut text = match ahead.len() {
        0 => {
            return String::from(
                "nothing holds it back and nothing is ahead of it: the next free lane takes it\n",
            );
        }
        1 => String::from("nothing holds it back: lanes take 1 before it\n"),
        n => format!("nothing holds it back: lanes take {n} before it, in this order\n"),
    };
    for line in ahead.iter().take(AHEAD_SHOWN) {
        let who = match (&line.issue, line.unit) {
            (Some(issue), Some(unit)) => format!("{issue} {:?} (unit {unit})", line.title),
            (Some(issue), None) => format!("{issue} {:?}", line.title),
            (None, Some(unit)) => format!("unit {unit} {:?}", line.title),
            (None, None) => format!("{:?}", line.title),
        };
        text.push_str(&format!("  {who}\n"));
    }
    if ahead.len() > AHEAD_SHOWN {
        text.push_str(&format!("  {} more\n", ahead.len() - AHEAD_SHOWN));
    }
    text
}

impl Render for Why {
    fn human(&self) -> String {
        let mut text = self.asked.clone();
        if let Some(title) = &self.title {
            text.push_str(&format!(" {title:?}"));
        }
        match (self.unit, &self.state) {
            (Some(unit), Some(state)) => text.push_str(&format!(", unit {unit}, {state}\n")),
            _ => text.push_str(", no unit yet\n"),
        }
        match self.held_by.len() {
            0 => text.push_str(&place(self.ahead.as_deref())),
            1 => text.push_str("held back by 1 reason\n"),
            n => text.push_str(&format!(
                "held back by {n} reasons, the one likely to last longest first\n"
            )),
        }
        for held in &self.held_by {
            text.push_str(&format!(
                "  {}: {}\n    ends when {}\n",
                held.reason, held.why, held.ends_when
            ));
        }
        for listed in &self.listed {
            text.push_str(&format!(
                "GitHub's open issues labelled {} in {} are read as listed at {}, {:#} ago\n",
                listed.label,
                listed.repo,
                minute(listed.at),
                SignedDuration::from_secs(listed.age_seconds)
            ));
        }
        for note in &self.notes {
            text.push_str(&format!("{note}\n"));
        }
        text
    }
}
