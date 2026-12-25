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
