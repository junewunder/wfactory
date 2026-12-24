use std::time::Duration;

use rustix::io::Errno;
use rustix::process::{
    Pid, Resource, Rlimit, Signal, WaitOptions, getpid, getrlimit, kill_process,
    set_child_subreaper, setrlimit, wait,
};

use crate::run::call_began;

const LOOKS_AGAIN_AFTER: Duration = Duration::from_millis(1);
const THIS_PROCESS_THREADS: &str = "/proc/self/task";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Descendants {
    Gone,
    SomeLeft,
}

pub fn adopt_orphans() -> std::io::Result<()> {
    Ok(set_child_subreaper(Some(getpid()))?)
}

pub fn start_nothing_more_and_end_descendants(limit: Duration) -> Descendants {
    let _ = setrlimit(
        Resource::Nproc,
        Rlimit {
            current: Some(0),
            maximum: getrlimit(Resource::Nproc).maximum,
        },
    );
    let began = call_began();
    loop {
        for child in children() {
            let _ = kill_process(child, Signal::KILL);
        }
        loop {
            match wait(WaitOptions::NOHANG) {
                Ok(Some(_)) | Err(Errno::INTR) => {}
                Ok(None) => break,
                Err(_) => return Descendants::Gone,
            }
        }
        if began.elapsed() >= limit {
            return Descendants::SomeLeft;
        }
        std::thread::sleep(LOOKS_AGAIN_AFTER);
    }
}

fn children() -> Vec<Pid> {
    let Ok(threads) = std::fs::read_dir(THIS_PROCESS_THREADS) else {
        return Vec::new();
    };
    threads
        .flatten()
        .filter_map(|thread| std::fs::read_to_string(thread.path().join("children")).ok())
        .flat_map(|listed| {
            listed
                .split_whitespace()
                .filter_map(|pid| Pid::from_raw(pid.parse().ok()?))
                .collect::<Vec<_>>()
        })
        .collect()
}
