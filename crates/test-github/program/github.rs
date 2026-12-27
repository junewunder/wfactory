use std::io::Write;
use std::ops::Deref;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::json::{object, text};
use crate::pull_request::PullRequest;
use crate::state::{State, first_line_of};
use crate::{Answer, Refused};

pub const MAIN: &str = "refs/heads/main";
const LOOKED_AT: &str = "known/looked-at";
const VIEWER: &str = r#"{"login":"keeper","__typename":"User"}"#;

pub struct GitHub {
    state: State,
    origin: PathBuf,
    pub login: Option<String>,
}

impl Deref for GitHub {
    type Target = State;

    fn deref(&self) -> &State {
        &self.state
    }
}

impl GitHub {
    pub fn new(state: State, origin: PathBuf, login: Option<String>) -> GitHub {
        GitHub {
            state,
            origin,
            login,
        }
    }

    pub fn runs_the_hook_before(&self, group: &str, verb: &str) -> Answer {
        let hook = self.at(&format!("before-{group}-{verb}"));
        let can_run = std::fs::metadata(&hook)
            .is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0);
        let ran = self.at(&format!("before-{group}-{verb}.ran"));
        if !can_run || std::fs::rename(&hook, &ran).is_err() {
            return Ok(());
        }
        let ended = Command::new(&ran)
            .env("FAKE_GH_STATE", &self.state.0)
            .env("FAKE_GH_ORIGIN", &self.origin)
            .stdout(Stdio::from(std::io::stderr()))
            .status()?;
        if ended.success() {
            return Ok(());
        }
        Err(Refused::saying("").ending_as(ended))
    }

    fn git(&self) -> Command {
        let mut git = Command::new("git");
        git.arg("--git-dir").arg(&self.origin);
        git
    }

    pub fn git_agrees(&self, arguments: &[&str]) -> Answer<bool> {
        let output = self.git().args(arguments).output()?;
        Ok(output.status.success())
    }

    pub fn git_says(&self, arguments: &[&str]) -> Answer<String> {
        let output = self
            .git()
            .args(arguments)
            .stderr(Stdio::inherit())
            .output()?;
        if !output.status.success() {
            let why = format!("the fake gh failed: git {}", arguments.join(" "));
            return Err(Refused::because(why).ending_as(output.status));
        }
        let said = String::from_utf8_lossy(&output.stdout);
        Ok(said.trim_end_matches('\n').to_owned())
    }

    pub fn git_finds(&self, arguments: &[&str]) -> Answer<Option<String>> {
        let output = self.git().args(arguments).output()?;
        let said = String::from_utf8_lossy(&output.stdout);
        Ok(output.status.success().then(|| said.trim().to_owned()))
    }

    pub fn object_and_its_kind(&self, named: &str) -> Answer<Option<(String, String)>> {
        let mut looks = self
            .git()
            .args(["cat-file", "--batch-check=%(objectname) %(objecttype)"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        if let Some(mut asked) = looks.stdin.take() {
            writeln!(asked, "{named}")?;
        }
        let said = looks.wait_with_output()?;
        let said = String::from_utf8_lossy(&said.stdout);
        let (object, kind) = said.trim_end().rsplit_once(' ').unwrap_or_default();
        let is_there = !kind.is_empty() && kind != "missing" && kind != "ambiguous";
        Ok(is_there.then(|| (object.to_owned(), kind.to_owned())))
    }

    pub fn commit_at(&self, reference: &str) -> Answer<Option<String>> {
        if let Ok(loose) = std::fs::read_to_string(self.origin.join(reference)) {
            return Ok(Some(first_line_of(&loose)));
        }
        if !self.origin.join("packed-refs").exists() {
            return Ok(None);
        }
        self.git_finds(&["rev-parse", "--verify", "--quiet", reference])
    }

    pub fn refuses_to_guess_the_repository(&self) -> Answer {
        let Some(project) = self.text("project")? else {
            return Ok(());
        };
        let named = std::env::var("GH_REPO").unwrap_or_default();
        if named == project.trim() {
            return Ok(());
        }
        Err(Refused::because(format!(
            "the checkout has remotes of several repositories, and GH_REPO names {named:?}, not {project:?}"
        )))
    }

    pub fn fetched_from_fork(&self, owner: &str, branch: &str) -> Answer<Option<String>> {
        let Some(fork) = self.text(&format!("forks/{owner}"))? else {
            return Ok(None);
        };
        let kept = format!("refs/forks/{owner}/{branch}");
        let refspec = format!("+refs/heads/{branch}:{kept}");
        if !self.git_agrees(&["fetch", "-q", fork.trim(), &refspec])? {
            return Ok(None);
        }
        self.commit_at(&kept)
    }

    pub fn main(&self) -> Answer<String> {
        self.commit_at(MAIN)?
            .ok_or_else(|| Refused::because("the fake gh finds no main branch in the origin"))
    }

    pub fn pull_requests(&self) -> Answer<Vec<PullRequest<'_>>> {
        let entries = self.entries("pr")?.into_iter();
        let folders = entries.filter(|entry| entry.is_folder);
        Ok(folders
            .map(|folder| PullRequest::new(self, &folder.name))
            .collect())
    }

    pub fn notices_pushed_merges(&self) -> Answer {
        if !self.has("notices-pushed-merges") {
            return Ok(());
        }
        let mut looked_at = self.main()?;
        let mut open = Vec::new();
        for pull_request in self.pull_requests()? {
            if !pull_request.is_open()? {
                continue;
            }
            let head = pull_request.head()?;
            if !head.is_empty() {
                looked_at = format!("{looked_at} {head}");
                open.push((head, pull_request));
            }
        }
        if open.is_empty() || self.first_line(LOOKED_AT)? == looked_at {
            return Ok(());
        }
        let merges = self.git_says(&["rev-list", "--merges", "--parents", MAIN])?;
        for (head, pull_request) in open {
            let merged_it = merges.lines().rev().find_map(|line| {
                let mut commits = line.split(' ');
                let merge = commits.next()?;
                (commits.nth(1) == Some(head.as_str())).then_some(merge)
            });
            if let Some(merge) = merged_it {
                pull_request.is_merged_by(merge)?;
            }
        }
        self.makes_folder("known")?;
        self.write(LOOKED_AT, &(looked_at + "\n"))
    }

    pub fn viewer(&self) -> Answer<String> {
        if let Some(login) = &self.login {
            return Ok(object([("login", text(login)), ("__typename", text("User"))]).to_string());
        }
        self.text_or("viewer", VIEWER)
    }

    pub fn now(&self) -> Answer<String> {
        Ok(match self.text("now")? {
            Some(now) => now,
            None => written_in_utc(SystemTime::now()),
        })
    }
}

fn written_in_utc(time: SystemTime) -> String {
    let since = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let (mut day, second) = (since / 86_400, since % 86_400);
    let mut year = 1970;
    let is_leap = |year: u64| year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in = |year| if is_leap(year) { 366 } else { 365 };
    while day >= days_in(year) {
        day -= days_in(year);
        year += 1;
    }
    let february = days_in(year) - 337;
    let mut month = 1;
    for days in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30] {
        if day < days {
            break;
        }
        day -= days;
        month += 1;
    }
    let (hour, minute) = (second / 3600, second / 60 % 60);
    format!(
        "{year}-{month:02}-{:02}T{hour:02}:{minute:02}:{:02}Z",
        day + 1,
        second % 60
    )
}
