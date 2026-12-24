use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::fd::AsFd;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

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

pub enum Incoming {
    Line(std::io::Result<String>),
    Ended,
    Signal(i32),
}

pub struct SessionInput {
    wanted: Sender<()>,
    incoming: Receiver<Incoming>,
    lines: Arc<Mutex<Lines<File>>>,
}

impl SessionInput {
    pub fn of_stdin_after(read_before: Vec<u8>) -> anyhow::Result<SessionInput> {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        let mut signals =
            signal_hook::iterator::Signals::new([SIGTERM, SIGINT, SIGHUP]).map_err(|error| {
                anyhow::anyhow!("cannot watch for the signals that end an owner's session: {error}")
            })?;
        let lines = Arc::new(Mutex::new(Lines::of_stdin_after(read_before)?));
        let (sent, incoming) = channel();
        let (wanted, asked) = channel();
        let by_signal = sent.clone();
        std::thread::spawn(move || {
            if let Some(signal) = signals.forever().next() {
                let _ = by_signal.send(Incoming::Signal(signal));
            }
        });
        let read = lines.clone();
        std::thread::spawn(move || {
            for () in asked {
                let line = read.lock().unwrap_or_else(PoisonError::into_inner).next();
                let incoming = match line {
                    Ok(Some(line)) => Incoming::Line(Ok(line)),
                    Ok(None) => Incoming::Ended,
                    Err(error) => Incoming::Line(Err(error)),
                };
                if sent.send(incoming).is_err() {
                    return;
                }
            }
        });
        Ok(SessionInput {
            wanted,
            incoming,
            lines,
        })
    }

    pub fn next(&self) -> Incoming {
        let _ = self.wanted.send(());
        self.incoming.recv().unwrap_or(Incoming::Ended)
    }

    pub fn signalled_between_lines(&self) -> Option<i32> {
        match self.incoming.try_recv() {
            Ok(Incoming::Signal(signal)) => Some(signal),
            Ok(Incoming::Line(_) | Incoming::Ended) | Err(_) => None,
        }
    }

    pub fn read_ahead(&self) -> Vec<u8> {
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .read_ahead()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    use super::Lines;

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
