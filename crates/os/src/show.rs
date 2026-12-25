use std::collections::BTreeMap;

use crate::held::{ReadStat, held_in, held_or_in_use};
use crate::{End, How, InUse, Memory, Observed};

pub(crate) const IN_USE_PROPERTY: &str = "MemoryCurrent";
pub(crate) const CONTROL_GROUP_PROPERTY: &str = "ControlGroup";

pub const CPU_PROPERTY: &str = "CPUUsageNSec";

pub const IN_USE_PROPERTIES: &str = "MemoryCurrent,ControlGroup";

pub const SHOWN_PROPERTIES: &str = "LoadState,ActiveState,SubState,Result,ExecMainStatus,ExecMainCode,MainPID,MemoryCurrent,ControlGroup,MemoryPeak,CPUUsageNSec,ExecMainExitTimestamp";

pub const STOP_TIMEOUT_PROPERTY: &str = "TimeoutStopUSec";

pub const TIMED_OUT_RESULT: &str = "timeout";

const CLD_EXITED: i64 = 1;
const CLD_KILLED: i64 = 2;
const CLD_DUMPED: i64 = 3;

pub(crate) struct Props<'text>(BTreeMap<&'text str, &'text str>);

impl<'text> Props<'text> {
    pub(crate) fn parse(text: &'text str) -> Props<'text> {
        Props(
            text.lines()
                .filter_map(|line| line.split_once('='))
                .collect(),
        )
    }

    pub(crate) fn text(&self, key: &str) -> Result<&'text str, String> {
        self.0
            .get(key)
            .copied()
            .ok_or_else(|| format!("systemctl show gave no {key}"))
    }

    fn number(&self, key: &str) -> Result<i64, String> {
        let text = self.text(key)?;
        text.parse()
            .map_err(|_| format!("systemctl show gave {key}={text}, which is not a number"))
    }

    fn quantity(&self, key: &str) -> Option<u64> {
        self.0
            .get(key)
            .and_then(|text| text.parse::<u64>().ok())
            .filter(|value| *value != u64::MAX)
    }

    fn held(&self, stat_of: ReadStat<'_>) -> Result<u64, String> {
        held_in(self.0.get(CONTROL_GROUP_PROPERTY).copied(), stat_of)
    }

    pub(crate) fn count(&self, key: &str) -> Option<u32> {
        self.0.get(key)?.parse().ok()
    }

    pub(crate) fn span(&self, key: &str) -> Option<std::time::Duration> {
        parse_span(self.0.get(key)?)
    }

    pub(crate) fn timestamp(&self, key: &str) -> Option<jiff::Timestamp> {
        let text = self.0.get(key)?;
        match text.strip_prefix('@') {
            Some(unix) => unix_timestamp(unix),
            None => utc_timestamp(text),
        }
    }
}

fn unix_timestamp(text: &str) -> Option<jiff::Timestamp> {
    let (seconds, fraction) = match text.split_once('.') {
        Some((seconds, fraction)) => (seconds, Some(fraction)),
        None => (text, None),
    };
    let seconds: i64 = seconds.parse().ok()?;
    let nanos = match fraction {
        None => 0,
        Some(digits) => {
            let padded = format!("{digits:0<9}");
            padded.get(..9)?.parse::<i32>().ok()?
        }
    };
    jiff::Timestamp::new(seconds, nanos).ok()
}

fn utc_timestamp(text: &str) -> Option<jiff::Timestamp> {
    match text.split_whitespace().collect::<Vec<_>>()[..] {
        [_weekday, date, time, "UTC"] => format!("{date}T{time}Z").parse().ok(),
        _ => None,
    }
}

pub fn parse_held(text: &str, stat_of: ReadStat<'_>) -> Memory {
    let props = Props::parse(text);
    let in_use = match props.quantity(IN_USE_PROPERTY) {
        Some(bytes) => Memory::Known { bytes },
        None => Memory::Unknown {
            why: format!(
                "systemctl show gave {IN_USE_PROPERTY}={}, which is not a number of bytes",
                props.0.get(IN_USE_PROPERTY).copied().unwrap_or("nothing")
            ),
        },
    };
    held_or_in_use(props.held(stat_of), &in_use).0
}

pub fn parse_cpu_used(text: &str) -> Option<std::time::Duration> {
    Props::parse(text)
        .quantity(CPU_PROPERTY)
        .map(std::time::Duration::from_nanos)
}

pub fn parse_stop_timeout(text: &str) -> Option<std::time::Duration> {
    Props::parse(text).span(STOP_TIMEOUT_PROPERTY)
}

fn parse_span(span: &str) -> Option<std::time::Duration> {
    let mut total = std::time::Duration::ZERO;
    let mut any = false;
    for word in span.split_whitespace() {
        let split = word.find(|c: char| c.is_ascii_alphabetic())?;
        let (number, unit) = word.split_at(split);
        let micros_per: f64 = match unit {
            "us" => 1.0,
            "ms" => 1e3,
            "s" => 1e6,
            "min" => 60e6,
            "h" => 3_600e6,
            "d" => 86_400e6,
            "w" => 604_800e6,
            "M" => 2_629_800e6,
            "y" => 31_557_600e6,
            _ => return None,
        };
        let number: f64 = number.parse().ok()?;
        total = total
            .checked_add(std::time::Duration::try_from_secs_f64(number * micros_per / 1e6).ok()?)?;
        any = true;
    }
    any.then_some(total)
}

pub fn parse_show(text: &str, stat_of: ReadStat<'_>) -> Observed {
    match observed(&Props::parse(text), stat_of) {
        Ok(observed) => observed,
        Err(why) => Observed::Unknown { why },
    }
}

fn observed(props: &Props<'_>, stat_of: ReadStat<'_>) -> Result<Observed, String> {
    match props.text("LoadState")? {
        "not-found" => return Ok(Observed::Absent),
        "loaded" => {}
        other => return Err(format!("the unit's load state is {other}")),
    }
    let pid = props.number("MainPID")?;
    let running = || match u32::try_from(pid) {
        Ok(pid) if pid > 0 => Some(Observed::Running {
            pid,
            memory_in_use: props.quantity(IN_USE_PROPERTY).map(|with_files| InUse {
                with_files,
                held: props.held(stat_of).ok(),
            }),
        }),
        _ => None,
    };
    let active = props.text("ActiveState")?;
    let sub = props.text("SubState")?;
    match active {
        "activating" => Ok(Observed::Starting),
        "deactivating" => Ok(running().unwrap_or(Observed::Starting)),
        "active" | "reloading" if sub == "exited" => ended(props),
        "active" | "reloading" => {
            running().ok_or_else(|| format!("the unit is {active}/{sub} with no main process"))
        }
        "failed" => ended(props),
        "inactive" if props.number("ExecMainCode")? != 0 => ended(props),
        "inactive" => Ok(Observed::NotStarted),
        other => Err(format!("the unit is {other}/{sub} with no exit recorded")),
    }
}

fn ended(props: &Props<'_>) -> Result<Observed, String> {
    let result = props.text("Result")?;
    let code = props.number("ExecMainCode")?;
    let status = props.number("ExecMainStatus")?;
    let status = i32::try_from(status)
        .map_err(|_| format!("systemctl show gave ExecMainStatus={status}, out of range"))?;
    let how = match (result, code) {
        ("oom-kill", _) => How::OutOfMemory,
        (_, CLD_EXITED) => How::Exited { code: status },
        (_, CLD_KILLED | CLD_DUMPED) => How::Signaled { signal: status },
        (result, code) => {
            return Err(format!(
                "the unit ended with result {result} and exit code kind {code}, which says neither an exit nor a signal"
            ));
        }
    };
    Ok(Observed::Ended(End {
        how,
        ended_at: props.timestamp("ExecMainExitTimestamp"),
        memory_peak: props.quantity("MemoryPeak"),
        cpu_ns: props.quantity(CPU_PROPERTY),
        timed_out: result == TIMED_OUT_RESULT,
        asleep: None,
    }))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{parse_held, parse_stop_timeout};
    use crate::{End, How, InUse, Memory, Observed};

    const HOLDS_9: &str = "anon 5\nfile 104\nkernel 3\nsock 1\nshmem 2\ninactive_file 90\nactive_file 12\nslab_reclaimable 2\n";

    fn parse_show(text: &str) -> Observed {
        super::parse_show(text, &|group| match group {
            "/app.slice/wf-1.service" => Ok(String::from(HOLDS_9)),
            other => Err(format!("asked for {other}")),
        })
    }

    const NOT_FOUND: &str = "LoadState=not-found
ActiveState=inactive
SubState=dead
MainPID=0
Result=success
ExecMainExitTimestamp=
ExecMainCode=0
ExecMainStatus=0
MemoryPeak=[not set]
CPUUsageNSec=[not set]
";

    const ACTIVATING: &str = "LoadState=loaded
ActiveState=activating
SubState=start
MainPID=0
Result=success
ExecMainExitTimestamp=
ExecMainCode=0
ExecMainStatus=0
MemoryPeak=[not set]
CPUUsageNSec=[not set]
";

    const QUEUED: &str = "LoadState=loaded
ActiveState=inactive
SubState=dead
MainPID=0
Result=success
ExecMainExitTimestamp=
ExecMainCode=0
ExecMainStatus=0
MemoryPeak=[not set]
CPUUsageNSec=[not set]
";

    const RUNNING: &str = "LoadState=loaded
ActiveState=active
SubState=running
MainPID=3902106
Result=success
ExecMainExitTimestamp=
ExecMainCode=0
ExecMainStatus=0
MemoryCurrent=786432
ControlGroup=/app.slice/wf-1.service
MemoryPeak=1048576
CPUUsageNSec=2800000
";

    const EXITED_0_KEPT: &str = "LoadState=loaded
ActiveState=active
SubState=exited
MainPID=0
Result=success
ExecMainExitTimestamp=Tue 2026-12-08 02:32:27.503038 UTC
ExecMainCode=1
ExecMainStatus=0
MemoryPeak=1835008
CPUUsageNSec=4072000
";

    const EXIT_3: &str = "LoadState=loaded
ActiveState=failed
SubState=failed
MainPID=0
Result=exit-code
ExecMainExitTimestamp=@1796696306
ExecMainCode=1
ExecMainStatus=3
MemoryPeak=2097152
CPUUsageNSec=5135000
";

    const KILLED_9: &str = "LoadState=loaded
ActiveState=failed
SubState=failed
MainPID=0
Result=signal
ExecMainExitTimestamp=@1796696307
ExecMainCode=2
ExecMainStatus=9
MemoryPeak=1835008
CPUUsageNSec=4503000
";

    const OOM_KILL: &str = "LoadState=loaded
ActiveState=failed
SubState=failed
MainPID=0
Result=oom-kill
ExecMainExitTimestamp=@1796696400
ExecMainCode=2
ExecMainStatus=9
MemoryPeak=67108864
CPUUsageNSec=91000000
";

    const DEACTIVATING: &str = "LoadState=loaded
ActiveState=deactivating
SubState=stop-sigterm
MainPID=3902164
Result=success
ExecMainExitTimestamp=
ExecMainCode=0
ExecMainStatus=0
MemoryPeak=1826816
CPUUsageNSec=10895000
";

    const STOP_TIMED_OUT: &str = "LoadState=loaded
ActiveState=failed
SubState=failed
MainPID=0
Result=timeout
ExecMainExitTimestamp=@1796696322
ExecMainCode=3
ExecMainStatus=6
MemoryPeak=3215360
CPUUsageNSec=31046000
";

    fn at(second: i64) -> Option<jiff::Timestamp> {
        Some(jiff::Timestamp::from_second(second).unwrap())
    }

    #[test]
    fn not_found_is_absent() {
        assert_eq!(parse_show(NOT_FOUND), Observed::Absent);
    }

    #[test]
    fn activating_is_starting() {
        assert_eq!(parse_show(ACTIVATING), Observed::Starting);
    }

    #[test]
    fn loaded_and_inactive_with_no_exit_is_not_started_yet_never_unknown() {
        assert_eq!(parse_show(QUEUED), Observed::NotStarted);
    }

    #[test]
    fn running_has_its_pid_the_memory_it_uses_now_and_what_of_that_it_holds() {
        let running = |held: Option<u64>| Observed::Running {
            pid: 3_902_106,
            memory_in_use: Some(InUse {
                with_files: 786_432,
                held,
            }),
        };
        assert_eq!(parse_show(RUNNING), running(Some(9)));
        for unread in ["ControlGroup=", "ControlGroup=/gone", "X=1"] {
            let shown = RUNNING.replace("ControlGroup=/app.slice/wf-1.service", unread);
            assert_eq!(parse_show(&shown), running(None), "{unread}");
        }
    }

    #[test]
    fn a_kept_success_is_exited_0_with_its_end_time_and_usage() {
        assert_eq!(
            parse_show(EXITED_0_KEPT),
            Observed::Ended(End {
                how: How::Exited { code: 0 },
                ended_at: Some(jiff::Timestamp::new(1_796_697_147, 503_038_000).unwrap()),
                memory_peak: Some(1_835_008),
                cpu_ns: Some(4_072_000),
                timed_out: false,
                asleep: None,
            })
        );
    }

    #[test]
    fn a_failed_exit_carries_its_code() {
        let Observed::Ended(end) = parse_show(EXIT_3) else {
            panic!("not ended");
        };
        assert_eq!(end.how, How::Exited { code: 3 });
        assert_eq!(end.ended_at, at(1_796_696_306));
    }

    #[test]
    fn a_kill_carries_its_signal() {
        let Observed::Ended(end) = parse_show(KILLED_9) else {
            panic!("not ended");
        };
        assert_eq!(end.how, How::Signaled { signal: 9 });
    }

    #[test]
    fn an_oom_kill_is_out_of_memory() {
        let Observed::Ended(end) = parse_show(OOM_KILL) else {
            panic!("not ended");
        };
        assert_eq!(end.how, How::OutOfMemory);
        assert_eq!(end.memory_peak, Some(67_108_864));
    }

    #[test]
    fn deactivating_is_still_running() {
        assert_eq!(
            parse_show(DEACTIVATING),
            Observed::Running {
                pid: 3_902_164,
                memory_in_use: None
            }
        );
    }

    #[test]
    fn a_stop_that_timed_out_is_the_abort_signal_it_dumped_core_on() {
        let Observed::Ended(end) = parse_show(STOP_TIMED_OUT) else {
            panic!("not ended");
        };
        assert_eq!(end.how, How::Signaled { signal: 6 });
        assert!(
            end.timed_out,
            "systemd says timeout for a stop or a runtime limit alike"
        );
    }

    #[test]
    fn a_stop_timeout_reads_in_systemds_own_spelling_and_infinity_is_none() {
        let read = |shown: &str| parse_stop_timeout(&format!("TimeoutStopUSec={shown}\n"));
        assert_eq!(read("45s"), Some(Duration::from_secs(45)));
        assert_eq!(read("1min 30.500000s"), Some(Duration::from_millis(90_500)));
        assert_eq!(read("1500ms"), Some(Duration::from_millis(1_500)));
        assert_eq!(read("infinity"), None);
        assert_eq!(read(""), None);
        assert_eq!(parse_stop_timeout("LoadState=loaded\n"), None);
    }

    #[test]
    fn garbage_is_unknown_never_absent() {
        for garbage in [
            "",
            "hello world",
            "LoadState=loaded\nActiveState=active\n",
            "LoadState=masked\nActiveState=inactive\nSubState=dead\nMainPID=0\n",
            "LoadState=loaded\nActiveState=active\nSubState=running\nMainPID=x\n",
            "LoadState=loaded\nActiveState=inactive\nSubState=dead\nMainPID=0\n",
        ] {
            assert!(
                matches!(parse_show(garbage), Observed::Unknown { .. }),
                "{garbage:?}: {:?}",
                parse_show(garbage)
            );
        }
    }

    #[test]
    fn not_set_and_infinity_are_none() {
        let text = EXITED_0_KEPT
            .replace("MemoryPeak=1835008", "MemoryPeak=infinity")
            .replace("CPUUsageNSec=4072000", "CPUUsageNSec=[not set]")
            .replace(
                "ExecMainExitTimestamp=Tue 2026-12-08 02:32:27.503038 UTC",
                "ExecMainExitTimestamp=",
            );
        let Observed::Ended(end) = parse_show(&text) else {
            panic!("not ended");
        };
        assert_eq!(
            (end.ended_at, end.memory_peak, end.cpu_ns),
            (None, None, None)
        );
    }

    #[test]
    fn what_a_job_holds_is_read_from_its_control_group_or_else_is_all_it_uses_and_not_set_is_unknown()
     {
        let reads = |text: &str| parse_held(text, &|_| Ok(String::from(HOLDS_9)));
        assert_eq!(
            reads("MemoryCurrent=8941568\nControlGroup=/a\n"),
            Memory::Known { bytes: 9 }
        );
        assert_eq!(
            reads("MemoryCurrent=8941568\n"),
            Memory::Known { bytes: 8_941_568 }
        );
        for text in [
            "MemoryCurrent=[not set]\n",
            "MemoryCurrent=infinity\n",
            "",
            "x=1\n",
        ] {
            assert!(matches!(reads(text), Memory::Unknown { .. }), "{text:?}");
        }
    }

    #[test]
    fn a_fractional_timestamp_keeps_its_fraction() {
        let text = EXIT_3.replace("@1796696306", "@1796696306.25");
        let Observed::Ended(end) = parse_show(&text) else {
            panic!("not ended");
        };
        assert_eq!(
            end.ended_at,
            Some(jiff::Timestamp::new(1_796_696_306, 250_000_000).unwrap())
        );
    }
}
