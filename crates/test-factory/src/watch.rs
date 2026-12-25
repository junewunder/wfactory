use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::Duration;

use crate::step::Step;

const FAILED: i32 = 101;

pub struct Watch(#[expect(dead_code, reason = "its end tells the watching thread")] Sender<()>);

impl Watch {
    pub fn starts(db: PathBuf, patience: Duration) -> Watch {
        let (ends, ended) = channel::<()>();
        std::thread::spawn(move || {
            if ended.recv_timeout(patience) == Err(RecvTimeoutError::Timeout) {
                let _ = writeln!(
                    std::io::stderr(),
                    "the factory did not come to rest within {patience:?}: it was on {}. Give the program an end, or give a slow one more time with world.patience(duration)",
                    Step::told(&db)
                );
                std::process::exit(FAILED);
            }
        });
        Watch(ends)
    }
}
