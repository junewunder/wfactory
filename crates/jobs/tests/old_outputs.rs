#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier, Mutex};

use jiff::{SignedDuration, Timestamp};
use jobs::{
    CUT_KEEPS_BYTES, DEFAULT_OUTPUTS_KEPT, JobId, OUTPUTS_CUT_EVENT, OutputsCut, OutputsKept,
    cut_old_outputs,
};
use rusqlite::params;
use store::Store;
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;
use uuid::Uuid;

const LARGE: usize = 100_000;
const LAST_LINES: &str = "test result: FAILED\nexit 1\n";

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn days_ago(days: i64) -> Timestamp {
    now() - SignedDuration::from_hours(24 * days)
}

struct Fixture {
    dir: tempfile::TempDir,
    store: Store,
}

impl Fixture {
    fn new() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        std::fs::create_dir(dir.path().join("jobs")).unwrap();
        Fixture { dir, store }
    }

    fn outputs(&self) -> PathBuf {
        self.dir.path().join("jobs")
    }

    fn job(&self, ended_at: Option<Timestamp>, bytes: usize) -> JobId {
        let sql = self.store.sql().unwrap();
        let state = ended_at.map_or("running", |_| "exited");
        sql.execute(
            "INSERT INTO job (name, state, spec, launched_at, ended_at)
             VALUES ('job-' || (SELECT count(*) FROM job), ?1, '{}', ?2, ?3)",
            params![
                state,
                days_ago(400).as_millisecond(),
                ended_at.map(Timestamp::as_millisecond)
            ],
        )
        .unwrap();
        let id = JobId(sql.last_insert_rowid());
        std::fs::write(self.output(id), printed(bytes)).unwrap();
        id
    }

    fn output(&self, id: JobId) -> PathBuf {
        self.outputs().join(format!("{id}.out"))
    }

    fn is_whole(&self, id: JobId, bytes: usize) -> bool {
        std::fs::read_to_string(self.output(id)).unwrap() == printed(bytes)
    }

    fn cut(&self, kept: &OutputsKept) -> OutputsCut {
        self.cut_unless(kept, &[])
    }

    fn cut_unless(&self, kept: &OutputsKept, needed: &[JobId]) -> OutputsCut {
        cut_old_outputs(
            self.store.sql().unwrap(),
            &self.outputs(),
            kept,
            |id, _| needed.contains(&id),
            now(),
        )
        .unwrap()
    }

    fn total(&self) -> u64 {
        std::fs::read_dir(self.outputs())
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap().len())
            .sum()
    }
}

fn printed(bytes: usize) -> String {
    let mut printed = "compiling\n".repeat(bytes / 10);
    printed.push_str(LAST_LINES);
    printed
}

fn at_most(bytes: u64) -> OutputsKept {
    OutputsKept {
        at_most: bytes,
        ..DEFAULT_OUTPUTS_KEPT
    }
}

fn touched(path: &Path, at: Timestamp) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(
            std::time::UNIX_EPOCH
                + std::time::Duration::from_millis(at.as_millisecond().unsigned_abs()),
        )
        .unwrap();
}

#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<String>>>);

struct Line<'a>(&'a mut String);

impl Visit for Line<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!(" {}={value:?}", field.name()));
    }
}

impl<S: tracing::Subscriber> Layer<S> for Logged {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        let name = event.metadata().name();
        if name.starts_with("job.outputs") {
            let mut line = name.to_owned();
            event.record(&mut Line(&mut line));
            self.0.lock().unwrap().push(line);
        }
    }
}

#[test]
fn a_large_output_is_cut_to_its_end_once_its_job_ended_over_fourteen_days_ago() {
    let fixture = Fixture::new();
    let old = fixture.job(Some(days_ago(15)), LARGE);
    let small = fixture.job(Some(days_ago(15)), 100);
    let fourteen = fixture.job(Some(days_ago(14)), LARGE);
    let yesterday = fixture.job(Some(days_ago(1)), LARGE);
    let before = fixture.total();
    let logged = Logged::default();
    let cut = test_log::captured_by(logged.clone(), || fixture.cut(&DEFAULT_OUTPUTS_KEPT));

    let left = std::fs::read_to_string(fixture.output(old)).unwrap();
    let (note, end) = left.split_once('\n').unwrap();
    let whole = printed(LARGE);
    let kept = usize::try_from(CUT_KEEPS_BYTES).unwrap();
    assert_eq!(end, &whole[whole.len() - kept..]);
    assert!(end.ends_with(LAST_LINES));
    let taken_out = whole.len() - kept;
    assert!(note.contains(&format!("{taken_out} bytes")), "{note}");
    assert!(note.contains(&now().to_string()), "{note}");
    assert!(fixture.is_whole(small, 100));
    assert!(fixture.is_whole(fourteen, LARGE));
    assert!(fixture.is_whole(yesterday, LARGE));

    let freed = before - fixture.total();
    assert_eq!((cut.files, cut.freed_bytes), (1, freed));
    let logged = logged.0.lock().unwrap();
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(logged[0].starts_with(OUTPUTS_CUT_EVENT), "{logged:?}");
    for told in [" files=1", &format!(" freed_bytes={freed}")] {
        assert!(logged[0].contains(told), "{told}: {logged:?}");
    }
}

#[test]
fn an_output_still_needed_stays_whole_however_old_or_large() {
    let fixture = Fixture::new();
    let quiet = fixture.job(None, LARGE);
    touched(&fixture.output(quiet), days_ago(300));
    let waited_for = fixture.job(Some(days_ago(200)), LARGE);
    let ended = fixture.job(Some(days_ago(1)), LARGE);
    let cut = fixture.cut_unless(&at_most(1), &[waited_for]);
    assert_eq!(cut.files, 1);
    assert!(fixture.is_whole(quiet, LARGE));
    assert!(fixture.is_whole(waited_for, LARGE));
    assert!(!fixture.is_whole(ended, LARGE));
}

#[test]
fn over_the_limit_the_first_to_end_are_cut_until_the_sum_is_under_it() {
    let fixture = Fixture::new();
    let [third, first, fourth, second] =
        [3, 5, 2, 4].map(|days| fixture.job(Some(days_ago(days)), LARGE));
    touched(&fixture.output(first), now());
    let kept = at_most(250_000);
    assert_eq!(fixture.cut(&kept).files, 2);
    assert!(fixture.total() <= kept.at_most);
    let whole = [first, second, third, fourth].map(|id| fixture.is_whole(id, LARGE));
    assert_eq!(whole, [false, false, true, true]);

    let ends = |id| std::fs::read(fixture.output(id)).unwrap();
    let after = [first, second].map(ends);
    for again in [&kept, &DEFAULT_OUTPUTS_KEPT] {
        assert_eq!(fixture.cut(again), OutputsCut::default());
    }
    assert_eq!([first, second].map(ends), after);

    assert_eq!(fixture.cut(&at_most(1)).files, 2);
    assert_eq!(fixture.cut(&at_most(1)), OutputsCut::default());
}

#[test]
fn a_file_of_no_job_is_neither_cut_nor_counted() {
    let fixture = Fixture::new();
    let recent = fixture.job(Some(days_ago(1)), 10_000);
    let strangers = ["99.out", "notes.out", "1.out.bak", "notes.txt"];
    for name in strangers {
        let path = fixture.outputs().join(name);
        std::fs::write(&path, printed(LARGE)).unwrap();
        touched(&path, days_ago(300));
    }
    assert_eq!(fixture.cut(&at_most(50_000)), OutputsCut::default());
    assert_eq!(fixture.cut(&at_most(1)).files, 1);
    assert!(!fixture.is_whole(recent, 10_000));
    for name in strangers {
        let left = std::fs::read_to_string(fixture.outputs().join(name)).unwrap();
        assert_eq!(left, printed(LARGE), "{name}");
    }
}

#[test]
fn an_output_that_cannot_be_read_keeps_no_other_from_being_cut() {
    let fixture = Fixture::new();
    let [unread, readable] = [20, 19].map(|days| fixture.job(Some(days_ago(days)), LARGE));
    let path = fixture.output(unread);
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
    let logged = Logged::default();
    let cut = test_log::captured_by(logged.clone(), || fixture.cut(&DEFAULT_OUTPUTS_KEPT));
    assert_eq!(cut.files, 1);
    assert!(!fixture.is_whole(readable, LARGE));
    let logged = logged.0.lock().unwrap();
    assert!(
        logged[0].contains(&path.display().to_string()),
        "{logged:?}"
    );
}

#[test]
fn two_that_cut_at_once_report_no_error_and_count_each_file_once() {
    const JOBS: usize = 200;
    let fixture = Fixture::new();
    let ids: Vec<JobId> = (0..JOBS)
        .map(|_| fixture.job(Some(days_ago(15)), 10_000))
        .collect();
    let before = fixture.total();
    let both = Barrier::new(2);
    let (state, outputs) = (fixture.dir.path().join("state.db"), fixture.outputs());
    let logged = Logged::default();
    let cut: Vec<OutputsCut> = test_log::captured_by(logged.clone(), || {
        let capture = test_log::this_threads_capture();
        std::thread::scope(|scope| {
            let cutting = || {
                let conn = rusqlite::Connection::open(&state).unwrap();
                both.wait();
                capture.takes(|| {
                    cut_old_outputs(&conn, &outputs, &DEFAULT_OUTPUTS_KEPT, |_, _| false, now())
                        .unwrap()
                })
            };
            [scope.spawn(cutting), scope.spawn(cutting)]
                .map(|cutter| cutter.join().unwrap())
                .to_vec()
        })
    });
    assert_eq!(cut.iter().map(|cut| cut.files).sum::<usize>(), JOBS);
    let freed: u64 = cut.iter().map(|cut| cut.freed_bytes).sum();
    assert_eq!(freed, before - fixture.total());
    for id in ids {
        let left = std::fs::read_to_string(fixture.output(id)).unwrap();
        assert!(left.ends_with(LAST_LINES));
    }
    let logged = logged.0.lock().unwrap();
    assert!(!logged.is_empty(), "no line of either cutter was captured");
    assert!(
        logged
            .iter()
            .all(|line| line.starts_with(OUTPUTS_CUT_EVENT)),
        "{logged:?}"
    );
}

#[test]
fn while_another_holds_the_folder_nothing_is_cut_and_nothing_is_logged() {
    let fixture = Fixture::new();
    let old = fixture.job(Some(days_ago(15)), LARGE);
    let other = std::fs::File::open(fixture.outputs()).unwrap();
    other.lock().unwrap();
    let logged = Logged::default();
    let cut = test_log::captured_by(logged.clone(), || fixture.cut(&DEFAULT_OUTPUTS_KEPT));
    assert_eq!(cut, OutputsCut::default());
    assert!(fixture.is_whole(old, LARGE));
    let logged = logged.0.lock().unwrap();
    assert!(logged.is_empty(), "{logged:?}");
    drop(other);
    assert_eq!(fixture.cut(&DEFAULT_OUTPUTS_KEPT).files, 1);
}
