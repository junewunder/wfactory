use std::time::Duration;

use rustix::io::Errno;
use rustix::process::{
    Pid, Resource, Rlimit, Signal, WaitOptions, getrlimit, kill_process, setrlimit, wait,
};

use crate::run::call_began;

const LOOKS_AGAIN_AFTER: Duration = Duration::from_millis(1);
const THIS_PROCESS_THREADS: &str = "/proc/self/task";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Descendants {
    Gone,
    SomeLeft,
}

#[cfg(target_os = "linux")]
pub fn adopt_orphans() -> std::io::Result<()> {
    use rustix::process::{getpid, set_child_subreaper};
    Ok(set_child_subreaper(Some(getpid()))?)
}

#[cfg(not(target_os = "linux"))]
pub fn adopt_orphans() -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

fn start_nothing_more() {
    let _ = setrlimit(
        Resource::Nproc,
        Rlimit {
            current: Some(0),
            maximum: getrlimit(Resource::Nproc).maximum,
        },
    );
}

fn kill_children() {
    for child in children() {
        let _ = kill_process(child, Signal::KILL);
    }
}

pub fn start_nothing_more_and_kill_descendants_for_those_who_wait_on_them(lasting: Duration) {
    start_nothing_more();
    let began = call_began();
    while began.elapsed() < lasting {
        kill_children();
        std::thread::sleep(LOOKS_AGAIN_AFTER);
    }
}

pub fn start_nothing_more_and_end_descendants(limit: Duration) -> Descendants {
    start_nothing_more();
    end_descendants(limit)
}

pub fn end_descendants(limit: Duration) -> Descendants {
    let began = call_began();
    loop {
        kill_children();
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
