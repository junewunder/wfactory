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
    fn of(name: &str) -> Self {
        let file = jobs::config_dir().join("wf/github.toml");
        if file.is_absolute() {
            Self::read(&file, name)
        } else {
            Self::default()
        }
    }

    fn refused() -> Self {
        Self {
            factory: Some(Vec::new()),
            session: Some(Vec::new()),
        }
    }

    fn read(file: &Path, name: &str) -> Self {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Self::default();
            }
            Err(_) => return Self::refused(),
        };
        let Ok(mut tables) = toml::from_str::<toml::Table>(&text) else {
            return Self::refused();
        };
        let Some(table) = tables.remove(name) else {
            return Self::default();
        };
        let Ok(commands) = table.try_into::<Self>() else {
            return Self::refused();
        };
        for command in commands.factory.iter().chain(&commands.session) {
            if command
                .first()
                .is_none_or(|program| program.trim().is_empty())
            {
                return Self::refused();
            }
        }
        commands
    }
}

fn session_sign_in(mut gh: lane::Gh, command: Option<Vec<String>>) -> lane::Gh {
    gh.token_command = command;
    if gh.token_command.is_some()
        && gh.program == Path::new("gh")
        && let Some(path) = std::env::var_os("PATH")
    {
        let mut found = std::env::split_paths(&path).filter(|dir| dir.join("gh").is_file());
        let launcher = |dir: &Path| {
            dir.parent()
                .is_some_and(|parent| parent.ends_with(SESSION_BIN))
        };
        if found.next().is_some_and(|dir| launcher(&dir))
            && let Some(real) = found.find(|dir| !launcher(dir))
        {
            gh.program = real.join("gh");
        }
    }
    gh
}

fn github_job(gh: &lane::Gh, args: &[&str]) -> anyhow::Result<ExitCode> {
    let ran = match lane::run_github_job(gh, args) {
        Err(error @ lane::ToolError::SignIn { .. }) => {
            return Ok(crate::exit_code_or(
                Err(error.into()),
                ExitCode::from(lane::GITHUB_SIGN_IN_EXIT),
            ));
        }
        result => result?,
    };
    std::io::stdout().write_all(&ran.stdout)?;
    std::io::stderr().write_all(&ran.stderr)?;
    Ok(ExitCode::from(
        ran.code
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(1),
    ))
}

fn in_session() -> bool {
    std::env::var_os(lane::WF_UNIT).is_some() || std::env::var_os(lane::WF_REVIEW).is_some()
}

impl Factory {
    pub(super) fn with_github_commands(mut self) -> Self {
        let commands = GithubCommands::of(&self.name);
        if commands.factory.is_some() || commands.session.is_some() {
            if let Ok(dir) = std::env::var("XDG_CONFIG_HOME")
                && Path::new(&dir).is_absolute()
            {
                self.env.push((String::from("XDG_CONFIG_HOME"), dir));
            }
            self.gh = self.gh.changed(|gh| {
                if in_session() {
                    session_sign_in(gh, commands.session.clone())
                } else {
                    lane::Gh {
                        token_command: commands.factory,
                        ..gh
                    }
                }
            });
            self.session_token_command = commands.session;
        }
        self
    }

    pub(super) fn sign_in_for_command(mut self, command: &FactoryCommand) -> Self {
        let session = match command {
            FactoryCommand::Mcp(args) if args.unit.is_some() || args.review.is_some() => true,
            FactoryCommand::Hook(_) | FactoryCommand::GitHook(_) => in_session(),
            _ => return self,
        };
        let command = if session {
            self.session_token_command.clone()
        } else {
            None
        };
        self.gh = self.gh.changed(|gh| session_sign_in(gh, command));
        self
    }

    pub(super) fn invokes_gh(&self) -> Option<anyhow::Result<ExitCode>> {
        let mut args = std::env::args_os().skip(1);
        let which = args.next()?;
        if which != SESSION_GH && which != lane::GITHUB_JOB {
            return None;
        }
        let args: Vec<_> = args
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        let commands = GithubCommands::of(&self.name);
        let mut gh = self.gh.clone();
        if which == lane::GITHUB_JOB {
            if std::env::var_os(lane::WF_UNIT).is_none()
                || std::env::var_os(lane::WF_EFFECT).is_some()
                || std::env::var_os(lane::WF_REVIEW).is_some()
            {
                return Some(Err(anyhow::anyhow!(
                    "only a factory job uses the factory's GitHub sign-in"
                )));
            }
            gh.token_command = commands.factory;
            return Some(github_job(&gh, &args));
        }
        gh.token_command = commands.session;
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
        path_with_session_gh(state_dir, exe, &self.passed_env()).map(Some)
    }
}

pub(crate) fn path_with_session_gh(
    state_dir: &Path,
    exe: &str,
    env: &std::collections::BTreeMap<String, String>,
) -> anyhow::Result<String> {
    let path = env
        .get("PATH")
        .context("a session with a GitHub token command needs PATH to find gh")?;
    let quote = |word: &str| lane::shell_join(&[word.to_owned()]);
    let script = format!(
        "#!/bin/sh\nexport PATH={}\nif [ \"$1 $2\" = 'auth git-credential' ]; then exec gh \"$@\"; fi\nexec {} {SESSION_GH} \"$@\"\n",
        quote(path),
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
    let path = std::env::join_paths(std::iter::once(dir).chain(std::env::split_paths(path)))?;
    Ok(path.to_string_lossy().into_owned())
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
[broken]
sessoin = ["get-token", "read"]
"#,
        )
        .unwrap();
        let one = GithubCommands::read(&file, "one");
        assert_eq!(one.factory.unwrap(), ["get-token", "write"]);
        assert!(one.session.is_none());
        let two = GithubCommands::read(&file, "two");
        assert!(two.factory.is_none());
        assert_eq!(two.session.unwrap(), ["get-token", "read"]);
        let other = GithubCommands::read(&file, "other");
        assert!(other.factory.is_none() && other.session.is_none());
    }

    #[test]
    fn a_bad_command_is_refused_without_printing_the_private_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("github.toml");
        for value in ["[]", r#""synthetic-secret""#, "["] {
            std::fs::write(&file, format!("[one]\nsession = {value}\n")).unwrap();
            let commands = GithubCommands::read(&file, "one");
            for token_command in [commands.factory, commands.session] {
                let mut gh = lane::Gh::on(crate::SystemClock);
                gh.program = dir.path().join("must-not-run");
                gh.backoff.file = Some(dir.path().join("github.json"));
                gh.token_command = token_command;
                let error = gh.signed_in_login(dir.path()).unwrap_err();
                assert!(
                    matches!(error, lane::Error::Tool(lane::ToolError::SignIn { .. })),
                    "{error}"
                );
                assert!(!format!("{error:?}").contains("synthetic-secret"));
            }
        }
    }
}
