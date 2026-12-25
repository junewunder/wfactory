use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, VirtualClock};
use machines::unit::State;
use os::{Cores, Disk, Memory};
use store::Store;
use test_github::{FakeGh, Place};
use test_services::Scripted;
use tracker::{Needed, NewUnit, On, Tracker, Unit, UnitId};
use wf::{Factory, Rehearsed, Stage};

use crate::apart::{origin_in, stand_in_for_github};
use crate::plans::{Answer, Answers, Plans};
use crate::session::{Player, Session};
use crate::watch::Watch;

const PATIENCE: Duration = Duration::from_secs(60);
const MOST_LOOKS: u32 = 10;
const PLENTY: u64 = 1 << 40;
const CHECKOUT: &str = "factory";

type Looks = BTreeMap<(String, String), u32>;

pub struct World {
    folder: PathBuf,
    factory: Rehearsed,
    plans: Arc<Mutex<Plans>>,
    os: Scripted,
    clock: Arc<VirtualClock>,
    gh: FakeGh,
    seeded: String,
    patience: Duration,
    settled: Vec<String>,
}

impl World {
    pub(crate) fn new(folder: &Path, factory: Factory) -> World {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing_subscriber::filter::LevelFilter::WARN)
            .with_writer(std::io::stderr)
            .try_init();
        let factory = factory
            .rehearsed()
            .unwrap_or_else(|refused| panic!("the factory does not start: {refused}"));
        let (remote, branch) = factory.branch();
        let origin = origin_in(folder);
        let root = folder.join(CHECKOUT);
        let bare = origin.to_str().unwrap();
        git(folder, &["init", "-q", "--bare", "-b", branch, bare]);
        git(folder, &["clone", "-q", "-o", remote, bare, CHECKOUT]);
        git(&root, &["checkout", "-q", "-B", branch]);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "seed"]);
        git(&root, &["push", "-q", "-u", remote, branch]);
        let seeded = git(&origin, &["rev-parse", branch]);
        std::env::set_current_dir(&root).unwrap();
        let clock = Arc::new(VirtualClock::new(wf::SystemClock.now()));
        let place = Place {
            dir: folder.to_owned(),
            origin,
            clock: clock.clone(),
        };
        let gh = FakeGh::installed(place, stand_in_for_github(folder));
        gh.holds_issues();
        let state_dir = folder.join("state");
        std::fs::create_dir(&state_dir).unwrap();
        let plans = Arc::new(Mutex::new(Plans {
            db: state_dir.join(wf::DATABASE_FILE),
            root: root.clone(),
            clock: clock.clone(),
            sessions: VecDeque::new(),
            answers: BTreeMap::new(),
            at_base: BTreeMap::new(),
            told: Vec::new(),
            jobs: BTreeMap::new(),
        }));
        let os = Scripted::new();
        let bytes = PLENTY;
        os.set_available(Memory::Known { bytes });
        os.set_disk(Ok(Disk {
            free: PLENTY,
            total: PLENTY,
        }));
        os.set_cores(Cores::Known {
            count: 8,
            load_one_minute: 0.0,
        });
        let played = plans.clone();
        os.on_start(move |spec| lock(&played).play(spec));
        World {
            folder: folder.to_owned(),
            factory,
            plans,
            os,
            clock,
            gh,
            seeded,
            patience: PATIENCE,
            settled: Vec::new(),
        }
    }

    pub fn patience(&mut self, patience: Duration) {
        self.patience = patience;
    }

    pub fn add(&mut self, new: &NewUnit<'_>) -> UnitId {
        let kinds = self.factory.program_kinds();
        assert!(
            kinds.iter().any(|kind| kind == new.kind),
            "no program works units of kind {:?}: the factory's kinds are {}",
            new.kind,
            kinds.join(", ")
        );
        let now = self.clock.now();
        Tracker::new(&mut self.store()).add_unit(new, now).unwrap()
    }

    pub fn add_unit(&mut self, kind: &str, title: &str, body: &str) -> UnitId {
        self.add(&NewUnit {
            title,
            body,
            kind,
            ..NewUnit::default()
        })
    }

    pub fn add_issue(&mut self, title: &str, body: &str, labels: &[&str]) -> u64 {
        self.gh.issue_opened(title, body, labels)
    }

    pub fn add_file(&mut self, file: &str, content: &str) {
        let (remote, branch) = self.factory.branch();
        let root = self.root();
        git(&root, &["pull", "-q", "--ff-only", remote, branch]);
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
        git(&root, &["add", "--", file]);
        git(&root, &["commit", "-q", "-m", &format!("add {file}")]);
        git(&root, &["push", "-q", remote, branch]);
        self.seeded = git(&self.origin(), &["rev-parse", branch]);
    }

    pub fn session(&mut self, session: Session) {
        self.plans().sessions.push_back(session);
    }

    pub fn check(&mut self, name: &str, answers: impl IntoIterator<Item = Answer>) {
        let left: VecDeque<Answer> = answers.into_iter().collect();
        assert!(
            !left.is_empty(),
            "give the check {name:?} at least one answer, such as Answer::passes()"
        );
        let answers = Answers::InTurn { left, last: None };
        self.plans().answers.insert(name.to_owned(), answers);
    }

    pub fn check_judges(
        &mut self,
        name: &str,
        judges: impl Fn(&Path) -> Answer + Send + Sync + 'static,
    ) {
        let answers = Answers::Judged(Arc::new(judges));
        self.plans().answers.insert(name.to_owned(), answers);
    }

    pub fn check_at_base(&mut self, name: &str, answer: Answer) {
        self.plans().at_base.insert(name.to_owned(), answer);
    }

    pub fn time_passes(&mut self, duration: SignedDuration) {
        self.clock.advance(duration);
        self.gh.now(self.clock.now());
    }

    pub fn run_lanes(&mut self) {
        let _watch = Watch::starts(self.db(), self.patience);
        self.plans().jobs.clear();
        let mut looks = Looks::new();
        loop {
            self.gh.now(self.clock.now());
            let settled = self.goes_round(&mut looks);
            if !settled.is_empty() {
                self.settled.extend(settled);
                continue;
            }
            let Some(at) = self.next_moment(&looks) else {
                return;
            };
            let ahead = at.duration_since(self.clock.now());
            self.clock.advance(ahead.max(SignedDuration::ZERO));
        }
    }

    fn goes_round(&self, looks: &mut Looks) -> Vec<String> {
        self.on_stage(|stage| {
            for ran in self.factory.asks_probes(stage).unwrap() {
                *looks.entry((ran.name, ran.arg)).or_default() += 1;
            }
            let mut settled = Vec::new();
            for kind in self.factory.lane_kinds() {
                settled.extend(self.factory.works_once(&kind, stage).unwrap());
            }
            settled.extend(self.factory.lands_once(stage).unwrap());
            settled
        })
    }

    fn next_moment(&self, looks: &Looks) -> Option<Timestamp> {
        let next = self.on_stage(|stage| self.factory.next_looks(stage).unwrap());
        next.into_iter()
            .filter(|look| {
                let looked = looks.get(&(look.name.clone(), look.arg.clone()));
                looked.is_none_or(|looked| *looked < MOST_LOOKS)
            })
            .map(|look| look.at)
            .chain(self.times_waited_for())
            .chain(self.times_needed())
            .min()
    }

    fn times_waited_for(&self) -> Vec<Timestamp> {
        let (store, now) = (self.store(), self.clock.now());
        let conn = store.sql().unwrap();
        let mut times = Vec::new();
        for waiting in tracker::waiting_since(conn).unwrap() {
            let waits = tracker::wait_of(conn, waiting.unit, now).unwrap();
            let Some(waits) = waits.filter(|waits| !waits.over) else {
                continue;
            };
            let only_times = waits.things.iter().map(|thing| match thing.on {
                On::Time(at) => Some(at),
                _ => None,
            });
            if let Some(only_times) = only_times.collect::<Option<Vec<_>>>() {
                times.extend(only_times.into_iter().chain(waits.give_up_at));
            }
        }
        times
    }

    fn times_needed(&self) -> Vec<Timestamp> {
        let mut store = self.store();
        let tracker = Tracker::new(&mut store);
        let mut unmet: BTreeMap<UnitId, Vec<Option<Timestamp>>> = BTreeMap::new();
        for need in tracker.all_needs(self.clock.now()).unwrap() {
            if !need.met && tracker.show(need.unit).unwrap().0.state == State::Queued {
                unmet.entry(need.unit).or_default().push(match need.on {
                    Needed::Time { at, .. } => Some(at),
                    _ => None,
                });
            }
        }
        let only_times = unmet.into_values().filter_map(|needs| {
            let times: Option<Vec<_>> = needs.into_iter().collect();
            times
        });
        only_times.flatten().collect()
    }

    fn on_stage<T>(&self, plays: impl FnOnce(&Stage<'_>) -> T) -> T {
        let (root, state_dir) = (self.root(), self.state_dir());
        plays(&Stage {
            root: &root,
            state_dir: &state_dir,
            os: &self.os,
            clock: &*self.clock,
            worker: Arc::new(Player::new()),
        })
    }

    pub fn github(&self) -> &FakeGh {
        &self.gh
    }

    pub fn unit(&self, id: UnitId) -> Unit {
        Tracker::new(&mut self.store()).show(id).unwrap().0
    }

    pub fn state_of(&self, id: UnitId) -> State {
        self.unit(id).state
    }

    pub fn units(&self) -> Vec<Unit> {
        Tracker::new(&mut self.store()).list(None).unwrap()
    }

    pub fn unit_of_issue(&self, number: u64) -> Option<UnitId> {
        let ends = format!("#{number}");
        let of_it = |unit: &Unit| {
            unit.key
                .as_deref()
                .is_some_and(|key| key.starts_with(wf::GITHUB_KEY_PREFIX) && key.ends_with(&ends))
        };
        self.units().into_iter().find(of_it).map(|unit| unit.id)
    }

    pub fn told(&self, id: UnitId) -> Vec<String> {
        let plans = self.plans();
        let of_it = plans.told.iter().filter(|told| told.unit == id);
        of_it.map(|told| told.prompt.clone()).collect()
    }

    pub fn settled(&self) -> &[String] {
        &self.settled
    }

    pub fn landed(&self) -> Vec<UnitId> {
        let store = self.store();
        let landed = tracker::landed_since(store.sql().unwrap(), Timestamp::MIN).unwrap();
        landed.into_iter().map(|landed| landed.unit).collect()
    }

    pub fn landed_commits(&self) -> Vec<String> {
        let (_, branch) = self.factory.branch();
        let since = format!("{}..{branch}", self.seeded);
        let log = ["log", "--reverse", "--first-parent", "--format=%s", &since];
        let subjects = git(&self.origin(), &log);
        subjects.lines().map(str::to_owned).collect()
    }

    pub fn landed_file(&self, file: &str) -> Option<String> {
        let (_, branch) = self.factory.branch();
        let shown = Command::new("git")
            .args(["show", &format!("{branch}:{file}")])
            .current_dir(self.origin())
            .output()
            .unwrap();
        let text = || String::from_utf8(shown.stdout).unwrap();
        shown.status.success().then(text)
    }

    fn plans(&self) -> MutexGuard<'_, Plans> {
        lock(&self.plans)
    }

    fn store(&self) -> Store {
        let id_if_new = wf::uuid_v7(self.clock.now());
        Store::open(&self.db(), id_if_new).unwrap()
    }

    fn origin(&self) -> PathBuf {
        origin_in(&self.folder)
    }

    fn root(&self) -> PathBuf {
        self.folder.join(CHECKOUT)
    }

    fn state_dir(&self) -> PathBuf {
        self.folder.join("state")
    }

    fn db(&self) -> PathBuf {
        self.state_dir().join(wf::DATABASE_FILE)
    }
}

fn lock(plans: &Mutex<Plans>) -> MutexGuard<'_, Plans> {
    plans.lock().unwrap_or_else(PoisonError::into_inner)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let ran = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}
