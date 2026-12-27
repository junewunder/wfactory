use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsFd;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use lane::Clock;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;

use crate::SystemClock;

const READ_AT_ONCE: usize = 8192;

pub struct Lines<R> {
    ahead: Vec<u8>,
    from: R,
}

impl Lines<File> {
    pub fn of_stdin_after(read_before: Vec<u8>) -> std::io::Result<Lines<File>> {
        Ok(Lines {
            ahead: read_before,
            from: File::from(std::io::stdin().as_fd().try_clone_to_owned()?),
        })
    }
}

impl<R> Lines<R> {
    pub fn read_ahead(&self) -> Vec<u8> {
        self.ahead.clone()
    }
}

impl<R: Read> Lines<R> {
    pub fn next(&mut self) -> std::io::Result<Option<String>> {
        let mut searched = 0;
        loop {
            let newline = self
                .ahead
                .iter()
                .skip(searched)
                .position(|byte| *byte == b'\n');
            if let Some(at) = newline {
                let after = self.ahead.split_off(searched + at + 1);
                let mut line = std::mem::replace(&mut self.ahead, after);
                line.pop();
                return text(line).map(Some);
            }
            searched = self.ahead.len();
            let mut chunk = [0; READ_AT_ONCE];
            match self.from.read(&mut chunk) {
                Ok(0) if self.ahead.is_empty() => return Ok(None),
                Ok(0) => return text(std::mem::take(&mut self.ahead)).map(Some),
                Ok(read) => self.ahead.extend(chunk.iter().take(read)),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }
}

fn text(line: Vec<u8>) -> std::io::Result<String> {
    String::from_utf8(line).map_err(|error| std::io::Error::new(ErrorKind::InvalidData, error))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    InputEnded,
    Signal(i32),
}

#[derive(Default)]
struct Heard {
    ahead: Vec<u8>,
    ended: bool,
    failed: Option<std::io::Error>,
    signal: Option<i32>,
    lines_given: u64,
    answers_sent: u64,
    leaves_the_rest_to_the_next_server: bool,
}

impl Heard {
    fn closed(&self) -> Option<Closed> {
        self.signal
            .map(Closed::Signal)
            .or(self.ended.then_some(Closed::InputEnded))
    }

    fn next_line(&mut self) -> Option<std::io::Result<String>> {
        let line = match self.ahead.iter().position(|byte| *byte == b'\n') {
            Some(at) => {
                let after = self.ahead.split_off(at + 1);
                let mut line = std::mem::replace(&mut self.ahead, after);
                line.pop();
                line
            }
            None if self.ended && !self.ahead.is_empty() => std::mem::take(&mut self.ahead),
            None => return self.failed.take().map(Err),
        };
        self.lines_given += 1;
        Some(text(line))
    }
}

#[derive(Default)]
pub struct SessionInput {
    heard: Mutex<Heard>,
    changed: Condvar,
}

impl SessionInput {
    pub fn after(read_before: Vec<u8>) -> Arc<SessionInput> {
        Arc::new(SessionInput {
            heard: Mutex::new(Heard {
                ahead: read_before,
                ..Heard::default()
            }),
            changed: Condvar::new(),
        })
    }

    pub fn hear_stdin_and_signals(self: &Arc<Self>) -> anyhow::Result<()> {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        let mut signals =
            signal_hook::iterator::Signals::new([SIGTERM, SIGINT, SIGHUP]).map_err(|error| {
                anyhow::anyhow!(
                    "cannot watch for the signals that end a session someone opened: {error}"
                )
            })?;
        let stdin = File::from(std::io::stdin().as_fd().try_clone_to_owned()?);
        let signalled = self.clone();
        std::thread::spawn(move || {
            if let Some(signal) = signals.forever().next() {
                signalled.change(|heard| heard.signal = Some(signal));
            }
        });
        let read = self.clone();
        std::thread::spawn(move || {
            read.read_to_the_end(stdin, |stdin| {
                poll(&mut [PollFd::new(stdin, PollFlags::IN)], None)
            });
        });
        Ok(())
    }

    fn read_to_the_end(
        &self,
        mut from: File,
        mut ready: impl FnMut(&File) -> rustix::io::Result<usize>,
    ) {
        let mut chunk = [0; READ_AT_ONCE];
        loop {
            match ready(&from) {
                Ok(0) | Err(Errno::INTR) => continue,
                Ok(_) => {}
                Err(error) => {
                    self.change(|heard| {
                        heard.failed = Some(error.into());
                        heard.ended = true;
                    });
                    return;
                }
            }
            let mut heard = self
                .changed
                .wait_while(self.lock(), |heard| {
                    heard.leaves_the_rest_to_the_next_server
                })
                .unwrap_or_else(PoisonError::into_inner);
            match from.read(&mut chunk) {
                Ok(0) => heard.ended = true,
                Ok(read) => heard.ahead.extend(chunk.iter().take(read)),
                Err(error)
                    if matches!(error.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => {}
                Err(error) => {
                    heard.failed = Some(error);
                    heard.ended = true;
                }
            }
            let ended = heard.ended;
            drop(heard);
            self.changed.notify_all();
            if ended {
                return;
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Heard> {
        self.heard.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut Heard)) {
        change(&mut self.lock());
        self.changed.notify_all();
    }

    pub fn next(&self) -> Option<std::io::Result<String>> {
        let mut heard = self.lock();
        loop {
            if heard.signal.is_some() {
                return None;
            }
            if let Some(line) = heard.next_line() {
                self.changed.notify_all();
                return Some(line);
            }
            if heard.ended {
                return None;
            }
            heard = self
                .changed
                .wait(heard)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub fn noting_each_answer<W: Write>(&self, sends: W) -> NotesEachAnswer<'_, W> {
        NotesEachAnswer { input: self, sends }
    }

    pub fn closed(&self) -> Option<Closed> {
        self.lock().closed()
    }

    pub fn wait_until_closed(&self, at_most: Duration) {
        let _ = self
            .changed
            .wait_timeout_while(self.lock(), at_most, |heard| heard.closed().is_none())
            .unwrap_or_else(PoisonError::into_inner);
    }

    pub fn wait_until_a_call_outlasts_the_close(&self, grace: Duration) -> Closed {
        let mut heard = self.lock();
        loop {
            let closed = heard.closed();
            let (given, sent) = (heard.lines_given, heard.answers_sent);
            let nothing_new = |heard: &mut Heard| {
                heard.closed() == closed && (heard.lines_given, heard.answers_sent) == (given, sent)
            };
            let a_call_may_run = given > 0 || matches!(closed, Some(Closed::Signal(_)));
            let Some(closed) = closed.filter(|_| a_call_may_run) else {
                heard = self
                    .changed
                    .wait_while(heard, nothing_new)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let (now, waited) = self
                .changed
                .wait_timeout_while(heard, grace, nothing_new)
                .unwrap_or_else(PoisonError::into_inner);
            if waited.timed_out() {
                return closed;
            }
            heard = now;
        }
    }

    pub fn leave_the_rest_to_the_next_server(&self) -> Vec<u8> {
        let mut heard = self.lock();
        heard.leaves_the_rest_to_the_next_server = true;
        heard.ahead.clone()
    }

    pub fn go_on_reading(&self) {
        self.change(|heard| heard.leaves_the_rest_to_the_next_server = false);
    }
}

pub struct NotesEachAnswer<'i, W> {
    input: &'i SessionInput,
    sends: W,
}

impl<W: Write> Write for NotesEachAnswer<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.sends.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.sends.flush()?;
        self.input.change(|heard| heard.answers_sent += 1);
        Ok(())
    }
}

pub struct UntilClosed(pub Arc<SessionInput>);

impl Clock for UntilClosed {
    fn now(&self) -> Timestamp {
        SystemClock.now()
    }

    fn awake(&self) -> SignedDuration {
        SystemClock.awake()
    }

    fn sleep(&self, duration: SignedDuration) {
        self.0.wait_until_closed(duration.unsigned_abs());
    }

    fn is_called_off(&self) -> bool {
        self.0.closed().is_some()
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{Cursor, Read};
    use std::os::fd::OwnedFd;
    use std::sync::mpsc;
    use std::time::Duration;

    use rustix::io::Errno;

    use super::{Closed, Lines, SessionInput};

    const GRACE: Duration = Duration::from_millis(20);

    fn line(input: &SessionInput) -> Option<String> {
        input.next().transpose().unwrap()
    }

    #[test]
    fn lines_read_before_the_input_ended_are_given_first_and_a_signal_goes_before_them() {
        let input = SessionInput::after(b"first\nsecond\nlast".to_vec());
        assert_eq!(line(&input).as_deref(), Some("first"));
        assert_eq!(input.closed(), None);
        input.change(|heard| heard.ended = true);
        assert_eq!(line(&input).as_deref(), Some("second"));
        assert_eq!(line(&input).as_deref(), Some("last"));
        assert_eq!(line(&input), None);
        assert_eq!(input.closed(), Some(Closed::InputEnded));
        let input = SessionInput::after(b"first\n".to_vec());
        input.change(|heard| heard.signal = Some(15));
        assert_eq!(line(&input), None);
        assert_eq!(input.closed(), Some(Closed::Signal(15)));
    }

    #[test]
    fn a_call_outlasts_the_end_of_the_input_only_while_no_further_line_is_taken_up() {
        let input = SessionInput::after(b"quick\nslow\n".to_vec());
        input.change(|heard| heard.ended = true);
        let watched = input.clone();
        let watching =
            std::thread::spawn(move || watched.wait_until_a_call_outlasts_the_close(GRACE));
        std::thread::sleep(GRACE * 3);
        assert!(!watching.is_finished(), "no call has begun");
        assert_eq!(line(&input).as_deref(), Some("quick"));
        assert_eq!(watching.join().unwrap(), Closed::InputEnded);
    }

    #[test]
    fn a_wait_for_input_that_a_signal_interrupts_is_begun_again_and_holds_nothing_up() {
        let (idle, mut writes) = std::io::pipe().unwrap();
        let input = SessionInput::after(Vec::new());
        let (waits, waited) = mpsc::channel();
        let (answers, answer) = mpsc::channel();
        let reads = input.clone();
        let reading = std::thread::spawn(move || {
            reads.read_to_the_end(File::from(OwnedFd::from(idle)), |_| {
                waits.send(()).unwrap();
                answer.recv().unwrap()
            });
        });
        let waits_again = || {
            waited
                .recv_timeout(Duration::from_secs(20))
                .expect("it reads from an input that has nothing to give, and holds the lock");
        };
        waits_again();
        answers.send(Err(Errno::INTR)).unwrap();
        waits_again();
        assert_eq!(input.closed(), None);
        std::io::Write::write_all(&mut writes, b"a line\n").unwrap();
        answers.send(Ok(1)).unwrap();
        waits_again();
        assert_eq!(line(&input).as_deref(), Some("a line"));
        drop(writes);
        answers.send(Ok(1)).unwrap();
        reading.join().unwrap();
        assert_eq!(input.closed(), Some(Closed::InputEnded));
    }

    #[test]
    fn what_was_read_past_a_line_is_kept_and_goes_before_what_is_read_next() {
        let mut lines = Lines {
            ahead: b"first\nsec".to_vec(),
            from: Cursor::new(b"ond\n\xe2\x82".to_vec()).chain(Cursor::new(b"\xac\nlast".to_vec())),
        };
        assert_eq!(lines.next().unwrap().as_deref(), Some("first"));
        assert_eq!(lines.ahead, b"sec");
        assert_eq!(lines.next().unwrap().as_deref(), Some("second"));
        assert_eq!(lines.ahead, b"\xe2\x82", "half a letter is kept as bytes");
        assert_eq!(lines.next().unwrap().as_deref(), Some("\u{20ac}"));
        assert_eq!(lines.next().unwrap().as_deref(), Some("last"));
        assert_eq!(lines.next().unwrap(), None);
    }
}
