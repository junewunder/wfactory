use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "cores", rename_all = "snake_case")]
pub enum Cores {
    Known { count: usize, load_one_minute: f64 },
    Unknown { why: String },
}

pub const LOADAVG: &str = "/proc/loadavg";

pub fn parse_loadavg(text: &str) -> Result<f64, String> {
    let first = text.split_whitespace().next().unwrap_or_default();
    first
        .parse::<f64>()
        .ok()
        .filter(|load| load.is_finite() && *load >= 0.0)
        .ok_or_else(|| {
            format!("{LOADAVG} gave {text:?}, whose first word is not a one-minute load")
        })
}

pub const ONLINE: &str = "/sys/devices/system/cpu/online";

pub fn parse_online(text: &str) -> Result<usize, String> {
    let not_a_list =
        || format!("{ONLINE} gave {text:?}, which is not a list of cores such as 0-23 or 0-3,8-11");
    let mut count = 0usize;
    for range in text.trim().split(',') {
        let (first, last) = range.split_once('-').unwrap_or((range, range));
        let first: usize = first.trim().parse().map_err(|_| not_a_list())?;
        let last: usize = last.trim().parse().map_err(|_| not_a_list())?;
        if last < first {
            return Err(not_a_list());
        }
        count = count.saturating_add((last - first).saturating_add(1));
    }
    Ok(count)
}

pub fn parse_cpu_stat(text: &str) -> Result<Duration, String> {
    text.lines()
        .find_map(|line| line.strip_prefix("usage_usec "))
        .and_then(|used| used.trim().parse().ok())
        .map(Duration::from_micros)
        .ok_or_else(|| String::from("cpu.stat has no usage_usec with a number"))
}

pub fn read_cores(online: &Path, loadavg: &Path, limit: Duration) -> Cores {
    let (sender, receiver) = mpsc::channel();
    let files = [online.to_path_buf(), loadavg.to_path_buf()];
    std::thread::spawn(move || {
        let _ = sender.send(files.map(|file| {
            std::fs::read_to_string(&file)
                .map_err(|error| format!("cannot read {}: {error}", file.display()))
        }));
    });
    let read = match receiver.recv_timeout(limit) {
        Ok([online, loadavg]) => online
            .and_then(|text| parse_online(&text))
            .and_then(|count| Ok((count, parse_loadavg(&loadavg?)?))),
        Err(_) => Err(format!(
            "{} and {} gave no answer within {limit:?}",
            online.display(),
            loadavg.display()
        )),
    };
    match read {
        Ok((count, load_one_minute)) => Cores::Known {
            count,
            load_one_minute,
        },
        Err(why) => Cores::Unknown { why },
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::{Cores, parse_cpu_stat, parse_loadavg, parse_online, read_cores};

    #[test]
    fn the_one_minute_load_is_the_first_word_of_loadavg() {
        assert_eq!(parse_loadavg("3.52 2.10 1.07 4/1234 99887\n"), Ok(3.52));
    }

    #[test]
    fn the_processor_time_of_everything_is_usage_usec_and_is_unknown_never_zero_without_it() {
        assert_eq!(
            parse_cpu_stat("usage_usec 2500000\nuser_usec 1\n"),
            Ok(Duration::from_millis(2500))
        );
        for text in ["", "user_usec 7\n", "usage_usec many\n"] {
            assert!(parse_cpu_stat(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn a_loadavg_without_a_readable_first_word_is_unknown_never_zero() {
        for text in ["", "busy 1.0 1.0", "-1 0 0", "NaN 0 0"] {
            assert!(parse_loadavg(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn the_cores_are_every_one_the_machine_has_online_in_ranges_and_singles() {
        assert_eq!(parse_online("0-23\n"), Ok(24));
        assert_eq!(parse_online("0-3,8-11"), Ok(8));
        assert_eq!(parse_online("0"), Ok(1));
        assert_eq!(parse_online("0,2-3"), Ok(3));
    }

    #[test]
    fn an_online_list_that_is_not_one_is_unknown_never_a_guess() {
        for text in ["", "all", "3-0", "0-", "1,,2"] {
            assert!(parse_online(text).is_err(), "{text:?}");
        }
    }

    fn files(online: &str, loadavg: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let (online_at, loadavg_at) = (dir.path().join("online"), dir.path().join("loadavg"));
        std::fs::write(&online_at, online).unwrap();
        std::fs::write(&loadavg_at, loadavg).unwrap();
        (dir, online_at, loadavg_at)
    }

    #[test]
    fn the_count_is_the_machines_as_the_load_is_whatever_cores_this_process_may_run_on() {
        let may_run_on = std::thread::available_parallelism().unwrap().get();
        let machine_has = may_run_on + 100;
        let (_dir, online, loadavg) = files(
            &format!("0-{}\n", machine_has - 1),
            "150.25 2.10 1.07 4/1234 99887\n",
        );
        assert_eq!(
            read_cores(&online, &loadavg, Duration::from_secs(5)),
            Cores::Known {
                count: machine_has,
                load_one_minute: 150.25
            }
        );
    }

    #[test]
    fn a_missing_file_makes_the_cores_unknown_with_the_reason() {
        let (dir, online, loadavg) = files("0-3\n", "1.00 1.00 1.00 1/1 1\n");
        let missing = dir.path().join("missing");
        for (online, loadavg) in [(&missing, &loadavg), (&online, &missing)] {
            match read_cores(online, loadavg, Duration::from_secs(5)) {
                Cores::Unknown { why } => assert!(why.contains("cannot read"), "{why}"),
                known => panic!("{known:?}"),
            }
        }
    }
}
