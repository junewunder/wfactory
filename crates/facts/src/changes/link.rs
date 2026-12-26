use std::collections::{BTreeMap, HashMap};

use jiff::{SignedDuration, Timestamp};
use serde::Serialize;

use super::worked::{Made, Worked};

const A_COMMIT_MAY_COME_LATER_BY: SignedDuration = SignedDuration::from_hours(24);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkedBy {
    PullRequest,
    Branch,
    Commits,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Link {
    pub session: String,
    pub linked_by: LinkedBy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Own {
    pub id: String,
    pub authored: Timestamp,
    pub committed: Timestamp,
    pub files: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub pull_request: Option<u64>,
    pub commit: Option<String>,
    pub title: Option<String>,
    pub landed: Timestamp,
    pub branch: Option<String>,
    pub files: Vec<String>,
    pub own: Vec<Own>,
}

impl Change {
    pub fn is_made_of(&self, made: &Made) -> bool {
        let of_the_change = self.own.iter().map(|own| &own.id);
        of_the_change
            .chain(&self.commit)
            .any(|id| id.starts_with(&made.id))
    }

    pub fn began(&self) -> Timestamp {
        let first = self.own.iter().map(|own| own.authored).min();
        let first = first.map_or(self.landed, |first| first.min(self.landed));
        first
            .checked_sub(A_COMMIT_MAY_COME_LATER_BY)
            .unwrap_or(first)
    }
}

struct Seen<'a> {
    worked: &'a Worked,
    first_edits: HashMap<&'a str, Timestamp>,
    on_branches: HashMap<&'a str, Vec<Timestamp>>,
}

impl<'a> Seen<'a> {
    fn of(worked: &'a Worked) -> Seen<'a> {
        let mut on_branches: HashMap<&str, Vec<Timestamp>> = HashMap::new();
        for (branch, at) in worked.on_branches() {
            on_branches.entry(branch).or_default().push(at);
        }
        Seen {
            worked,
            first_edits: worked.first_edits(),
            on_branches,
        }
    }

    fn worked_on_its_branch(&self, change: &Change, landed_before: Option<Timestamp>) -> bool {
        let times = change
            .branch
            .as_deref()
            .and_then(|branch| self.on_branches.get(branch));
        self.worked.last.is_some_and(|last| last >= change.began())
            && times
                .into_iter()
                .flatten()
                .any(|at| *at <= change.landed && landed_before.is_none_or(|landed| *at > landed))
    }

    fn was_told_of_a_commit(&self, change: &Change) -> bool {
        (self.worked.made.iter()).any(|made| change.is_made_of(made))
    }

    fn edited_most_of(&self, files: &[String], until: Timestamp) -> bool {
        let edited = files
            .iter()
            .filter(|file| {
                let first = self.first_edits.get(file.as_str());
                first.is_some_and(|first| *first <= until)
            })
            .count();
        edited * 2 > files.len()
    }

    fn edited_a_commit_made_while_it_ran(&self, change: &Change) -> bool {
        let Some((first, last)) = self.worked.first.zip(self.worked.last) else {
            return false;
        };
        change.own.iter().any(|own| {
            let files = own.files.as_ref().unwrap_or(&change.files);
            (first..=last).contains(&own.authored)
                && self.edited_most_of(files, own.committed.max(own.authored))
        })
    }

    fn linked_by(&self, change: &Change, landed_before: Option<Timestamp>) -> Option<LinkedBy> {
        let on_its_branch = self.worked_on_its_branch(change, landed_before);
        let made_a_commit = self.was_told_of_a_commit(change);
        let is_named =
            (change.pull_request).is_some_and(|number| self.worked.named.contains(&number));
        let opened_it =
            (self.worked.opened.iter()).any(|opened| change.pull_request == Some(opened.number));
        let had_a_hand_in_it =
            || on_its_branch || made_a_commit || self.edited_most_of(&change.files, change.landed);
        if opened_it || (is_named && had_a_hand_in_it()) {
            Some(LinkedBy::PullRequest)
        } else if on_its_branch {
            Some(LinkedBy::Branch)
        } else {
            made_a_commit.then_some(LinkedBy::Commits)
        }
    }
}

pub fn link(changes: &[Change], sessions: &[Worked]) -> Vec<Vec<Link>> {
    let mut landings: BTreeMap<&str, Vec<Timestamp>> = BTreeMap::new();
    for change in changes {
        if let Some(branch) = &change.branch {
            landings.entry(branch).or_default().push(change.landed);
        }
    }
    let seen: Vec<Seen<'_>> = sessions.iter().map(Seen::of).collect();
    let link = |seen: &Seen<'_>, linked_by| Link {
        session: seen.worked.session.clone(),
        linked_by,
    };
    changes
        .iter()
        .map(|change| {
            let of_its_branch = change.branch.as_deref();
            let landed_before = of_its_branch
                .and_then(|branch| landings.get(branch))
                .into_iter()
                .flatten()
                .filter(|landed| **landed < change.landed)
                .max()
                .copied();
            let mut linked: Vec<Link> = seen
                .iter()
                .filter_map(|seen| Some(link(seen, seen.linked_by(change, landed_before)?)))
                .collect();
            if linked.is_empty() {
                linked = seen
                    .iter()
                    .filter(|seen| seen.edited_a_commit_made_while_it_ran(change))
                    .map(|seen| link(seen, LinkedBy::Commits))
                    .collect();
            }
            linked.sort_by_key(|link| link.linked_by);
            linked
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use jiff::Timestamp;

    use super::super::lines::Lines;
    use super::super::worked::{Edit, Worked};
    use super::{Change, LinkedBy, Own, link};

    fn at(hour: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + hour * 3600).unwrap()
    }

    fn edits(session: &str, hour: i64, files: &[&str], branch: Option<&str>) -> Worked {
        Worked {
            session: session.to_owned(),
            first: Some(at(hour - 1)),
            last: Some(at(hour + 1)),
            edits: files
                .iter()
                .map(|file| Edit {
                    at: at(hour),
                    file: (*file).to_owned(),
                    checkout: PathBuf::from("/w/r"),
                    branch: branch.map(str::to_owned),
                    in_reply: None,
                    lines: Lines::Unknown,
                })
                .collect(),
            ..Worked::default()
        }
    }

    fn change(number: Option<u64>, branch: Option<&str>, (made, landed): (i64, i64)) -> Change {
        let files = vec![String::from("a.txt"), String::from("b.txt")];
        Change {
            pull_request: number,
            commit: None,
            title: None,
            landed: at(landed),
            branch: branch.map(str::to_owned),
            files: files.clone(),
            own: vec![Own {
                id: String::from("0a1b2c3d"),
                authored: at(made),
                committed: at(made),
                files: Some(files),
            }],
        }
    }

    fn sessions(changes: &[Change], worked: &[Worked]) -> Vec<Vec<(String, LinkedBy)>> {
        link(changes, worked)
            .into_iter()
            .map(|links| {
                let links = links.into_iter();
                links.map(|link| (link.session, link.linked_by)).collect()
            })
            .collect()
    }

    #[test]
    fn a_branch_used_again_belongs_to_the_pull_request_that_landed_next() {
        let changes = [
            change(Some(2), Some("dev"), (30, 31)),
            change(Some(1), Some("dev"), (10, 11)),
        ];
        let worked = [
            edits("first", 9, &["x.txt"], Some("dev")),
            edits("second", 29, &["x.txt"], Some("dev")),
            edits("too-late", 40, &["x.txt"], Some("dev")),
        ];
        let by_branch = |session: &str| vec![(session.to_owned(), LinkedBy::Branch)];
        assert_eq!(
            sessions(&changes, &worked),
            [by_branch("second"), by_branch("first")]
        );
    }

    #[test]
    fn a_commit_counts_only_for_who_had_edited_most_of_its_files_and_ran_as_it_was_made() {
        let pushed = [change(None, None, (10, 10))];
        let worked = [
            edits("made-it", 10, &["a.txt", "b.txt", "c.txt"], None),
            edits("edited-one-of-two", 10, &["a.txt"], None),
            edits("had-ended", 5, &["a.txt", "b.txt"], None),
        ];
        let by_commits = vec![(String::from("made-it"), LinkedBy::Commits)];
        assert_eq!(sessions(&pushed, &worked), [by_commits]);
    }

    #[test]
    fn who_edited_the_same_files_gets_no_part_in_a_change_another_is_known_to_have_made() {
        let changes = [change(Some(1), Some("greet"), (10, 11))];
        let worked = [
            edits("made-it", 10, &["a.txt"], Some("greet")),
            edits("beside-it", 10, &["a.txt", "b.txt"], Some("other")),
        ];
        let by_branch = vec![(String::from("made-it"), LinkedBy::Branch)];
        assert_eq!(sessions(&changes, &worked), [by_branch]);
    }

    #[test]
    fn a_named_pull_request_counts_only_with_work_on_it() {
        let changes = [change(Some(1), Some("greet"), (10, 11))];
        let naming = |session: &str, files: &[&str]| Worked {
            named: [1].into(),
            ..edits(session, 10, files, None)
        };
        let worked = [
            naming("commented", &["elsewhere.txt"]),
            naming("made-it", &["a.txt", "b.txt"]),
        ];
        let by_name = vec![(String::from("made-it"), LinkedBy::PullRequest)];
        assert_eq!(sessions(&changes, &worked), [by_name]);
    }
}
