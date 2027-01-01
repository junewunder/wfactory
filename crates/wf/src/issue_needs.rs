use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

mod closed;

use crate::{Hand, IssueQueue, Issues, NOT_THE_FACTORYS_WORDS, NewUnit, On, Timestamp, UnitId};

pub(crate) const ISSUE_WAITS: &str = "issue-waits.json";
const ISSUES_WAIT_ON: &str = "issues-wait-on.json";
pub(crate) const FACTORY_HOLDS: &str = "factory-holds.json";
const WAITS_ON: &str = " waits on ";

fn issue_wait_line(repo: &str, number: u64, reasons: &[String]) -> String {
    format!("{repo}#{number}{WAITS_ON}{}", reasons.join(", "))
}

pub(crate) fn held_back(lines: &[String]) -> BTreeMap<String, String> {
    lines
        .iter()
        .filter_map(|line| key_and_why(line))
        .map(|(key, why)| (key, why.to_owned()))
        .collect()
}

fn key_and_why(line: &str) -> Option<(String, &str)> {
    let (issue, why) = line.split_once(WAITS_ON)?;
    let (repo, number) = issue.rsplit_once('#')?;
    Some((crate::issue_key(repo, number.parse().ok()?), why))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FactoryHold {
    pub(crate) cause: String,
    pub(crate) since: Timestamp,
    pub(crate) issues: BTreeMap<String, String>,
}

pub(crate) fn issue_waits(state_dir: &Path) -> anyhow::Result<Vec<String>> {
    kept(state_dir, ISSUE_WAITS)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct IssueWait {
    pub(crate) line: String,
    pub(crate) on: Vec<String>,
}

impl IssueWait {
    pub(crate) fn key(&self) -> Option<String> {
        Some(key_and_why(&self.line)?.0)
    }
}

pub(crate) fn with_what_each_waits_on(
    state_dir: &Path,
    lines: &[String],
) -> anyhow::Result<Vec<IssueWait>> {
    let named: Vec<IssueWait> = kept(state_dir, ISSUES_WAIT_ON)?;
    Ok(lines
        .iter()
        .map(|line| {
            let known = named.iter().find(|wait| wait.line == *line);
            known.cloned().unwrap_or_else(|| IssueWait {
                line: line.clone(),
                on: key_and_why(line)
                    .map(|(_, why)| why.to_owned())
                    .into_iter()
                    .collect(),
            })
        })
        .collect())
}

pub(crate) fn factory_holds(state_dir: &Path) -> anyhow::Result<Vec<FactoryHold>> {
    kept(state_dir, FACTORY_HOLDS)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeptHold {
    Issue(String),
    OthersWords,
    LabelNotCounted(String),
    Factorys {
        why: String,
        since: Option<Timestamp>,
    },
}

fn is_an_issue(wait: &str) -> bool {
    let Some((repo, rest)) = wait.split_once('#') else {
        return false;
    };
    let names_a_repository = repo.is_empty() || (repo.contains('/') && !repo.contains(' '));
    let number_ends = rest.find(|c: char| !c.is_ascii_digit());
    names_a_repository && number_ends.is_some_and(|end| end > 0 && rest[end..].starts_with(" ("))
}

pub(crate) fn kept_holds(state_dir: &Path, key: &str) -> anyhow::Result<Vec<KeptHold>> {
    let waits = with_what_each_waits_on(state_dir, &issue_waits(state_dir)?)?;
    let mut holds = Vec::new();
    for hold in factory_holds(state_dir)? {
        if let Some(why) = hold.issues.get(key) {
            holds.push(KeptHold::Factorys {
                why: why.clone(),
                since: Some(hold.since),
            });
        }
    }
    let is_told = |wait: &IssueWait| {
        let line = key_and_why(&wait.line);
        holds.iter().any(|hold| {
            matches!((hold, &line), (KeptHold::Factorys { why, .. }, Some((_, words))) if why == words)
        })
    };
    let others: Vec<KeptHold> = waits
        .into_iter()
        .filter(|wait| wait.key().as_deref() == Some(key) && !is_told(wait))
        .flat_map(|wait| wait.on)
        .map(|on| match on {
            words if words == NOT_THE_FACTORYS_WORDS => KeptHold::OthersWords,
            why if why == lane::EDITED_AFTER_APPROVAL
                || why.starts_with(lane::WAITS_FOR_AN_APPROVER) =>
            {
                KeptHold::LabelNotCounted(why)
            }
            issue if is_an_issue(&issue) => KeptHold::Issue(issue),
            why => KeptHold::Factorys { why, since: None },
        })
        .collect();
    holds.extend(others);
    Ok(holds)
}

fn kept<T: DeserializeOwned>(state_dir: &Path, name: &str) -> anyhow::Result<Vec<T>> {
    match std::fs::read(state_dir.join(name)) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn keep<T: Serialize>(state_dir: &Path, name: &str, lines: &[T]) -> anyhow::Result<()> {
    let path = state_dir.join(name);
    if lines.is_empty() {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    }
    let file = tempfile::NamedTempFile::new_in(state_dir)?;
    serde_json::to_writer(file.as_file(), lines)?;
    file.persist(path)?;
    Ok(())
}

fn keep_factory_holds(
    state_dir: &Path,
    held: BTreeMap<String, BTreeMap<String, String>>,
    now: Timestamp,
) -> anyhow::Result<()> {
    let before = factory_holds(state_dir)?;
    for ended in before.iter().filter(|hold| !held.contains_key(&hold.cause)) {
        tracing::info!(
            name: "issue.factory_hold_ended",
            cause = ended.cause,
            since = %ended.since,
            "issue.factory_hold_ended"
        );
    }
    let holds: Vec<FactoryHold> = held
        .into_iter()
        .map(|(cause, issues)| {
            let since = before
                .iter()
                .find(|hold| hold.cause == cause)
                .map(|hold| hold.since);
            if since.is_none() {
                tracing::info!(
                    name: "issue.factory_hold_began",
                    cause,
                    issues = issues.len(),
                    "issue.factory_hold_began"
                );
            }
            FactoryHold {
                cause,
                since: since.unwrap_or(now),
                issues,
            }
        })
        .collect();
    keep(state_dir, FACTORY_HOLDS, &holds)
}

fn imported_waits(unit: &crate::Unit) -> BTreeMap<u64, UnitId> {
    let kept = unit.payload["issue_waits"].as_object();
    let kept = kept
        .into_iter()
        .flatten()
        .filter_map(|(number, id)| Some((number.parse().ok()?, UnitId(id.as_i64()?))));
    let labelled = unit.labels.iter().filter_map(|label| {
        let (number, id) = label.strip_prefix("issue-wait-")?.split_once('-')?;
        Some((number.parse().ok()?, UnitId(id.parse().ok()?)))
    });
    kept.chain(labelled).collect()
}

pub(crate) fn imported_waits_on(units: &[crate::Unit], id: UnitId) -> BTreeSet<UnitId> {
    units
        .iter()
        .filter(|unit| imported_waits(unit).values().any(|on| *on == id))
        .map(|unit| unit.id)
        .collect()
}

fn wait_label(number: u64, id: UnitId) -> String {
    format!("issue-wait-{number}-{}", id.0)
}

impl Hand<'_> {
    pub fn issue_needs(&mut self, queue: IssueQueue) -> Result<(), String> {
        self.record_issue_needs(queue).map_err(|e| e.to_string())
    }

    fn record_issue_needs(&mut self, queue: IssueQueue) -> anyhow::Result<()> {
        let root = self.root()?;
        let repo = (queue.repository)(root).map_err(anyhow::Error::msg)?;
        let issues = Issues::new(&self.gh, root, &repo);
        let listing = queue.listing(&issues, self.store, self.now())?;
        let listed: Option<BTreeSet<u64>> = listing
            .complete
            .then(|| listing.open.iter().map(|issue| issue.number).collect());
        self.reconcile(queue, &issues, listing)?;
        match listed {
            Some(listed) => self.drop_closed(queue, &issues, &listed),
            None => Ok(()),
        }
    }

    fn reconcile(
        &mut self,
        queue: IssueQueue,
        issues: &Issues,
        listing: lane::IssueListing,
    ) -> anyhow::Result<()> {
        let lane::IssueListing {
            open,
            pull_requests: _,
            graph,
            mut holds,
            assigned_elsewhere,
            factory_holds,
            holds_failed,
            complete: _,
            closed_before,
        } = listing;
        let now = self.now();
        let mut tracker = self.tracker();
        tracker.end_kept_priorities(&closed_before, now)?;
        tracker.end_parks_whose_time_is_up(now)?;
        let parked: BTreeSet<String> = tracker
            .parked_issues(now)?
            .into_iter()
            .map(|parked| parked.key)
            .collect();
        let mut pending: BTreeSet<_> = graph
            .values()
            .flatten()
            .filter(|n| graph.contains_key(n))
            .copied()
            .collect();
        pending.extend(
            graph
                .iter()
                .filter(|(_, refs)| !refs.is_empty())
                .map(|(&n, _)| n),
        );

        let mut known = BTreeMap::<String, crate::Unit>::new();
        let mut dropped = BTreeSet::new();
        for unit in tracker.list_labelled(None, &[queue.label.into()])? {
            if unit.state == crate::UnitState::Dropped {
                dropped.insert(unit.id);
                continue;
            }
            if let Some(key) = unit.key.clone()
                && known.get(&key).is_none_or(|old| old.id.0 < unit.id.0)
            {
                known.insert(key, unit);
            }
        }
        let mut by_factory = BTreeMap::new();
        for number in assigned_elsewhere.keys() {
            let key = crate::issue_key(issues.repo(), *number);
            if known
                .get(&key)
                .is_none_or(|unit| unit.state == crate::UnitState::Queued)
            {
                pending.remove(number);
            }
        }
        for (number, hold) in factory_holds {
            let in_hand = known
                .get(&crate::issue_key(issues.repo(), number))
                .is_some_and(|unit| unit.state != crate::UnitState::Queued);
            if !in_hand {
                holds.entry(number).or_default().push(hold.why.clone());
                if hold.why != NOT_THE_FACTORYS_WORDS {
                    by_factory.insert(number, hold);
                }
            }
        }
        for issue in &open {
            let Some(child) = known.get(&crate::issue_key(issues.repo(), issue.number)) else {
                continue;
            };
            if child.state != crate::UnitState::Queued {
                continue;
            }
            for (n, id) in imported_waits(child) {
                if graph[&issue.number].contains(&n) && !dropped.contains(&id) {
                    continue;
                }
                let on = On::Unit(id);
                if tracker
                    .needs(child.id, now)?
                    .iter()
                    .any(|need| !need.met && need.on.on() == on)
                {
                    tracker.unneed(child.id, &on, now)?;
                }
                let label = wait_label(n, id);
                if child.labels.contains(&label) {
                    tracker.label(child.id, &[tracker::LabelChange::Remove(label)])?;
                }
            }
        }
        let mut ids = BTreeMap::<u64, UnitId>::new();
        while !pending.is_empty() {
            let before = pending.len();
            for issue in &open {
                let n = issue.number;
                if holds.contains_key(&n)
                    || parked.contains(&crate::issue_key(issues.repo(), n))
                    || !pending.contains(&n)
                    || !graph[&n].iter().all(|p| ids.contains_key(p))
                {
                    continue;
                }
                let outside = issues.outside(issue, queue.kind);
                let needs: Vec<_> = graph[&n].iter().map(|p| On::Unit(ids[p])).collect();
                let id = if let Some(unit) = known.get(&outside.key) {
                    let (id, state) = (unit.id, unit.state);
                    if state == crate::UnitState::Done {
                        continue;
                    }
                    if state == crate::UnitState::Queued {
                        tracker.name_by_key(id)?;
                    }
                    if state == crate::UnitState::Queued && !needs.is_empty() {
                        let existing = tracker.needs(id, now)?;
                        for (parent, need) in graph[&n].iter().zip(&needs) {
                            if !existing.iter().any(|n| n.on.on() == *need) {
                                let label = wait_label(*parent, ids[parent]);
                                tracker.label(id, &[tracker::LabelChange::Add(label)])?;
                                tracker.need(id, need, now)?;
                            }
                        }
                    }
                    id
                } else {
                    let mut labels = vec![queue.label.into()];
                    for p in &graph[&n] {
                        labels.push(wait_label(*p, ids[p]));
                    }
                    tracker
                        .ensure_outside(
                            &outside.key,
                            &NewUnit {
                                title: &format!("#{n} {}", issue.title),
                                kind: queue.kind,
                                body: &issue.body,
                                payload: outside.payload.as_ref(),
                                labels: &labels,
                                needs: &needs,
                                ..Default::default()
                            },
                            now,
                        )?
                        .id()
                };
                ids.insert(n, id);
                pending.remove(&n);
            }
            if pending.len() == before {
                break;
            }
        }
        for issue in &open {
            let n = issue.number;
            if ids.contains_key(&n) {
                continue;
            }
            for p in &graph[&n] {
                holds.entry(n).or_default().push(format!("#{p} (open)"));
            }
        }
        let waits: Vec<IssueWait> = holds
            .iter()
            .map(|(n, reasons)| {
                let hold = by_factory.get(n);
                IssueWait {
                    line: issue_wait_line(issues.repo(), *n, reasons),
                    on: reasons
                        .iter()
                        .flat_map(|reason| match hold {
                            Some(hold) if hold.why == *reason && !hold.waits_on.is_empty() => {
                                hold.waits_on.clone()
                            }
                            _ => vec![reason.clone()],
                        })
                        .collect(),
                }
            })
            .collect();
        let mut held_by_factory_alone = BTreeMap::<String, BTreeMap<String, String>>::new();
        for (number, hold) in by_factory {
            if holds[&number].len() == 1 {
                held_by_factory_alone
                    .entry(hold.cause)
                    .or_default()
                    .insert(crate::issue_key(issues.repo(), number), hold.why);
            }
        }
        let messages: Vec<&String> = waits.iter().map(|wait| &wait.line).collect();
        keep(self.state_dir(), ISSUES_WAIT_ON, &waits)?;
        keep(self.state_dir(), ISSUE_WAITS, &messages)?;
        if holds_failed {
            return Ok(());
        }
        keep_factory_holds(self.state_dir(), held_by_factory_alone, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Gh;

    #[test]
    fn only_approved_prerequisites_become_units_and_only_managed_waits_are_removed()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let now = crate::Timestamp::from_second(1_800_000_000)?;
        let mut hand = Hand {
            store: &mut store,
            state_dir: dir.path(),
            clock: &|| now,
            root: None,
            gh: Gh::on(lane::VirtualClock::new(now)),
            scopes: None,
            owner_checks: Vec::new(),
            checks_by_eye: Vec::new(),
            deciding_files: None,
            issue_queues: Vec::new(),
            starts: Default::default(),
            default_branch: crate::hand::DefaultBranch::default(),
            memory_reserve: jobs::DEFAULT_MEMORY_RESERVE,
            slot_limits: Default::default(),
            runs_checks_with: None,
            offers: crate::mcp::ToolsOffered::default(),
            answer_by: None,
            guards: Vec::new(),
            owner_jobs: Vec::new(),
            default_worker: None,
            stack_gates: Vec::new(),
            out: crate::output::Output::of(false),
        };
        let queue = IssueQueue {
            repository: |_| Ok("o/r".into()),
            label: "ready",
            kind: "issue",
            prerequisites: None,
            holds: None,
        };
        let issues = Issues::new(&Gh::on(lane::VirtualClock::new(now)), dir.path(), "o/r");
        let listing = |parents: &[u64]| lane::IssueListing {
            open: (1..=2)
                .map(|n| {
                    crate::parse_issue(
                        "test",
                        &format!(r#"{{"number":{n},"state":"OPEN","title":"task"}}"#),
                    )
                    .unwrap()
                })
                .collect(),
            pull_requests: Vec::new(),
            graph: BTreeMap::from([(1, parents.iter().copied().collect()), (2, BTreeSet::new())]),
            holds: BTreeMap::new(),
            assigned_elsewhere: BTreeMap::new(),
            factory_holds: BTreeMap::new(),
            holds_failed: false,
            complete: true,
            closed_before: Vec::new(),
        };
        hand.reconcile(queue, &issues, listing(&[3]))?;
        assert!(
            hand.tracker().list(None)?.is_empty(),
            "referencing an unapproved issue must never enqueue it"
        );
        assert!(
            std::fs::read_to_string(dir.path().join(ISSUE_WAITS))?.contains("o/r#1 waits on #3")
        );
        hand.reconcile(queue, &issues, listing(&[2]))?;
        assert!(
            !dir.path().join(ISSUE_WAITS).exists(),
            "clear the outside wait once the dependency changes"
        );
        let child = hand
            .tracker()
            .list(None)?
            .into_iter()
            .find(|u| u.key.as_deref() == Some("github:o/r#1"))
            .unwrap();
        assert_eq!(hand.tracker().needs(child.id, now)?.len(), 1);
        for unit in hand.tracker().list(None)? {
            let key = unit.key.unwrap();
            assert_eq!(
                tracker::branch_of(hand.store.sql()?, unit.id)?,
                tracker::branch_from_key(&key),
                "{key} is named by its key, so every machine pushes its claim to one branch"
            );
        }
        let manual = On::Time(now + crate::SignedDuration::from_hours(1));
        hand.tracker().need(child.id, &manual, now)?;
        hand.reconcile(queue, &issues, listing(&[]))?;
        let needs = hand.tracker().needs(child.id, now)?;
        assert_eq!(
            needs.len(),
            1,
            "release the GitHub wait and preserve the owner's hold"
        );
        assert_eq!(needs[0].on.on(), manual);
        Ok(())
    }

    #[test]
    fn a_parked_issue_that_blocks_another_gets_no_unit_until_it_is_unparked() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let now = crate::Timestamp::from_second(1_800_000_000)?;
        let mut hand = Hand {
            store: &mut store,
            state_dir: dir.path(),
            clock: &|| now,
            root: None,
            gh: Gh::on(lane::VirtualClock::new(now)),
            scopes: None,
            owner_checks: Vec::new(),
            checks_by_eye: Vec::new(),
            deciding_files: None,
            issue_queues: Vec::new(),
            starts: Default::default(),
            default_branch: crate::hand::DefaultBranch::default(),
            memory_reserve: jobs::DEFAULT_MEMORY_RESERVE,
            slot_limits: Default::default(),
            runs_checks_with: None,
            offers: crate::mcp::ToolsOffered::default(),
            answer_by: None,
            guards: Vec::new(),
            owner_jobs: Vec::new(),
            default_worker: None,
            stack_gates: Vec::new(),
            out: crate::output::Output::of(false),
        };
        let queue = IssueQueue {
            repository: |_| Ok("o/r".into()),
            label: "ready",
            kind: "issue",
            prerequisites: None,
            holds: None,
        };
        let issues = Issues::new(&Gh::on(lane::VirtualClock::new(now)), dir.path(), "o/r");
        let listing = || lane::IssueListing {
            open: (1..=2)
                .map(|n| {
                    let shown = format!(r#"{{"number":{n},"state":"OPEN","title":"task"}}"#);
                    crate::parse_issue("test", &shown).unwrap()
                })
                .collect(),
            graph: BTreeMap::from([(1, BTreeSet::from([2])), (2, BTreeSet::new())]),
            complete: true,
            ..lane::IssueListing::default()
        };
        let key = crate::issue_key("o/r", 2);
        hand.tracker().park_issue(&key, None, now)?;
        hand.reconcile(queue, &issues, listing())?;
        assert!(hand.tracker().list(None)?.is_empty());
        assert_eq!(hand.tracker().parked_issues(now)?.len(), 1);
        assert_eq!(issue_waits(dir.path())?, ["o/r#1 waits on #2 (open)"]);

        hand.tracker().unpark_issue(&key, now)?;
        hand.reconcile(queue, &issues, listing())?;
        assert_eq!(hand.tracker().list(None)?.len(), 2);
        Ok(())
    }

    #[test]
    fn status_shows_the_factorys_hold_until_the_hook_lets_go_or_the_issue_is_in_hand()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let now = crate::Timestamp::from_second(1_800_000_000)?;
        let record = |n: u64, blockers: serde_json::Value| {
            serde_json::json!({
                "number": n, "title": format!("task {n}"), "state": "OPEN",
                "labels": {"nodes": [{"name": "ready"}]},
                "blockedBy": {"totalCount": blockers.as_array().map(Vec::len), "nodes": blockers}
            })
        };
        let graph = serde_json::json!({"data": {"repository": {
            "i1": record(1, serde_json::json!([])),
            "i2": record(2, serde_json::json!([])),
            "i3": record(3, serde_json::json!([{
                "number": 2, "state": "OPEN", "repository": {"nameWithOwner": "o/r"}
            }])),
        }}});
        let list = serde_json::json!([
            {"number": 1, "title": "task 1", "state": "OPEN"},
            {"number": 2, "title": "task 2", "state": "OPEN"},
            {"number": 3, "title": "task 3", "state": "OPEN"},
        ]);
        std::fs::write(dir.path().join("graph"), graph.to_string())?;
        std::fs::write(dir.path().join("list"), list.to_string())?;
        let program = dir.path().join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncase \"$1\" in api) cat '{0}/graph';; *) cat '{0}/list';; esac\n",
                dir.path().display()
            ),
        )?;
        let gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(now))
        };
        let issues = Issues::new(&gh, dir.path(), "o/r");
        let queue = IssueQueue {
            repository: |_| Ok("o/r".into()),
            label: "ready",
            kind: "issue",
            prerequisites: None,
            holds: Some(|listed| {
                let why = std::fs::read_to_string(listed.state_dir.join("hold"));
                if why.as_ref().is_ok_and(|why| why == "broken") {
                    return Err(String::from("git gave no answer"));
                }
                Ok(why
                    .into_iter()
                    .map(|why| {
                        let hold = lane::IssueHold {
                            waits_on: vec!["unit 8".into(), "unit 9".into()],
                            ..why.into()
                        };
                        (2, hold)
                    })
                    .collect())
            }),
        };
        let mut hand = Hand {
            store: &mut store,
            state_dir: dir.path(),
            clock: &|| now,
            root: None,
            gh: Gh::on(lane::VirtualClock::new(now)),
            scopes: None,
            owner_checks: Vec::new(),
            checks_by_eye: Vec::new(),
            deciding_files: None,
            issue_queues: Vec::new(),
            starts: Default::default(),
            default_branch: crate::hand::DefaultBranch::default(),
            memory_reserve: jobs::DEFAULT_MEMORY_RESERVE,
            slot_limits: Default::default(),
            runs_checks_with: None,
            offers: crate::mcp::ToolsOffered::default(),
            answer_by: None,
            guards: Vec::new(),
            owner_jobs: Vec::new(),
            default_worker: None,
            stack_gates: Vec::new(),
            out: crate::output::Output::of(false),
        };
        let seen = crate::status::QueueSeen {
            listed: vec![crate::status::Listed {
                repo: "o/r".into(),
                label: "ready".into(),
                kind: "issue".into(),
                approved_by_others: None,
                listing: lane::Listing {
                    at: now,
                    issues: queue.listing(&issues, hand.store, now)?.open,
                    complete: true,
                },
            }],
            ..Default::default()
        };
        let held = |hand: &mut Hand<'_>| -> anyhow::Result<BTreeMap<String, String>> {
            let listing = queue.listing(&issues, hand.store, now)?;
            hand.reconcile(queue, &issues, listing)?;
            Ok(crate::status::queue(hand.store, now, &seen)?
                .held_back
                .into_iter()
                .map(|line| (line.key, line.why))
                .collect())
        };

        std::fs::write(dir.path().join("hold"), "main fails the gate")?;
        assert_eq!(
            held(&mut hand)?,
            BTreeMap::from([
                ("github:o/r#2".into(), "main fails the gate".into()),
                ("github:o/r#3".into(), "#2 (open)".into()),
            ]),
            "the factory's hold shows beside the blocker's"
        );
        let waits_on: Vec<Vec<String>> =
            with_what_each_waits_on(dir.path(), &issue_waits(dir.path())?)?
                .into_iter()
                .map(|wait| wait.on)
                .collect();
        assert_eq!(
            waits_on,
            [vec!["unit 8", "unit 9"], vec!["#2 (open)"]],
            "what a hold waits on is named apart from its reason"
        );
        assert_eq!(
            factory_holds(dir.path())?,
            [FactoryHold {
                cause: "main fails the gate".into(),
                since: now,
                issues: BTreeMap::from([("github:o/r#2".into(), "main fails the gate".into())]),
            }],
            "only the factory's own hold is kept as one"
        );

        let standing = factory_holds(dir.path())?;
        std::fs::write(dir.path().join("hold"), "broken")?;
        assert!(held(&mut hand)?.is_empty(), "a failed look holds nothing");
        assert_eq!(
            factory_holds(dir.path())?,
            standing,
            "a failed look does not show that a hold ended"
        );

        std::fs::remove_file(dir.path().join("hold"))?;
        assert!(held(&mut hand)?.is_empty(), "the hook let go");
        assert!(issue_waits(dir.path())?.is_empty());
        assert!(factory_holds(dir.path())?.is_empty());
        let unit = hand
            .tracker()
            .list(None)?
            .into_iter()
            .find(|unit| unit.key.as_deref() == Some("github:o/r#2"))
            .unwrap();

        std::fs::write(dir.path().join("hold"), "main fails the gate")?;
        held(&mut hand)?;
        assert_eq!(
            issue_waits(dir.path())?,
            [
                "o/r#2 waits on main fails the gate",
                "o/r#3 waits on #2 (open)"
            ],
            "a queued unit's issue is held too"
        );
        assert!(
            hand.tracker().needs(unit.id, now)?.is_empty(),
            "a factory's hold ends with the hook's answer, so it is never a need"
        );

        hand.tracker()
            .take_unit(unit.id, "owner", crate::SignedDuration::from_mins(5), now)?
            .map_err(|not| anyhow::anyhow!("{not:?}"))?;
        held(&mut hand)?;
        assert!(
            issue_waits(dir.path())?.is_empty(),
            "an issue the owner took waits on nothing"
        );
        Ok(())
    }

    #[test]
    fn a_factorys_hold_stands_since_its_cause_began_whatever_its_words_and_issues()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let at = |second| crate::Timestamp::from_second(second);
        let looks = |cause: &str, keys: &[&str], second| -> anyhow::Result<Vec<Timestamp>> {
            let issues = keys
                .iter()
                .map(|key| ((*key).to_owned(), format!("{cause}, as seen at {second}")))
                .collect();
            keep_factory_holds(
                dir.path(),
                BTreeMap::from([(cause.into(), issues)]),
                at(second)?,
            )?;
            Ok(factory_holds(dir.path())?
                .into_iter()
                .map(|hold| hold.since)
                .collect())
        };
        assert_eq!(looks("main fails at a", &["1"], 10)?, [at(10)?]);
        assert_eq!(looks("main fails at a", &["2", "3"], 20)?, [at(10)?]);
        assert_eq!(looks("main fails at b", &["2", "3"], 30)?, [at(30)?]);
        keep_factory_holds(dir.path(), BTreeMap::new(), at(40)?)?;
        assert!(!dir.path().join(FACTORY_HOLDS).exists());
        assert_eq!(looks("main fails at b", &["2"], 50)?, [at(50)?]);
        Ok(())
    }

    #[test]
    fn an_issue_unit_imported_under_a_store_name_is_named_by_its_key_unless_it_was_claimed()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let now = crate::Timestamp::from_second(1_800_000_000)?;
        let mut hand = Hand {
            store: &mut store,
            state_dir: dir.path(),
            clock: &|| now,
            root: None,
            gh: Gh::on(lane::VirtualClock::new(now)),
            scopes: None,
            owner_checks: Vec::new(),
            checks_by_eye: Vec::new(),
            deciding_files: None,
            issue_queues: Vec::new(),
            starts: Default::default(),
            default_branch: crate::hand::DefaultBranch::default(),
            memory_reserve: jobs::DEFAULT_MEMORY_RESERVE,
            slot_limits: Default::default(),
            runs_checks_with: None,
            offers: crate::mcp::ToolsOffered::default(),
            answer_by: None,
            guards: Vec::new(),
            owner_jobs: Vec::new(),
            default_worker: None,
            stack_gates: Vec::new(),
            out: crate::output::Output::of(false),
        };
        let queue = IssueQueue {
            repository: |_| Ok("o/r".into()),
            label: "ready",
            kind: "issue",
            prerequisites: None,
            holds: None,
        };
        let labels = [String::from("ready")];
        let mut legacy = |number: u64| -> anyhow::Result<UnitId> {
            Ok(hand
                .tracker()
                .ensure(
                    &crate::issue_key("o/r", number),
                    &NewUnit {
                        title: "task",
                        kind: "issue",
                        labels: &labels,
                        ..Default::default()
                    },
                    now,
                )?
                .id())
        };
        let (blocker, claimed) = (legacy(2)?, legacy(3)?);
        let mut tracker = hand.tracker();
        let claim = tracker
            .take_unit(claimed, "lane", crate::SignedDuration::from_mins(5), now)?
            .map_err(|not| anyhow::anyhow!("{not:?}"))?;
        tracker.release(claimed, claim.attempt, "saved work", now)?;
        let saved_under = tracker::branch_of(hand.store.sql()?, claimed)?;
        let issues = Issues::new(&Gh::on(lane::VirtualClock::new(now)), dir.path(), "o/r");
        let open = (1..=3)
            .map(|n| {
                crate::parse_issue(
                    "test",
                    &format!(r#"{{"number":{n},"state":"OPEN","title":"task"}}"#),
                )
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(anyhow::Error::msg)?;
        hand.reconcile(
            queue,
            &issues,
            lane::IssueListing {
                open,
                pull_requests: Vec::new(),
                graph: BTreeMap::from([
                    (1, BTreeSet::from([2, 3])),
                    (2, BTreeSet::new()),
                    (3, BTreeSet::new()),
                ]),
                holds: BTreeMap::new(),
                assigned_elsewhere: BTreeMap::new(),
                factory_holds: BTreeMap::new(),
                holds_failed: false,
                complete: true,
                closed_before: Vec::new(),
            },
        )?;
        assert_eq!(
            tracker::branch_of(hand.store.sql()?, blocker)?,
            "wf/github-o-r-2",
            "a queued unit never claimed has no live branch, so the import names it by its key"
        );
        assert_eq!(
            tracker::branch_of(hand.store.sql()?, claimed)?,
            saved_under,
            "a unit once claimed keeps the branch its saved work is on"
        );
        Ok(())
    }
}
