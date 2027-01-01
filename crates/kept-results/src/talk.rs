use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::harness::Harness;
use crate::wire::{self, Answers, Asks, Shared};

const STATE_DIR_ENV: &str = "WF_STATE_DIR";
const LOOKS_EVERY: Duration = Duration::from_millis(50);
const LOOKS_FOR_ITS_END_EVERY: Duration = Duration::from_millis(2);
const LOOKS_BEFORE_IT_IS_KILLED: usize = 500;
const LOOKS_AFTER_IT_ENDED: usize = 10;
const LOOKS_IN_A_MINUTE: usize = 20 * 60;

const MINUTES_TO_HASH_SHARED_FILES: usize = 10;

pub(crate) struct Talk {
    child: Child,
    to: Option<Sender<Vec<u8>>>,
    from: Receiver<String>,
    errors: Arc<Mutex<Vec<u8>>>,
}

fn write_all_of(lines: &Receiver<Vec<u8>>, to: &mut impl Write) {
    for line in lines {
        if to.write_all(&line).and_then(|()| to.flush()).is_err() {
            return;
        }
    }
}

fn gather(from: &mut impl Read, into: &Mutex<Vec<u8>>) {
    let mut buffer = [0; 4096];
    while let Ok(read @ 1..) = from.read(&mut buffer) {
        let mut gathered = into.lock().unwrap_or_else(PoisonError::into_inner);
        gathered.extend_from_slice(&buffer[..read]);
    }
}

impl Talk {
    pub(crate) fn start(
        program: &Path,
        harness: &Harness,
        name: &str,
        shared: &[Shared],
    ) -> Result<Talk, String> {
        let mut command = Command::new(program);
        if let Some(state_dir) = &harness.state_dir {
            command.env(STATE_DIR_ENV, state_dir);
        }
        let mut child = command
            .args(wire::COMMAND)
            .current_dir(&harness.checkout)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| error.to_string())?;
        let (to, lines) = channel();
        if let Some(mut input) = child.stdin.take() {
            std::thread::spawn(move || write_all_of(&lines, &mut input));
        }
        let (heard, from) = channel();
        if let Some(output) = child.stdout.take() {
            std::thread::spawn(move || {
                let lines = BufReader::new(output).lines().map_while(Result::ok);
                lines.for_each(|line| drop(heard.send(line)));
            });
        }
        let errors = Arc::new(Mutex::new(Vec::new()));
        if let Some(mut said) = child.stderr.take() {
            let into = Arc::clone(&errors);
            std::thread::spawn(move || gather(&mut said, &into));
        }
        let mut talk = Talk {
            child,
            to: Some(to),
            from,
            errors,
        };
        match talk.ask(&Asks::Open {
            version: wire::VERSION,
            name: name.to_owned(),
            shared: shared.to_vec(),
        })? {
            Answers::Opened => Ok(talk),
            other => Err(format!(
                "it gave an answer that does not fit the question: {other:?}"
            )),
        }
    }

    pub(crate) fn ask(&mut self, what: &Asks) -> Result<Answers, String> {
        let silent_after = match what {
            Asks::Claim { wait: true } => None,
            Asks::Keep { .. } => Some(MINUTES_TO_HASH_SHARED_FILES * LOOKS_IN_A_MINUTE),
            _ => Some(LOOKS_IN_A_MINUTE),
        };
        let mut line = Vec::new();
        wire::say(&mut line, what).map_err(|error| error.to_string())?;
        if self.to.as_ref().is_none_or(|to| to.send(line).is_err()) {
            return Err(self.ended());
        }
        let Some(answer) = self.hear(silent_after) else {
            return Err(self.ended());
        };
        match serde_json::from_str(&answer) {
            Ok(Answers::Trouble(why)) => Err(why),
            Ok(answer) => Ok(answer),
            Err(error) => Err(format!("it gave an answer that does not read: {error}")),
        }
    }

    fn hear(&mut self, silent_after: Option<usize>) -> Option<String> {
        let (mut looks, mut since_it_ended) = (0, 0);
        loop {
            match self.from.recv_timeout(LOOKS_EVERY) {
                Ok(line) => return Some(line),
                Err(RecvTimeoutError::Disconnected) => return None,
                Err(RecvTimeoutError::Timeout) => looks += 1,
            }
            if !matches!(self.child.try_wait(), Ok(None)) {
                since_it_ended += 1;
            }
            if since_it_ended > LOOKS_AFTER_IT_ENDED
                || silent_after.is_some_and(|most| looks > most)
            {
                return None;
            }
        }
    }

    fn ended(&mut self) -> String {
        self.stop();
        std::thread::sleep(LOOKS_EVERY);
        let said = self.errors.lock().unwrap_or_else(PoisonError::into_inner);
        match String::from_utf8_lossy(&said).trim() {
            "" => String::from("it ended or fell silent without an answer"),
            said => said.to_owned(),
        }
    }

    fn stop(&mut self) {
        self.to = None;
        for _ in 0..LOOKS_BEFORE_IT_IS_KILLED {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(LOOKS_FOR_ITS_END_EVERY);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Talk {
    fn drop(&mut self) {
        self.stop();
    }
}
