use jiff::Timestamp;
use serde::Serialize;
use tracker::{KeptPriority, NewPriority, Prioritized, Unit};

use crate::commands::Call;
use crate::output::Render;
use crate::status::{Look, OUTSIDE_LIMIT, QueueSeen};
use crate::unit_name::{UnitName, UnitOrIssue};

pub(super) fn prioritize(name: &UnitName, new: NewPriority, call: Call<'_>) -> anyhow::Result<()> {
    let prioritized = match call.unit_or_issue(name)? {
        UnitOrIssue::Unit(id) => {
            let unit = call.acting_tracker(|tracker| tracker.prioritize_unit(id, new, call.now))?;
            Prioritized::Unit(Box::new(unit))
        }
        UnitOrIssue::Issue(key) => {
            call.acting_tracker(|tracker| tracker.prioritize_issue(&key, new, call.now))?
        }
    };
    match prioritized {
        Prioritized::Unit(unit) => call.out.show(&Reprioritized(*unit)),
        Prioritized::Issue(kept) => {
            let listing = InTheListing::of(&kept.key, &last_listed(call));
            call.out.show(&KeptForTheIssue { kept, listing })
        }
    }
}

fn last_listed(call: Call<'_>) -> QueueSeen {
    let mut seen = QueueSeen::default();
    let Some(gh) = call.factory.gh else {
        seen.unknown.push(String::from(
            "this command does not know how to reach GitHub",
        ));
        return seen;
    };
    let queues = call
        .factory
        .lane_kinds
        .iter()
        .filter_map(lane::LaneKind::issue_queue);
    Look::begin(queues, gh.clone(), false, os::call_began(), OUTSIDE_LIMIT).listings(
        call.state_dir,
        call.now,
        &mut seen,
    );
    seen
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Reprioritized(Unit);

impl Render for Reprioritized {
    fn human(&self) -> String {
        format!("unit {} priority: {}", self.0.id, self.0.priority)
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "listed", rename_all = "snake_case")]
enum InTheListing {
    Yes,
    No { listed_at: Timestamp, label: String },
    Unknown { why: String },
}

impl InTheListing {
    fn of(key: &str, seen: &QueueSeen) -> InTheListing {
        let Some(at) = lane::issue_of_key(key) else {
            return InTheListing::Unknown {
                why: format!("{key} names no GitHub issue"),
            };
        };
        let of_its_repo: Vec<_> = seen
            .listed
            .iter()
            .filter(|listed| listed.repo == at.repo)
            .collect();
        if of_its_repo
            .iter()
            .flat_map(|listed| &listed.listing.issues)
            .any(|issue| issue.number == at.number)
        {
            return InTheListing::Yes;
        }
        if let Some(cut_short) = of_its_repo.iter().find(|listed| !listed.listing.complete) {
            return InTheListing::Unknown {
                why: format!(
                    "wf read only the oldest {} open issues labelled {}",
                    cut_short.listing.issues.len(),
                    cut_short.label
                ),
            };
        }
        match of_its_repo.iter().map(|listed| listed.listing.at).min() {
            Some(listed_at) => InTheListing::No {
                listed_at,
                label: of_its_repo
                    .iter()
                    .map(|listed| listed.label.as_str())
                    .collect::<Vec<_>>()
                    .join(" or "),
            },
            None => InTheListing::Unknown {
                why: seen.unknown.join("; "),
            },
        }
    }
}

#[derive(Debug, Serialize)]
struct KeptForTheIssue {
    #[serde(flatten)]
    kept: KeptPriority,
    #[serde(flatten)]
    listing: InTheListing,
}

impl Render for KeptForTheIssue {
    fn human(&self) -> String {
        let KeptPriority { key, priority, .. } = &self.kept;
        let kept =
            format!("{key} priority: {priority}, kept for the unit it gets when a lane takes it");
        match &self.listing {
            InTheListing::Yes => kept,
            InTheListing::No { listed_at, label } => format!(
                "{kept}\nno lane will take it until it is listed: GitHub's list of open issues labelled {label}, read at {listed_at}, does not hold it"
            ),
            InTheListing::Unknown { why } => {
                format!("{kept}\ncannot tell whether it is listed for the lanes: {why}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{InTheListing, KeptForTheIssue, KeptPriority, QueueSeen, Render, Timestamp};
    use crate::status::Listed;

    fn listed(label: &str, numbers: &[u64], complete: bool) -> Listed {
        Listed {
            repo: String::from("o/r"),
            label: label.to_owned(),
            kind: String::from("issue"),
            approved_by_others: None,
            listing: lane::Listing {
                at: Timestamp::UNIX_EPOCH,
                issues: numbers
                    .iter()
                    .map(|n| {
                        let shown = format!(r#"{{"number":{n},"state":"OPEN","title":"task"}}"#);
                        lane::parse_issue("test", &shown).unwrap()
                    })
                    .collect(),
                complete,
            },
        }
    }

    fn said(listed: Vec<Listed>) -> String {
        let seen = QueueSeen {
            listed,
            unknown: vec![String::from("GitHub gave no answer")],
            ..QueueSeen::default()
        };
        let key = String::from("github:o/r#7");
        let listing = InTheListing::of(&key, &seen);
        let kept = KeptPriority {
            key,
            priority: 5,
            by: String::from("owner"),
            at: Timestamp::UNIX_EPOCH,
            why: String::new(),
        };
        KeptForTheIssue { kept, listing }.human()
    }

    #[test]
    fn the_answer_says_whether_a_lane_will_take_the_issue_as_things_stand() {
        let here = said(vec![listed("a", &[1], true), listed("b", &[7], true)]);
        assert_eq!(here.lines().count(), 1, "{here}");
        assert!(here.starts_with("github:o/r#7 priority: 5"), "{here}");
        let absent = said(vec![listed("a", &[1], true), listed("b", &[], true)]);
        assert!(
            absent.contains("no lane will take it until it is listed")
                && absent.contains("labelled a or b"),
            "{absent}"
        );
        let cut_short = said(vec![listed("a", &[1], false)]);
        assert!(cut_short.contains("only the oldest 1 open"), "{cut_short}");
        let unread = said(Vec::new());
        assert!(unread.contains("GitHub gave no answer"), "{unread}");
    }
}
