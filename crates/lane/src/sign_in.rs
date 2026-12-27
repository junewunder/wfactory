use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::git::{Git, Ran, RanBytes, Tool, ToolError, failed_running, ran_bytes, ran_with_limit};
use crate::github::{hold_github, write_github};
use crate::pull_request::Gh;

pub const GITHUB_HOST: &str = "github.com";
const GITHUB_SSH_HOST: &str = "ssh.github.com";
const KEEP_QUEUE_LOGIN: SignedDuration = SignedDuration::from_mins(1);

#[derive(Serialize, Deserialize)]
struct QueueLogin {
    at: Timestamp,
    login: String,
    stable_token_hash: Option<String>,
}

pub(crate) struct QueueSignIn {
    pub key: Sha256,
    token: Option<String>,
}

impl QueueSignIn {
    pub fn ran(&self, gh: &Gh, dir: &Path, args: &[&str]) -> Result<Option<Ran>, ToolError> {
        let Some(token) = self.token.as_deref() else {
            return gh.ran(dir, args).map(Some);
        };
        let signed_in = Gh {
            token_command: None,
            ..gh.clone()
        };
        let mut refused = false;
        let ran = crate::github::ran_using(gh, dir, args, &[], || {
            let mut ran = signed_in.ran_once(dir, args, &token_env(token))?;
            refused = refused_token(ran.code, refusal_in(ran.stderr.as_bytes()));
            ran.stdout = ran.stdout.replace(token, "***");
            ran.stderr = ran.stderr.replace(token, "***");
            Ok(ran)
        })?;
        Ok((!refused).then_some(ran))
    }
}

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

pub(crate) fn sign_in_failed(why: &'static str) -> ToolError {
    crate::gather::tool_failure(|| ToolError::SignIn { why })
}

fn token_env(token: &str) -> [(&'static str, &str); 2] {
    [("GH_TOKEN", token), ("GH_ENTERPRISE_TOKEN", token)]
}

const REFUSALS: [&str; 3] = ["http 401", "401 unauthorized", "bad credentials"];

fn refusal_in(stderr: &[u8]) -> bool {
    let error = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    REFUSALS.iter().any(|message| error.contains(message))
}

fn refused_token(code: Option<i32>, refusal: bool) -> bool {
    code == Some(4) || (code != Some(0) && refusal)
}

fn hide_token(output: &mut [u8], token: &[u8]) {
    let mut rest = output;
    while let Some(at) = rest.windows(token.len()).position(|word| word == token) {
        let end = at + token.len();
        rest[at..end].fill(b'*');
        rest = &mut rest[end..];
    }
}

fn forward(
    mut pipe: impl Read,
    mut to: impl Write,
    token: &[u8],
    look_for_refusal: bool,
) -> io::Result<bool> {
    let mut pending = Vec::new();
    let mut recent = Vec::new();
    let mut refused = false;
    let mut chunk = [0; 8192];
    loop {
        let n = pipe.read(&mut chunk)?;
        if n == 0 {
            to.write_all(&pending)?;
            to.flush()?;
            return Ok(refused);
        }
        if look_for_refusal && !refused {
            recent.extend_from_slice(&chunk[..n]);
            refused = refusal_in(&recent);
            let keep = REFUSALS.iter().map(|s| s.len()).max().unwrap_or_default();
            recent.drain(..recent.len().saturating_sub(keep));
        }
        pending.extend_from_slice(&chunk[..n]);
        hide_token(&mut pending, token);
        let partial = (1..token.len())
            .rev()
            .find(|&n| pending.ends_with(&token[..n]))
            .unwrap_or_default();
        let ready = pending.len() - partial;
        to.write_all(&pending[..ready])?;
        to.flush()?;
        pending.drain(..ready);
    }
}

fn invalid_settings() -> ToolError {
    sign_in_failed(
        "cannot read the settings for this factory. Give factory or session a command such as [\"get-token\", \"read\"]",
    )
}

impl Gh {
    pub(crate) fn sign_in_key(&self) -> Sha256 {
        let mut key = Sha256::new();
        key.update(self.program.as_os_str().as_encoded_bytes());
        if let Some(command) = &self.token_command {
            key.update([0]);
            key.update(command.len().to_le_bytes());
            for word in command {
                key.update(word.len().to_le_bytes());
                key.update(word);
            }
        }
        key
    }

    pub(crate) fn issue_key_for_account(&self) -> Sha256 {
        let mut key = self.sign_in_key();
        for name in SIGN_IN_ENV.into_iter().chain(["GH_HOST", "GH_REPO"]) {
            key.update([0]);
            key.update(
                std::env::var_os(name)
                    .unwrap_or_default()
                    .as_encoded_bytes(),
            );
        }
        if let Some(path) = crate::forge::hosts_file()
            && let Ok(contents) = std::fs::read(path)
        {
            key.update([0]);
            key.update(contents);
        }
        key
    }

    fn queue_login(
        &self,
        dir: &Path,
        sign_in: &QueueSignIn,
    ) -> Result<Option<String>, crate::Error> {
        let gh = self.impatient();
        let args = ["api", "user", "--jq", ".login"];
        let Some(ran) = sign_in.ran(&gh, dir, &args)? else {
            return Ok(None);
        };
        if ran.code != Some(0) {
            let error = failed_running(Tool::gh(&gh.program), dir, &args, &ran);
            if error.unanswered().is_some() {
                return Err(error.into());
            }
        } else {
            let login = ran.stdout.trim_end();
            if crate::roles::can_be_a_login(login) && !login.is_empty() && login != "null" {
                return Ok(Some(login.to_ascii_lowercase()));
            }
        }
        Ok(Some(gh.signed_in_login(dir)?.to_ascii_lowercase()))
    }

    pub(crate) fn queue_sign_in(
        &self,
        dir: &Path,
        file: &Path,
        replacement: bool,
    ) -> Result<QueueSignIn, crate::Error> {
        let Some(command) = &self.token_command else {
            return Ok(QueueSignIn {
                key: self.issue_key_for_account(),
                token: None,
            });
        };
        let mut key = self.sign_in_key();
        for name in ["GH_HOST", "GH_REPO"] {
            key.update([0]);
            key.update(
                std::env::var_os(name)
                    .unwrap_or_default()
                    .as_encoded_bytes(),
            );
        }
        let path =
            file.with_added_extension(format!("queue-login-{:x}.json", key.clone().finalize()));
        let lock = hold_github(&path).ok();
        self.with_fresh_token(command, |token| {
            let mut sign_in = QueueSignIn { key: key.clone(), token: Some(token.to_owned()) };
            let at = self.clock.now();
            let hash = || format!("{:x}", Sha256::digest(token));
            let login = if !replacement && lock.is_some()
                && let Ok(bytes) = std::fs::read(&path)
                && let Ok(kept) = serde_json::from_slice::<QueueLogin>(&bytes)
                && (SignedDuration::ZERO..KEEP_QUEUE_LOGIN).contains(&at.duration_since(kept.at))
                && kept.stable_token_hash.is_none_or(|previous| previous == hash())
            {
                kept.login
            } else {
                let Some(login) = self.queue_login(dir, &sign_in)? else {
                    return Ok(None);
                };
                let next = self.token(command)?;
                let kept = QueueLogin {
                    at,
                    login,
                    stable_token_hash: (next == token).then(hash),
                };
                if lock.is_some() && let Err(error) = write_github(&path, &kept) {
                    tracing::warn!(name: "issues.not_shared", path = %path.display(), why = %error, "issues.not_shared");
                }
                sign_in.token = Some(next);
                kept.login
            };
            sign_in.key.update([0]);
            sign_in.key.update(login);
            Ok(Some(sign_in))
        })
    }

    fn token(&self, command: &[String]) -> Result<String, ToolError> {
        let failed = || sign_in_failed("the command must print one token and exit successfully");
        let (program, args) = command.split_first().ok_or_else(invalid_settings)?;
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

    fn with_fresh_token<T, E: From<ToolError>>(
        &self,
        command: &[String],
        mut call: impl FnMut(&str) -> Result<Option<T>, E>,
    ) -> Result<T, E> {
        if let Some(answer) = call(&self.token(command)?)? {
            return Ok(answer);
        }
        call(&self.token(command)?)?
            .ok_or_else(|| sign_in_failed("GitHub refused the replacement token too").into())
    }

    pub(crate) fn with_token(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &str)],
        command: &[String],
        run: impl Fn(&[(&str, &str)]) -> Result<RanBytes, ToolError>,
    ) -> Result<RanBytes, ToolError> {
        self.with_fresh_token(command, |token| {
            let mut env = env.to_vec();
            env.extend(token_env(token));
            let mut ran = run(&env)?;
            crate::gh_log::ran(dir, args, self.about.as_deref(), ran.code);
            if refused_token(ran.code, refusal_in(&ran.stderr)) {
                return Ok(None);
            }
            hide_token(&mut ran.stdout, token.as_bytes());
            hide_token(&mut ran.stderr, token.as_bytes());
            Ok(Some(ran))
        })
    }

    pub fn session_gh(
        &self,
        args: &[&str],
    ) -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
        self.session_call(args, io::stdin(), io::stdout(), io::stderr())
    }

    fn session_call(
        &self,
        args: &[&str],
        mut stdin: impl Read,
        mut stdout: impl Write + Send,
        mut stderr: impl Write,
    ) -> Result<ExitCode, Box<dyn std::error::Error>> {
        let command = self
            .token_command
            .as_ref()
            .ok_or_else(|| sign_in_failed("no session token command was found"))?;
        let replay = args
            .iter()
            .any(|arg| matches!(*arg, "-" | "-F-") || arg.ends_with("@-") || arg.ends_with("=-"));
        let mut input = Vec::new();
        if replay {
            stdin.read_to_end(&mut input)?;
        }
        self.with_fresh_token(command, |token| {
            let mut child = Command::new(&self.program)
                .args(args)
                .envs(token_env(token))
                .stdin(if replay {
                    Stdio::piped()
                } else {
                    Stdio::inherit()
                })
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let forwarded = std::thread::scope(|scope| {
                if let Some(mut pipe) = child.stdin.take() {
                    let body = &input;
                    scope.spawn(move || {
                        let _ = pipe.write_all(body);
                    });
                }
                let out = child
                    .stdout
                    .take()
                    .ok_or_else(|| io::Error::other("no gh stdout"))?;
                let err = child
                    .stderr
                    .take()
                    .ok_or_else(|| io::Error::other("no gh stderr"))?;
                let printed = scope.spawn(|| forward(out, &mut stdout, token.as_bytes(), false));
                let refused = forward(err, &mut stderr, token.as_bytes(), true);
                printed
                    .join()
                    .unwrap_or_else(|e| std::panic::resume_unwind(e))?;
                refused
            });
            let code = child.wait()?.code();
            crate::gh_log::ran(Path::new("."), args, self.about.as_deref(), code);
            if refused_token(code, forwarded?) {
                return Ok(None);
            }
            Ok(Some(ExitCode::from(
                code.and_then(|code| u8::try_from(code).ok()).unwrap_or(1),
            )))
        })
    }

    pub fn sign_in_held(
        &self,
        dir: &Path,
        host: &str,
        lanes_env: &BTreeMap<String, String>,
    ) -> Result<HeldSignIn, ToolError> {
        if self.token_command.as_deref() == Some(&[]) {
            return Err(invalid_settings());
        }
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
    use super::{ExitCode, Gh, RemoteHost, forward, remote_host};

    fn signed_in() -> Gh {
        Gh {
            program: "sh".into(),
            token_command: Some(vec!["echo".into(), "synthetic-secret".into()]),
            ..Gh::on(crate::VirtualClock::new(jiff::Timestamp::UNIX_EPOCH))
        }
    }

    #[test]
    fn a_session_replays_piped_input_even_with_the_dash_attached_to_a_flag() {
        let body = b"the body\nwith binary data \xff";
        for flag in ["--body-file=-", "-F-", "--input=-", "-", "key=@-"] {
            let dir = tempfile::tempdir().unwrap();
            let saved = dir.path().join("first-body");
            let saved = saved.to_str().unwrap();
            let mut gh = signed_in();
            gh.token_command = Some(vec![
                "sh".into(),
                "-c".into(),
                r#"if test -e "$1"; then echo fresh; else echo expired; fi"#.into(),
                "token".into(),
                saved.into(),
            ]);
            let script = r#"
if test "$GH_TOKEN" = expired; then
    cat > "$1"
    echo "HTTP 401 $GH_TOKEN" >&2
    exit 1
fi
test "$GH_ENTERPRISE_TOKEN" = fresh && cat
"#;
            let mut output = Vec::new();
            let mut errors = Vec::new();
            let code = gh
                .session_call(
                    &["-c", script, "gh", saved, flag],
                    &body[..],
                    &mut output,
                    &mut errors,
                )
                .unwrap();
            assert_eq!(code, ExitCode::SUCCESS, "renew the session sign-in once");
            assert_eq!(
                std::fs::read(saved).unwrap(),
                body,
                "forward stdin for {flag}"
            );
            assert_eq!(output, body, "replay the same stdin for {flag}");
            assert!(!String::from_utf8_lossy(&errors).contains("expired"));
        }
    }

    #[test]
    fn a_session_shows_progress_and_finishes_even_after_the_factory_call_limit() {
        let mut gh = signed_in();
        gh.limit = std::time::Duration::from_millis(250);
        let progress = tempfile::NamedTempFile::new().unwrap();
        let file = progress.path().to_str().unwrap();
        let code = gh
            .session_call(
                &[
                    "-c",
                    r#"printf watching; sleep 0.5; test -s "$1""#,
                    "gh",
                    file,
                ],
                std::io::empty(),
                progress.as_file(),
                std::io::sink(),
            )
            .unwrap();
        assert_eq!(code, ExitCode::SUCCESS, "show progress before gh exits");
        assert_eq!(std::fs::read(file).unwrap(), b"watching");
    }

    #[test]
    fn a_token_and_a_refusal_can_each_straddle_reads_from_gh() {
        for both in [b"HTTP 401 secret".as_slice(), b"secret HTTP 401"] {
            for split in 1..both.len() {
                use std::io::Read;
                let input = both[..split].chain(&both[split..]);
                let mut shown = Vec::new();
                assert!(forward(input, &mut shown, b"secret", true).unwrap());
                assert!(!String::from_utf8_lossy(&shown).contains("secret"));
                assert_eq!(shown.len(), both.len());
            }
        }
    }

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
