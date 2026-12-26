use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use crate::run::{BEFORE_THE_JOBS_COMMAND, run};
use crate::systemd::refusal;
use crate::{JobName, OOM_SCORE_ADJUST, SERVICE_MANAGER, Systemd, Unreachable};

const LEAVES_THE_PROCESSOR_TO_OTHERS: &str = "CPUWeight=20";
const KEEPS_NO_OUTPUT: [&str; 2] = [
    "StandardOutput=append:/dev/null",
    "StandardError=append:/dev/null",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Apart {
    pub name: JobName,
    pub command: Vec<String>,
    pub dir: PathBuf,
    pub env: BTreeMap<String, String>,
    pub passed_by_name: Vec<String>,
    pub time_limit: Duration,
}

impl Apart {
    fn args(&self) -> Vec<OsString> {
        let mut dir = OsString::from("--working-directory=");
        dir.push(&self.dir);
        let limit = format!("RuntimeMaxSec={}ms", self.time_limit.as_millis());
        let mut args: Vec<OsString> = ["--user", "--quiet", "--collect", "--unit"]
            .into_iter()
            .chain([self.name.as_str()])
            .map(OsString::from)
            .collect();
        args.push(dir);
        for (key, value) in &self.env {
            args.extend(["-E".into(), format!("{key}={value}").into()]);
        }
        let held = self.passed_by_name.iter();
        for name in held.filter(|name| std::env::var_os(name).is_some()) {
            args.extend(["-E".into(), name.into()]);
        }
        let properties = KEEPS_NO_OUTPUT.into_iter().chain([
            OOM_SCORE_ADJUST,
            LEAVES_THE_PROCESSOR_TO_OTHERS,
            &limit,
        ]);
        for property in properties {
            args.extend(["-p".into(), property.into()]);
        }
        args.extend(["--expand-environment=no", BEFORE_THE_JOBS_COMMAND].map(OsString::from));
        args.extend(self.command.iter().map(OsString::from));
        args
    }

    pub fn start(&self, limit: Duration) -> Result<(), Unreachable> {
        let ran = run(&Systemd::new().systemd_run, &self.args(), limit)
            .map_err(|error| error.unreachable(SERVICE_MANAGER))?;
        if ran.succeeded() {
            Ok(())
        } else {
            Err(Unreachable {
                runner: SERVICE_MANAGER,
                why: refusal("systemd-run", &ran),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::time::Duration;

    use super::Apart;
    use crate::JobName;

    #[test]
    fn a_variable_passed_by_name_shows_no_value_in_the_list_of_processes() {
        let apart = Apart {
            name: JobName::new("look").unwrap(),
            command: vec![String::from("true")],
            dir: PathBuf::from("/"),
            env: BTreeMap::from([(String::from("SHOWN"), String::from("1"))]),
            passed_by_name: ["PATH", "SET_BY_NOBODY"].map(String::from).to_vec(),
            time_limit: Duration::from_secs(1),
        };
        let args = apart.args();
        let passed: Vec<&str> = args
            .windows(2)
            .filter(|pair| pair[0] == "-E")
            .filter_map(|pair| pair[1].to_str())
            .collect();
        assert_eq!(passed, ["SHOWN=1", "PATH"]);
    }
}
