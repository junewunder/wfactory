use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use serde_json::{Value, json};
use wait_timeout::ChildExt;

use crate::git::{Tool, ToolError, ran_with_limit};
use crate::session::shell_join;

const SESSION_ENDS: &str = "SessionEnd";
const LONGEST_CODEX_GIVES_THE_END_SECS: u64 = 3;

pub const CODEX_HOOK_EVENTS: [(&str, Option<u64>); 6] = [
    ("SessionStart", None),
    ("UserPromptSubmit", None),
    ("PreToolUse", None),
    ("PostToolUse", None),
    ("Stop", None),
    (SESSION_ENDS, Some(LONGEST_CODEX_GIVES_THE_END_SECS)),
];

pub(crate) const BYPASSES_TRUST: &str = "--dangerously-bypass-hook-trust";

pub(crate) const NO_SESSION_STARTS_WITH: &str =
    r#"hooks="wf found no Codex to ask which hooks it would run""#;

const ANSWER_LIMIT: Duration = Duration::from_secs(20);
const END_LIMIT: Duration = Duration::from_secs(5);
const LISTS_HOOKS: u64 = 2;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Unfit {
    #[error("no program named codex starts")]
    Missing,
    #[error(
        "{version} has no {BYPASSES_TRUST}, which a lane's session needs to run the factory's hooks: update Codex, or start its sessions without them"
    )]
    TooOld { version: String },
    #[error(
        "Codex runs hooks that this machine's administrator set in {places}, and wf cannot switch those off for a lane's session: take them out, or start Codex's sessions without the factory's hooks"
    )]
    Managed { places: String },
    #[error(
        "Codex did not say which hooks it would run, so wf cannot switch off the ones that are not the factory's: {why}. Update Codex, or start its sessions without the factory's hooks"
    )]
    NoAnswer { why: String },
}

pub(crate) struct Installed<'a> {
    pub program: &'a str,
    pub dir: &'a Path,
    pub env: &'a BTreeMap<String, String>,
}

impl Installed<'_> {
    pub fn runs_only_the_factorys_hooks(&self) -> Result<(), Unfit> {
        if !self.prints(&["exec", "--help"])?.contains(BYPASSES_TRUST) {
            let version = self.prints(&["--version"])?;
            return Err(Unfit::TooOld {
                version: match version.trim() {
                    "" => String::from("the installed Codex"),
                    version => version.to_owned(),
                },
            });
        }
        self.keys_of_other_hooks().map(drop)
    }

    pub fn keys_of_other_hooks(&self) -> Result<Vec<String>, Unfit> {
        keys_in(&self.listed()?)
    }

    fn prints(&self, args: &[&str]) -> Result<String, Unfit> {
        let env: Vec<(&str, &str)> = self
            .env
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let program = Tool::given_no_words(Path::new(self.program));
        ran_with_limit(program, self.dir, args, ANSWER_LIMIT, &env)
            .map(|ran| ran.stdout)
            .map_err(|error| match error {
                ToolError::Spawn { source, .. } => not_started(&source),
                other => Unfit::NoAnswer {
                    why: other.to_string(),
                },
            })
    }

    fn listed(&self) -> Result<Value, Unfit> {
        let mut codex = Command::new(self.program)
            .args(["app-server", "--enable", "hooks"])
            .envs(self.env)
            .current_dir(self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| not_started(&error))?;
        let (tell, told) = channel();
        if let Some(printed) = codex.stdout.take() {
            std::thread::spawn(move || {
                let answer = BufReader::new(printed)
                    .lines()
                    .map_while(Result::ok)
                    .filter_map(|line| serde_json::from_str::<Value>(&line).ok())
                    .find(|message| message["id"] == LISTS_HOOKS);
                if let Some(answer) = answer {
                    let _ = tell.send(answer);
                }
            });
        }
        let mut asks = codex.stdin.take();
        if let Some(asks) = &mut asks {
            let _ = asks.write_all(self.questions().as_bytes());
        }
        let answer = told.recv_timeout(ANSWER_LIMIT);
        drop(asks);
        if !matches!(codex.wait_timeout(END_LIMIT), Ok(Some(_))) {
            let _ = codex.kill();
            let _ = codex.wait();
        }
        answer.map_err(|error| Unfit::NoAnswer {
            why: match error {
                RecvTimeoutError::Timeout => {
                    format!("its app-server gave no answer within {ANSWER_LIMIT:?}")
                }
                RecvTimeoutError::Disconnected => {
                    String::from("its app-server ended without an answer")
                }
            },
        })
    }

    fn questions(&self) -> String {
        let dir = self
            .dir
            .canonicalize()
            .unwrap_or_else(|_| self.dir.to_owned());
        [
            json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "wf", "version": "0"}}}),
            json!({"method": "initialized"}),
            json!({"id": LISTS_HOOKS, "method": "hooks/list", "params": {"cwds": [dir]}}),
        ]
        .map(|question| format!("{question}\n"))
        .concat()
    }
}

fn not_started(error: &std::io::Error) -> Unfit {
    match error.kind() {
        ErrorKind::NotFound => Unfit::Missing,
        _ => Unfit::NoAnswer {
            why: error.to_string(),
        },
    }
}

fn keys_in(answer: &Value) -> Result<Vec<String>, Unfit> {
    let not_understood = || Unfit::NoAnswer {
        why: match answer["error"]["message"].as_str() {
            Some(error) => error.to_owned(),
            None => String::from("its answer to hooks/list is not one wf knows"),
        },
    };
    let folders = answer["result"]["data"]
        .as_array()
        .filter(|folders| !folders.is_empty())
        .ok_or_else(not_understood)?;
    let mut keys = Vec::new();
    let mut managed = Vec::new();
    for folder in folders {
        for hook in folder["hooks"].as_array().ok_or_else(not_understood)? {
            let key = hook["key"].as_str().ok_or_else(not_understood)?;
            if hook["isManaged"].as_bool().ok_or_else(not_understood)? {
                let place = hook["sourcePath"].as_str().unwrap_or(key).to_owned();
                if !managed.contains(&place) {
                    managed.push(place);
                }
            } else {
                keys.push(key.to_owned());
            }
        }
    }
    if managed.is_empty() {
        Ok(keys)
    } else {
        Err(Unfit::Managed {
            places: managed.join(" and "),
        })
    }
}

pub(crate) fn only_the_factorys(factory: &str, others: &[String]) -> String {
    let program = shell_join(&[factory.to_owned()]);
    let command = Value::from(format!("{program} hook codex 2>/dev/null || echo '{{}}'"));
    let ours = CODEX_HOOK_EVENTS.map(|(event, timeout)| {
        let timeout = timeout.map_or_else(String::new, |secs| format!(",timeout={secs}"));
        format!(r#"{event}=[{{hooks=[{{type="command",command={command}{timeout}}}]}}]"#)
    });
    let off: Vec<String> = others
        .iter()
        .map(|key| format!("{}={{enabled=false}}", Value::from(key.as_str())))
        .collect();
    format!("hooks={{{},state={{{}}}}}", ours.join(","), off.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEW_ENOUGH: &str = "--json --dangerously-bypass-hook-trust --cd";

    fn asked(help: &str, listing: &Value) -> std::io::Result<[Result<Vec<String>, Unfit>; 2]> {
        let bin = tempfile::tempdir()?;
        let script = format!(
            "#!/bin/sh\ncase $1 in\nexec) echo '{help}' ;;\n--version) echo 'codex-cli 0.1.0' ;;\napp-server)\n  while read -r line; do\n    case $line in *hooks/list*) echo '{listing}' ;; esac\n  done ;;\nesac\n"
        );
        os::write_program(bin.path().join("codex"), script)?;
        let env = BTreeMap::from([(
            String::from("PATH"),
            format!("{}:/usr/bin:/bin", bin.path().display()),
        )]);
        let codex = Installed {
            program: "codex",
            dir: bin.path(),
            env: &env,
        };
        Ok([
            codex.runs_only_the_factorys_hooks().map(|()| Vec::new()),
            codex.keys_of_other_hooks(),
        ])
    }

    fn listing(hooks: &Value) -> Value {
        json!({"id": LISTS_HOOKS, "result": {"data": [{"cwd": "/w", "hooks": hooks}]}})
    }

    #[test]
    fn a_codex_without_the_flag_is_named_with_its_version() -> std::io::Result<()> {
        let [ready, _] = asked("--json --cd", &listing(&json!([])))?;
        let why = ready.map_err(|why| why.to_string());
        assert!(
            matches!(&why, Err(why) if why.contains("codex-cli 0.1.0 has no --dangerously-bypass-hook-trust")),
            "{why:?}"
        );
        Ok(())
    }

    #[test]
    fn every_hook_codex_lists_is_switched_off_by_the_key_it_gave() -> std::io::Result<()> {
        let key = r#"/home/a "b"/.codex/hooks.json:stop:0:0"#;
        let [ready, others] = asked(
            NEW_ENOUGH,
            &listing(&json!([{"key": key.replace('"', ""), "isManaged": false}])),
        )?;
        assert_eq!(ready, Ok(Vec::new()));
        assert_eq!(others, Ok(vec![key.replace('"', "")]));
        let settings = only_the_factorys("/run/a factory", &[key.to_owned()]);
        let read: toml::Table = toml::from_str(&settings).map_err(std::io::Error::other)?;
        assert_eq!(
            read["hooks"]["state"][key]["enabled"].as_bool(),
            Some(false),
            "{settings}"
        );
        for (event, timeout) in CODEX_HOOK_EVENTS {
            let hook = &read["hooks"][event][0]["hooks"][0];
            assert_eq!(
                hook["command"].as_str(),
                Some("'/run/a factory' hook codex 2>/dev/null || echo '{}'")
            );
            let given = hook.get("timeout").and_then(toml::Value::as_integer);
            assert_eq!(given, timeout.map(u64::cast_signed), "{event}");
        }
        Ok(())
    }

    #[test]
    fn a_hook_that_cannot_be_switched_off_or_an_answer_not_understood_is_refused()
    -> std::io::Result<()> {
        let managed =
            json!([{"key": "k", "isManaged": true, "sourcePath": "/etc/codex/hooks.json"}]);
        for (answer, says) in [
            (listing(&managed), "/etc/codex/hooks.json"),
            (listing(&json!([{"name": "k"}])), "not one wf knows"),
            (
                json!({"id": LISTS_HOOKS, "error": {"message": "unknown method"}}),
                "unknown method",
            ),
            (
                json!({"id": LISTS_HOOKS, "result": {"data": []}}),
                "not one wf knows",
            ),
        ] {
            for refused in asked(NEW_ENOUGH, &answer)? {
                let why = refused.map_err(|why| why.to_string());
                assert!(
                    matches!(&why, Err(why) if why.contains(says)),
                    "{answer}: {why:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn a_codex_that_is_not_there_is_left_to_the_start_of_its_session() {
        let env = BTreeMap::new();
        let codex = Installed {
            program: "no-such-codex",
            dir: Path::new("."),
            env: &env,
        };
        assert_eq!(codex.runs_only_the_factorys_hooks(), Err(Unfit::Missing));
        assert_eq!(codex.keys_of_other_hooks(), Err(Unfit::Missing));
    }
}
