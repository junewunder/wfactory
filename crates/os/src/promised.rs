use std::collections::BTreeMap;
use std::fmt::Display;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use jiff::Timestamp;
use serde::Serialize;

use crate::held::{EarlierPeak, HeldPeak, ReadStat, WithFiles, held_in, held_or_in_use};
use crate::line::{InLine, Place, Ticket, end_in, hear_in, join_at, join_in, line_beside};
use crate::reservation::{
    Reservation, Reserved, clear_in, reservations_beside, reserve_at, reserve_in,
};
use crate::{JobName, JobSpec, Memory, Unreachable};

pub const JOB_PREFIX: &str = "wf-";
pub const MEMORY_NEEDED_ENV: &str = "WF_MEMORY_NEEDED";
pub const SLOTS_ENV: &str = "WF_SLOTS";
pub const MEMORY_EARLIER_PEAK_ENV: &str = "WF_MEMORY_EARLIER_PEAK";
pub const MEMORY_EARLIER_CURVE_ENV: &str = "WF_MEMORY_EARLIER_CURVE";
pub const MEMORY_EARLIER_HELD_ENV: &str = "WF_MEMORY_EARLIER_HELD";
pub const LAUNCHED_AT_ENV: &str = "WF_LAUNCHED_AT";
pub const ADMITTED_IN_ENV: &str = "WF_ADMITTED_IN";
pub const PROMISE_ENV: &[&str] = &[
    MEMORY_NEEDED_ENV,
    MEMORY_EARLIER_PEAK_ENV,
    MEMORY_EARLIER_CURVE_ENV,
    MEMORY_EARLIER_HELD_ENV,
    LAUNCHED_AT_ENV,
    SLOTS_ENV,
    ADMITTED_IN_ENV,
];
pub const PROMISED_PROPERTIES: &str =
    "Id,ActiveState,SubState,ExecMainCode,Environment,ControlGroup,MemoryCurrent,MemoryPeak";
pub const ADMISSION_LOCK: &str = "wf/admission.lock";
pub const ADMISSION_WAIT: Duration = Duration::from_secs(60);
const NEVER_RAN: &str = "0";
const WITHOUT_FILES: &str = "1";
const ADMISSION_POLL: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Promised {
    pub name: JobName,
    pub started: bool,
    pub memory_needed: Option<u64>,
    pub slots: Vec<String>,
    pub held: Memory,
    pub held_unread: Option<String>,
    pub peak: Option<HeldPeak>,
    pub with_files: WithFiles,
    pub earlier_peak: Option<EarlierPeak>,
    pub earlier_curve: Option<Curve>,
    pub launched_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct Step {
    minute: u32,
    most: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Curve {
    steps: Vec<Step>,
}

impl Curve {
    pub fn of(minutes: impl IntoIterator<Item = (u32, u64)>) -> Option<Curve> {
        let mut most_in: BTreeMap<u32, u64> = BTreeMap::new();
        for (minute, most) in minutes {
            let kept = most_in.entry(minute).or_default();
            *kept = (*kept).max(most);
        }
        let most_in: Vec<(u32, u64)> = most_in.into_iter().collect();
        let last = most_in.last()?.0;
        let mut steps = vec![Step {
            minute: last.saturating_add(1),
            most: 0,
        }];
        let mut most_from_here = 0;
        for (index, (_, most)) in most_in.iter().enumerate().rev() {
            most_from_here = most_from_here.max(*most);
            let starts = index
                .checked_sub(1)
                .map_or(0, |before| most_in[before].0.saturating_add(1));
            match steps.last_mut() {
                Some(step) if step.most == most_from_here => step.minute = starts,
                _ => steps.push(Step {
                    minute: starts,
                    most: most_from_here,
                }),
            }
        }
        steps.reverse();
        Some(Curve { steps })
    }

    pub fn peak(&self) -> u64 {
        self.steps.first().map_or(0, |step| step.most)
    }

    pub fn most_from(&self, minute: u32) -> u64 {
        self.steps
            .iter()
            .take_while(|step| step.minute <= minute)
            .last()
            .map_or(0, |step| step.most)
    }

    pub fn parse(text: &str) -> Option<Curve> {
        let steps = text
            .split(',')
            .map(|step| {
                let (minute, most) = step.split_once(':')?;
                Some(Step {
                    minute: minute.parse().ok()?,
                    most: most.parse().ok()?,
                })
            })
            .collect::<Option<Vec<Step>>>()?;
        let starts_at_launch = steps.first().is_some_and(|step| step.minute == 0);
        let falls = steps
            .windows(2)
            .all(|pair| pair[0].minute < pair[1].minute && pair[0].most > pair[1].most);
        (starts_at_launch && falls).then_some(Curve { steps })
    }
}

impl Display for Curve {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let steps: Vec<String> = self
            .steps
            .iter()
            .map(|step| format!("{}:{}", step.minute, step.most))
            .collect();
        write!(f, "{}", steps.join(","))
    }
}

impl JobSpec {
    pub fn promises(&self) -> bool {
        self.memory_needed.is_some() || !self.slots.is_empty() || self.tells_when_launched()
    }

    pub fn tells_when_launched(&self) -> bool {
        self.memory_needed.is_some() || !self.until_stopped
    }

    pub fn promise_env(&self) -> Vec<(String, String)> {
        let mut env = Vec::new();
        if let Some(bytes) = self.memory_needed {
            env.push((MEMORY_NEEDED_ENV.to_owned(), bytes.to_string()));
            if let Some(peak) = self.memory_earlier_peak {
                env.push((MEMORY_EARLIER_PEAK_ENV.to_owned(), peak.bytes.to_string()));
                if !peak.counts_files {
                    env.push((MEMORY_EARLIER_HELD_ENV.to_owned(), WITHOUT_FILES.to_owned()));
                }
            }
            if let Some(curve) = &self.memory_earlier_curve {
                env.push((MEMORY_EARLIER_CURVE_ENV.to_owned(), curve.to_string()));
            }
        }
        if self.tells_when_launched() {
            env.push((
                LAUNCHED_AT_ENV.to_owned(),
                self.launched_at.as_millisecond().to_string(),
            ));
        }
        if !self.slots.is_empty() {
            env.push((SLOTS_ENV.to_owned(), self.slots.join(",")));
        }
        env
    }
}

pub fn parse_promised(
    text: &str,
    admitted_in: Option<&str>,
    stat_of: ReadStat<'_>,
) -> Vec<Promised> {
    text.split("\n\n")
        .filter_map(|block| {
            let props: Vec<(&str, &str)> = block
                .lines()
                .filter_map(|line| line.split_once('='))
                .collect();
            let get = |key: &str| {
                props
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| *value)
            };
            let name = get("Id")?.strip_suffix(".service")?;
            let name = JobName::new(name).ok()?;
            let env = environment(get("Environment").unwrap_or(""));
            if env_entry(&env, ADMITTED_IN_ENV) != admitted_in {
                return None;
            }
            let active = get("ActiveState")?;
            if active == "inactive" && get("ExecMainCode") == Some(NEVER_RAN) {
                return Promised::not_started(name, &env);
            }
            if !holds_its_promise(active, get("SubState").unwrap_or("")) {
                return None;
            }
            let peak = get("MemoryPeak")
                .and_then(|text| text.parse::<u64>().ok())
                .filter(|bytes| *bytes != u64::MAX);
            let in_use = match get("MemoryCurrent").and_then(|text| text.parse::<u64>().ok()) {
                Some(bytes) if bytes != u64::MAX => Memory::Known { bytes },
                _ => Memory::Unknown {
                    why: format!(
                        "systemctl show gave MemoryCurrent={}",
                        get("MemoryCurrent").unwrap_or("nothing")
                    ),
                },
            };
            let held = held_in(get("ControlGroup"), stat_of);
            Promised::started(name, &env, WithFiles { in_use, peak }, held)
        })
        .collect()
}

impl Promised {
    pub(crate) fn not_started(name: JobName, env: &[String]) -> Option<Promised> {
        let with_files = WithFiles {
            in_use: Memory::Known { bytes: 0 },
            peak: None,
        };
        let started = Promised::started(name, env, with_files, Ok(0))?;
        Some(Promised {
            started: false,
            ..started
        })
    }

    fn started(
        name: JobName,
        env: &[String],
        with_files: WithFiles,
        held: Result<u64, String>,
    ) -> Option<Promised> {
        let entry = |key: &str| env_entry(env, key);
        let memory_needed = entry(MEMORY_NEEDED_ENV).and_then(|text| text.parse().ok());
        let slots: Vec<String> = entry(SLOTS_ENV)
            .map(|text| {
                text.split(',')
                    .filter(|slot| !slot.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let launched_at = entry(LAUNCHED_AT_ENV)
            .and_then(|text| text.parse().ok())
            .and_then(|ms| Timestamp::from_millisecond(ms).ok());
        if memory_needed.is_none() && slots.is_empty() && launched_at.is_none() {
            return None;
        }
        let (held, held_unread) = held_or_in_use(held, &with_files.in_use);
        Some(Promised {
            name,
            started: true,
            memory_needed,
            slots,
            held,
            held_unread,
            peak: None,
            with_files,
            earlier_peak: entry(MEMORY_EARLIER_PEAK_ENV)
                .and_then(|text| text.parse().ok())
                .map(|bytes| EarlierPeak {
                    bytes,
                    counts_files: entry(MEMORY_EARLIER_HELD_ENV) != Some(WITHOUT_FILES),
                }),
            earlier_curve: entry(MEMORY_EARLIER_CURVE_ENV).and_then(Curve::parse),
            launched_at,
        })
    }
}

fn env_entry<'a>(env: &'a [String], key: &str) -> Option<&'a str> {
    env.iter()
        .find_map(|word| word.strip_prefix(key)?.strip_prefix('='))
}

fn holds_its_promise(active: &str, sub: &str) -> bool {
    match active {
        "activating" | "deactivating" | "reloading" | "refreshing" => true,
        "active" => sub != "exited",
        _ => false,
    }
}

fn environment(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => word.extend(chars.next()),
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

#[derive(Debug)]
pub struct Admission {
    held: Held,
}

#[derive(Debug)]
enum Held {
    File {
        reservations: PathBuf,
        line: PathBuf,
        _lock: File,
    },
    Gate(Arc<Gate>),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotAdmitted {
    #[error("{why}")]
    LockBusy { why: String },
    #[error(transparent)]
    Unreachable(#[from] Unreachable),
}

#[derive(Debug, Default)]
pub struct Gate {
    taken: Mutex<bool>,
    freed: Condvar,
    reserved: Mutex<BTreeMap<JobName, Reserved>>,
    line: Mutex<BTreeMap<JobName, Ticket>>,
}

impl Gate {
    pub(crate) fn reserved(&self) -> MutexGuard<'_, BTreeMap<JobName, Reserved>> {
        self.reserved.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn line(&self) -> MutexGuard<'_, BTreeMap<JobName, Ticket>> {
        self.line.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn everyone_reserved(&self) -> Vec<Reserved> {
        self.reserved().values().cloned().collect()
    }

    pub fn everyone_in_line(&self) -> Vec<InLine> {
        self.line()
            .values()
            .map(|ticket| InLine {
                ticket: ticket.clone(),
                process_gone: false,
            })
            .collect()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Held::Gate(gate) = self {
            *gate.taken.lock().unwrap_or_else(PoisonError::into_inner) = false;
            gate.freed.notify_one();
        }
    }
}

impl Admission {
    pub fn reserve(&self, spec: &JobSpec) -> Result<Reservation, Unreachable> {
        match &self.held {
            Held::File { reservations, .. } => reserve_in(reservations, spec),
            Held::Gate(gate) => reserve_at(gate, spec),
        }
    }

    pub fn clear(&self, name: &JobName) -> Result<(), Unreachable> {
        match &self.held {
            Held::File { reservations, .. } => clear_in(reservations, name),
            Held::Gate(gate) => {
                gate.reserved().remove(name);
                Ok(())
            }
        }
    }

    pub fn join_line(&self, ticket: &Ticket) -> Result<Place, Unreachable> {
        match &self.held {
            Held::File { line, .. } => join_in(line, ticket),
            Held::Gate(gate) => Ok(join_at(gate, ticket)),
        }
    }

    pub fn hear_place(&self, place: &mut Place, ticket: &Ticket) -> Result<(), Unreachable> {
        match &self.held {
            Held::File { line, .. } => hear_in(line, place, ticket),
            Held::Gate(gate) => {
                gate.line().insert(ticket.wait.clone(), ticket.clone());
                Ok(())
            }
        }
    }

    pub fn end_place(&self, wait: &JobName) -> Result<(), Unreachable> {
        match &self.held {
            Held::File { line, .. } => end_in(line, wait),
            Held::Gate(gate) => {
                gate.line().remove(wait);
                Ok(())
            }
        }
    }

    pub fn through(gate: &Arc<Gate>, wait: Duration) -> Result<Admission, NotAdmitted> {
        let taken = gate.taken.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut taken, waited) = gate
            .freed
            .wait_timeout_while(taken, wait, |taken| *taken)
            .unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() && *taken {
            return Err(NotAdmitted::LockBusy {
                why: format!("another admission held the gate for {wait:?}"),
            });
        }
        *taken = true;
        Ok(Admission {
            held: Held::Gate(gate.clone()),
        })
    }

    pub fn take(path: &Path, wait: Duration) -> Result<Admission, NotAdmitted> {
        let shown = path.display();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|error| Unreachable {
                runner: crate::A_JOB_RUNNER,
                why: format!("cannot create {}: {error}", dir.display()),
            })?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .map_err(|error| Unreachable {
                runner: crate::A_JOB_RUNNER,
                why: format!("cannot open the admission lock {shown}: {error}"),
            })?;
        let mut tries_left = wait.as_millis() / ADMISSION_POLL.as_millis();
        loop {
            match file.try_lock() {
                Ok(()) => {
                    return Ok(Admission {
                        held: Held::File {
                            reservations: reservations_beside(path),
                            line: line_beside(path),
                            _lock: file,
                        },
                    });
                }
                Err(TryLockError::WouldBlock) if tries_left > 0 => {
                    tries_left -= 1;
                    std::thread::sleep(ADMISSION_POLL);
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(NotAdmitted::LockBusy {
                        why: format!(
                            "another admission held {shown} for {wait:?}; the process holding it may be stopped"
                        ),
                    });
                }
                Err(TryLockError::Error(error)) => {
                    return Err(Unreachable {
                        runner: crate::A_JOB_RUNNER,
                        why: format!("cannot lock {shown}: {error}"),
                    }
                    .into());
                }
            }
        }
    }
}

pub fn runtime_dir() -> PathBuf {
    use std::os::unix::fs::MetadataExt;
    let from_env = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute());
    let uid = std::fs::metadata("/proc/self").map(|own| own.uid());
    from_env
        .or_else(|| {
            uid.as_ref()
                .ok()
                .map(|uid| PathBuf::from(format!("/run/user/{uid}")))
                .filter(|dir| dir.is_dir())
        })
        .unwrap_or_else(|| {
            let who = uid.map_or_else(|_| String::from("unknown"), |uid| uid.to_string());
            std::env::temp_dir().join(format!("wf-{who}"))
        })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Admission, Curve, NotAdmitted, Promised, environment};
    use crate::{EarlierPeak, JobName, Memory, WithFiles};

    fn parse_promised(text: &str, admitted_in: Option<&str>) -> Vec<Promised> {
        super::parse_promised(text, admitted_in, &|group| match group {
            "/app.slice/wf-0a1b2c3d-1.service" => Ok(String::from(
                "anon 21000\nfile 200000\nkernel 184\nsock 0\nshmem 0\ninactive_file 199000\nactive_file 1000\nslab_reclaimable 0\n",
            )),
            other => Err(format!("cannot read {other}")),
        })
    }

    const SHOWN: &str = "Id=wf-0a1b2c3d-1.service
ActiveState=active
SubState=running
ControlGroup=/app.slice/wf-0a1b2c3d-1.service
MemoryCurrent=221184
MemoryPeak=524288
Environment=WF_MEMORY_NEEDED=123 WF_MEMORY_EARLIER_PEAK=77 WF_MEMORY_EARLIER_HELD=1 WF_MEMORY_EARLIER_CURVE=0:77,3:20,9:0 WF_LAUNCHED_AT=1800000000000 \"K=v w\" WF_SLOTS=heavy,gpu

Id=wf-0a1b2c3d-2.service
ActiveState=active
SubState=exited
MemoryCurrent=[not set]
Environment=WF_SLOTS=heavy

Id=wf-0a1b2c3d-3.service
ActiveState=activating
SubState=start
MemoryCurrent=[not set]
MemoryPeak=[not set]
Environment=\"PATH=/usr/bin\" WF_SLOTS=heavy

Id=wf-0a1b2c3d-4.service
ActiveState=active
SubState=running
MemoryCurrent=1
Environment=PATH=/usr/bin

Id=wf-0a1b2c3d-5.service
ActiveState=failed
SubState=failed
MemoryCurrent=[not set]
ExecMainCode=1
Environment=WF_MEMORY_NEEDED=9

Id=wf-0a1b2c3d-6.service
ActiveState=inactive
SubState=dead
ExecMainCode=0
MemoryCurrent=[not set]
MemoryPeak=[not set]
Environment=WF_MEMORY_NEEDED=9 WF_MEMORY_EARLIER_PEAK=7

Id=wf-0a1b2c3d-7.service
ActiveState=inactive
SubState=dead
ExecMainCode=1
MemoryCurrent=[not set]
Environment=WF_MEMORY_NEEDED=9

Id=wf-0a1b2c3d-8.service
ActiveState=active
SubState=running
ControlGroup=/app.slice/wf-0a1b2c3d-1.service
MemoryCurrent=4096
MemoryPeak=8192
Environment=PATH=/usr/bin WF_LAUNCHED_AT=1800000000000
";

    #[test]
    fn a_live_or_queued_unit_that_carries_a_need_slots_or_its_launch_is_a_promise_with_its_peak_earlier_peak_and_launch_time_and_an_ended_one_is_not()
     {
        let promised = parse_promised(SHOWN, None);
        assert_eq!(
            promised,
            vec![
                Promised {
                    name: JobName::new("wf-0a1b2c3d-1").unwrap(),
                    started: true,
                    memory_needed: Some(123),
                    slots: vec![String::from("heavy"), String::from("gpu")],
                    held: Memory::Known { bytes: 21_184 },
                    held_unread: None,
                    peak: None,
                    with_files: WithFiles {
                        in_use: Memory::Known { bytes: 221_184 },
                        peak: Some(524_288),
                    },
                    earlier_peak: Some(EarlierPeak {
                        bytes: 77,
                        counts_files: false
                    }),
                    earlier_curve: Curve::parse("0:77,3:20,9:0"),
                    launched_at: Some(jiff::Timestamp::from_second(1_800_000_000).unwrap()),
                },
                Promised {
                    name: JobName::new("wf-0a1b2c3d-3").unwrap(),
                    started: true,
                    memory_needed: None,
                    slots: vec![String::from("heavy")],
                    held: Memory::Unknown {
                        why: String::from("systemctl show gave MemoryCurrent=[not set]")
                    },
                    held_unread: None,
                    peak: None,
                    with_files: WithFiles {
                        in_use: Memory::Unknown {
                            why: String::from("systemctl show gave MemoryCurrent=[not set]")
                        },
                        peak: None,
                    },
                    earlier_peak: None,
                    earlier_curve: None,
                    launched_at: None,
                },
                Promised {
                    name: JobName::new("wf-0a1b2c3d-6").unwrap(),
                    started: false,
                    memory_needed: Some(9),
                    slots: Vec::new(),
                    held: Memory::Known { bytes: 0 },
                    held_unread: None,
                    peak: None,
                    with_files: WithFiles {
                        in_use: Memory::Known { bytes: 0 },
                        peak: None,
                    },
                    earlier_peak: Some(EarlierPeak {
                        bytes: 7,
                        counts_files: true
                    }),
                    earlier_curve: None,
                    launched_at: None,
                },
                Promised {
                    name: JobName::new("wf-0a1b2c3d-8").unwrap(),
                    started: true,
                    memory_needed: None,
                    slots: Vec::new(),
                    held: Memory::Known { bytes: 21_184 },
                    held_unread: None,
                    peak: None,
                    with_files: WithFiles {
                        in_use: Memory::Known { bytes: 4096 },
                        peak: Some(8192),
                    },
                    earlier_peak: None,
                    earlier_curve: None,
                    launched_at: Some(jiff::Timestamp::from_second(1_800_000_000).unwrap()),
                },
            ]
        );
        assert!(parse_promised("", None).is_empty());
    }

    #[test]
    fn a_job_whose_control_group_cannot_be_read_holds_all_it_uses_and_says_why() {
        let gone = SHOWN.replace("app.slice/wf-0a1b2c3d-1", "gone");
        let first = parse_promised(&gone, None).remove(0);
        assert_eq!(first.held, Memory::Known { bytes: 221_184 });
        assert_eq!(first.held, first.with_files.in_use);
        assert_eq!(
            first.held_unread.as_deref(),
            Some("cannot read /gone.service")
        );
    }

    #[test]
    fn a_job_counts_only_where_it_was_admitted_whatever_world_its_own_value_names() {
        let shown = |id: u8, environment: &str| {
            format!(
                "Id=wf-0a1b2c3d-{id}.service\nActiveState=active\nSubState=running\nEnvironment=WF_SLOTS=heavy {environment}\n\n"
            )
        };
        let machine = [
            shown(1, "WF_ADMISSION_DIR=/tmp/one"),
            shown(2, "WF_ADMITTED_IN=/tmp/one"),
            shown(3, "\"WF_ADMITTED_IN=/tmp/the other\""),
        ]
        .concat();
        let counted = |admitted_in: Option<&str>| -> Vec<String> {
            parse_promised(&machine, admitted_in)
                .into_iter()
                .map(|promised| promised.name.to_string())
                .collect()
        };
        assert_eq!(counted(None), ["wf-0a1b2c3d-1"]);
        assert_eq!(counted(Some("/tmp/one")), ["wf-0a1b2c3d-2"]);
        assert_eq!(counted(Some("/tmp/the other")), ["wf-0a1b2c3d-3"]);
    }

    #[test]
    fn a_curve_holds_from_each_minute_the_most_any_earlier_run_used_from_that_minute_on() {
        let curve = Curve::of([
            (0, 2745),
            (1, 2752),
            (2, 1786),
            (3, 232),
            (3, 151),
            (20, 99),
            (1, 438),
        ])
        .unwrap();
        assert_eq!(curve.to_string(), "0:2752,2:1786,3:232,4:99,21:0");
        assert_eq!(curve.peak(), 2752);
        let most: Vec<u64> = [0, 1, 2, 3, 4, 20, 21, 99]
            .into_iter()
            .map(|minute| curve.most_from(minute))
            .collect();
        assert_eq!(most, [2752, 2752, 1786, 232, 99, 99, 0, 0]);
        assert_eq!(Curve::parse(&curve.to_string()), Some(curve));
        assert_eq!(Curve::of([]), None);
        for bad in ["", "1:5", "0:5,0:4", "0:5,2:6", "0:x", "0:5;2:4"] {
            assert_eq!(Curve::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn an_entry_inside_another_quoted_value_is_not_read_as_a_promise() {
        assert_eq!(
            environment(r#"A=1 "B=x WF_SLOTS=heavy" C=a\ b"#),
            ["A=1", "B=x WF_SLOTS=heavy", "C=a b"]
        );
        let shown = "Id=wf-1.service\nActiveState=active\nSubState=running\nEnvironment=\"B=x WF_SLOTS=heavy\"\n";
        assert!(parse_promised(shown, None).is_empty());
    }

    #[test]
    fn a_second_admission_waits_for_the_first_and_gives_up_after_its_wait() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wf").join("admission.lock");
        let first = Admission::take(&path, Duration::from_secs(1)).unwrap();
        let refused = Admission::take(&path, Duration::from_millis(100)).unwrap_err();
        assert!(
            matches!(&refused, NotAdmitted::LockBusy { why } if why.contains("another admission held")),
            "{refused:?}"
        );
        drop(first);
        Admission::take(&path, Duration::from_millis(100)).unwrap();
    }
}
