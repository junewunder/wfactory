use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::pull_request::PullRequest;
use crate::{Answer, Refused, shows};

pub const MAIN: &str = "refs/heads/main";
const LOOKED_AT: &str = "known/looked-at";
const VIEWER: &str = r#"{"login":"keeper","__typename":"User"}"#;

pub struct GitHub {
    state: PathBuf,
    origin: PathBuf,
}

pub struct Entry {
    pub name: String,
    pub is_folder: bool,
}

impl GitHub {
    pub fn named_in(installed_at: &Path) -> Answer<GitHub> {
        let cannot = |why: &str| {
            Refused::because(format!(
                "the fake gh finds no state folder and origin in {installed_at:?}, which test_github::install writes: {why}"
            ))
        };
        let text =
            std::fs::read_to_string(installed_at).map_err(|error| cannot(&error.to_string()))?;
        let mut lines = text.lines().skip(1).map(PathBuf::from);
        match (lines.next(), lines.next()) {
            (Some(state), Some(origin)) => Ok(GitHub { state, origin }),
            _ => Err(cannot("it has fewer than three lines")),
        }
    }

    pub fn at(&self, name: &str) -> PathBuf {
        self.state.join(name)
    }

    pub fn has(&self, name: &str) -> bool {
        self.at(name).is_file()
    }

    pub fn bytes(&self, name: &str) -> Answer<Option<Vec<u8>>> {
        let path = self.at(name);
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Refused::because(format!(
                "the fake gh cannot read {}: {error}",
                path.display()
            ))),
        }
    }

    pub fn text(&self, name: &str) -> Answer<Option<String>> {
        let bytes = self.bytes(name)?;
        Ok(bytes.map(|bytes| {
            let text = String::from_utf8_lossy(&bytes);
            text.trim_end_matches('\n').to_owned()
        }))
    }

    pub fn text_or(&self, name: &str, otherwise: &str) -> Answer<String> {
        let text = self.text(name)?;
        Ok(text.unwrap_or_else(|| otherwise.to_owned()))
    }

    pub fn needed(&self, name: &str) -> Answer<String> {
        self.text(name)?.ok_or_else(|| self.lacks(name))
    }

    fn lacks(&self, name: &str) -> Refused {
        Refused::because(format!(
            "the fake gh needs {}, which is not there",
            self.at(name).display()
        ))
    }

    pub fn first_line(&self, name: &str) -> Answer<String> {
        Ok(first_line_of(&self.text_or(name, "")?))
    }

    pub fn write(&self, name: &str, text: &str) -> Answer {
        Ok(std::fs::write(self.at(name), text)?)
    }

    pub fn append(&self, name: &str, text: &str) -> Answer {
        let mut file = File::options()
            .append(true)
            .create(true)
            .open(self.at(name))?;
        Ok(file.write_all(text.as_bytes())?)
    }

    pub fn remove(&self, name: &str) -> Answer {
        match std::fs::remove_file(self.at(name)) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    pub fn makes_folder(&self, name: &str) -> Answer {
        Ok(std::fs::create_dir_all(self.at(name))?)
    }

    pub fn entries(&self, folder: &str) -> Answer<Vec<Entry>> {
        let read = match std::fs::read_dir(self.at(folder)) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            read => read?,
        };
        let mut entries = Vec::new();
        for entry in read {
            let entry = entry?;
            entries.push(Entry {
                name: entry.file_name().to_string_lossy().into_owned(),
                is_folder: entry.path().is_dir(),
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    pub fn files_in(&self, folder: &str) -> Answer<Vec<String>> {
        let entries = self.entries(folder)?.into_iter();
        let files = entries.filter(|entry| !entry.is_folder);
        Ok(files
            .map(|entry| format!("{folder}/{}", entry.name))
            .collect())
    }

    pub fn shows(&self, name: &str) -> Answer {
        shows(self.bytes(name)?.ok_or_else(|| self.lacks(name))?)
    }

    pub fn shows_if_there(&self, name: &str) -> Answer {
        shows(self.bytes(name)?.unwrap_or_default())
    }

    pub fn refuses_as_told_in(&self, name: &str) -> Answer {
        match self.bytes(name)? {
            Some(said) => Err(Refused::saying(said)),
            None => Ok(()),
        }
    }

    pub fn locked(&self) -> Answer<File> {
        let lock = File::options()
            .append(true)
            .create(true)
            .open(self.at("lock"))?;
        lock.lock()?;
        Ok(lock)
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
            .env("FAKE_GH_STATE", &self.state)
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

    pub fn commit_at(&self, reference: &str) -> Answer<Option<String>> {
        if let Ok(loose) = std::fs::read_to_string(self.origin.join(reference)) {
            return Ok(Some(first_line_of(&loose)));
        }
        let output = self
            .git()
            .args(["rev-parse", "--verify", "--quiet", reference])
            .output()?;
        let said = String::from_utf8_lossy(&output.stdout);
        Ok(output.status.success().then(|| said.trim().to_owned()))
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
        self.text_or("viewer", VIEWER)
    }

    pub fn now(&self) -> Answer<String> {
        Ok(match self.text("now")? {
            Some(now) => now,
            None => written_in_utc(SystemTime::now()),
        })
    }
}

fn first_line_of(text: &str) -> String {
    text.lines().next().unwrap_or_default().trim().to_owned()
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
