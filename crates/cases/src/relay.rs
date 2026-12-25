use std::fs::File;
use std::io::{ErrorKind, PipeReader, Read, Write};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, anyhow};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{Errno, ioctl_fionread};

const LOOKS_FOR_THE_END_EVERY: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 50_000_000,
};
const READS_AT_ONCE: usize = 64 * 1024;
const LEFT_FOR_PROCESSES_THAT_OUTLIVE_THE_COMMAND: usize = 64 * 1024;

pub(crate) fn keeping_output<T>(
    mut asked: Command,
    run: impl FnOnce(Command) -> anyhow::Result<T>,
) -> anyhow::Result<(T, File)> {
    let mut kept = tempfile::tempfile().context("cannot keep the command's output")?;
    let (from, to) = std::io::pipe().context("cannot read the command's output")?;
    asked.stdout(to.try_clone()?).stderr(to);
    let ended = AtomicBool::new(false);
    let (ran, relayed) = std::thread::scope(|scope| {
        let relaying = scope.spawn(|| relay(from, &mut kept, &ended));
        let ran = run(asked);
        ended.store(true, Ordering::Release);
        (ran, relaying.join())
    });
    let ran = ran?;
    relayed
        .map_err(|_| anyhow!("the thread that keeps the command's output panicked"))?
        .context("cannot keep the command's output")?;
    Ok((ran, kept))
}

fn relay(mut from: PipeReader, kept: &mut File, ended: &AtomicBool) -> std::io::Result<()> {
    let mut buffer = vec![0; READS_AT_ONCE];
    let mut left_after_the_end = None;
    loop {
        if left_after_the_end.is_none() && ended.load(Ordering::Acquire) {
            let unread = usize::try_from(ioctl_fionread(&from)?).map_err(std::io::Error::other)?;
            left_after_the_end = Some(unread + LEFT_FOR_PROCESSES_THAT_OUTLIVE_THE_COMMAND);
        }
        let at_most = left_after_the_end.map_or(READS_AT_ONCE, |left| left.min(READS_AT_ONCE));
        if at_most == 0 {
            return Ok(());
        }
        let mut watched = [PollFd::new(&from, PollFlags::IN)];
        match poll(&mut watched, Some(&LOOKS_FOR_THE_END_EVERY)) {
            Err(Errno::INTR) => continue,
            Ok(0) if left_after_the_end.is_some() => return Ok(()),
            Ok(0) => continue,
            polled => polled?,
        };
        let read = match from.read(&mut buffer[..at_most]) {
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            read => read?,
        };
        if read == 0 {
            return Ok(());
        }
        std::io::stderr().write_all(&buffer[..read])?;
        kept.write_all(&buffer[..read])?;
        if let Some(left) = &mut left_after_the_end {
            *left -= read;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Seek};
    use std::process::{Command, Stdio};

    use super::keeping_output;

    const PAST_ONE_PIPE: usize = 300_000;

    fn kept_of(script: &str) -> String {
        let mut asked = Command::new("sh");
        asked.args(["-c", script]).stdin(Stdio::null());
        let (status, mut kept) =
            keeping_output(asked, |mut asked| Ok(asked.spawn()?.wait()?)).unwrap();
        assert!(status.success(), "{status}");
        let mut output = String::new();
        kept.rewind().unwrap();
        kept.read_to_string(&mut output).unwrap();
        output
    }

    #[test]
    fn everything_the_command_wrote_to_both_outputs_is_kept() {
        let output = kept_of(&format!(
            "head -c {PAST_ONE_PIPE} /dev/zero | tr '\\0' a; echo b >&2; echo c > /dev/stderr"
        ));
        assert_eq!(output, format!("{}b\nc\n", "a".repeat(PAST_ONE_PIPE)));
    }

    #[test]
    fn a_process_that_outlives_the_command_does_not_hold_the_output_open() {
        let began = os::call_began();
        assert_eq!(kept_of("setsid sleep 30 & echo said"), "said\n");
        assert!(began.elapsed().as_secs() < 20);
    }

    #[test]
    fn a_process_that_never_stops_writing_does_not_keep_the_relay_reading() {
        let output = kept_of("echo said; setsid yes &");
        assert!(output.starts_with("said\n"));
    }
}
