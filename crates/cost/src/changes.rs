mod words;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::AddAssign;
use std::path::PathBuf;

use facts::{Changes, FoundSession, LinkedBy, NotRead, OwnTime};
use jiff::Timestamp;
use serde::Serialize;
use strum::{EnumString, IntoStaticStr, VariantNames};
use wf::Hand;

use crate::replies::{OpenedIn, Reading, Tokens};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, EnumString, IntoStaticStr, VariantNames)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Whose {
    People,
    Lanes,
    Both,
}

impl Whose {
    fn has(self, ran_in_a_lane: bool) -> bool {
        match self {
            Whose::People => !ran_in_a_lane,
            Whose::Lanes => ran_in_a_lane,
            Whose::Both => true,
        }
    }

    fn of(self, not_read: NotRead) -> usize {
        match self {
            Whose::People => not_read.opened,
            Whose::Lanes => not_read.of_lanes,
            Whose::Both => not_read.opened + not_read.of_lanes,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Spending {
    pub sessions: u64,
    pub tokens: u64,
    #[serde(flatten)]
    pub each: Tokens,
    pub seconds_without_long_gaps: u64,
}

impl Spending {
    fn of(reading: &Reading, time: OwnTime) -> Spending {
        let mut each = Tokens::default();
        for reply in &reading.replies {
            each += reply.tokens();
        }
        each.at_least |= reading.own_misses_some || reading.subagents_miss_some || time.is_unsure;
        Spending {
            sessions: 1,
            tokens: each.sum(),
            each,
            seconds_without_long_gaps: time.seconds_without_long_gaps,
        }
    }

    fn share(&self, nth: u64, of: u64) -> Spending {
        let share = |all: u64| all / of + u64::from(nth < all % of);
        let each = Tokens {
            input_tokens: share(self.each.input_tokens),
            cached_input_tokens: share(self.each.cached_input_tokens),
            output_tokens: share(self.each.output_tokens),
            at_least: self.each.at_least,
        };
        Spending {
            sessions: self.sessions,
            tokens: each.sum(),
            each,
            seconds_without_long_gaps: share(self.seconds_without_long_gaps),
        }
    }
}

impl AddAssign for Spending {
    fn add_assign(&mut self, other: Spending) {
        self.sessions += other.sessions;
        self.each += other.each;
        self.tokens = self.each.sum();
        self.seconds_without_long_gaps += other.seconds_without_long_gaps;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Part {
    pub session: String,
    pub linked_by: LinkedBy,
    pub ran_in_a_lane: bool,
    pub ended_before_the_period: bool,
    pub split_between_changes: u64,
    pub used: Spending,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergedChange {
    pub pull_request: Option<u64>,
    pub commit: Option<String>,
    pub title: Option<String>,
    pub landed: Timestamp,
    pub sessions: Vec<Part>,
    pub used: Option<Spending>,
    pub is_an_estimate: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Bound {
    Exact,
    AtLeast,
    Unsure,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PerMergedChange {
    pub bound: Bound,
    pub sessions: f64,
    pub tokens: u64,
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    pub seconds_without_long_gaps: u64,
}

impl PerMergedChange {
    fn of(everything: &Spending, merged: usize, may_lack_changes: bool) -> Option<PerMergedChange> {
        let changes = u64::try_from(merged).ok().filter(|changes| *changes > 0)?;
        let share = |all: u64| all.saturating_add(changes / 2) / changes;
        Some(PerMergedChange {
            bound: match (may_lack_changes, everything.each.at_least) {
                (true, _) => Bound::Unsure,
                (false, true) => Bound::AtLeast,
                (false, false) => Bound::Exact,
            },
            sessions: (everything.sessions as f64 / changes as f64 * 10.0).round() / 10.0,
            tokens: share(everything.tokens),
            input_tokens: share(everything.each.input_tokens),
            cached_input_tokens: share(everything.each.cached_input_tokens),
            output_tokens: share(everything.each.output_tokens),
            seconds_without_long_gaps: share(everything.seconds_without_long_gaps),
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ByOutcome {
    pub led_to_a_change: Spending,
    pub edited_and_led_to_none: Spending,
    pub edited_only_before_the_period: Spending,
    pub edited_nothing: Spending,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MergedChanges {
    pub of: String,
    pub since: Timestamp,
    pub by: Whose,
    pub changes: Vec<MergedChange>,
    pub changes_only_others_made: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub per_merged_change: Option<PerMergedChange>,
    pub spent: Spending,
    pub by_outcome: ByOutcome,
    pub sessions_that_ended_before_the_period: usize,
    pub sessions_not_read: usize,
    pub github_not_read: Option<String>,
    pub history_is_cut_short: bool,
}

struct Used {
    ran_in_a_lane: bool,
    is_in_the_period: bool,
    spending: Spending,
}

fn app_of(found: &FoundSession) -> OpenedIn {
    match found.is_of_codex {
        true => OpenedIn::Codex,
        false => OpenedIn::ClaudeCode,
    }
}

fn used_by_each(
    sessions: &facts::Sessions,
    since: Timestamp,
    linked: &BTreeSet<&str>,
) -> anyhow::Result<BTreeMap<String, Used>> {
    let found = sessions.written_since_or_among(since, linked)?;
    let named = sessions.named_checks();
    let mut read = facts::read_side_by_side(&found, |found| {
        Ok((
            found.clone(),
            Reading::of(&found.transcripts, app_of(found))?,
        ))
    })?;
    read.sort_by(|(_, one), (_, other)| {
        let key = Reading::sorts_the_maker_of_a_reply_before_its_copies;
        (key(one), &one.session).cmp(&(key(other), &other.session))
    });
    let mut counted = HashSet::new();
    let mut own = Vec::new();
    for (found, mut reading) in read {
        let replies_of_others = reading.keep_only_replies_not_yet_in(&mut counted);
        if reading.replies.is_empty() && !reading.own_misses_some {
            let worked_and_counts_no_tokens =
                linked.contains(reading.session.as_str()) && replies_of_others.is_empty();
            if !worked_and_counts_no_tokens {
                continue;
            }
            reading.own_misses_some = true;
        }
        own.push((found, reading, replies_of_others));
    }
    let used = facts::read_side_by_side(&own, |(found, reading, replies_of_others)| {
        let time = found.own_time(named, replies_of_others)?;
        let one = Used {
            ran_in_a_lane: found.ran_in_a_lane,
            is_in_the_period: time.last_event.is_none_or(|last| last >= since),
            spending: Spending::of(reading, time),
        };
        Ok((reading.session.clone(), one))
    })?;
    Ok(used.into_iter().collect())
}

fn merged(read: &Changes, used: &BTreeMap<String, Used>, by: Whose) -> Vec<MergedChange> {
    let mut changes_of: HashMap<&str, u64> = HashMap::new();
    for link in read.changes.iter().flat_map(|change| &change.sessions) {
        *changes_of.entry(&link.session).or_default() += 1;
    }
    let mut given: HashMap<&str, u64> = HashMap::new();
    let mut merged = Vec::new();
    for change in &read.changes {
        let mut parts = Vec::new();
        for link in &change.sessions {
            let Some(one) = used.get(&link.session) else {
                continue;
            };
            let nth = given.entry(&link.session).or_default();
            let split_between_changes = changes_of[link.session.as_str()];
            parts.push(Part {
                session: link.session.clone(),
                linked_by: link.linked_by,
                ran_in_a_lane: one.ran_in_a_lane,
                ended_before_the_period: !one.is_in_the_period,
                split_between_changes,
                used: one.spending.share(*nth, split_between_changes),
            });
            *nth += 1;
        }
        let was_made_by_a_known_session = !parts.is_empty();
        parts.retain(|part| by.has(part.ran_in_a_lane));
        if was_made_by_a_known_session && parts.is_empty() {
            continue;
        }
        merged.push(MergedChange {
            pull_request: change.pull_request,
            commit: change.commit.clone(),
            title: change.title.clone(),
            landed: change.landed,
            used: parts.iter().map(|part| part.used).reduce(|mut all, one| {
                all += one;
                all
            }),
            is_an_estimate: parts.iter().any(|part| part.split_between_changes > 1),
            sessions: parts,
        });
    }
    merged
}

pub fn merged_changes<S>(
    hand: &Hand<'_, S>,
    since: Timestamp,
    folders: &[PathBuf],
    by: Whose,
) -> anyhow::Result<MergedChanges> {
    let sessions = facts::Sessions::find(hand, folders)?;
    let read = facts::changes(hand, &sessions, since)?;
    let linked: BTreeSet<&str> = read
        .changes
        .iter()
        .flat_map(|change| &change.sessions)
        .map(|link| link.session.as_str())
        .collect();
    let mut used = used_by_each(&sessions, since, &linked)?;
    let changes = merged(&read, &used, by);
    used.retain(|_, one| by.has(one.ran_in_a_lane));

    let mut spent = Spending::default();
    let mut by_outcome = ByOutcome::default();
    let mut ended_before = 0;
    for (session, one) in &used {
        if !one.is_in_the_period {
            ended_before += usize::from(linked.contains(session.as_str()));
            continue;
        }
        spent += one.spending;
        *if linked.contains(session.as_str()) {
            &mut by_outcome.led_to_a_change
        } else {
            match read.last_work_of_sessions.get(session) {
                Some(last) if *last >= since => &mut by_outcome.edited_and_led_to_none,
                Some(_) => &mut by_outcome.edited_only_before_the_period,
                None => &mut by_outcome.edited_nothing,
            }
        } += one.spending;
    }
    let sessions_not_read = by.of(sessions.not_read_since(since)?);
    spent.each.at_least |=
        sessions_not_read > 0 || changes.iter().any(|change| change.sessions.is_empty());
    let may_lack_changes = read.github_not_read.is_some() || read.history_is_cut_short;
    Ok(MergedChanges {
        since,
        by,
        changes_only_others_made: read.changes.len() - changes.len(),
        per_merged_change: PerMergedChange::of(&spent, changes.len(), may_lack_changes),
        changes,
        spent,
        by_outcome,
        sessions_that_ended_before_the_period: ended_before,
        sessions_not_read,
        of: read.of,
        github_not_read: read.github_not_read,
        history_is_cut_short: read.history_is_cut_short,
    })
}
