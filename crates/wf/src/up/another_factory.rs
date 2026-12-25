use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::describe::Unprinted;
use crate::output::Render;

pub const DESCRIBE_FOR_UP: &str = "describe-for-up";
const DESCRIBED_WITHIN: Duration = Duration::from_secs(60);
const NOT_DEFINED: &str = "not defined";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Compared(BTreeMap<String, String>);

#[derive(Debug, PartialEq, Eq)]
pub struct Differs {
    part: String,
    in_this_shell: Option<String>,
    in_the_lanes: Option<String>,
}

impl FromIterator<(String, String)> for Compared {
    fn from_iter<T: IntoIterator<Item = (String, String)>>(parts: T) -> Compared {
        Compared(parts.into_iter().collect())
    }
}

impl Compared {
    fn printed_last_in(stdout: &str) -> Option<Compared> {
        stdout
            .lines()
            .rev()
            .find_map(|line| serde_json::from_str(line).ok())
    }

    pub fn against_the_lanes(&self, lanes: &Compared) -> Vec<Differs> {
        let parts: BTreeSet<&String> = self.0.keys().chain(lanes.0.keys()).collect();
        parts
            .into_iter()
            .filter(|part| self.0.get(*part) != lanes.0.get(*part))
            .map(|part| Differs {
                part: part.clone(),
                in_this_shell: self.0.get(part).cloned(),
                in_the_lanes: lanes.0.get(part).cloned(),
            })
            .collect()
    }
}

impl Render for Compared {
    fn human(&self) -> String {
        let lines = self
            .0
            .iter()
            .map(|(part, says)| format!("{part}: {says}\n"));
        lines.collect()
    }
}

impl Differs {
    fn line(&self, unprinted: &Unprinted) -> String {
        let shown = |says: &Option<String>| match says {
            Some(says) => unprinted.setting(says).to_string(),
            None => NOT_DEFINED.to_owned(),
        };
        format!(
            "\n  {}: {} in this shell, {} in the lanes",
            unprinted.setting(&self.part),
            shown(&self.in_this_shell),
            shown(&self.in_the_lanes)
        )
    }
}

pub fn described_in_the_lanes(
    exe: &Path,
    root: &Path,
    lanes_env: &BTreeMap<String, String>,
) -> anyhow::Result<Compared> {
    let args = [DESCRIBE_FOR_UP.into()];
    let why = match os::run_given_only(lanes_env, root, exe, &args, DESCRIBED_WITHIN) {
        Err(error) => error.why(),
        Ok(ran) if ran.succeeded() => match Compared::printed_last_in(&ran.stdout) {
            Some(compared) => return Ok(compared),
            None => String::from("it ended well without describing itself"),
        },
        Ok(ran) => {
            let how = match ran.code {
                Some(code) => format!("it ended with {code}"),
                None => String::from("a signal ended it"),
            };
            format!("{how}\n{}", ran.stderr.trim())
        }
    };
    anyhow::bail!(
        "up started nothing: the factory's own executable fails when it is started as the lanes start it, in {} and without this shell's variables. If it needs one of them, have the factory pass it with Factory::env. {why}",
        root.display()
    )
}

pub fn another_factory_refused(differs: &[Differs], root: &Path, unprinted: &Unprinted) -> String {
    let lines: String = differs.iter().map(|one| one.line(unprinted)).collect();
    format!(
        "up started nothing: the lanes would run a different factory than this shell does:{lines}\nLanes start in {} without this shell's variables, but for PATH, HOME and those the factory passes. Have the factory pass the variable it reads with Factory::env, as in .env(\"NAME\", &value), or unset it in this shell",
        root.display()
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::{Compared, another_factory_refused, described_in_the_lanes};
    use crate::describe::Unprinted;

    fn compared(parts: &[(&str, &str)]) -> Compared {
        let owned = |(part, says): &(&str, &str)| ((*part).to_owned(), (*says).to_owned());
        parts.iter().map(owned).collect()
    }

    #[test]
    fn only_what_differs_is_named_with_both_sides_and_without_a_secret() {
        let here = compared(&[
            ("default worker", "script"),
            ("kind of unit fix", "defined"),
            ("remote and branch", "https://me:hunter2@example.com/r main"),
        ]);
        assert_eq!(here.against_the_lanes(&here), []);
        let lanes = compared(&[
            ("default worker", "claude with model haiku"),
            ("remote and branch", "origin main"),
            ("scheduled function sweep", "every 30s"),
        ]);
        let refused = another_factory_refused(
            &here.against_the_lanes(&lanes),
            Path::new("/repo"),
            &Unprinted::new(BTreeMap::new()),
        );
        for line in [
            "default worker: script in this shell, claude with model haiku in the lanes",
            "kind of unit fix: defined in this shell, not defined in the lanes",
            "scheduled function sweep: not defined in this shell, every 30s in the lanes",
            "Factory::env",
        ] {
            assert!(refused.contains(line), "{refused}");
        }
        assert!(!refused.contains("hunter2"), "{refused}");
    }

    #[test]
    fn the_description_is_read_past_what_a_factory_prints_itself_and_none_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("factory");
        let described = |script: &str| {
            os::write_program(&exe, format!("#!/bin/sh\n{script}\n")).unwrap();
            let env = BTreeMap::from([(String::from("SET_FOR_LANES"), String::from("yes"))]);
            described_in_the_lanes(&exe, dir.path(), &env)
        };
        let read = described(
            r#"echo 'a factory says hello'; echo "{\"passed\":\"$SET_FOR_LANES\",\"home\":\"${HOME-unset}\",\"in\":\"$PWD\"}""#,
        );
        let at = dir.path().canonicalize().unwrap();
        let expected = [
            ("passed", "yes"),
            ("home", "unset"),
            ("in", at.to_str().unwrap()),
        ];
        assert_eq!(read.unwrap(), compared(&expected));
        for (script, why) in [
            ("echo hello", "without describing itself"),
            ("echo 'error: set MODEL' >&2; exit 3", "error: set MODEL"),
        ] {
            let refused = described(script).unwrap_err().to_string();
            assert!(refused.contains(why), "{refused}");
        }
    }
}
