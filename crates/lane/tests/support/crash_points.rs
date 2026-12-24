use std::cell::RefCell;
use std::collections::BTreeSet;
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, Weak};

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, VirtualClock};
use os::Scripted;
use rusqlite::OptionalExtension;

use super::left_behind::LeftBehind;
use super::{CRASH, Harness, PanicAt};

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

struct Watched {
    dir: PathBuf,
    db: PathBuf,
    os: Weak<Scripted>,
    clock: Weak<VirtualClock>,
    points: Points,
    last: Option<LeftBehind>,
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
        points: Points::default(),
        last: None,
    }));
}

pub fn pass_a_point() {
    WATCHED.with_borrow_mut(|watched| {
        let watched = watched
            .as_mut()
            .expect("make the harness on the thread that passes its crash points");
        let left = LeftBehind::by_a_crash_now(
            &watched.dir,
            &watched.os.upgrade().unwrap(),
            &watched.clock.upgrade().unwrap(),
        );
        if watched.last.as_ref() != Some(&left) {
            watched.points.differing.push(watched.points.passed);
            watched.last = Some(left);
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

thread_local! {
    static CRASHED_IN: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub fn crash_at_a_clock_read(clock: &Arc<VirtualClock>) -> ! {
    CRASHED_IN.set(WATCHED.with_borrow(|watched| {
        watched
            .as_ref()
            .filter(|watched| watched.clock.ptr_eq(&Arc::downgrade(clock)))
            .map(|watched| last_begun(&watched.db))
    }));
    std::panic::panic_any(CRASH)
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
    clock: &'a PanicAt,
    step: &'a dyn Fn() -> &'static str,
    steps: RefCell<Vec<&'static str>>,
}

impl<'a> NamesSteps<'a> {
    pub fn on(clock: &'a PanicAt, step: &'a dyn Fn() -> &'static str) -> NamesSteps<'a> {
        NamesSteps {
            clock,
            step,
            steps: RefCell::default(),
        }
    }

    pub fn points_in_each(&self, inside: &[&str]) -> Points {
        let mut points = points_of(self.clock);
        let steps = self.steps.borrow();
        let first_in = |step: &str| (0..).zip(steps.iter()).find(|(_, at)| **at == step);
        points.for_their_step = inside
            .iter()
            .filter(|step| {
                !points
                    .differing
                    .iter()
                    .any(|point| steps[*point as usize] == **step)
            })
            .filter_map(|step| first_in(step).map(|(point, _)| point))
            .collect();
        points
    }
}

impl Clock for NamesSteps<'_> {
    fn now(&self) -> Timestamp {
        self.steps.borrow_mut().push((self.step)());
        self.clock.now()
    }

    fn awake(&self) -> SignedDuration {
        self.clock.awake()
    }

    fn sleep(&self, duration: SignedDuration) {
        self.clock.sleep(duration);
    }
}

pub fn at_every_point<T: Send>(points: &Points, at: impl Fn(u32) -> T + Sync) -> Vec<(u32, T)> {
    let kept = points.kept();
    let next = AtomicUsize::new(0);
    let some_of_them = || {
        let mut seen = Vec::new();
        while let Some(&point) = kept.get(next.fetch_add(1, Ordering::SeqCst)) {
            let _turn = Turn::taken();
            seen.push((point, at(point)));
        }
        seen
    };
    let mut seen: Vec<(u32, T)> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..(*THREADS).min(kept.len()))
            .map(|_| scope.spawn(some_of_them))
            .collect();
        threads
            .into_iter()
            .flat_map(|thread| {
                thread
                    .join()
                    .unwrap_or_else(|panicked| std::panic::resume_unwind(panicked))
            })
            .collect()
    });
    seen.sort_by_key(|(point, _)| *point);
    assert!(
        seen.iter().map(|(point, _)| point).eq(&kept),
        "a crash point was not visited"
    );
    println!(
        "crash points: {points}; crashed at {}, each of which leaves another world than the one before",
        points.differing.len()
    );
    if !points.for_their_step.is_empty() {
        println!(
            "crash points for a step no other crash is in: {:?}",
            points.for_their_step
        );
    }
    seen
}

pub struct Swept<T> {
    pub crashed: bool,
    pub clock_reads: u32,
    pub found: T,
}

pub fn at_no_point_and_then_every_point<T: Send>(
    run: impl Fn(Option<u32>) -> Swept<T> + Sync,
) -> Vec<T> {
    swept(&[], |points| points, run)
}

pub fn at_no_point_and_then_every_point_in<T: Send>(
    own: &[&str],
    run: impl Fn(Option<u32>) -> Swept<T> + Sync,
) -> Vec<T> {
    swept(own, |points| points.only_in(own), run)
}

pub fn at_no_point_and_then_once_in_each<T: Send>(
    own: &[&str],
    run: impl Fn(Option<u32>) -> Swept<T> + Sync,
) -> Vec<T> {
    swept(own, |points| points.only_the_first_in_each(own), run)
}

fn swept<T: Send>(
    own: &[&str],
    kept: impl FnOnce(Points) -> Points,
    run: impl Fn(Option<u32>) -> Swept<T> + Sync,
) -> Vec<T> {
    let whole = run(None);
    assert!(!whole.crashed, "the run told to crash nowhere crashed");
    let points = passed_points();
    assert_eq!(
        points.passed, whole.clock_reads,
        "a clock read of the uninterrupted run was not looked at"
    );
    let points = kept(points);
    let (crashed_in, found): (BTreeSet<String>, Vec<T>) = at_every_point(&points, |at| {
        let swept = run(Some(at));
        assert!(swept.crashed, "clock read {at} of {points} did not crash");
        let step = CRASHED_IN
            .take()
            .expect("make no other harness between a crash point's harness and its crash: its step is read from the harness made last");
        (step, swept.found)
    })
    .into_iter()
    .map(|(_, crashed)| crashed)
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
