use std::collections::BTreeMap;
use std::path::PathBuf;

use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::JobName;
use crate::service::{Dollars, one_line, quoted};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimedCommand {
    pub name: JobName,
    pub description: String,
    pub at: Timestamp,
    pub command: Vec<String>,
    pub dir: PathBuf,
    pub env: BTreeMap<String, String>,
    pub unset: Vec<String>,
    pub output: PathBuf,
}

pub fn timer_unit(name: &JobName) -> String {
    format!("{name}.timer")
}

pub fn timer_unit_text(timed: &TimedCommand) -> String {
    format!(
        "[Unit]\nDescription={}\n\n[Timer]\nOnCalendar={}\nAccuracySec=1us\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n",
        one_line(&timed.description),
        timed
            .at
            .to_zoned_datetime(TimeZone::UTC)
            .strftime("%Y-%m-%d %H:%M:%S UTC")
    )
}

pub fn timed_service_text(timed: &TimedCommand) -> String {
    let mut text = format!(
        "[Unit]\nDescription={}\n\n[Service]\nType=simple\nWorkingDirectory={}\n",
        one_line(&timed.description),
        one_line(&timed.dir.to_string_lossy()),
    );
    for (key, value) in &timed.env {
        text.push_str(&format!(
            "Environment={}\n",
            quoted(&format!("{key}={value}"), Dollars::Kept)
        ));
    }
    if !timed.unset.is_empty() {
        text.push_str(&format!("UnsetEnvironment={}\n", timed.unset.join(" ")));
    }
    let command: Vec<String> = timed
        .command
        .iter()
        .map(|word| quoted(word, Dollars::Doubled))
        .collect();
    let output = one_line(&timed.output.to_string_lossy());
    text.push_str(&format!(
        "ExecStart={}\nRestart=no\nStandardOutput=append:{output}\nStandardError=append:{output}\n",
        command.join(" ")
    ));
    text
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::{TimedCommand, timed_service_text, timer_unit_text};
    use crate::{JobName, systemd_unit_env};

    fn timed() -> TimedCommand {
        TimedCommand {
            name: JobName::new("wf-at-1-2").unwrap(),
            description: String::from("up of toy at 100%"),
            at: "2027-01-15T02:00:00Z".parse().unwrap(),
            command: vec![String::from("/bin/toy"), String::from("a \"b\" $c")],
            dir: PathBuf::from("/work dir"),
            env: BTreeMap::from([(String::from("K"), String::from("v $w"))]),
            unset: vec![String::from("CODEX_HOME"), String::from("WF_USAGE_FILE")],
            output: PathBuf::from("/out/2.out"),
        }
    }

    #[test]
    fn a_timer_names_its_time_in_utc_and_catches_up_after_the_machine_was_off() {
        assert_eq!(
            timer_unit_text(&timed()),
            "[Unit]\nDescription=up of toy at 100%%\n\n[Timer]\nOnCalendar=2027-01-15 02:00:00 UTC\nAccuracySec=1us\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n"
        );
    }

    #[test]
    fn its_service_is_never_started_again_and_neither_adds_to_nor_takes_from_the_variables_given() {
        let text = timed_service_text(&timed());
        assert_eq!(
            text,
            "[Unit]\nDescription=up of toy at 100%%\n\n[Service]\nType=simple\nWorkingDirectory=/work dir\nEnvironment=\"K=v $w\"\nUnsetEnvironment=CODEX_HOME WF_USAGE_FILE\nExecStart=\"/bin/toy\" \"a \\\"b\\\" $$c\"\nRestart=no\nStandardOutput=append:/out/2.out\nStandardError=append:/out/2.out\n"
        );
        assert_eq!(systemd_unit_env(&text), timed().env);
    }
}
