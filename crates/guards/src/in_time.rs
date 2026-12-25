use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Context;

const LONGEST_TIME_TO_ANSWER: Duration = Duration::from_millis(200);
const SHARE_OF_THE_TIME_TO_ANSWER: u32 = 5;

pub fn in_time<T: Send + 'static>(
    left: Duration,
    look: impl FnOnce(Instant) -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    let to_answer = LONGEST_TIME_TO_ANSWER.min(left / SHARE_OF_THE_TIME_TO_ANSWER);
    let limit = left.saturating_sub(to_answer);
    let stops_by = os::call_began() + limit.saturating_sub(to_answer);
    let (sender, answers) = mpsc::channel();
    std::thread::Builder::new()
        .name(String::from("guard's look"))
        .spawn(move || sender.send(look(stops_by)))
        .context("cannot start the thread that looks")?;
    match answers.recv_timeout(limit) {
        Ok(answer) => answer,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            anyhow::bail!("it was not done within the {limit:.1?} this hook has")
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => anyhow::bail!("it panicked"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_over_its_time_or_that_panics_is_an_error_to_tell() {
        let slow = in_time(Duration::from_millis(20), |_| {
            std::thread::sleep(Duration::from_millis(500));
            Ok(())
        });
        assert!(slow.unwrap_err().to_string().contains("not done within"));
        let panics = in_time(Duration::from_mins(1), |_| -> anyhow::Result<()> {
            panic!("out of disk")
        });
        assert!(panics.unwrap_err().to_string().contains("panicked"));
        assert_eq!(in_time(Duration::from_mins(1), |_| Ok(1)).unwrap(), 1);
    }
}
