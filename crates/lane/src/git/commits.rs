use std::collections::BTreeMap;
use std::path::Path;

use sha2::{Digest, Sha256};

use super::{AUTHOR, Git, Ran, ToolError, failed};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Commits {
    #[default]
    Wf,
    Operator {
        model: String,
        sign_off: bool,
    },
}

impl Commits {
    pub fn check(&self, root: &Path) -> Result<(), ToolError> {
        Git::limited_to(crate::DEFAULT_GIT_LIMIT)
            .with_commits(self)
            .check_commits(root)
            .map(drop)
    }
}

pub(super) struct Committer<'a>(Option<Operator<'a>>);

struct Operator<'a> {
    name: String,
    email: String,
    model: &'a str,
    sign_off: bool,
    sign: bool,
}

impl<'s> Git<'s> {
    pub fn check_commits_in(
        self,
        root: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<bool, ToolError> {
        Git {
            environment: Some(env),
            ..self
        }
        .check_commits(root)
    }

    fn check_commits(&self, root: &Path) -> Result<bool, ToolError> {
        let signs = self.committer(root)?.signs();
        if signs {
            self.commit_tree(root, "HEAD^{tree}", &[], "Check commit signing", None)?;
        }
        Ok(signs)
    }

    pub fn with_commits<'a>(self, commits: &'a Commits) -> Git<'a>
    where
        's: 'a,
    {
        Git { commits, ..self }
    }

    pub(super) fn committer(&self, dir: &Path) -> Result<Committer<'_>, ToolError> {
        let Commits::Operator { model, sign_off } = self.commits else {
            return Ok(Committer(None));
        };
        let required = |key: &str| {
            let args = ["config", "--get", key];
            let mut ran = self.ran(dir, &args)?;
            let value = ran.stdout.trim();
            if ran.code == Some(0) && !value.is_empty() && !value.contains(['\n', '\r', '<', '>']) {
                return Ok(value.to_owned());
            }
            ran.stderr = format!(
                "set {key} with git config in the checkout before committing as the operator"
            );
            Err(failed(dir, &args, &ran))
        };
        Ok(Committer(Some(Operator {
            name: required("user.name")?,
            email: required("user.email")?,
            model,
            sign_off: *sign_off,
            sign: self.signs_commits(dir)?,
        })))
    }

    fn signs_commits(&self, dir: &Path) -> Result<bool, ToolError> {
        Ok(self.run(
            dir,
            &[
                "config",
                "--bool",
                "--default=false",
                "--get",
                "commit.gpgsign",
            ],
        )? == "true")
    }

    pub fn commit_staged(&self, dir: &Path, message: &str) -> Result<(), ToolError> {
        let by = self.committer(dir)?;
        let message = by.message(message);
        let mut args = by.args();
        args.extend(["commit", "-q", "-m", &message]);
        self.run_commit(dir, &args, &by.env()).map(drop)
    }

    pub(crate) fn amend(&self, dir: &Path) -> Result<(), ToolError> {
        let by = self.committer(dir)?;
        let mut args = by.args();
        args.extend(["commit", "-q", "--amend", "--no-edit"]);
        self.run_commit(dir, &args, &by.env()).map(drop)
    }

    pub(crate) fn merge(
        &self,
        dir: &Path,
        other: &str,
        message: Option<&str>,
    ) -> Result<Ran, ToolError> {
        let by = self.committer(dir)?;
        let mut args = by.args();
        args.extend(["merge", "-q"]);
        let text;
        if let Some(message) = message {
            text = by.message(message);
            args.extend(["--no-ff", "-m", &text]);
        } else {
            args.push("--no-edit");
            if by.0.is_some() {
                text = by.message(&format!("Merge {other}"));
                args.extend(["-m", &text]);
            }
        }
        args.push(other);
        self.ran_retrying(dir, &args, &by.env())
    }

    fn run_commit(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Result<String, ToolError> {
        let ran = self.ran_retrying(dir, args, env)?;
        if ran.code != Some(0) {
            return Err(failed(dir, args, &ran));
        }
        Ok(ran.stdout.trim().to_owned())
    }

    pub fn signing_settings_digest(&self, dir: &Path) -> Result<Option<String>, ToolError> {
        if matches!(self.commits, Commits::Wf) || !self.signs_commits(dir)? {
            return Ok(None);
        }
        let keys = r"^(commit\.gpgsign|user\.signingkey|gpg\.(format|program|ssh\.defaultkeycommand|[a-z]+\.program))$";
        let settings = self.bytes(dir, &["config", "--null", "--get-regexp", keys], None)?;
        Ok(Some(format!("{:x}", Sha256::digest(settings))))
    }

    pub fn matches_commit(
        &self,
        dir: &Path,
        commit: &str,
        tree: &str,
        message: &str,
    ) -> Result<bool, ToolError> {
        let by = self.committer(dir)?;
        let raw = self.run(dir, &["cat-file", "commit", commit])?;
        let Some((headers, body)) = raw.split_once("\n\n") else {
            return Ok(false);
        };
        if !headers.starts_with(&format!("tree {tree}\n")) || body != by.message(message) {
            return Ok(false);
        }
        let Some(op) = by.0 else {
            return Ok(true);
        };
        let identity = format!("{} <{}>", op.name, op.email);
        let matches = |role: &str| {
            let prefix = format!("{role} {identity} ");
            headers.lines().any(|line| line.starts_with(&prefix))
        };
        let signed = headers
            .lines()
            .any(|line| line.starts_with("gpgsig ") || line.starts_with("gpgsig-sha256 "));
        Ok(matches("author") && matches("committer") && signed == op.sign)
    }

    pub fn commit_tree(
        &self,
        dir: &Path,
        tree: &str,
        parents: &[&str],
        message: &str,
        date: Option<&str>,
    ) -> Result<String, ToolError> {
        let by = self.committer(dir)?;
        let mut args = by.tree_args(tree, parents.iter().copied());
        let message = by.message(message);
        args.extend(["-m", &message]);
        let mut env = by.env();
        if let Some(date) = date {
            env.extend([("GIT_AUTHOR_DATE", date), ("GIT_COMMITTER_DATE", date)]);
        }
        self.run_commit(dir, &args, &env)
    }

    pub(crate) fn rewrite_signed(
        &self,
        dir: &Path,
        commit: &str,
        tree: &str,
        parents: &[String],
        message: &[u8],
    ) -> Result<Option<String>, ToolError> {
        let by = self.committer(dir)?;
        if !by.signs() {
            return Ok(None);
        }
        let author = self.run(
            dir,
            &[
                "show",
                "-s",
                "--no-show-signature",
                "--format=%an%x00%ae%x00%aI",
                commit,
            ],
        )?;
        let mut fields = author.split('\0');
        let mut env = by.env();
        env.extend([
            ("GIT_AUTHOR_NAME", fields.next().unwrap_or_default()),
            ("GIT_AUTHOR_EMAIL", fields.next().unwrap_or_default()),
            ("GIT_AUTHOR_DATE", fields.next().unwrap_or_default()),
        ]);
        let args = by.tree_args(tree, parents.iter().map(String::as_str));
        let made = self.bytes_with(dir, &args, &env, Some(message))?;
        Ok(Some(String::from_utf8_lossy(&made).trim().to_owned()))
    }
}

impl Committer<'_> {
    fn signs(&self) -> bool {
        self.0.as_ref().is_some_and(|op| op.sign)
    }

    pub(super) fn args(&self) -> Vec<&'static str> {
        if self.0.is_none() {
            AUTHOR.to_vec()
        } else {
            Vec::new()
        }
    }

    fn tree_args<'a>(&self, tree: &'a str, parents: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
        let mut args = self.args();
        args.push("commit-tree");
        if self.signs() {
            args.push("-S");
        }
        args.push(tree);
        for parent in parents {
            args.extend(["-p", parent]);
        }
        args
    }

    pub(super) fn env(&self) -> Vec<(&'static str, &str)> {
        let Some(op) = &self.0 else { return Vec::new() };
        vec![
            ("GIT_AUTHOR_NAME", &op.name),
            ("GIT_AUTHOR_EMAIL", &op.email),
            ("GIT_COMMITTER_NAME", &op.name),
            ("GIT_COMMITTER_EMAIL", &op.email),
        ]
    }

    fn message(&self, message: &str) -> String {
        let Some(op) = &self.0 else {
            return message.to_owned();
        };
        let mut text = message.trim_end().to_owned();
        let claim = text
            .rsplit_once("\n\n")
            .map(|(_, tail)| tail)
            .filter(|tail| tail.starts_with("Wf-Claim: "))
            .unwrap_or_default();
        let model = op.model.split_whitespace().collect::<Vec<_>>().join(" ");
        let sign_off = format!("Signed-off-by: {} <{}>", op.name, op.email);
        let has_model = claim.lines().any(|line| line.starts_with("Wf-Model: "));
        let signed_off = claim.lines().any(|line| line == sign_off);
        if claim.is_empty() {
            text.push('\n');
        }
        if !has_model {
            text.push_str(&format!("\nWf-Model: {model}"));
        }
        if op.sign_off && !signed_off {
            text.push('\n');
            text.push_str(&sign_off);
        }
        text
    }
}
