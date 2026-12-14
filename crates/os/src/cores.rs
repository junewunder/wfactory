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

pub fn read_cores(loadavg: &Path, limit: Duration) -> Cores {
    let count = match std::thread::available_parallelism() {
        Ok(count) => count.get(),
        Err(error) => {
            return Cores::Unknown {
                why: format!("the number of cores cannot be read: {error}"),
            };
        }
    };
    let (sender, receiver) = mpsc::channel();
    let owned = loadavg.to_path_buf();
    std::thread::spawn(move || {
        let _ = sender.send(std::fs::read_to_string(&owned));
    });
    let load = match receiver.recv_timeout(limit) {
        Ok(Ok(text)) => parse_loadavg(&text),
        Ok(Err(error)) => Err(format!("cannot read {}: {error}", loadavg.display())),
        Err(_) => Err(format!(
            "{} gave no answer within {limit:?}",
            loadavg.display()
        )),
    };
    match load {
        Ok(load_one_minute) => Cores::Known {
            count,
            load_one_minute,
        },
        Err(why) => Cores::Unknown { why },
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Cores, parse_loadavg, read_cores};

    #[test]
    fn the_one_minute_load_is_the_first_word_of_loadavg() {
        assert_eq!(parse_loadavg("3.52 2.10 1.07 4/1234 99887\n"), Ok(3.52));
    }

    #[test]
    fn a_loadavg_without_a_readable_first_word_is_unknown_never_zero() {
        for text in ["", "busy 1.0 1.0", "-1 0 0", "NaN 0 0"] {
            assert!(parse_loadavg(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn a_missing_loadavg_makes_the_cores_unknown_with_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("loadavg");
        match read_cores(&missing, Duration::from_secs(5)) {
            Cores::Unknown { why } => assert!(why.contains("cannot read"), "{why}"),
            known => panic!("{known:?}"),
        }
    }
}
