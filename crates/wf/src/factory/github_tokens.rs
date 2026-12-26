use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use serde::Deserialize;

use super::Factory;
use crate::cli::FactoryCommand;

const SESSION_GH: &str = "--wf-session-gh";
const SESSION_BIN: &str = "session-gh";

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct GithubCommands {
    factory: Option<Vec<String>>,
    session: Option<Vec<String>>,
}

impl GithubCommands {
    fn read(file: &Path, name: &str) -> anyhow::Result<Self> {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", file.display()));
            }
        };
        let bad = || {
            anyhow::anyhow!(
                "in {}, use [{name}] and give factory or session a command such as [\"get-token\", \"read\"]",
                file.display()
            )
        };
        let mut commands: BTreeMap<String, Self> = toml::from_str(&text).map_err(|_| bad())?;
        let commands = commands.remove(name).unwrap_or_default();
        for command in commands.factory.iter().chain(&commands.session) {
            if command
                .first()
                .is_none_or(|program| program.trim().is_empty())
            {
                return Err(bad());
            }
        }
        Ok(commands)
    }
}

fn session_command(gh: &lane::Gh, command: Option<Vec<String>>) -> Option<Vec<String>> {
    let command = command?;
    let via_session_path = gh.program == Path::new("gh")
        && std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path)
                .find(|dir| dir.join("gh").is_file())
                .is_some_and(|dir| {
                    dir.parent()
                        .is_some_and(|parent| parent.ends_with(SESSION_BIN))
                })
        });
    (!via_session_path).then_some(command)
}

impl Factory {
    pub(super) fn with_github_commands(mut self) -> anyhow::Result<Self> {
        let file = jobs::config_dir().join("wf/github.toml");
        if !file.is_absolute() {
            return Ok(self);
        }
        let commands = GithubCommands::read(&file, &self.name)?;
        if commands.factory.is_some() || commands.session.is_some() {
            if let Ok(dir) = std::env::var("XDG_CONFIG_HOME")
                && Path::new(&dir).is_absolute()
            {
                self.env.push((String::from("XDG_CONFIG_HOME"), dir));
            }
            self.gh = self.gh.changed(|gh| lane::Gh {
                token_command: if std::env::var_os(lane::WF_UNIT).is_some() {
                    session_command(&gh, commands.session.clone())
                } else {
                    commands.factory
                },
                ..gh
            });
            self.session_token_command = commands.session;
        }
        Ok(self)
    }

    pub(super) fn sign_in_for_command(mut self, command: &FactoryCommand) -> Self {
        let lane = match command {
            FactoryCommand::Mcp(args) => args.unit.is_some() || args.review.is_some(),
            FactoryCommand::Hook(_) | FactoryCommand::GitHook(_) => {
                std::env::var_os(lane::WF_UNIT).is_some()
            }
            _ => return self,
        };
        self.gh = self.gh.changed(|mut gh| {
            gh.token_command = if lane {
                session_command(&gh, self.session_token_command.clone())
            } else {
                None
            };
            gh
        });
        self
    }

    pub(super) fn session_gh(&self) -> Option<anyhow::Result<ExitCode>> {
        let mut args = std::env::args_os().skip(1);
        if args.next()? != SESSION_GH {
            return None;
        }
        let gh = lane::Gh {
            token_command: self.session_token_command.clone(),
            ..self.gh.clone()
        };
        let args: Vec<_> = args
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        Some(
            gh.session_gh(&args)
                .map_err(|error| anyhow::anyhow!("{error}")),
        )
    }

    pub(super) fn session_path(
        &self,
        state_dir: &Path,
        exe: &str,
    ) -> anyhow::Result<Option<String>> {
        if self.session_token_command.is_none() {
            return Ok(None);
        }
        let path = self
            .passed_env()
            .remove("PATH")
            .context("a session with a GitHub token command needs PATH to find gh")?;
        let quote = |word: &str| lane::shell_join(&[word.to_owned()]);
        let script = format!(
            "#!/bin/sh\nexport PATH={}\nif [ \"$1 $2\" = 'auth git-credential' ]; then exec gh \"$@\"; fi\nexec {} {SESSION_GH} \"$@\"\n",
            quote(&path),
            quote(exe),
        );
        let dir = std::path::absolute(state_dir)?
            .join(SESSION_BIN)
            .join(os::Build::of(script.as_bytes()).hex());
        std::fs::create_dir_all(&dir)?;
        let mut program = tempfile::NamedTempFile::new_in(&dir)?;
        program.write_all(script.as_bytes())?;
        program
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o700))?;
        program.persist(dir.join("gh"))?;
        let path = std::env::join_paths(std::iter::once(dir).chain(std::env::split_paths(&path)))?;
        Ok(Some(path.to_string_lossy().into_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::GithubCommands;

    #[test]
    fn each_factory_has_its_own_commands_and_no_command_implies_another() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("github.toml");
        std::fs::write(
            &file,
            r#"
[one]
factory = ["get-token", "write"]
[two]
session = ["get-token", "read"]
"#,
        )
        .unwrap();
        let one = GithubCommands::read(&file, "one").unwrap();
        assert_eq!(one.factory.unwrap(), ["get-token", "write"]);
        assert!(one.session.is_none());
        let two = GithubCommands::read(&file, "two").unwrap();
        assert!(two.factory.is_none());
        assert_eq!(two.session.unwrap(), ["get-token", "read"]);
        let other = GithubCommands::read(&file, "other").unwrap();
        assert!(other.factory.is_none() && other.session.is_none());
    }

    #[test]
    fn a_bad_command_is_refused_without_printing_the_private_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("github.toml");
        for value in ["[]", r#""synthetic-secret""#] {
            std::fs::write(&file, format!("[one]\nsession = {value}\n")).unwrap();
            let error = GithubCommands::read(&file, "one")
                .err()
                .expect("reject a missing program or a literal token");
            assert!(error.to_string().contains("get-token"));
            assert!(!format!("{error:?}").contains("synthetic-secret"));
        }
    }
}
