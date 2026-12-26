use crate::github::{GitHub, MAIN};
use crate::held_issues;
use crate::json::Json;
use crate::words::quoted;
use crate::{Answer, Refused};

const PROJECT: &str = "o/r";
const PROJECT_OWNER: &str = "o";
const WENT_WELL: [&str; 3] = ["SUCCESS", "NEUTRAL", "SKIPPED"];
const PASSED: &str = r#""state":"SUCCESS""#;

#[derive(Clone)]
pub struct PullRequest<'a> {
    github: &'a GitHub,
    pub number: String,
}

impl PullRequest<'_> {
    pub fn new<'a>(github: &'a GitHub, number: &str) -> PullRequest<'a> {
        let number = number.to_owned();
        PullRequest { github, number }
    }

    pub fn file(&self, name: &str) -> String {
        format!("pr/{}/{name}", self.number)
    }

    pub fn has(&self, name: &str) -> bool {
        self.github.has(&self.file(name))
    }

    pub fn text(&self, name: &str) -> Answer<String> {
        self.github.text_or(&self.file(name), "")
    }

    pub fn list(&self, name: &str) -> Answer<String> {
        self.github.text_or(&self.file(name), "[]")
    }

    pub fn write(&self, name: &str, text: &str) -> Answer {
        self.github.write(&self.file(name), text)
    }

    pub fn base(&self) -> Answer<String> {
        self.github.text_or(&self.file("base"), "main")
    }

    pub fn author(&self) -> Answer<String> {
        self.github.text_or(&self.file("author"), "keeper")
    }

    pub fn merge_state(&self) -> Answer<String> {
        let state = match self.mergeable()?.as_str() {
            _ if !self.is_open()? => "UNKNOWN",
            "UNKNOWN" => "UNKNOWN",
            "CONFLICTING" => "DIRTY",
            _ if self.has("draft") => "DRAFT",
            _ if !self.is_reviewed_enough()? => "BLOCKED",
            _ if self.has_checks_that_did_not_pass()? => "UNSTABLE",
            _ => "CLEAN",
        };
        Ok(state.to_owned())
    }

    pub fn is_reviewed_enough(&self) -> Answer<bool> {
        Ok(["", "APPROVED"].contains(&self.review_decision()?.as_str()))
    }

    fn has_checks_that_did_not_pass(&self) -> Answer<bool> {
        let Json::List(checks) = Json::read(&self.checks(&self.head()?)?)? else {
            return Ok(false);
        };
        Ok(checks.iter().any(|check| {
            let ended = check.get("conclusion").or(check.get("state"));
            ended.is_none_or(|ended| !WENT_WELL.contains(&ended.plain().as_str()))
        }))
    }

    pub fn review_decision(&self) -> Answer<String> {
        self.text("review_decision")
    }

    pub fn is_there(&self) -> bool {
        self.github.at(&format!("pr/{}", self.number)).is_dir()
    }

    pub fn is_open(&self) -> Answer<bool> {
        Ok(self.text("state")? == "OPEN")
    }

    pub fn is_merged_by(&self, merge: &str) -> Answer {
        self.write("merged_head", &format!("{}\n", self.head()?))?;
        self.write("merge_commit", &format!("{merge}\n"))?;
        self.write("state", "MERGED\n")?;
        self.write("merged_at", &format!("{}\n", self.github.now()?))?;
        held_issues::close_named_in(self.github, &self.text("body")?)
    }

    pub fn url(&self) -> Answer<String> {
        let repository = self.repository()?;
        Ok(format!(
            "https://github.test/{repository}/pull/{}",
            self.number
        ))
    }

    fn repository(&self) -> Answer<String> {
        self.github.text_or(&self.file("repository"), PROJECT)
    }

    pub fn in_project(&self) -> Answer<bool> {
        Ok(self.repository()?.eq_ignore_ascii_case(PROJECT))
    }

    pub fn branch(&self) -> Answer<String> {
        self.text("branch")
    }

    pub fn head_owner(&self) -> Answer<String> {
        self.github
            .text_or(&self.file("head_owner"), PROJECT_OWNER)
            .map(|owner| owner.trim().to_owned())
    }

    pub fn is_from_a_fork(&self) -> bool {
        self.has("fork") || self.has("head_owner")
    }

    pub fn commit(&self) -> Answer<Option<String>> {
        let branch = self.branch()?;
        if self.has("head_owner") {
            return self.github.fetched_from_fork(&self.head_owner()?, &branch);
        }
        self.github.commit_at(&format!("refs/heads/{branch}"))
    }

    pub fn head(&self) -> Answer<String> {
        let of_a_fork = self.github.first_line(&self.file("fork"))?;
        if !of_a_fork.is_empty() {
            return Ok(of_a_fork);
        }
        Ok(self.commit()?.unwrap_or_default())
    }

    pub fn head_once_merged(&self) -> Answer<String> {
        match self.github.text(&self.file("merged_head"))? {
            Some(head) => Ok(head),
            None => self.head(),
        }
    }

    pub fn created(&self) -> Answer<String> {
        match self.github.text(&self.file("created"))? {
            Some(created) => Ok(created),
            None => self.github.now(),
        }
    }

    pub fn closed(&self) -> Answer<String> {
        let closed = self.github.text(&self.file("closed"))?;
        Ok(closed.map_or_else(|| String::from("null"), |at| quoted(&at)))
    }

    pub fn merge(&self) -> Answer<String> {
        let merge = self.text("merge_commit")?;
        Ok(if merge.is_empty() {
            String::from("null")
        } else {
            format!(r#"{{"oid":"{merge}"}}"#)
        })
    }

    pub fn mergeable(&self) -> Answer<String> {
        if let Some(told) = self.github.text(&self.file("mergeable"))? {
            return Ok(told);
        }
        if self.has("undecided") {
            self.github.remove(&self.file("undecided"))?;
            return Ok(String::from("UNKNOWN"));
        }
        let main = self.github.main()?;
        let Some(branch) = self.commit()? else {
            return Ok(String::from("CONFLICTING"));
        };
        let known = format!("known/{main}.{branch}");
        if let Some(known) = self.github.text(&known)? {
            return Ok(known);
        }
        let merges = ["merge-tree", "--write-tree", &main, &branch];
        let found = if self.github.git_agrees(&merges)? {
            "MERGEABLE"
        } else {
            "CONFLICTING"
        };
        self.github.makes_folder("known")?;
        self.github.write(&known, &format!("{found}\n"))?;
        Ok(found.to_owned())
    }

    fn passed(&self) -> Answer<bool> {
        let statuses = format!("statuses/{}", self.head()?);
        for status in self.github.files_in(&statuses)? {
            if self.github.needed(&status)?.contains(PASSED) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn is_held(&self) -> Answer<bool> {
        for together in self.github.files_in("held")? {
            let branches = self.github.needed(&together)?;
            let branches: Vec<&str> = branches.lines().collect();
            if !branches.contains(&self.branch()?.as_str()) {
                continue;
            }
            let mut passed = 0;
            for other in self.github.pull_requests()? {
                if branches.contains(&other.branch()?.as_str()) && other.passed()? {
                    passed += 1;
                }
            }
            if passed < branches.len() {
                return Ok(true);
            }
            self.github.remove(&together)?;
        }
        Ok(false)
    }

    pub fn checks(&self, head: &str) -> Answer<String> {
        if self.is_held()? {
            return Ok(String::from("[]"));
        }
        let on_the_head = self.github.text(&self.file(&format!("checks.{head}")))?;
        let told = match on_the_head {
            Some(told) => told,
            None => self.github.text_or("checks", "[]")?,
        };
        let told = told.strip_prefix('[').unwrap_or(&told);
        let told = told.strip_suffix(']').unwrap_or(told);
        let mut checks = vec![told.to_owned()];
        for status in self.github.files_in(&format!("statuses/{head}"))? {
            checks.push(self.github.first_line(&status)?);
        }
        checks.retain(|check| !check.is_empty());
        Ok(format!("[{}]", checks.join(",")))
    }

    pub fn merges(&self, squashes: bool, body: Option<&str>) -> Answer {
        let github = self.github;
        let main = github.main()?;
        let branch = self.commit()?.ok_or_else(|| {
            Refused::because(format!(
                "the branch of pull request {} is gone",
                self.number
            ))
        })?;
        let tree = github.git_says(&["merge-tree", "--write-tree", &main, &branch])?;
        let mut commits = vec!["-c", "user.name=gh", "-c", "user.email=gh@test"];
        commits.extend(["commit-tree", &tree, "-p", &main]);
        let message = if squashes {
            if tree == github.git_says(&["rev-parse", &format!("{main}^{{tree}}")])? {
                return Err(Refused::because("nothing to commit"));
            }
            format!("squashed pull request {}", self.number)
        } else {
            commits.extend(["-p", &branch]);
            format!("merge pull request {}", self.number)
        };
        commits.extend(["-m", &message]);
        if let Some(body) = body {
            commits.extend(["-m", body]);
        }
        let merge = github.git_says(&commits)?;
        github.git_says(&["update-ref", MAIN, &merge, &main])?;
        self.is_merged_by(&merge)
    }
}
