use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use together::{Changed, Note, Notes, Session};
use wf::first_look::{self, ChangedBefore, WorkTree, changed_before_each};
use wf::hook::{Answer, Event, Handler, Moment, StateDir};
use wf::{Factory, Hand};

use super::noted::{Its, Noted, PossiblePartialCommits};
use super::reading::{
    blobs_at, fits_a_line, names_of_stashes, trees_of, unpushed_where_a_remote_is_followed,
};
use super::shown::{LETTERS_OF_A_COMMIT, on_one_line};
use crate::kept::ToldItLeaves;

pub const LEAVING: &str = "what the session leaves lying";
const LOOKS_FIRST: &str = "what was there before the session";
const MOST_NAMED: usize = 8;
const AN_ANSWER_IS_GIVEN_WITHIN: Duration = Duration::from_millis(50);
const TOLD_FIRST: &str = "This session leaves work of its own lying:";
const TOLD_LAST: &str = "Finish it as far as the person wants it finished, or tell the person what you leave on purpose. You are told this once: the next stop goes through.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Uncommitted,
    Stashed,
    Unpushed,
}

pub trait ToldOf {
    const KINDS: &'static [Kind];
}

pub struct EveryKind;

impl ToldOf for EveryKind {
    const KINDS: &'static [Kind] = &[Kind::Uncommitted, Kind::Stashed, Kind::Unpushed];
}

pub fn tells_a_session_what_it_leaves<T: ToldOf>(factory: Factory) -> Factory {
    let factory = if T::KINDS.contains(&Kind::Uncommitted) {
        factory.on_hook_where(LOOKS_FIRST, may_come_first, first_look::HANDLER)
    } else {
        factory
    };
    together::register(factory).on_hook_where(
        LEAVING,
        is_concerned_by::<T>,
        Handler::WithoutStore(tell_the_agent::<T>),
    )
}

fn is_of_a_lane(event: &Event) -> bool {
    event.step.is_some() || std::env::var_os(lane::WF_UNIT).is_some() || event.session.is_empty()
}

fn may_come_first(event: &Event, _: &StateDir) -> bool {
    !is_of_a_lane(event)
        && match &event.moment {
            Moment::SessionStarts(_) => true,
            Moment::BeforeTool(call) | Moment::AfterTool { call, .. } => {
                event.app.may_change_files(call)
            }
            _ => false,
        }
}

fn is_concerned_by<T: ToldOf>(event: &Event, state_dir: &StateDir) -> bool {
    let is_a_first_stop = matches!(
        event.moment,
        Moment::Stops {
            held_before: false,
            ..
        }
    );
    let may_leave_some = || {
        state_dir
            .find()
            .and_then(|dir| Notes::in_state(&dir).of(&Session::of(event)))
            .map_or(true, |note| {
                note.is_some_and(|note| T::KINDS.iter().any(|kind| kind.may_be_in(&note)))
            })
    };
    is_a_first_stop && !is_of_a_lane(event) && may_leave_some()
}

impl Kind {
    fn may_be_in(self, note: &Note) -> bool {
        match self {
            Kind::Uncommitted => note.changed.iter().any(Changed::is_surely_its),
            Kind::Stashed => !note.stashes.is_empty(),
            Kind::Unpushed => !note.commits.is_empty(),
        }
    }
}

struct LeftThing {
    known_as: String,
    place: String,
    name: String,
}

fn tell_the_agent<T: ToldOf>(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let session = Session::of(event);
    let notes = Notes::in_state(hand.state_dir());
    let (Some(own), Some(here)) = (notes.of(&session)?, WorkTree::around(hand.root()?)) else {
        return Ok(Answer::Nothing);
    };
    if !event.agent_can_be_told_now() {
        return Ok(Answer::Nothing);
    }
    let changed = own.changed.iter().map(|changed| changed.at);
    let stashed = own.stashes.iter().map(|made| made.at);
    let committed = own.commits.iter().map(|made| made.at);
    let Some(first) = changed.chain(stashed).chain(committed).min() else {
        return Ok(Answer::Nothing);
    };
    let look = Look {
        event,
        hand,
        here,
        own: &own,
        of_lanes: hand.state_dir().canonicalize()?,
    };
    let notes = with_doubtful_changes_apart(notes.all_that_may_follow(first)?, &session);
    let noted = Noted::of(&notes);
    let mut left = Vec::new();
    for kind in T::KINDS.iter().filter(|kind| kind.may_be_in(&own)) {
        left.extend(match kind {
            Kind::Uncommitted => look.uncommitted(&noted)?,
            Kind::Stashed => look.stashed(&noted)?,
            Kind::Unpushed => look.unpushed(&noted)?,
        });
    }
    let mut told = ToldItLeaves::to(hand.state_dir(), session)?;
    let news: Vec<&LeftThing> = left
        .iter()
        .filter(|thing| !told.has(&thing.known_as))
        .collect();
    let text = in_words(&news);
    let time_left = hand.time_left_to_answer();
    if time_left.is_some_and(|time_left| time_left <= AN_ANSWER_IS_GIVEN_WITHIN) {
        return Ok(Answer::Nothing);
    }
    let left = left.into_iter().map(|thing| thing.known_as).collect();
    told.is_now(left, hand.state_dir())?;
    Ok(text.map_or(Answer::Nothing, Answer::ForAgent))
}

fn with_doubtful_changes_apart(notes: Vec<Note>, session: &Session) -> Vec<Note> {
    let someone = Session {
        app: String::new(),
        id: String::new(),
    };
    let mut apart = Vec::new();
    for mut note in notes {
        if note.session == *session {
            let (sure, doubtful) = std::mem::take(&mut note.changed)
                .into_iter()
                .partition(Changed::is_surely_its);
            note.changed = sure;
            apart.push(Note {
                session: someone.clone(),
                changed: doubtful,
                read: Vec::new(),
                looked_after: Vec::new(),
                stashes: Vec::new(),
                commits: Vec::new(),
                committed: Vec::new(),
            });
        }
        apart.push(note);
    }
    apart
}

struct Look<'a> {
    event: &'a Event,
    hand: &'a Hand<'a, ()>,
    here: WorkTree,
    own: &'a Note,
    of_lanes: PathBuf,
}

impl Look<'_> {
    fn is_surely_among(&self, makers: &[Its<'_>]) -> bool {
        makers
            .iter()
            .any(|its| *its.session == self.own.session && !its.perhaps)
    }

    fn uncommitted(&self, noted: &Noted<'_>) -> anyhow::Result<Vec<LeftThing>> {
        let mut by_tree: BTreeMap<&Path, BTreeSet<&Path>> = BTreeMap::new();
        for changed in self.own.changed.iter().filter(|it| it.is_surely_its()) {
            let paths = by_tree.entry(&changed.work_tree).or_default();
            paths.insert(&changed.path);
        }
        let mut left = Vec::new();
        for (folder, changed) in by_tree {
            let is_there = |tree: &WorkTree| {
                tree.folder() == folder
                    && tree.repository == self.here.repository
                    && !folder.starts_with(&self.of_lanes)
            };
            if let Some(tree) = WorkTree::around(folder).filter(is_there) {
                left.extend(self.uncommitted_in(&tree, &changed, noted)?);
            }
        }
        Ok(left)
    }

    fn uncommitted_in(
        &self,
        tree: &WorkTree,
        changed: &BTreeSet<&Path>,
        noted: &Noted<'_>,
    ) -> anyhow::Result<Vec<LeftThing>> {
        let uncommitted = together::uncommitted(tree)?;
        let paths: Vec<&Path> = uncommitted
            .iter()
            .filter_map(|file| file.strip_prefix(tree.folder()).ok())
            .filter(|path| changed.contains(path))
            .collect();
        let makers = noted.who_left(tree, &paths, PossiblePartialCommits::Omit)?;
        let its: Vec<&Path> = paths
            .into_iter()
            .zip(makers)
            .filter(|(_, makers)| makers.iter().any(|it| *it.session == self.own.session))
            .map(|(path, _)| path)
            .collect();
        let files: Vec<PathBuf> = its.iter().map(|path| tree.folder().join(path)).collect();
        let before = changed_before_each(self.hand, self.event.app, &self.event.session, &files)?;
        let place = if *tree == self.here {
            String::from("uncommitted")
        } else {
            format!("uncommitted in {}", tree.folder().display())
        };
        its.into_iter()
            .zip(before)
            .filter(|(_, before)| *before != ChangedBefore::AndUntouchedSince)
            .map(|(path, _)| {
                let name = path.display().to_string();
                let committed = committed_as(tree, path)?.unwrap_or_default();
                Ok(LeftThing {
                    known_as: format!("{}: {name} over {committed}", tree.top),
                    place: place.clone(),
                    name: on_one_line(&name),
                })
            })
            .collect()
    }

    fn stashed(&self, noted: &Noted<'_>) -> anyhow::Result<Vec<LeftThing>> {
        Ok(names_of_stashes(&self.here)?
            .into_iter()
            .filter(|stash| self.is_surely_among(&noted.makers_of_stash(&stash.id)))
            .map(|stash| LeftThing {
                name: format!("stash@{{{}}} ({})", stash.number, on_one_line(&stash.says)),
                known_as: format!("stash {}", stash.id),
                place: String::from("still stashed"),
            })
            .collect())
    }

    fn unpushed(&self, noted: &Noted<'_>) -> anyhow::Result<Vec<LeftThing>> {
        let trees = trees_of(&self.here)?;
        let of_lanes: Vec<_> = trees
            .iter()
            .filter(|tree| tree.tree.folder().starts_with(&self.of_lanes))
            .collect();
        Ok(unpushed_where_a_remote_is_followed(&self.here, &of_lanes)?
            .into_iter()
            .filter(|commit| self.is_surely_among(&noted.made(commit)))
            .map(|commit| {
                let id: String = commit.id.chars().take(LETTERS_OF_A_COMMIT).collect();
                let branch = commit.branch.unwrap_or_default();
                LeftThing {
                    name: format!("{id} ({})", on_one_line(&commit.subject)),
                    known_as: format!("commit {}", commit.id),
                    place: format!("committed on {branch} and on no remote"),
                }
            })
            .collect())
    }
}

fn committed_as(tree: &WorkTree, path: &Path) -> anyhow::Result<Option<String>> {
    if !fits_a_line(path.as_os_str().as_bytes()) {
        return Ok(None);
    }
    Ok(blobs_at(tree, &[("HEAD", path)])?
        .into_iter()
        .next()
        .flatten())
}

fn in_words(news: &[&LeftThing]) -> Option<String> {
    let mut places: Vec<(&str, Vec<&str>)> = Vec::new();
    for thing in news {
        match places.iter_mut().find(|(place, _)| *place == thing.place) {
            Some((_, names)) => names.push(&thing.name),
            None => places.push((&thing.place, vec![&thing.name])),
        }
    }
    if places.is_empty() {
        return None;
    }
    let lines = places.iter().map(|(place, names)| {
        let named = names.len().min(MOST_NAMED);
        let more = match names.len() - named {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        format!("- {place}: {}{more}", names[..named].join(", "))
    });
    let told: Vec<String> = [TOLD_FIRST.to_owned()]
        .into_iter()
        .chain(lines)
        .chain([TOLD_LAST.to_owned()])
        .collect();
    Some(told.join("\n"))
}
