use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::Serialize;
use store::Store;
use tracker::{LabelFilter, QueueCap, QueueHeld, Run, Tracker, Wait};

use super::{Status, clock_time};

const LONGEST_REASON: usize = 400;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FailedLookLine {
    pub kind: String,
    pub lanes: Vec<String>,
    #[serde(flatten)]
    pub look: lane::FailedLook,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GithubSignIn {
    pub host: String,
    pub since: Timestamp,
    pub command: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LandingQueueFull {
    pub cap: u32,
    pub cap_is_the_runs: bool,
    #[serde(flatten)]
    pub held_by: QueueHeld,
    pub on_the_owner: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub on_others: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unconfirmed: Vec<String>,
    #[serde(skip)]
    says: String,
}

fn in_brief(why: &str) -> String {
    let line = why.split_whitespace().collect::<Vec<_>>().join(" ");
    let letters = line.chars().count();
    if letters <= LONGEST_REASON {
        return line;
    }
    let end: String = line.chars().skip(letters - LONGEST_REASON).collect();
    format!("...{end}")
}

impl FailedLookLine {
    pub(super) fn line(&self) -> String {
        format!(
            "the last look for work of kind {} failed at {} ({} in a row since {}){}: {}\n",
            self.kind,
            clock_time(self.look.at),
            match self.look.in_a_row {
                1 => String::from("1 failure"),
                n => format!("{n} failures"),
            },
            clock_time(self.look.since),
            match self.lanes.as_slice() {
                [] => String::new(),
                idle => format!(" and leaves {} idle", idle.join(", ")),
            },
            in_brief(&self.look.why)
        )
    }

    pub(super) fn idle(&self) -> String {
        format!(
            "its looks for work fail since {}: {}",
            clock_time(self.look.since),
            in_brief(&self.look.why)
        )
    }

    pub(super) fn cause(&self) -> String {
        format!(
            "Every look for work of kind {} fails since {}, which leaves {} idle: {}",
            self.kind,
            self.look.since,
            self.lanes.join(", "),
            in_brief(&self.look.why)
        )
    }

    fn sign_in(&self) -> Option<GithubSignIn> {
        let host = self.look.signed_out_of.clone()?;
        Some(GithubSignIn {
            since: self.look.since,
            command: format!("gh auth login --hostname {host}"),
            host,
        })
    }
}

impl GithubSignIn {
    pub(super) fn says(&self) -> String {
        format!(
            "gh has no sign-in for {} that works for the lanes: run {}, or replace the GH_TOKEN they are given if they have one. The lanes look again by themselves.",
            self.host, self.command
        )
    }

    pub(super) fn line(&self) -> String {
        format!("  since {}, {}\n", clock_time(self.since), self.says())
    }
}

impl LandingQueueFull {
    fn of(wait: Wait) -> Option<LandingQueueFull> {
        let says = wait.to_string();
        let (cap, held_by, on_the_owner, on_others, unconfirmed) = match wait {
            Wait::QueueFull { cap, held_by } => (cap, held_by, Vec::new(), Vec::new(), Vec::new()),
            Wait::QueueFullOnTheOwner {
                cap,
                held_by,
                on_the_owner,
                on_others,
                unconfirmed,
            } => (cap, held_by, on_the_owner, on_others, unconfirmed),
            _ => return None,
        };
        Some(LandingQueueFull {
            cap: cap.number(),
            cap_is_the_runs: matches!(cap, QueueCap::Runs(_)),
            held_by,
            on_the_owner,
            on_others,
            unconfirmed,
            says,
        })
    }

    pub(super) fn says(&self) -> String {
        format!("no lane takes new work: {}", self.says)
    }
}

fn idle_lanes_by_kind(
    status: &Status,
    run: &Run,
    first_kind: &str,
) -> BTreeMap<String, Vec<String>> {
    let mut lanes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let of_the_run = status
        .lanes
        .iter()
        .filter_map(|line| Some((tracker::lane_of_holder(&line.lane)?, line)));
    let for_goals = status
        .goal_lanes
        .iter()
        .map(|goal| (goal.goal.seat, &goal.line));
    for (seat, line) in of_the_run.chain(for_goals) {
        let kind = run.kind_of(seat).unwrap_or(first_kind);
        let idle = lanes.entry(kind.to_owned()).or_default();
        if line.is_idle() {
            idle.push(line.lane.clone());
        }
    }
    lanes
}

impl Status {
    pub fn with_looks(
        &mut self,
        store: &mut Store,
        first_kind: &str,
        queue_cap: u32,
    ) -> anyhow::Result<()> {
        self.landing_queue_full = Tracker::new(store)
            .with_queue_cap(QueueCap::of(self.run.as_ref(), queue_cap))
            .landing_queue_full(self.evidence.now)?
            .and_then(LandingQueueFull::of);
        let looks = lane::looks(store.state_dir());
        self.failed_looks = match &self.run {
            None => Vec::new(),
            Some(run) => idle_lanes_by_kind(self, run, first_kind)
                .into_iter()
                .filter_map(|(kind, lanes)| {
                    let look = looks.failed(&kind)?.clone();
                    (look.at >= run.started_at).then_some(FailedLookLine { kind, lanes, look })
                })
                .collect(),
        };
        self.needs_the_owner.github_sign_in =
            self.failed_looks.iter().find_map(FailedLookLine::sign_in);
        self.say_why_lanes_idle();
        self.judge_faults();
        Ok(())
    }

    pub(super) fn failed_look_of(&self, lane: &str) -> Option<&FailedLookLine> {
        self.failed_looks
            .iter()
            .find(|failed| failed.lanes.iter().any(|looks| looks == lane))
    }

    pub(super) fn takes_nothing_because(&self, lane: &str, labels: &LabelFilter) -> Option<String> {
        let full = self
            .landing_queue_full
            .as_ref()
            .filter(|_| self.queue.under(labels).total() > 0);
        match (full, self.failed_look_of(lane)) {
            (Some(full), _) => Some(full.says()),
            (None, failed) => failed.map(FailedLookLine::idle),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_long_reason_keeps_its_end_where_the_program_says_what_went_wrong() {
        let long = format!("gh api -f query={}\nfailed: signed  out", "x".repeat(900));
        let brief = super::in_brief(&long);
        assert!(brief.starts_with("...x"), "{brief}");
        assert!(brief.ends_with("x failed: signed out"), "{brief}");
        assert_eq!(super::in_brief("a\n b"), "a b");
    }
}
