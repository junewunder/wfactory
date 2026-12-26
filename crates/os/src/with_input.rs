use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use wait_timeout::ChildExt;

use crate::{How, ListedProcess, Processes, Ps, RunError};

const A_GROUP_OF_ITS_OWN: i32 = 0;
const LISTS_WHILE_NEW_ONES_START_AT_MOST: usize = 20;
const OUTPUT_ENDS_AFTER_THE_PROCESS_WITHIN: Duration = Duration::from_secs(1);
const READ_AT_ONCE: usize = 16 * 1024;

pub struct WithInput<'a> {
    pub program: &'a Path,
    pub args: &'a [String],
    pub dir: &'a Path,
    pub env: &'a BTreeMap<String, Option<String>>,
    pub input: &'a [u8],
    pub limit: Duration,
    pub stdout_kept_from_its_start: usize,
    pub stderr_kept_from_its_end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedWithInput {
    pub end: EndWithInput,
    pub stdout: KeptOutput,
    pub stderr: KeptOutput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndWithInput {
    ByItself(How),
    AtItsLimit,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeptOutput {
    pub bytes: Vec<u8>,
    pub left_out: usize,
}

#[derive(Debug, Clone, Copy)]
enum Keeps {
    Start(usize),
    End(usize),
}

impl KeptOutput {
    fn add(&mut self, read: &[u8], keeps: Keeps) {
        match keeps {
            Keeps::Start(most) => {
                let room = most.saturating_sub(self.bytes.len()).min(read.len());
                self.bytes.extend_from_slice(&read[..room]);
                self.left_out += read.len() - room;
            }
            Keeps::End(most) => {
                self.bytes.extend_from_slice(read);
                let over = self.bytes.len().saturating_sub(most);
                self.bytes.drain(..over);
                self.left_out += over;
            }
        }
    }
}

struct Reading {
    kept: Arc<Mutex<KeptOutput>>,
    ended: mpsc::Receiver<()>,
}

impl Reading {
    fn of(pipe: Option<impl Read + Send + 'static>, keeps: Keeps) -> Reading {
        let kept = Arc::new(Mutex::new(KeptOutput::default()));
        let (ends, ended) = mpsc::channel();
        if let Some(mut pipe) = pipe {
            let kept = Arc::clone(&kept);
            std::thread::spawn(move || {
                let mut chunk = [0; READ_AT_ONCE];
                loop {
                    match pipe.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(read) => locked(&kept).add(&chunk[..read], keeps),
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
                let _ = ends.send(());
            });
        }
        Reading { kept, ended }
    }

    fn kept(self) -> KeptOutput {
        let _ = self
            .ended
            .recv_timeout(OUTPUT_ENDS_AFTER_THE_PROCESS_WITHIN);
        std::mem::take(&mut *locked(&self.kept))
    }
}

fn locked<T>(held: &Mutex<T>) -> MutexGuard<'_, T> {
    held.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Default)]
struct Run {
    pids: BTreeSet<u32>,
    no_more: bool,
}

#[derive(Debug, Clone, Default)]
pub struct RunsWithInput(Arc<Mutex<Run>>);

impl RunsWithInput {
    pub fn run(&self, asked: &WithInput<'_>) -> Result<EndedWithInput, RunError> {
        let failed = |what: &str, error: std::io::Error| {
            RunError::Failed(format!(
                "cannot {what} {}: {error}",
                asked.program.display()
            ))
        };
        let mut input = tempfile::tempfile().map_err(|error| failed("keep the input of", error))?;
        input
            .write_all(asked.input)
            .and_then(|()| input.rewind())
            .map_err(|error| failed("keep the input of", error))?;
        let mut command = Command::new(asked.program);
        command
            .args(asked.args)
            .current_dir(asked.dir)
            .stdin(input)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(A_GROUP_OF_ITS_OWN);
        for (name, value) in asked.env {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        let mut child = self
            .started(&mut command)?
            .map_err(|error| failed("run", error))?;
        let stdout = Reading::of(
            child.stdout.take(),
            Keeps::Start(asked.stdout_kept_from_its_start),
        );
        let stderr = Reading::of(
            child.stderr.take(),
            Keeps::End(asked.stderr_kept_from_its_end),
        );
        let waited = child.wait_timeout(asked.limit);
        if !matches!(waited, Ok(Some(_))) {
            end_with_all_it_started(child.id());
            let _ = child.wait();
        }
        locked(&self.0).pids.remove(&child.id());
        let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
        let end = match waited.map_err(|error| failed("wait for", error))? {
            Some(status) => EndWithInput::ByItself(how(status)),
            None => EndWithInput::AtItsLimit,
        };
        Ok(EndedWithInput {
            end,
            stdout: stdout.kept(),
            stderr: stderr.kept(),
        })
    }

    fn started(&self, command: &mut Command) -> Result<std::io::Result<Child>, RunError> {
        let mut run = locked(&self.0);
        if run.no_more {
            return Err(RunError::Failed(String::from(
                "nothing more is started, since the session is ending",
            )));
        }
        let child = command.spawn();
        run.pids.extend(child.as_ref().map(Child::id));
        Ok(child)
    }

    pub fn end_all_and_start_no_more(&self) {
        let mut run = locked(&self.0);
        run.no_more = true;
        for pid in &run.pids {
            end_with_all_it_started(*pid);
        }
    }
}

fn how(status: ExitStatus) -> How {
    match (status.code(), status.signal()) {
        (None, Some(signal)) => How::Signaled { signal },
        (code, _) => How::Exited {
            code: code.unwrap_or(1),
        },
    }
}

fn signal(pid: u32, signal: Signal) {
    if let Some(pid) = Pid::from_raw(pid.cast_signed()) {
        let _ = kill_process(pid, signal);
    }
}

fn end_with_all_it_started(root: u32) {
    let mut held = BTreeSet::from([root]);
    signal(root, Signal::STOP);
    for _ in 0..LISTS_WHILE_NEW_ONES_START_AT_MOST {
        let Ok(listed) = Ps::default().list() else {
            break;
        };
        let started = started_under(root, &listed);
        let new: Vec<u32> = started.difference(&held).copied().collect();
        if new.is_empty() {
            break;
        }
        for pid in new {
            signal(pid, Signal::STOP);
            held.insert(pid);
        }
    }
    if let Some(group) = Pid::from_raw(root.cast_signed()) {
        let _ = kill_process_group(group, Signal::KILL);
    }
    for pid in held {
        signal(pid, Signal::KILL);
    }
}

fn started_under(root: u32, listed: &[ListedProcess]) -> BTreeSet<u32> {
    let running = || listed.iter().filter(|listed| !listed.ended);
    let mut under: BTreeSet<u32> = running()
        .filter(|listed| listed.process.pid == root || listed.group == Some(root))
        .map(|listed| listed.process.pid)
        .collect();
    loop {
        let before = under.len();
        let children = running()
            .filter(|listed| under.contains(&listed.parent))
            .map(|listed| listed.process.pid)
            .collect::<Vec<_>>();
        under.extend(children);
        if under.len() == before {
            return under;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::time::Duration;

    use rustix::process::{Pid, test_kill_process};

    use super::{EndWithInput, EndedWithInput, KeptOutput, RunsWithInput, WithInput};
    use crate::How;

    const LONG_ENOUGH: Duration = Duration::from_secs(60);

    fn run(runs: &RunsWithInput, dir: &Path, script: &str, limit: Duration) -> EndedWithInput {
        let program = dir.join("script");
        crate::write_program(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
        runs.run(&WithInput {
            program: &program,
            args: &[],
            dir,
            env: &BTreeMap::from([(String::from("GIVEN"), Some(String::from("$(a) 'b'")))]),
            input: b"{}",
            limit,
            stdout_kept_from_its_start: 8,
            stderr_kept_from_its_end: 4,
        })
        .unwrap()
    }

    fn is_gone(pid: &str) -> bool {
        let pid = Pid::from_raw(pid.trim().parse().unwrap()).unwrap();
        (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            test_kill_process(pid).is_err()
        })
    }

    fn written(file: &Path) -> String {
        for _ in 0..500 {
            match std::fs::read_to_string(file) {
                Ok(text) if text.ends_with('\n') => return text,
                _ => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        panic!("{} was not written", file.display())
    }

    #[test]
    fn the_input_and_variables_arrive_and_long_output_keeps_its_start_or_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let runs = RunsWithInput::default();
        let ran = run(
            &runs,
            dir.path(),
            r#"cat; printf %s "$GIVEN"; printf 123456 >&2; exit 3"#,
            LONG_ENOUGH,
        );
        assert_eq!(
            ran,
            EndedWithInput {
                end: EndWithInput::ByItself(How::Exited { code: 3 }),
                stdout: KeptOutput {
                    bytes: b"{}$(a) '".to_vec(),
                    left_out: 2,
                },
                stderr: KeptOutput {
                    bytes: b"3456".to_vec(),
                    left_out: 2,
                },
            }
        );
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "needs GNU timeout to put a child in a group of its own"
    )]
    fn at_the_limit_a_child_in_a_group_of_its_own_ends_too() {
        let dir = tempfile::tempdir().unwrap();
        let runs = RunsWithInput::default();
        let ran = run(
            &runs,
            dir.path(),
            "timeout 300 sh -c 'echo $$ > inner; sleep 300; :' & echo $! > outer; wait",
            Duration::from_secs(2),
        );
        assert_eq!(ran.end, EndWithInput::AtItsLimit);
        for child in ["outer", "inner"] {
            let pid = written(&dir.path().join(child));
            assert!(is_gone(&pid), "{child} {pid} still runs");
        }
    }

    #[test]
    fn ending_all_ends_what_runs_and_starts_nothing_more() {
        let dir = tempfile::tempdir().unwrap();
        let runs = RunsWithInput::default();
        let ends = runs.clone();
        let began = dir.path().join("began");
        let waits_for = began.clone();
        let ending = std::thread::spawn(move || {
            written(&waits_for);
            ends.end_all_and_start_no_more();
        });
        let ran = run(
            &runs,
            dir.path(),
            "sleep 300 & echo $! > began; wait",
            LONG_ENOUGH,
        );
        ending.join().unwrap();
        assert_eq!(ran.end, EndWithInput::ByItself(How::Signaled { signal: 9 }));
        assert!(is_gone(&written(&began)));
        let refused = runs.run(&WithInput {
            program: Path::new("/bin/true"),
            args: &[],
            dir: dir.path(),
            env: &BTreeMap::new(),
            input: b"",
            limit: LONG_ENOUGH,
            stdout_kept_from_its_start: 0,
            stderr_kept_from_its_end: 0,
        });
        assert!(refused.is_err_and(|error| error.why().contains("the session is ending")));
    }
}
