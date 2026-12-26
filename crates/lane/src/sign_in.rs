use std::collections::BTreeMap;
use std::path::Path;

use jiff::Timestamp;

use crate::git::{Git, RanBytes, Tool, ToolError, ran_bytes, ran_with_limit};
use crate::pull_request::Gh;

pub const GITHUB_HOST: &str = "github.com";
const GITHUB_SSH_HOST: &str = "ssh.github.com";

pub const SIGN_IN_ENV: [&str; 6] = [
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GH_CONFIG_DIR",
    "XDG_CONFIG_HOME",
];

const NO_LOGIN_SESSION: (&str, &str) = ("DBUS_SESSION_BUS_ADDRESS", "disabled:");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldSignIn {
    Missing,
    OnlyByTheLoginSession,
    WithNobodyLoggedIn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkerSignIn {
    pub signed_in: bool,
    pub ends_at: Option<Timestamp>,
}

fn sign_in_failed(why: &'static str) -> ToolError {
    crate::gather::tool_failure(|| ToolError::SignIn { why })
}

fn refused_token(ran: &RanBytes) -> bool {
    if ran.code == Some(0) {
        return false;
    }
    let error = String::from_utf8_lossy(&ran.stderr).to_ascii_lowercase();
    ran.code == Some(4)
        || error.contains("http 401")
        || error.contains("401 unauthorized")
        || error.contains("bad credentials")
}

fn hide_token(output: &mut [u8], token: &[u8]) {
    let mut rest = output;
    while let Some(at) = rest.windows(token.len()).position(|word| word == token) {
        let end = at + token.len();
        rest[at..end].fill(b'*');
        rest = &mut rest[end..];
    }
}

impl Gh {
    fn token(&self, command: &[String]) -> Result<String, ToolError> {
        let failed = || sign_in_failed("the command must print one token and exit successfully");
        let (program, args) = command.split_first().ok_or_else(failed)?;
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        let ran = ran_bytes(
            Tool::given_no_words(Path::new(program)),
            Path::new("/"),
            &args,
            self.limit,
            &[],
            None,
        )
        .map_err(|_| failed())?;
        let output = std::str::from_utf8(&ran.stdout).map_err(|_| failed())?;
        let token = output.trim();
        if ran.code != Some(0) || token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(failed());
        }
        Ok(token.to_owned())
    }

    pub(crate) fn with_token(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &str)],
        command: &[String],
        input: Option<&[u8]>,
    ) -> Result<RanBytes, ToolError> {
        let call = || {
            let token = self.token(command)?;
            let mut env = env.to_vec();
            env.push(("GH_TOKEN", &token));
            let mut ran = ran_bytes(Tool::gh(&self.program), dir, args, self.limit, &env, input)?;
            crate::gh_log::ran(dir, args, self.about.as_deref(), ran.code);
            if refused_token(&ran) {
                return Ok(None);
            }
            hide_token(&mut ran.stdout, token.as_bytes());
            hide_token(&mut ran.stderr, token.as_bytes());
            Ok::<_, ToolError>(Some(ran))
        };
        if let Some(ran) = call()? {
            return Ok(ran);
        }
        call()?.ok_or_else(|| sign_in_failed("GitHub refused the replacement token too"))
    }

    pub fn session_gh(
        &self,
        args: &[&str],
    ) -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
        use std::io::{Read, Write};
        let command = self
            .token_command
            .as_ref()
            .ok_or_else(|| sign_in_failed("no session token command was found"))?;
        let mut input = Vec::new();
        if args.iter().any(|arg| *arg == "-" || arg.ends_with("@-")) {
            std::io::stdin().read_to_end(&mut input)?;
        }
        let ran = self.with_token(Path::new("."), args, &[], command, Some(&input))?;
        std::io::stdout().write_all(&ran.stdout)?;
        std::io::stderr().write_all(&ran.stderr)?;
        Ok(std::process::ExitCode::from(
            ran.code
                .and_then(|code| u8::try_from(code).ok())
                .unwrap_or(1),
        ))
    }

    pub fn sign_in_held(
        &self,
        dir: &Path,
        host: &str,
        lanes_env: &BTreeMap<String, String>,
    ) -> Result<HeldSignIn, ToolError> {
        if self.token_command.is_some() {
            return Ok(HeldSignIn::WithNobodyLoggedIn);
        }
        Ok(
            if self.finds_a_token(dir, host, lanes_env, Some(NO_LOGIN_SESSION))? {
                HeldSignIn::WithNobodyLoggedIn
            } else if self.finds_a_token(dir, host, lanes_env, None)? {
                HeldSignIn::OnlyByTheLoginSession
            } else {
                HeldSignIn::Missing
            },
        )
    }

    fn finds_a_token(
        &self,
        dir: &Path,
        host: &str,
        lanes_env: &BTreeMap<String, String>,
        besides: Option<(&str, &str)>,
    ) -> Result<bool, ToolError> {
        let mut env: BTreeMap<&str, &str> = SIGN_IN_ENV.iter().map(|name| (*name, "")).collect();
        env.extend(
            lanes_env
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str())),
        );
        env.extend([("GH_PROMPT_DISABLED", "1"), ("GH_NO_UPDATE_NOTIFIER", "1")]);
        env.extend(besides);
        let env: Vec<(&str, &str)> = env.into_iter().collect();
        let args = ["auth", "token", "--hostname", host];
        let code = ran_with_limit(Tool::gh(&self.program), dir, &args, self.limit, &env)?.code;
        crate::gh_log::ran(dir, &args, None, code);
        Ok(code == Some(0))
    }

    pub fn host_of(&self, dir: &Path, remote: &str) -> Result<String, ToolError> {
        let url = Git::limited_to(self.limit).run(dir, &["ls-remote", "--get-url", remote])?;
        let host = match remote_host(&url) {
            None => return Ok(GITHUB_HOST.to_owned()),
            Some(RemoteHost::Named(host)) => host.to_owned(),
            Some(RemoteHost::OverSsh(alias)) => self
                .ssh_host(dir, alias, &[])
                .unwrap_or_else(|| alias.to_owned()),
        }
        .to_lowercase();
        Ok(if host == GITHUB_SSH_HOST {
            GITHUB_HOST.to_owned()
        } else {
            host
        })
    }

    pub(crate) fn ssh_host(&self, dir: &Path, alias: &str, options: &[&str]) -> Option<String> {
        let args = [options, &["-G", "--", alias]].concat();
        let ran = ran_with_limit(
            Tool::given_no_words(Path::new("ssh")),
            dir,
            &args,
            self.limit,
            &[],
        )
        .ok()?;
        ran.stdout
            .lines()
            .find_map(|line| line.strip_prefix("hostname "))
            .map(|host| host.trim().to_owned())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RemoteHost<'u> {
    Named(&'u str),
    OverSsh(&'u str),
}

pub(crate) fn remote_host(url: &str) -> Option<RemoteHost<'_>> {
    if let Some((scheme, rest)) = url.split_once("://") {
        let host = without_user(rest.split('/').next().unwrap_or_default());
        let host = host.split(':').next().unwrap_or_default();
        return match scheme {
            _ if host.is_empty() => None,
            "file" => None,
            "ssh" | "git+ssh" | "ssh+git" => Some(RemoteHost::OverSsh(host)),
            _ => Some(RemoteHost::Named(host)),
        };
    }
    let (authority, _) = url.split_once(':')?;
    let host = without_user(authority);
    (!host.is_empty() && !authority.contains('/')).then_some(RemoteHost::OverSsh(host))
}

fn without_user(authority: &str) -> &str {
    authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
}

#[cfg(test)]
mod tests {
    use super::{RemoteHost, remote_host};

    #[test]
    fn a_remotes_host_is_read_from_every_way_git_writes_one() {
        for (url, host) in [
            ("https://github.com/o/r.git", "github.com"),
            (
                "https://user:pass@git.example.test:8443/o/r",
                "git.example.test",
            ),
        ] {
            assert_eq!(remote_host(url), Some(RemoteHost::Named(host)), "{url}");
        }
        for (url, host) in [
            ("git@github.com:o/r.git", "github.com"),
            ("work-alias:o/r", "work-alias"),
            ("ssh://git@ssh.github.com:443/o/r.git", "ssh.github.com"),
        ] {
            assert_eq!(remote_host(url), Some(RemoteHost::OverSsh(host)), "{url}");
        }
        for url in [
            "/srv/o/r.git",
            "../r.git",
            "./a:b",
            "file:///srv/r",
            "origin",
        ] {
            assert_eq!(remote_host(url), None, "{url}");
        }
    }
}
