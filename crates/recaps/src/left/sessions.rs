use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use anyhow::Context;
use lane::{BASE_DIR, LANDING_DIR, WORK_DIR, work_tree_of};
use machines::opened_session::State;
use machines::unit;
use store::Store;
use together::{Note, Session};
use tracker::{OpenedSession, Tracker, UnitId};
use wf::Hand;
use wf::hook::App;

use super::reading::Tree;
use super::shown::{Asked, Entry, LeftBy};
use crate::command::made;
use crate::kept::kept_of;
use crate::recap::{Made, Recap};

pub enum Unit {
    None,
    MadeByWf,
    UnderWay(UnitId),
}

pub struct Units {
    state_dir: PathBuf,
    under_way: BTreeSet<UnitId>,
}

fn opened(state_dir: &Path) -> anyhow::Result<Option<Store>> {
    let path = state_dir.join(wf::DATABASE_FILE);
    if !path.exists() {
        return Ok(None);
    }
    Store::open_to_read(&path).map(Some).with_context(|| {
        format!(
            "cannot tell which sessions are still open: {} cannot be read",
            path.display()
        )
    })
}

impl Units {
    pub fn in_state(state_dir: &Path) -> anyhow::Result<Units> {
        let mut under_way = BTreeSet::new();
        if let Some(mut store) = opened(state_dir)? {
            for unit in Tracker::new(&mut store).list(None)? {
                if unit::is_held(unit.state) || unit.state == unit::State::Waiting {
                    under_way.insert(unit.id);
                }
            }
        }
        Ok(Units {
            state_dir: state_dir
                .canonicalize()
                .unwrap_or_else(|_| state_dir.to_path_buf()),
            under_way,
        })
    }

    pub fn of(&self, tree: &Path) -> Unit {
        let is_in = |dir: &str| tree.parent() == Some(&self.state_dir.join(dir));
        if is_in(LANDING_DIR) || is_in(BASE_DIR) {
            return Unit::MadeByWf;
        }
        let name = tree.file_name().and_then(|name| name.to_str());
        match name.and_then(work_tree_of) {
            Some((unit, _)) if is_in(WORK_DIR) && self.under_way.contains(&unit) => {
                Unit::UnderWay(unit)
            }
            _ => Unit::None,
        }
    }
}

pub struct Sessions<'a> {
    hand: &'a Hand<'a, ()>,
    store: Option<Store>,
    in_units_under_way: BTreeSet<&'a Session>,
    known: HashMap<Session, Option<OpenedSession>>,
}

impl<'a> Sessions<'a> {
    pub fn new(
        hand: &'a Hand<'a, ()>,
        notes: &'a [Note],
        under_way: &[Tree],
    ) -> anyhow::Result<Sessions<'a>> {
        let is_under_way =
            |folder: &Path| under_way.iter().any(|tree| tree.tree.folder() == folder);
        Ok(Sessions {
            hand,
            store: opened(hand.state_dir())?,
            in_units_under_way: notes
                .iter()
                .filter(|note| {
                    let changed = note.changed.iter().map(|changed| &changed.work_tree);
                    let looked = note.looked_after.iter().map(|look| &look.work_tree);
                    changed.chain(looked).any(|tree| is_under_way(tree))
                })
                .map(|note| &note.session)
                .collect(),
            known: HashMap::new(),
        })
    }

    fn opened(&mut self, session: &Session) -> anyhow::Result<Option<&OpenedSession>> {
        if !self.known.contains_key(session) {
            let found = match &self.store {
                Some(store) => tracker::opened_session(store.sql()?, &session.app, &session.id)?,
                None => None,
            };
            self.known.insert(session.clone(), found);
        }
        Ok(self.known.get(session).and_then(Option::as_ref))
    }

    pub fn is_open(&mut self, session: &Session) -> anyhow::Result<bool> {
        let is_in_a_unit = self.in_units_under_way.contains(session);
        Ok(match self.opened(session)? {
            Some(opened) => {
                opened.state == State::Open
                    && opened.process.is_none_or(|process| process.still_runs())
            }
            None => is_in_a_unit,
        })
    }

    fn recap(&self, session: &Session) -> Option<Recap> {
        let known =
            kept_of(self.hand.state_dir(), &session.app, &session.id).and_then(|kept| match kept {
                Some(recap) => Ok(Some(recap)),
                None if session.app == App::ClaudeCode.to_string() => {
                    made(self.hand, session, Made::FromItsTranscript)
                }
                None => Ok(None),
            });
        known.unwrap_or_else(|error| {
            tracing::warn!(name: "recap.not_read_for_what_was_left", about = session.id, error = format!("{error:#}"), "recap.not_read_for_what_was_left");
            None
        })
    }

    pub fn about(&mut self, session: Session, left: LeftBy) -> anyhow::Result<Entry> {
        let recap = self.recap(&session);
        let opened = self.opened(&session)?;
        let ended_at = opened.and_then(|opened| opened.ended_at);
        let last_seen_at = opened
            .map(|opened| opened.seen_at)
            .max(recap.as_ref().and_then(|recap| recap.last));
        Ok(Entry {
            session,
            ended_at,
            last_seen_at,
            asked: recap.map(|recap| Asked::of(&recap.typed)),
            left,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use tracker::UnitId;

    use super::{Unit, Units};

    #[test]
    fn only_the_work_tree_of_a_unit_under_way_is_the_units() {
        let units = Units {
            state_dir: PathBuf::from("/s"),
            under_way: [UnitId(4)].into(),
        };
        let is_under_way =
            |tree: &str| matches!(units.of(Path::new(tree)), Unit::UnderWay(UnitId(4)));
        assert!(is_under_way("/s/work/unit-4-a2"));
        for tree in ["/s/work/unit-5-a1", "/elsewhere/unit-4-a2", "/s/work"] {
            assert!(matches!(units.of(Path::new(tree)), Unit::None), "{tree}");
        }
        let landing = Path::new("/s").join(lane::LANDING_DIR).join("unit-4-a2");
        assert!(matches!(units.of(&landing), Unit::MadeByWf));
    }
}
