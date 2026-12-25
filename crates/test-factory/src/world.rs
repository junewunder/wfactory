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
use tracker::{NewUnit, Tracker, Unit, UnitId};
use wf::{Factory, Rehearsed, Stage};

use crate::apart::{origin_in, stand_in_for_github};
use crate::plans::{Answer, Answers, Plans};
use crate::session::{Player, Session};
use crate::step::Step;
use crate::watch::Watch;

const PATIENCE: Duration = Duration::from_secs(60);
const MOST_ROUNDS: u32 = 100;
const PLENTY: u64 = 1 << 40;
const CHECKOUT: &str = "factory";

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
            state_dir,
            clock: clock.clone(),
            sessions: VecDeque::new(),
            answers: BTreeMap::new(),
            told: Vec::new(),
            jobs: 0,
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

    pub fn time_passes(&mut self, duration: SignedDuration) {
        self.clock.advance(duration);
        self.gh.now(self.clock.now());
    }

    pub fn run_lanes(&mut self) {
        let _watch = Watch::starts(self.db(), self.patience);
        for _ in 0..MOST_ROUNDS {
            self.gh.now(self.clock.now());
            let settled = self.goes_round();
            if settled.is_empty() {
                return;
            }
            self.settled.extend(settled);
        }
        panic!(
            "the lanes went round {MOST_ROUNDS} times and units still settled: the last step was {}, and the last to settle was {}",
            Step::told(&self.db()),
            self.settled.last().map_or("none", String::as_str)
        );
    }

    fn goes_round(&self) -> Vec<String> {
        let (root, state_dir) = (self.root(), self.state_dir());
        let stage = Stage {
            root: &root,
            state_dir: &state_dir,
            os: &self.os,
            clock: &*self.clock,
            worker: Arc::new(Player::new()),
        };
        self.factory.asks_probes(&stage).unwrap();
        let mut settled = Vec::new();
        for kind in self.factory.lane_kinds() {
            settled.extend(self.factory.works_once(&kind, &stage).unwrap());
        }
        settled.extend(self.factory.lands_once(&stage).unwrap());
        settled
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
