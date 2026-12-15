#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use cache::{Cache, Entry};
use lane::{Clock, Cx};
use support::Harness;

#[test]
fn a_lane_waits_on_a_key_a_process_is_writing_without_blocking_and_then_gets_the_entry() {
    let harness = Harness::new();
    let mut store = harness.store();
    tracker::Tracker::new(&mut store)
        .add("first", "Analyse it.", "unit", harness.clock.now())
        .unwrap();
    drop(store);
    let claim = harness.claim_next("lane");
    let state_dir = harness.state_dir.clone();
    let mut cache = Cache::open(&state_dir).unwrap();
    let key = cache
        .key("summary")
        .unwrap()
        .value("toolchain", "nightly")
        .build()
        .unwrap();
    let (writing, written) = (mpsc::channel(), mpsc::channel::<()>());
    let (holds, held) = writing;
    let (commit, commit_now) = written;
    let writer_key = key.clone();
    let writer_dir = state_dir.clone();
    let writer = std::thread::spawn(move || {
        let mut cache = Cache::open(&writer_dir).unwrap();
        let Entry::Miss(writer) = cache.entry(&writer_key).unwrap() else {
            panic!("a cold key is a miss");
        };
        holds.send(()).unwrap();
        commit_now.recv().unwrap();
        let out = writer_dir.join("written");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("summary"), "inferred").unwrap();
        writer.commit(&out).unwrap();
    });
    held.recv().unwrap();
    let sleeps = Arc::new(Mutex::new(0_u32));
    let counted = sleeps.clone();
    let commit = Mutex::new(Some(commit));
    harness.clock.on_sleep(move |_| {
        *counted.lock().unwrap() += 1;
        if let Some(commit) = commit.lock().unwrap().take() {
            commit.send(()).unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    });
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, &*harness.clock);
    let mut cx = Cx::new(&mut setup, &claim);
    let entry = cx.cache_entry(&mut cache, &key).unwrap();
    let Entry::Hit(hit) = entry else {
        panic!("the lane gets what the process wrote");
    };
    assert_eq!(hit.copy_to(&state_dir.join("copied")).unwrap(), ["summary"]);
    drop(hit);
    harness.clock.clear_on_sleep();
    writer.join().unwrap();
    assert!(
        *sleeps.lock().unwrap() >= 1,
        "the lane waited by sleeping on its clock"
    );
}
