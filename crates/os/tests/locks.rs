#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs::File;

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "reads who holds a lock from /proc")]
fn a_flock_on_a_disk_folder_names_its_holder_and_the_process_blocked_on_it() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = dir.path().join("key.writing");
    let held = File::create(&path).unwrap();
    held.lock().unwrap();
    let blocked_path = path.clone();
    let blocked = std::thread::spawn(move || {
        let file = File::open(&blocked_path).unwrap();
        file.lock_shared().unwrap();
    });
    let me = std::process::id();
    let mut seen = os::FlockHolders::default();
    for _ in 0..200 {
        seen = os::read_flock_holders(&path).unwrap();
        if !seen.waiting.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        seen,
        os::FlockHolders {
            holding: vec![me],
            waiting: vec![me],
            holding_or_waiting: Vec::new(),
        }
    );
    drop(held);
    blocked.join().unwrap();
    assert_eq!(
        os::read_flock_holders(&path).unwrap(),
        os::FlockHolders::default()
    );
}
