use std::path::Path;

use jiff::Timestamp;
use os::Build;

use super::{Published, WAY_BACK_DIR, WayBack, complete, newest};

const NOT_KEPT: jiff::SignedDuration = jiff::SignedDuration::from_nanos(801);

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

fn completes(state_dir: &Path, words: &str) -> super::Complete {
    let exe = state_dir.join("toy");
    let _ = std::fs::remove_file(&exe);
    std::fs::write(&exe, words).unwrap();
    let build = Build::of(words.as_bytes());
    complete(state_dir, &build, &exe, at(5) + NOT_KEPT, |copy| {
        std::fs::write(copy, format!("the store of {words}")).unwrap();
        Ok(())
    })
    .unwrap()
}

fn is_whole(kept: &WayBack, words: &str) {
    assert_eq!(kept.build, Build::of(words.as_bytes()));
    assert_eq!(kept.kept_at, at(5));
    let read = |name: &str| std::fs::read_to_string(kept.dir.join(name)).unwrap();
    assert_eq!(read("toy"), words);
    assert_eq!(read("state.db"), format!("the store of {words}"));
}

fn dies(published: Published) {
    drop(published);
}

#[test]
fn a_move_cut_off_at_any_step_leaves_the_last_pair_or_the_new_one_whole() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let now_kept = || newest(state).unwrap().unwrap();
    let pairs = || std::fs::read_dir(state.join(WAY_BACK_DIR)).unwrap().count();
    assert_eq!(newest(state).unwrap(), None);
    let told = completes(state, "a").publish().unwrap().replace_the_last();
    assert_eq!(now_kept(), told, "up and status name the same pair");
    is_whole(&now_kept(), "a");

    let failed = complete(state, &Build::of(b"b"), &state.join("toy"), at(5), |copy| {
        std::fs::write(copy, "half of a sto").unwrap();
        Err(store::Error::NoStoreId)
    });
    assert!(failed.is_err());
    is_whole(&now_kept(), "a");
    assert_eq!(pairs(), 1, "a failed copy leaves nothing behind");

    std::mem::forget(completes(state, "b").partial);
    is_whole(&now_kept(), "a");
    assert_eq!(pairs(), 2, "the cut left its partial pair");

    dies(completes(state, "b").publish().unwrap());
    is_whole(&now_kept(), "b");
    assert_eq!(pairs(), 2, "the cut left the last pair too");

    let c = completes(state, "c").publish().unwrap();
    is_whole(&now_kept(), "c");
    c.retract();
    is_whole(&now_kept(), "b");

    let last = now_kept();
    let c = completes(state, "c").publish().unwrap();
    std::fs::rename(&last.dir, state.join(WAY_BACK_DIR).join(super::LEAVING)).unwrap();
    dies(c);
    is_whole(&now_kept(), "c");

    completes(state, "d").publish().unwrap().replace_the_last();
    is_whole(&now_kept(), "d");
    assert_eq!(pairs(), 1, "one step back is kept");
}
