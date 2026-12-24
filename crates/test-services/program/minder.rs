use std::fs::OpenOptions;
use std::io::{PipeReader, PipeWriter, Read, Result, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::job::Job;
use crate::unit::{
    SUFFIX, Unit, lives, locked, memory_of, processes_below, read, read_loaded, units, unload,
    write,
};
use crate::{Manager, Refused, c, here};

const MINDERS_LOG: &str = "minders.log";
const LOOKS_AGAIN_AFTER: Duration = Duration::from_secs(1);
const BETWEEN_KILLS: Duration = Duration::from_millis(10);
const CLD_EXITED: i32 = 1;
const CLD_KILLED: i32 = 2;
const CLD_DUMPED: i32 = 3;
const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];

pub fn start(manager: &Manager, arguments: &[String]) -> std::result::Result<(), Refused> {
    let job = Job::asked(arguments)?;
    let program = job.program()?;
    let (mut answer, tells) = std::io::pipe()?;
    let (starter_ended, ends_with_the_starter) = std::io::pipe()?;
    let child = c::fork()?;
    if child == 0 {
        drop(answer);
        drop(ends_with_the_starter);
        if c::setsid().is_ok() && matches!(c::fork(), Ok(0)) {
            mind(manager, &job, &program, tells, starter_ended);
        }
        c::exit_at_once(0);
    }
    std::mem::forget(ends_with_the_starter);
    drop(tells);
    c::wait_for(child)?;
    let mut said = String::new();
    answer.read_to_string(&mut said)?;
    match said.as_str() {
        "started" => Ok(()),
        "" => Err(Refused::because(format!(
            "the stand-in could not start {}: see {}",
            job.name,
            here().join(MINDERS_LOG).display()
        ))),
        _ => Err(Refused::because(said)),
    }
}

fn mind(
    manager: &Manager,
    job: &Job,
    program: &Path,
    tells: PipeWriter,
    starter_ended: PipeReader,
) {
    let minded = keeps_only(&tells, &starter_ended)
        .and_then(|()| Minder::starts(manager, job, program, tells, starter_ended))
        .and_then(|minder| minder.map_or(Ok(()), Minder::minds));
    if let Err(error) = minded
        && units().is_dir()
    {
        eprintln!("the minder of {} failed: {error}", job.name);
    }
}

fn keeps_only(tells: &PipeWriter, starter_ended: &PipeReader) -> Result<()> {
    c::hold_back_every_signal()?;
    let log = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(here().join(MINDERS_LOG))?;
    let null = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")?;
    c::put_at(null.as_raw_fd(), 0)?;
    c::put_at(null.as_raw_fd(), 1)?;
    c::put_at(log.as_raw_fd(), 2)?;
    drop((log, null));
    c::close_all_above_errors_but([tells.as_raw_fd(), starter_ended.as_raw_fd()])
}

struct MainEnded {
    status: i32,
    cpu_ns: u64,
}

struct Minder<'a> {
    owner: i32,
    job: &'a Job,
    unit: Unit,
    main: i32,
    main_ended: bool,
    stops_at: Option<Instant>,
    kills_at: Option<Instant>,
    peak: u64,
}

impl Minder<'_> {
    fn starts<'a>(
        manager: &Manager,
        job: &'a Job,
        program: &Path,
        mut tells: PipeWriter,
        starter_ended: PipeReader,
    ) -> Result<Option<Minder<'a>>> {
        c::adopt_what_descendants_leave()?;
        let unit = Unit {
            active: String::from("activating"),
            sub: String::from("start"),
            stop_timeout: job.stop_timeout,
            command: job.command.join(" "),
            minder: Some(std::process::id().cast_signed()),
            environment: job.environment.clone(),
            ..Unit::not_loaded()
        };
        let held = locked()?;
        if read(&job.name)?.is_some() {
            write!(
                tells,
                "Failed to start transient service unit: Unit {}{SUFFIX} was already loaded or has a fragment file.",
                job.name
            )?;
            return Ok(None);
        }
        write(&job.name, &unit)?;
        OpenOptions::new()
            .append(true)
            .create(true)
            .open(here().join("started"))?
            .write_all(format!("{}\n", job.name).as_bytes())?;
        drop(held);
        let main = c::fork()?;
        if main == 0 {
            drop(tells);
            job.becomes(program, &manager.environment, starter_ended);
        }
        let mut minder = Minder {
            owner: manager.owner,
            job,
            unit,
            main,
            main_ended: false,
            stops_at: job.time_limit.map(|limit| Instant::now() + limit),
            kills_at: None,
            peak: 0,
        };
        minder.records(|unit| {
            unit.active = String::from("active");
            unit.sub = String::from("running");
            unit.pid = main;
        })?;
        tells.write_all(b"started")?;
        Ok(Some(minder))
    }

    fn records(&mut self, change: impl FnOnce(&mut Unit)) -> Result<()> {
        let _held = locked()?;
        self.unit = read_loaded(&self.job.name)?;
        change(&mut self.unit);
        write(&self.job.name, &self.unit)
    }

    fn minds(mut self) -> Result<()> {
        let minded = self.minds_until_it_ends();
        while self.sends(&[c::SIGKILL])? {
            std::thread::sleep(BETWEEN_KILLS);
            self.reaps()?;
        }
        minded
    }

    fn minds_until_it_ends(&mut self) -> Result<()> {
        while self.goes_on()? {
            let now = Instant::now();
            let wait = [self.stops_at, self.kills_at]
                .into_iter()
                .flatten()
                .map(|at| at.saturating_duration_since(now))
                .fold(LOOKS_AGAIN_AFTER, Duration::min);
            c::wait_for_a_signal(&[c::SIGCHLD, c::SIGUSR1], wait);
        }
        Ok(())
    }

    fn goes_on(&mut self) -> Result<bool> {
        if !units().is_dir() || !lives(self.owner) {
            return Ok(false);
        }
        let ended = self.reaps()?;
        let processes = self.processes()?;
        self.peak = self.peak.max(memory_of(&processes));
        if let Some(ended) = ended {
            self.records_the_end(&ended)?;
        }
        if self.unit.active == "active" {
            return self.goes_on_active(&processes);
        }
        if self.main_ended && processes.is_empty() {
            self.unloads_or_fails()?;
            return Ok(false);
        }
        if has_come(self.kills_at) {
            self.gives_up_stopping()?;
        }
        Ok(true)
    }

    fn goes_on_active(&mut self, processes: &[i32]) -> Result<bool> {
        if has_come(self.stops_at) {
            self.stops_at = None;
            if !self.main_ended {
                self.begins_to_stop(Some("timeout"))?;
                return Ok(true);
            }
        }
        if self.main_ended && self.unit.result != "success" {
            self.begins_to_stop(None)?;
            return Ok(true);
        }
        let held = locked()?;
        self.unit = read_loaded(&self.job.name)?;
        if !self.unit.stop_asked {
            if self.main_ended && processes.is_empty() {
                self.unit.minder = None;
                write(&self.job.name, &self.unit)?;
                return Ok(false);
            }
            return Ok(true);
        }
        drop(held);
        self.begins_to_stop(None)?;
        Ok(true)
    }

    fn processes(&self) -> Result<Vec<i32>> {
        processes_below(std::process::id().cast_signed())
    }

    fn reaps(&mut self) -> Result<Option<MainEnded>> {
        let mut ended = None;
        while let Some(reaped) = c::reap_any_that_ended()? {
            if reaped.pid == self.main {
                self.peak = self.peak.max(reaped.max_resident);
                ended = Some(MainEnded {
                    status: reaped.status,
                    cpu_ns: reaped.cpu_ns,
                });
            }
        }
        Ok(ended)
    }

    fn records_the_end(&mut self, ended: &MainEnded) -> Result<()> {
        self.main_ended = true;
        let signal = ended.status & 0x7f;
        let (code, status, result) = if signal == 0 {
            let exited = (ended.status >> 8) & 0xff;
            let result = if exited == 0 { "success" } else { "exit-code" };
            (CLD_EXITED, exited, result)
        } else if ended.status & 0x80 != 0 {
            (CLD_DUMPED, signal, "core-dump")
        } else if [c::SIGHUP, c::SIGINT, c::SIGTERM, c::SIGPIPE].contains(&signal) {
            (CLD_KILLED, signal, "success")
        } else {
            (CLD_KILLED, signal, "signal")
        };
        let (peak, now) = (self.peak, SystemTime::now());
        self.records(|unit| {
            unit.pid = 0;
            unit.code = code;
            unit.status = status;
            if unit.result == "success" {
                unit.result = result.into();
            }
            unit.ended_at = shown_at(now);
            unit.memory_peak = peak.to_string();
            unit.cpu_ns = ended.cpu_ns.to_string();
            if unit.active == "active" {
                unit.sub = String::from("exited");
            }
        })
    }

    fn begins_to_stop(&mut self, result: Option<&str>) -> Result<()> {
        self.records(|unit| {
            unit.active = String::from("deactivating");
            unit.sub = String::from("stop-sigterm");
            if let Some(result) = result {
                unit.result = result.into();
            }
        })?;
        self.stops_at = None;
        self.kills_at = Some(Instant::now() + self.job.stop_timeout);
        self.sends(&[c::SIGTERM, c::SIGCONT])?;
        looks_again_at_once()
    }

    fn gives_up_stopping(&mut self) -> Result<()> {
        self.kills_at = None;
        self.records(|unit| {
            unit.sub = String::from("final-sigkill");
            if unit.result == "success" {
                unit.result = String::from("timeout");
            }
        })?;
        while self.sends(&[c::SIGKILL])? {
            std::thread::sleep(BETWEEN_KILLS);
            if let Some(ended) = self.reaps()? {
                self.records_the_end(&ended)?;
            }
        }
        looks_again_at_once()
    }

    fn sends(&self, signals: &[i32]) -> Result<bool> {
        let told = self.processes()?;
        for pid in &told {
            for signal in signals {
                if !c::kill(*pid, *signal)? {
                    break;
                }
            }
        }
        Ok(!told.is_empty())
    }

    fn unloads_or_fails(&mut self) -> Result<()> {
        if self.unit.result == "success" {
            let _held = locked()?;
            return unload(&self.job.name);
        }
        self.records(|unit| {
            unit.active = String::from("failed");
            unit.sub = String::from("failed");
            unit.minder = None;
        })
    }
}

fn has_come(moment: Option<Instant>) -> bool {
    moment.is_some_and(|moment| Instant::now() >= moment)
}

fn looks_again_at_once() -> Result<()> {
    c::kill(std::process::id().cast_signed(), c::SIGUSR1).map(|_| ())
}

fn shown_at(now: SystemTime) -> String {
    let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (days, second) = (since.as_secs() / 86_400, since.as_secs() % 86_400);
    let weekday = DAYS[(days % 7) as usize];
    let (year, month, day) = date_of(days);
    format!(
        "{weekday} {year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}.{:06} UTC",
        second / 3600,
        second / 60 % 60,
        second % 60,
        since.subsec_micros()
    )
}

fn date_of(mut days: u64) -> (u64, usize, u64) {
    let mut year = 1970;
    loop {
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let february = if leap { 29 } else { 28 };
        let months = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        for (before, length) in months.into_iter().enumerate() {
            if days < length {
                return (year, before + 1, days + 1);
            }
            days -= length;
        }
        year += 1;
    }
}
