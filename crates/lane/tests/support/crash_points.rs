use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZero;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, Weak};

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, VirtualClock};
use rusqlite::OptionalExtension;
use test_services::Scripted;

use super::left_behind::LeftBehind;
use super::{Harness, PanicAt};

static THREADS: LazyLock<usize> = LazyLock::new(|| {
    std::env::var("RUST_TEST_THREADS")
        .ok()
        .and_then(|threads| threads.parse().ok())
        .or_else(|| std::thread::available_parallelism().ok())
        .map_or(1, NonZero::get)
});

static AT_WORK: Mutex<usize> = Mutex::new(0);
static ONE_ENDED: Condvar = Condvar::new();

struct Turn;

impl Turn {
    fn taken() -> Turn {
        let mut at_work = ONE_ENDED
            .wait_while(AT_WORK.lock().unwrap(), |at_work| *at_work >= *THREADS)
            .unwrap();
        *at_work += 1;
        Turn
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        *AT_WORK.lock().unwrap() -= 1;
        ONE_ENDED.notify_one();
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Points {
    pub passed: u32,
    pub differing: Vec<u32>,
    pub for_their_step: Vec<u32>,
    pub last_begun: Vec<String>,
    pub named: Vec<&'static str>,
}

impl Points {
    pub fn only_in(mut self, own: &[&str]) -> Points {
        let begun = std::mem::take(&mut self.last_begun);
        self.differing
            .retain(|point| own.contains(&begun[*point as usize].as_str()));
        self.last_begun = begun;
        self
    }

    fn only_the_first_in_each(self, own: &[&str]) -> Points {
        let mut points = self.only_in(own);
        let mut seen = BTreeSet::new();
        let begun = std::mem::take(&mut points.last_begun);
        points
            .differing
            .retain(|point| seen.insert(&begun[*point as usize]));
        points.last_begun = begun;
        points
    }

    pub fn only_the_first_in_every_step(self) -> Points {
        let steps: Vec<String> = self.last_begun.clone();
        let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
        self.only_the_first_in_each(&steps)
    }

    pub fn and_the_first_in_each(mut self, steps: &[&str]) -> Points {
        let named = &self.named;
        let first_in = |step: &str| (0..).zip(named).find(|(_, at)| **at == step);
        self.for_their_step = steps
            .iter()
            .filter(|step| {
                !self
                    .differing
                    .iter()
                    .any(|point| named[*point as usize] == **step)
            })
            .filter_map(|step| first_in(step).map(|(point, _)| point))
            .collect();
        self
    }

    fn kept(&self) -> Vec<u32> {
        let mut kept = [self.differing.as_slice(), &self.for_their_step].concat();
        kept.sort_unstable();
        kept
    }
}

impl std::fmt::Display for Points {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.passed)
    }
}

type PutsBack = Box<dyn Fn()>;
type Remembers = Box<dyn Fn() -> PutsBack>;

struct Saved {
    left: LeftBehind,
    remembered: Vec<PutsBack>,
}

struct Watched {
    dir: PathBuf,
    db: PathBuf,
    os: Weak<Scripted>,
    clock: Weak<VirtualClock>,
    remembers: Vec<Remembers>,
    saves_only: Option<Vec<u32>>,
    points: Points,
    saved: BTreeMap<u32, Saved>,
}

impl Watched {
    fn left_now(&self, before: Option<&LeftBehind>) -> LeftBehind {
        LeftBehind::by_a_crash_now(
            &self.dir,
            &self.os.upgrade().unwrap(),
            &self.clock.upgrade().unwrap(),
            before,
        )
    }

    fn saved_now(&self, before: Option<&LeftBehind>) -> Saved {
        Saved {
            left: self.left_now(before),
            remembered: self.remembers.iter().map(|remembers| remembers()).collect(),
        }
    }

    fn save(&mut self) {
        let before = self.saved.last_key_value().map(|(_, saved)| &saved.left);
        let saved = self.saved_now(before);
        if before.is_none_or(|before| !saved.left.differences(before).is_empty()) {
            self.points.differing.push(self.points.passed);
        }
        self.saved.insert(self.points.passed, saved);
    }

    fn put_back(&self, saved: &Saved) {
        saved.left.put_back(&self.dir);
        for puts_back in &saved.remembered {
            puts_back();
        }
    }
}

thread_local! {
    static WATCHED: RefCell<Option<Watched>> = const { RefCell::new(None) };
}

pub fn watch(harness: &Harness) {
    WATCHED.set(Some(Watched {
        dir: harness.dir.path().to_owned(),
        db: harness.db.clone(),
        os: Arc::downgrade(&harness.os),
        clock: Arc::downgrade(&harness.clock),
        remembers: Vec::new(),
        saves_only: None,
        points: Points::default(),
        saved: BTreeMap::new(),
    }));
    let (os, put_back_os) = (Arc::downgrade(&harness.os), Arc::downgrade(&harness.os));
    remember(
        move || os.upgrade().unwrap().saved(),
        move |saved| put_back_os.upgrade().unwrap().put_back(saved),
    );
    let clock = Arc::downgrade(&harness.clock);
    let put_back_clock = clock.clone();
    remember(
        move || clock.upgrade().unwrap().saved(),
        move |saved| put_back_clock.upgrade().unwrap().put_back(saved),
    );
    remember_what_is_in(&harness.sessions);
    remember_what_is_in(&harness.session_of_unit);
    remember_what_is_in(&harness.reviews);
    remember_what_is_in(&harness.checks);
    remember_what_is_in(&harness.check_answers);
}

pub fn remember<T: 'static>(read: impl Fn() -> T + 'static, write: impl Fn(&T) + 'static) {
    let write = Rc::new(write);
    let remembers: Remembers = Box::new(move || {
        let (seen, write) = (read(), write.clone());
        Box::new(move || write(&seen))
    });
    WATCHED.with_borrow_mut(|watched| {
        watched
            .as_mut()
            .expect("make the harness before what a crash point is to remember with it")
            .remembers
            .push(remembers);
    });
}

pub fn remember_what_is_in<T: Clone + 'static>(cell: &Arc<Mutex<T>>) {
    let (read, write) = (cell.clone(), cell.clone());
    remember(
        move || read.lock().unwrap().clone(),
        move |seen| write.lock().unwrap().clone_from(seen),
    );
}

pub fn pass_a_point() {
    WATCHED.with_borrow_mut(|watched| {
        let watched = watched
            .as_mut()
            .expect("make the harness on the thread that passes its crash points");
        if watched
            .saves_only
            .as_ref()
            .is_none_or(|only| only.contains(&watched.points.passed))
        {
            watched.save();
        }
        watched.points.last_begun.push(last_begun(&watched.db));
        watched.points.passed += 1;
    });
}

pub const BEFORE_ANY_STEP: &str = "before any step";

fn last_begun(db: &Path) -> String {
    if !db.exists() {
        return String::from(BEFORE_ANY_STEP);
    }
    rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
        .query_row(
            "SELECT kind || ' ' || (SELECT count(*) FROM effect AS before
                                    WHERE before.kind = effect.kind AND before.id <= effect.id)
             FROM effect ORDER BY id DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .unwrap()
        .unwrap_or_else(|| String::from(BEFORE_ANY_STEP))
}

pub fn pass_a_clock_read(clock: &Arc<VirtualClock>) {
    let made_last = WATCHED.with_borrow(|watched| {
        watched
            .as_ref()
            .is_some_and(|watched| watched.clock.ptr_eq(&Arc::downgrade(clock)))
    });
    assert!(
        made_last,
        "make no other harness on this thread before the uninterrupted run ends: its crash points are told apart by the harness made last"
    );
    pass_a_point();
}

pub fn passed_points() -> Points {
    WATCHED.with_borrow_mut(|watched| {
        watched
            .take()
            .map(|watched| watched.points)
            .unwrap_or_default()
    })
}

pub fn points_of(uninterrupted: &PanicAt) -> Points {
    let points = passed_points();
    assert_eq!(
        points.passed,
        uninterrupted.calls.load(Ordering::SeqCst),
        "a clock read of the uninterrupted run was not looked at"
    );
    points
}

pub struct NamesSteps<'a> {
    pub clock: &'a dyn Clock,
    pub step: &'a dyn Fn() -> &'static str,
}

impl Clock for NamesSteps<'_> {
    fn now(&self) -> Timestamp {
        let step = (self.step)();
        WATCHED.with_borrow_mut(|watched| {
            if let Some(watched) = watched {
                watched.points.named.push(step);
            }
        });
        self.clock.now()
    }

    fn awake(&self) -> SignedDuration {
        self.clock.awake()
    }

    fn sleep(&self, duration: SignedDuration) {
        self.clock.sleep(duration);
    }
}

const CRASHES_IN_ONE_WORLD: usize = 48;

fn shared_out(kept: &[u32]) -> Vec<Vec<u32>> {
    let worlds = kept.len().div_ceil(CRASHES_IN_ONE_WORLD).clamp(1, *THREADS);
    (0..worlds)
        .map(|world| kept.iter().copied().skip(world).step_by(worlds).collect())
        .collect()
}

fn played<W>(world: &W, work: impl Fn(&W, &dyn Clock)) -> Watched {
    let clock = WATCHED.with_borrow(|watched| {
        let watched = watched.as_ref().expect("a sweep's world makes a harness");
        watched.clock.upgrade().unwrap()
    });
    work(
        world,
        &PanicAt {
            inner: clock,
            calls: AtomicU32::new(0),
            at: None,
        },
    );
    WATCHED
        .take()
        .expect("make no other harness on this thread before the uninterrupted run ends")
}

struct Crash<T> {
    at: u32,
    in_step: String,
    found: T,
}

fn crashed_at<W, T>(
    share: &[u32],
    world: &W,
    passed: &Watched,
    then: impl Fn(&W, Option<u32>) -> T,
) -> Vec<Crash<T>> {
    let crash = |&at: &u32| {
        let _turn = Turn::taken();
        passed.put_back(&passed.saved[&at]);
        Crash {
            at,
            in_step: last_begun(&passed.db),
            found: then(world, Some(at)),
        }
    };
    share.iter().map(crash).collect()
}

fn swept<W, T: Send>(
    chosen: impl FnOnce(Points) -> Points,
    world: impl Fn() -> W + Sync,
    work: impl Fn(&W, &dyn Clock) + Sync,
    then: impl Fn(&W, Option<u32>) -> T + Sync,
) -> Vec<Crash<T>> {
    test_log::keep_every_line();
    let whole = world();
    let passed = played(&whole, &work);
    then(&whole, None);
    let points = chosen(passed.points.clone());
    let kept = points.kept();
    assert!(
        !kept.is_empty(),
        "the uninterrupted run passed no crash point"
    );
    let shares = shared_out(&kept);
    let in_a_world_of_its_own = |share: &[u32]| {
        let turn = Turn::taken();
        let world = world();
        WATCHED.with_borrow_mut(|watched| {
            watched.as_mut().unwrap().saves_only = Some(share.to_vec());
        });
        let passed = played(&world, &work);
        drop(turn);
        for &point in share {
            assert_eq!(
                passed.points.last_begun.get(point as usize),
                points.last_begun.get(point as usize),
                "crash point {point} is in another step when the uninterrupted run is made again"
            );
        }
        crashed_at(share, &world, &passed, &then)
    };
    let mut crashes: Vec<Crash<T>> = std::thread::scope(|scope| {
        let others: Vec<_> = shares[1..]
            .iter()
            .map(|share| scope.spawn(|| in_a_world_of_its_own(share)))
            .collect();
        let mut crashes = crashed_at(&shares[0], &whole, &passed, &then);
        for other in others {
            crashes.extend(
                other
                    .join()
                    .unwrap_or_else(|panicked| std::panic::resume_unwind(panicked)),
            );
        }
        crashes
    });
    crashes.sort_by_key(|crash| crash.at);
    assert!(
        crashes.iter().map(|crash| crash.at).eq(kept),
        "a crash point was not visited"
    );
    let places: Vec<String> = crashes
        .iter()
        .map(|crash| format!("{} {}", crash.at, crash.in_step))
        .collect();
    println!(
        "crash points: {points}; crashed at {}, each of which leaves another world than the one before: {}",
        points.differing.len(),
        places.join(", ")
    );
    if !points.for_their_step.is_empty() {
        println!(
            "crash points for a step no other crash is in: {:?}",
            points.for_their_step
        );
    }
    crashes
}

pub struct BothWays<S> {
    pub place: String,
    pub crashed: S,
    pub put_back: S,
}

pub fn crashed_and_put_back_at_every_point<W, S>(
    world: impl Fn() -> W,
    work: impl Fn(&W, &dyn Clock),
    sees: impl Fn(&W) -> S,
) -> Vec<BothWays<S>> {
    super::quiet_crashes();
    let world = world();
    let start = WATCHED.with_borrow(|watched| watched.as_ref().unwrap().saved_now(None));
    let passed = played(&world, &work);
    let both_ways = |&at: &u32| {
        passed.put_back(&start);
        let crashing = PanicAt {
            inner: passed.clock.upgrade().unwrap(),
            calls: AtomicU32::new(0),
            at: Some(at),
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| work(&world, &crashing)));
        assert!(crashed.is_err(), "clock read {at} did not crash");
        let crashed = sees(&world);
        passed.put_back(&passed.saved[&at]);
        BothWays {
            place: format!("{at} {}", passed.points.last_begun[at as usize]),
            crashed,
            put_back: sees(&world),
        }
    };
    passed.points.differing.iter().map(both_ways).collect()
}

pub fn at_every_chosen_point<W, T: Send>(
    chosen: impl FnOnce(Points) -> Points,
    world: impl Fn() -> W + Sync,
    work: impl Fn(&W, &dyn Clock) + Sync,
    then: impl Fn(&W, Option<u32>) -> T + Sync,
) -> Vec<(u32, T)> {
    swept(chosen, world, work, then)
        .into_iter()
        .map(|crash| (crash.at, crash.found))
        .collect()
}

pub fn at_no_point_and_then_every_point<W, T: Send>(
    world: impl Fn() -> W + Sync,
    work: impl Fn(&W, &dyn Clock) + Sync,
    then: impl Fn(&W, Option<u32>) -> T + Sync,
) -> Vec<T> {
    in_its_own_steps(&[], swept(|points| points, world, work, then))
}

pub fn at_no_point_and_then_every_point_in<W, T: Send>(
    own: &[&str],
    world: impl Fn() -> W + Sync,
    work: impl Fn(&W, &dyn Clock) + Sync,
    then: impl Fn(&W, Option<u32>) -> T + Sync,
) -> Vec<T> {
    in_its_own_steps(own, swept(|points| points.only_in(own), world, work, then))
}

pub fn at_no_point_and_then_once_in_each<W, T: Send>(
    own: &[&str],
    world: impl Fn() -> W + Sync,
    work: impl Fn(&W, &dyn Clock) + Sync,
    then: impl Fn(&W, Option<u32>) -> T + Sync,
) -> Vec<T> {
    in_its_own_steps(
        own,
        swept(
            |points| points.only_the_first_in_each(own),
            world,
            work,
            then,
        ),
    )
}

fn in_its_own_steps<T>(own: &[&str], crashes: Vec<Crash<T>>) -> Vec<T> {
    let (crashed_in, found): (BTreeSet<String>, Vec<T>) = crashes
        .into_iter()
        .map(|crash| (crash.in_step, crash.found))
        .unzip();
    for step in own {
        assert!(
            crashed_in.contains(*step),
            "no crash in {step}, which the sweep names as its own: it crashed in {crashed_in:?}"
        );
    }
    println!("crashed in {crashed_in:?}");
    found
}

pub fn panic_at(harness: &Harness, at: Option<u32>) -> PanicAt {
    PanicAt {
        inner: harness.clock.clone(),
        calls: AtomicU32::new(0),
        at,
    }
}

pub fn interrupted(harness: &Harness) -> String {
    let rows: Vec<(String, bool)> = harness
        .sql()
        .prepare("SELECT kind, result IS NOT NULL FROM effect ORDER BY seq")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    match rows.iter().find(|(_, finished)| !finished) {
        Some((kind, _)) => kind.clone(),
        None => match rows.last() {
            Some((kind, _)) => format!("after {kind}"),
            None => String::from("before any step"),
        },
    }
}

pub fn resumed<T>(
    at: Option<u32>,
    resume: impl FnOnce() -> Result<T, lane::Error>,
    laws: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if at.is_none() {
        laws().expect("the uninterrupted run breaks a law");
        return Ok(());
    }
    match resume() {
        Ok(_) => laws(),
        Err(error) => Err(format!("the resumed run failed: {error}")),
    }
}

pub type Resumed<At> = (At, Result<(), String>);

pub fn every_one_resumed<At: Ord + std::fmt::Debug + std::borrow::Borrow<str>>(
    swept: &str,
    points: &[(u32, Resumed<At>)],
    inside: &[&str],
) {
    let crashed_in: BTreeSet<&At> = points.iter().map(|(_, (at, _))| at).collect();
    let failures: Vec<String> = points
        .iter()
        .filter_map(|(read, (at, checked))| {
            let why = checked.as_ref().err()?;
            Some(format!(
                "crash at clock read {read}, {}: {why}",
                at.borrow()
            ))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    for at in inside {
        assert!(
            crashed_in.iter().any(|crashed| (*crashed).borrow() == *at),
            "no crash {at}: {crashed_in:?}"
        );
    }
    println!("{swept}: crashed in {crashed_in:?}");
}

pub fn unit_events(harness: &Harness) -> Vec<(i64, String)> {
    harness
        .sql()
        .prepare("SELECT subject, event FROM transition WHERE machine = 'unit' ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}
