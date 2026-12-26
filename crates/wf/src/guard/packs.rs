use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use super::ways::Ways;
use super::{Answer, Guard};

const SEEN_FILE: &str = "guard-packs.json";
const SEEN_LOCK: &str = "guard-packs.lock";
pub(crate) const OF_WF: &str = "wf";
pub(crate) const IS_NEW_FOR: SignedDuration = SignedDuration::from_hours(14 * 24);

#[derive(Debug, Clone)]
pub struct Pack {
    pub name: String,
    pub guards: Vec<Guard>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Declared {
    all: Vec<DeclaredGuard>,
    packs: BTreeSet<String>,
    dropped: BTreeSet<String>,
    softened: BTreeSet<String>,
    watched: BTreeSet<String>,
    in_force: Vec<Guard>,
}

#[derive(Debug, Clone)]
pub(crate) struct DeclaredGuard {
    pub guard: Guard,
    pub packs: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct InForce {
    pub guard: Guard,
    pub way: Way,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Way {
    Strict,
    Softened,
    Watching,
}

type SeenSince = BTreeMap<String, BTreeMap<String, Option<Timestamp>>>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Seen(SeenSince);

impl Declared {
    pub fn add(&mut self, guard: Guard) {
        self.all.push(DeclaredGuard {
            guard,
            packs: Vec::new(),
        });
        self.choose();
    }

    pub fn add_pack(&mut self, pack: Pack) {
        self.packs.insert(pack.name.clone());
        for guard in pack.guards {
            let of_a_pack = self
                .all
                .iter_mut()
                .find(|there| there.is_of_a_pack() && there.guard.name == guard.name);
            match of_a_pack {
                Some(there) if there.packs.contains(&pack.name) => {}
                Some(there) => there.packs.push(pack.name.clone()),
                None => self.all.push(DeclaredGuard {
                    guard,
                    packs: vec![pack.name.clone()],
                }),
            }
        }
        self.choose();
    }

    pub fn add_those_of_wf(&mut self) {
        self.add_pack(Pack {
            name: OF_WF.to_owned(),
            guards: vec![super::reaches_into_wf::guard()],
        });
    }

    pub fn drop_one(&mut self, name: &str) {
        self.dropped.insert(name.to_owned());
        self.choose();
    }

    pub fn soften_one(&mut self, name: &str) {
        self.softened.insert(name.to_owned());
        self.choose();
    }

    pub fn watch_one(&mut self, name: &str) {
        self.watched.insert(name.to_owned());
        self.choose();
    }

    fn choose(&mut self) {
        self.in_force = self
            .to_judge(&Ways::default())
            .map(|InForce { mut guard, way }| {
                if way == Way::Softened {
                    guard.answer = Answer::Warn;
                }
                guard
            })
            .collect();
    }

    fn not_dropped(&self) -> impl Iterator<Item = &DeclaredGuard> {
        self.all
            .iter()
            .filter(|declared| !self.is_dropped(declared))
    }

    pub fn to_judge(&self, here: &Ways) -> impl Iterator<Item = InForce> {
        self.not_dropped().map(|declared| InForce {
            guard: declared.guard.clone(),
            way: self.way_in_force(declared, here),
        })
    }

    pub fn way_in_force(&self, declared: &DeclaredGuard, here: &Ways) -> Way {
        let name = &declared.guard.name;
        self.way_of(name)
            .and_then(|code_says| here.way_here(name, code_says))
            .unwrap_or_else(|| self.way_in_code(declared))
    }

    fn way_in_code(&self, declared: &DeclaredGuard) -> Way {
        if self.watched.contains(&declared.guard.name) {
            Way::Watching
        } else if declared.is_of_a_pack() && self.softened.contains(&declared.guard.name) {
            Way::Softened
        } else {
            Way::Strict
        }
    }

    pub fn way_of(&self, name: &str) -> Option<Way> {
        let ways: Vec<Way> = self
            .not_dropped()
            .filter(|declared| declared.guard.name == name)
            .map(|declared| self.way_in_code(declared))
            .collect();
        let other_than_strict = ways.iter().find(|way| **way != Way::Strict);
        other_than_strict.or(ways.first()).copied()
    }

    pub fn is_dropped_by_name(&self, name: &str) -> bool {
        self.dropped.contains(name) && self.way_of(name).is_none()
    }

    fn names_in_force(&self) -> BTreeSet<&str> {
        let guards = self.in_force.iter();
        guards.map(|guard| guard.name.as_str()).collect()
    }

    pub fn has_no_guard(&self, name: &str) -> anyhow::Error {
        let names: Vec<&str> = self.names_in_force().into_iter().collect();
        if names.is_empty() {
            return anyhow::anyhow!(
                "this factory has no guard in force, so none named {name}: declare one with Factory::guard or Factory::guard_pack first"
            );
        }
        anyhow::anyhow!(
            "this factory has no guard named {name}: name one of {}",
            names.join(", ")
        )
    }

    pub fn in_force(&self) -> &[Guard] {
        &self.in_force
    }

    pub fn all(&self) -> &[DeclaredGuard] {
        &self.all
    }

    pub fn has_a_pack(&self) -> bool {
        self.packs.iter().any(|pack| pack != OF_WF)
    }

    pub fn drops_any(&self) -> bool {
        !self.dropped.is_empty()
    }

    pub fn softens_any(&self) -> bool {
        !self.softened.is_empty()
    }

    pub fn watches_any(&self) -> bool {
        !self.watched.is_empty()
    }

    pub fn is_dropped(&self, declared: &DeclaredGuard) -> bool {
        declared.is_of_a_pack() && self.dropped.contains(&declared.guard.name)
    }

    pub fn checked(&self) -> Result<(), String> {
        let known: BTreeSet<&str> = self
            .all
            .iter()
            .filter(|declared| declared.is_of_a_pack())
            .map(|declared| declared.guard.name.as_str())
            .collect();
        let calls = [
            ("drops_guard", &self.dropped),
            ("softens_guard", &self.softened),
        ];
        for (call, names) in calls {
            if let Some(name) = names.iter().find(|name| !known.contains(name.as_str())) {
                let why = if known.is_empty() {
                    String::from(
                        "and it names no pack with a guard: add .guard_pack(pack), or take the call out",
                    )
                } else {
                    format!(
                        "and none of its packs has a guard of that name: name one of {}",
                        known.into_iter().collect::<Vec<_>>().join(", ")
                    )
                };
                return Err(format!("the factory sets {call}({name:?}), {why}"));
            }
        }
        if let Some(name) = self.dropped.intersection(&self.softened).next() {
            return Err(format!(
                "the factory sets both drops_guard({name:?}) and softens_guard({name:?}): keep the one you mean"
            ));
        }
        if let Some(name) = self.softened.intersection(&self.watched).next() {
            return Err(format!(
                "the factory sets both softens_guard({name:?}) and watches_guard({name:?}): keep the one you mean"
            ));
        }
        if let Some(name) = self.watched.iter().find(|name| self.way_of(name).is_none()) {
            return Err(format!(
                "the factory sets watches_guard({name:?}), but {}",
                self.has_no_guard(name)
            ));
        }
        Ok(())
    }

    fn names_by_pack(&self) -> BTreeMap<&str, BTreeSet<&str>> {
        let mut names: BTreeMap<&str, BTreeSet<&str>> = self
            .packs
            .iter()
            .map(|pack| (pack.as_str(), BTreeSet::new()))
            .collect();
        for DeclaredGuard { guard, packs } in &self.all {
            for pack in packs {
                names.entry(pack).or_default().insert(&guard.name);
            }
        }
        names
    }

    pub fn note_what_is_new(&self, state_dir: &Path, now: Timestamp) -> anyhow::Result<Seen> {
        let names = self.names_by_pack();
        let mut seen = Seen::read(state_dir)?;
        if seen.lacks_none_of(&names) {
            return Ok(seen);
        }
        let _lock = lock(state_dir)?;
        seen = Seen::read(state_dir)?;
        let before = seen.clone();
        for (pack, guards) in &names {
            let is_known = before.0.contains_key(*pack);
            let there = seen.0.entry((*pack).to_owned()).or_default();
            for guard in guards {
                if there.contains_key(*guard) {
                    continue;
                }
                let since = before.since_when_first_noted(guard, &names, now);
                there.insert((*guard).to_owned(), since);
                if is_known {
                    tracing::info!(name: "guard.new_in_pack", guard, pack, "guard.new_in_pack");
                }
            }
        }
        seen.write(state_dir)?;
        Ok(seen)
    }

    pub fn note_or_log(&self, state_dir: &Path, now: Timestamp) {
        if let Err(error) = self.note_what_is_new(state_dir, now) {
            tracing::warn!(name: "guard.packs_not_noted", error = format!("{error:#}"), "guard.packs_not_noted");
        }
    }
}

impl DeclaredGuard {
    pub fn is_of_wf(&self) -> bool {
        self.packs == [OF_WF]
    }

    pub fn is_of_a_pack(&self) -> bool {
        !self.packs.is_empty()
    }
}

impl Seen {
    fn read(state_dir: &Path) -> anyhow::Result<Seen> {
        let file = state_dir.join(SEEN_FILE);
        let unread = || format!("cannot read {}", file.display());
        match std::fs::read(&file) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Seen::default()),
            text => serde_json::from_slice(&text.with_context(unread)?)
                .map(Seen)
                .with_context(unread),
        }
    }

    fn write(&self, state_dir: &Path) -> anyhow::Result<()> {
        let partial = tempfile::NamedTempFile::new_in(state_dir)?;
        serde_json::to_writer(&partial, &self.0)?;
        let file = state_dir.join(SEEN_FILE);
        partial
            .persist(&file)
            .with_context(|| format!("cannot write {}", file.display()))?;
        Ok(())
    }

    fn lacks_none_of(&self, names: &BTreeMap<&str, BTreeSet<&str>>) -> bool {
        names.iter().all(|(pack, guards)| {
            self.0
                .get(*pack)
                .is_some_and(|there| guards.iter().all(|guard| there.contains_key(*guard)))
        })
    }

    fn since_when_first_noted(
        &self,
        guard: &str,
        names: &BTreeMap<&str, BTreeSet<&str>>,
        now: Timestamp,
    ) -> Option<Timestamp> {
        let has_it_now = |pack: &str| names.get(pack).is_some_and(|held| held.contains(guard));
        let noted_in = |in_use: bool| {
            self.0
                .iter()
                .filter(|(pack, _)| has_it_now(pack) == in_use)
                .filter_map(|(_, noted)| noted.get(guard).copied())
                .max()
        };
        let a_known_pack_gains_it = || {
            let gains = self.0.keys().any(|pack| has_it_now(pack));
            gains.then_some(Some(now))
        };
        noted_in(true)
            .or_else(a_known_pack_gains_it)
            .or_else(|| noted_in(false))
            .flatten()
    }

    pub fn new_until(&self, declared: &DeclaredGuard, now: Timestamp) -> Option<Timestamp> {
        let name = &declared.guard.name;
        let since = declared
            .packs
            .iter()
            .filter_map(|pack| self.0.get(pack)?.get(name).copied().flatten())
            .max()?;
        let until = since.checked_add(IS_NEW_FOR).ok()?;
        (now < until).then_some(until)
    }
}

fn lock(state_dir: &Path) -> anyhow::Result<File> {
    let path = state_dir.join(SEEN_LOCK);
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    lock.lock()
        .with_context(|| format!("cannot lock {}", path.display()))?;
    Ok(lock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::{Advice, Examples, Pattern};

    fn named(name: &str) -> Guard {
        Guard {
            name: name.to_owned(),
            stops: Pattern::Where(|_| true),
            answer: Answer::Refuse,
            advice: Advice {
                reason: String::from("It breaks."),
                instead: String::from("Do this."),
            },
            examples: Examples::default(),
            looks_again: None,
            follows_commands: None,
            after_the_call: None,
            at_git: None,
        }
    }

    fn pack(name: &str, guards: &[&str]) -> Pack {
        Pack {
            name: name.to_owned(),
            guards: guards.iter().copied().map(named).collect(),
        }
    }

    fn of(packs: impl IntoIterator<Item = Pack>) -> Declared {
        let mut declared = Declared::default();
        packs.into_iter().for_each(|pack| declared.add_pack(pack));
        declared
    }

    fn names(declared: &Declared) -> Vec<&str> {
        let guards = declared.in_force().iter();
        guards.map(|guard| guard.name.as_str()).collect()
    }

    fn new_ones(declared: &Declared, dir: &Path, now: Timestamp) -> Vec<String> {
        let seen = declared.note_what_is_new(dir, now).unwrap();
        let new = declared.all().iter();
        new.filter(|declared| seen.new_until(declared, now).is_some())
            .map(|declared| declared.guard.name.clone())
            .collect()
    }

    #[test]
    fn a_guard_two_packs_share_is_there_once_and_dropping_it_takes_it_from_both() {
        let mut declared = of([pack("a", &["x", "y"]), pack("b", &["y", "z"])]);
        assert_eq!(names(&declared), ["x", "y", "z"]);
        assert_eq!(declared.all()[1].packs, ["a", "b"]);
        declared.drop_one("y");
        assert_eq!(names(&declared), ["x", "z"]);
        assert_eq!(declared.checked(), Ok(()));
    }

    #[test]
    fn a_drop_named_before_its_pack_holds_and_leaves_the_factorys_own_guard_of_that_name() {
        let mut declared = Declared::default();
        declared.drop_one("x");
        declared.add(named("x"));
        declared.add_pack(pack("a", &["x", "y"]));
        assert_eq!(names(&declared), ["x", "y"]);
        assert_eq!(declared.checked(), Ok(()));
        assert_eq!(declared.in_force()[0].answer, Answer::Refuse);
    }

    #[test]
    fn a_name_no_pack_has_is_refused_with_the_known_ones() {
        let calls: [fn(&mut Declared, &str); 2] = [Declared::drop_one, Declared::soften_one];
        for call in calls {
            let mut declared = of([pack("a", &["x", "y"])]);
            declared.add(named("own"));
            call(&mut declared, "own");
            let refused = declared.checked().unwrap_err();
            assert!(refused.ends_with("name one of x, y"), "{refused}");
            let mut without_a_pack = Declared::default();
            call(&mut without_a_pack, "x");
            let refused = without_a_pack.checked().unwrap_err();
            assert!(refused.contains("add .guard_pack(pack)"), "{refused}");
        }
        let mut both = of([pack("a", &["x"])]);
        both.drop_one("x");
        both.soften_one("x");
        let refused = both.checked().unwrap_err();
        assert!(refused.contains("keep the one you mean"), "{refused}");
    }

    #[test]
    fn only_a_guard_in_force_can_be_set_to_watch_also_one_of_the_factorys_own() {
        let mut declared = of([pack("a", &["x", "y"])]);
        declared.add(named("own"));
        declared.watch_one("own");
        assert_eq!(declared.checked(), Ok(()));
        assert_eq!(declared.way_of("own"), Some(Way::Watching));
        assert_eq!(declared.way_of("x"), Some(Way::Strict));
        let refused = |change: fn(&mut Declared), says: &str| {
            let mut declared = declared.clone();
            change(&mut declared);
            let refused = declared.checked().unwrap_err();
            assert!(refused.contains(says), "{refused}");
        };
        refused(|declared| declared.watch_one("z"), "one of own, x, y");
        refused(
            |declared| {
                declared.watch_one("x");
                declared.drop_one("x");
            },
            "one of own, y",
        );
        refused(
            |declared| {
                declared.watch_one("x");
                declared.soften_one("x");
            },
            "keep the one you mean",
        );
    }

    #[test]
    fn a_guard_a_pack_gains_is_new_for_fourteen_days_and_a_pack_named_first_has_no_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let start: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
        let days = |days: i64| start + SignedDuration::from_hours(24 * days);
        let before = of([pack("a", &["x"])]);
        assert_eq!(new_ones(&before, dir.path(), start), [""; 0]);
        let after = of([pack("a", &["x", "y"]), pack("b", &["z"])]);
        assert_eq!(new_ones(&after, dir.path(), days(100)), ["y"]);
        assert_eq!(new_ones(&before, dir.path(), days(101)), [""; 0]);
        assert_eq!(new_ones(&after, dir.path(), days(113)), ["y"]);
        assert_eq!(new_ones(&after, dir.path(), days(114)), [""; 0]);
    }

    #[test]
    fn a_guard_that_was_in_force_through_another_pack_is_not_new() {
        let dir = tempfile::tempdir().unwrap();
        let start: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
        let before = of([pack("a", &["x"]), pack("b", &["y"])]);
        assert_eq!(new_ones(&before, dir.path(), start), [""; 0]);
        let after = of([pack("a", &["x", "y"]), pack("b", &["y"])]);
        assert_eq!(new_ones(&after, dir.path(), start), [""; 0]);
    }

    #[test]
    fn a_new_guard_stays_new_for_its_fourteen_days_when_another_pack_with_it_is_named() {
        let start: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
        let days = |days: i64| start + SignedDuration::from_hours(24 * days);
        let a = |guards: &[&str]| pack("a", guards);
        let b = || pack("b", &["x", "y", "z"]);
        for (named_on_day, packs) in [
            (0, vec![a(&["x", "y"]), b()]),
            (3, vec![a(&["x", "y"]), b()]),
            (3, vec![b()]),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let noted = |packs: Vec<Pack>, day| new_ones(&of(packs), dir.path(), days(day));
            assert_eq!(noted(vec![a(&["x"])], -100), [""; 0]);
            if named_on_day > 0 {
                assert_eq!(noted(vec![a(&["x", "y"])], 0), ["y"]);
            }
            assert_eq!(noted(packs.clone(), named_on_day), ["y"]);
            assert_eq!(noted(packs.clone(), 13), ["y"]);
            assert_eq!(noted(packs, 14), [""; 0]);
        }
    }

    #[test]
    fn a_pack_no_longer_named_does_not_take_the_mark_from_a_guard_another_pack_gains() {
        let dir = tempfile::tempdir().unwrap();
        let start: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
        let days = |days: i64| start + SignedDuration::from_hours(24 * days);
        let once = pack("once", &["y"]);
        let before = of([pack("a", &["x"]), once.clone()]);
        assert_eq!(new_ones(&before, dir.path(), start), [""; 0]);
        let gained = pack("a", &["x", "y"]);
        let after = of([gained.clone()]);
        assert_eq!(new_ones(&after, dir.path(), days(50)), ["y"]);
        let named_again = of([gained, once]);
        assert_eq!(new_ones(&named_again, dir.path(), days(53)), ["y"]);
    }

    #[test]
    fn softening_goes_with_the_guard_of_the_pack_and_not_with_the_factorys_own_of_that_name() {
        let mut declared = Declared::default();
        declared.add(named("x"));
        declared.add_pack(pack("a", &["x"]));
        declared.soften_one("x");
        let answers =
            |guards: &[Guard]| guards.iter().map(|guard| guard.answer).collect::<Vec<_>>();
        assert_eq!(answers(declared.in_force()), [Answer::Refuse, Answer::Warn]);
        let nothing_set_here = Ways::default();
        let to_judge = declared.to_judge(&nothing_set_here);
        let ways: Vec<Way> = to_judge.map(|held| held.way).collect();
        assert_eq!(ways, [Way::Strict, Way::Softened]);
    }
}
