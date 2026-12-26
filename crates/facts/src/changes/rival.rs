use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use jiff::Timestamp;

use super::lines::File;
use super::link::{Change, Link};
use super::worked::{Edit, Worked};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rival<'a> {
    pub session: &'a str,
    pub change: usize,
}

#[derive(Debug, Default)]
pub struct Rivals<'a> {
    pub landed: Vec<usize>,
    pub changed_its_lines: Option<Rival<'a>>,
    pub edited_after_it: Option<Rival<'a>>,
}

struct Place<'a> {
    checkout: &'a Path,
    branch: Option<&'a str>,
}

impl Place<'_> {
    fn may_be_that_of(&self, edit: &Edit) -> bool {
        let branches = self.branch.zip(edit.branch.as_deref());
        self.checkout == edit.checkout && branches.is_none_or(|(one, other)| one == other)
    }

    fn is_known_to_be_that_of(&self, edit: &Edit) -> bool {
        self.may_be_that_of(edit) && self.branch.is_some() && edit.branch.is_some()
    }
}

fn branch_of<'a>(change: &'a Change, linked: &[&'a Worked]) -> Option<&'a str> {
    let told = || {
        let made = linked.iter().flat_map(|worked| &worked.made);
        let its = made.filter(|made| change.is_made_of(made));
        let told: BTreeSet<&str> = its.filter_map(|made| made.branch.as_deref()).collect();
        told.first().copied().filter(|_| told.len() == 1)
    };
    change.branch.as_deref().or_else(told)
}

fn is_for(change: &Change, branch: Option<&str>, worked: &Worked, edit: &Edit) -> bool {
    let is_its_branch = |edit: &Edit| edit.branch.is_some() && edit.branch.as_deref() == branch;
    let is_on_another = branch.is_some()
        && edit.branch.is_some()
        && !is_its_branch(edit)
        && worked.edits.iter().any(is_its_branch);
    edit.at <= change.landed
        && !is_on_another
        && (change.files.is_empty() || change.files.contains(&edit.file))
}

fn places_of<'a>(
    change: &Change,
    branch: Option<&'a str>,
    linked: &[&'a Worked],
) -> Vec<Place<'a>> {
    let edited = linked.iter().flat_map(|worked| {
        let edits = worked.edits.iter();
        edits.filter(|edit| is_for(change, branch, worked, edit))
    });
    let edited = edited.map(|edit| Place {
        checkout: &edit.checkout,
        branch: edit.branch.as_deref().or(branch),
    });
    let made = linked.iter().flat_map(|worked| &worked.made);
    let committed = made
        .filter(|made| change.is_made_of(made))
        .filter_map(|made| {
            Some(Place {
                checkout: made.checkout.as_deref()?,
                branch: made.branch.as_deref().or(branch),
            })
        });
    edited.chain(committed).collect()
}

fn last_act(worked: &Worked, edits: &[&Edit], landed: Timestamp) -> Option<Timestamp> {
    let edited = edits.iter().map(|edit| edit.at).max();
    let made = worked.made.iter();
    let made = made
        .filter(|made| !made.is_of_another_repository && made.at <= landed)
        .map(|made| made.at)
        .max();
    edited.or(made).or(worked.first)
}

pub fn rivals<'a>(
    changes: &[Change],
    links: &[Vec<Link>],
    worked: &'a [Worked],
) -> BTreeMap<&'a str, Rivals<'a>> {
    let nth_of: HashMap<&str, usize> = worked
        .iter()
        .enumerate()
        .map(|(nth, worked)| (worked.session.as_str(), nth))
        .collect();
    let linked: Vec<BTreeSet<usize>> = links
        .iter()
        .map(|links| {
            let sessions = links.iter();
            sessions
                .filter_map(|link| nth_of.get(link.session.as_str()).copied())
                .collect()
        })
        .collect();
    let linked_to_any: BTreeSet<usize> = linked.iter().flatten().copied().collect();
    let mut found: BTreeMap<&str, Rivals<'a>> = BTreeMap::new();
    for (nth, change) in changes.iter().enumerate() {
        let its = &linked[nth];
        let its_sessions: Vec<&Worked> = its.iter().map(|session| &worked[*session]).collect();
        let branch = branch_of(change, &its_sessions);
        let places = places_of(change, branch, &its_sessions);
        let mut edits: Vec<(usize, &Edit)> = Vec::new();
        for (session, one) in worked.iter().enumerate() {
            let is_in_one_of = |edit: &Edit| match linked_to_any.contains(&session) {
                true => places
                    .iter()
                    .any(|place| place.is_known_to_be_that_of(edit)),
                false => places.iter().any(|place| place.may_be_that_of(edit)),
            };
            let counts = |edit: &&Edit| match its.contains(&session) {
                true => is_for(change, branch, one, edit),
                false => {
                    edit.at <= change.landed
                        && change.files.contains(&edit.file)
                        && is_in_one_of(edit)
                }
            };
            edits.extend(one.edits.iter().filter(counts).map(|edit| (session, edit)));
        }
        edits.sort_by_key(|(_, edit)| edit.at);

        for session in its {
            let one = &worked[*session];
            let own: Vec<&Edit> = edits
                .iter()
                .filter(|(by, _)| by == session)
                .map(|(_, edit)| *edit)
                .collect();
            let last = last_act(one, &own, change.landed);
            let after = edits
                .iter()
                .find(|(by, edit)| by != session && last.is_none_or(|last| edit.at > last));
            let rivals = found.entry(&one.session).or_default();
            rivals.landed.push(nth);
            if let Some((by, _)) = after {
                rivals.edited_after_it.get_or_insert(Rival {
                    session: &worked[*by].session,
                    change: nth,
                });
            }
        }
        for (owner, by) in whose_lines_were_changed(changes, &linked, nth, &edits) {
            let rivals = found.entry(&worked[owner].session).or_default();
            rivals.changed_its_lines.get_or_insert(Rival {
                session: &worked[by].session,
                change: nth,
            });
        }
    }
    found
}

fn whose_lines_were_changed(
    changes: &[Change],
    linked: &[BTreeSet<usize>],
    this: usize,
    edits: &[(usize, &Edit)],
) -> Vec<(usize, usize)> {
    let mut of_each_file: BTreeMap<&str, Vec<(usize, &Edit)>> = BTreeMap::new();
    for (by, edit) in edits {
        of_each_file
            .entry(&edit.file)
            .or_default()
            .push((*by, edit));
    }
    let mut found = Vec::new();
    for (name, edits) in of_each_file {
        let mut sessions = edits.iter().map(|(by, _)| by);
        let first = sessions.next();
        if sessions.all(|by| Some(by) == first) {
            continue;
        }
        let mut landings: Vec<(Timestamp, &BTreeSet<usize>)> = changes
            .iter()
            .zip(linked)
            .enumerate()
            .filter(|(nth, (change, _))| {
                *nth != this && change.files.iter().any(|file| file == name)
            })
            .map(|(_, (change, linked))| (change.landed, linked))
            .collect();
        landings.sort_by_key(|(landed, _)| *landed);
        let mut landings = landings.into_iter().peekable();
        let mut file = File::default();
        for (by, edit) in edits {
            while let Some((_, landed_by)) = landings.next_if(|(landed, _)| *landed < edit.at) {
                let is_of_this = |owner: usize| linked[this].contains(&owner);
                file.forget(|owner| landed_by.contains(&owner) || !is_of_this(owner));
            }
            let owners = file.edited(by, &edit.lines);
            found.extend(owners.into_iter().map(|owner| (owner, by)));
        }
    }
    found
}
