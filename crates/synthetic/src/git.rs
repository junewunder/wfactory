use std::path::Path;
use std::process::{Command, Stdio};

use crate::Error;

const WHO: &str = "synthetic";
const EMAIL: &str = "synthetic@localhost";
const WHEN: &str = "1800000000 +0000";

pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String, Error> {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(name);
        }
    }
    let output = command
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", WHO)
        .env("GIT_AUTHOR_EMAIL", EMAIL)
        .env("GIT_AUTHOR_DATE", WHEN)
        .env("GIT_COMMITTER_NAME", WHO)
        .env("GIT_COMMITTER_EMAIL", EMAIL)
        .env("GIT_COMMITTER_DATE", WHEN)
        .output()
        .map_err(|source| Error::GitUnstarted {
            args: args.join(" "),
            dir: dir.to_owned(),
            source,
        })?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        return Err(Error::GitFailed {
            args: args.join(" "),
            dir: dir.to_owned(),
            said: format!("{stdout}{}", String::from_utf8_lossy(&output.stderr))
                .trim()
                .to_owned(),
        });
    }
    Ok(stdout.trim().to_owned())
}
