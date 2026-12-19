use crate::{Gh, Hand, IssueQueue, Issues, NewUnit, On, UnitId};
use std::collections::{BTreeMap, BTreeSet};
pub(crate) const ISSUE_WAITS: &str = "issue-waits.json";
const WAITS_ON: &str = " waits on ";

fn issue_wait_line(repo: &str, number: u64, reasons: &[String]) -> String {
    format!("{repo}#{number}{WAITS_ON}{}", reasons.join(", "))
}

pub(crate) fn held_back(lines: &[String]) -> BTreeMap<String, String> {
    lines
        .iter()
        .filter_map(|line| {
            let (issue, why) = line.split_once(WAITS_ON)?;
            let (repo, number) = issue.rsplit_once('#')?;
            Some((crate::issue_key(repo, number.parse().ok()?), why.to_owned()))
        })
        .collect()
}

pub(crate) fn issue_waits(state_dir: &std::path::Path) -> anyhow::Result<Vec<String>> {
    match std::fs::read(state_dir.join(ISSUE_WAITS)) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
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
        let issues = Issues::new(&Gh::default(), root, &repo);
        self.reconcile(queue, &issues, queue.listing(&issues)?)
    }

    fn reconcile(
        &mut self,
        queue: IssueQueue,
        issues: &Issues,
        listing: lane::IssueListing,
    ) -> anyhow::Result<()> {
        let lane::IssueListing {
            open,
            graph,
            mut holds,
        } = listing;
        let now = self.now();
        let mut tracker = self.tracker();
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
        for unit in tracker.list_labelled(None, &[queue.label.into()])? {
            if let Some(key) = unit.key.clone()
                && known.get(&key).is_none_or(|old| old.id.0 < unit.id.0)
            {
                known.insert(key, unit);
            }
        }
        for issue in &open {
            let Some(child) = known.get(&crate::issue_key(issues.repo(), issue.number)) else {
                continue;
            };
            if child.state != crate::UnitState::Queued {
                continue;
            }
            let mut managed = BTreeMap::new();
            if let Some(waits) = child.payload["issue_waits"].as_object() {
                for (number, id) in waits {
                    if let Some(id) = id.as_i64() {
                        managed.insert(number.parse::<u64>()?, UnitId(id));
                    }
                }
            }
            for label in &child.labels {
                if let Some((number, id)) = label
                    .strip_prefix("issue-wait-")
                    .and_then(|s| s.split_once('-'))
                    && let (Ok(n), Ok(id)) = (number.parse::<u64>(), id.parse::<i64>())
                {
                    managed.insert(n, UnitId(id));
                }
            }
            for (n, id) in managed {
                if graph[&issue.number].contains(&n) {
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
                        .ensure(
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
        let messages: Vec<_> = holds
            .into_iter()
            .map(|(n, reasons)| issue_wait_line(issues.repo(), n, &reasons))
            .collect();
        let path = self.state_dir().join(ISSUE_WAITS);
        if messages.is_empty() {
            if let Err(e) = std::fs::remove_file(path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(e.into());
            }
            return Ok(());
        }
        let file = tempfile::NamedTempFile::new_in(self.state_dir())?;
        serde_json::to_writer(file.as_file(), &messages)?;
        file.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_approved_prerequisites_become_units_and_only_managed_waits_are_removed()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = store::Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1))?;
        let now = crate::Timestamp::from_second(1_800_000_000)?;
        let mut hand = Hand {
            store: &mut store,
            state_dir: dir.path(),
            clock: &|| now,
            root: None,
            out: crate::output::Output { json: false },
        };
        let queue = IssueQueue {
            repository: |_| Ok("o/r".into()),
            label: "ready",
            kind: "issue",
            prerequisites: None,
        };
        let issues = Issues::new(&Gh::default(), dir.path(), "o/r");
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
            graph: BTreeMap::from([(1, parents.iter().copied().collect()), (2, BTreeSet::new())]),
            holds: BTreeMap::new(),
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
}
