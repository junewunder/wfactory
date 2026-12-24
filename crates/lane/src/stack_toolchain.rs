use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::DEFAULT_GIT_LIMIT;
use crate::git::ran_command;
use crate::usage::{read_kept, write_kept};

pub const STACK_TOOLCHAIN_FILE: &str = "stack-toolchain.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    said: String,
    since: Timestamp,
}

pub(crate) struct Toolchain {
    program: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    seen: Option<Seen>,
    told_why_unknown: Option<String>,
}

pub(crate) enum Looked {
    Same { since: Timestamp },
    Changed { since: Timestamp },
    Unknown,
}

impl Toolchain {
    pub(crate) fn named_by(
        command: &[String],
        env: BTreeMap<String, String>,
        state_dir: &Path,
    ) -> Option<Toolchain> {
        let (program, args) = command.split_first()?;
        Some(Toolchain {
            program: program.clone(),
            args: args.to_vec(),
            env,
            seen: read_kept(&state_dir.join(STACK_TOOLCHAIN_FILE)),
            told_why_unknown: None,
        })
    }

    fn says(&self, dir: &Path) -> Result<String, String> {
        let mut command = Command::new(&self.program);
        command.args(&self.args).env_clear().envs(&self.env);
        let ran = ran_command(command, dir, DEFAULT_GIT_LIMIT, None)
            .map_err(|error| error.to_string())?;
        let said = String::from_utf8_lossy(&ran.stdout).trim().to_owned();
        match ran.code {
            Some(0) if said.is_empty() => Err(String::from("it printed nothing")),
            Some(0) => Ok(said),
            code => Err(format!(
                "it ended with {code:?}: {}",
                String::from_utf8_lossy(&ran.stderr).trim()
            )),
        }
    }

    pub(crate) fn look(
        &mut self,
        dir: &Path,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
    ) -> Looked {
        let said = match self.says(dir) {
            Ok(said) => said,
            Err(why) => {
                if self.told_why_unknown.as_ref() != Some(&why) {
                    tracing::warn!(name: "stack_lander.toolchain_unknown", program = self.program, why, "stack_lander.toolchain_unknown");
                    self.told_why_unknown = Some(why);
                }
                return Looked::Unknown;
            }
        };
        self.told_why_unknown = None;
        if let Some(seen) = &self.seen
            && seen.said == said
        {
            return Looked::Same { since: seen.since };
        }
        let since = clock();
        let before = self.seen.as_ref().map(|seen| seen.said.as_str());
        tracing::info!(name: "stack_lander.toolchain_changed", before, now = said, since = %since, "stack_lander.toolchain_changed");
        let seen = self.seen.insert(Seen { said, since });
        if let Err(why) = write_kept(&state_dir.join(STACK_TOOLCHAIN_FILE), &Some(seen)) {
            tracing::warn!(name: "stack_lander.toolchain_not_kept", why = %why, "stack_lander.toolchain_not_kept");
        }
        Looked::Changed { since }
    }
}
