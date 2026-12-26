use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::git::{Git, ToolError};

pub const BASE_COMMITS_PER_FILE: usize = 10;
pub const BASE_COMMITS_IN_ALL: usize = 40;
pub const BASE_COMMIT_SUBJECT_CHARS: usize = 200;
pub const BASE_COMMIT_BODY_CHARS: usize = 400;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseCommits {
    pub file: String,
    pub newest: Vec<BaseCommit>,
    pub left_out: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseCommit {
    pub commit: String,
    pub subject: String,
    pub body: String,
}

pub(crate) fn of_the_merge_under_way(
    git: &Git,
    dir: &Path,
    conflicted: &[String],
) -> Result<Vec<BaseCommits>, ToolError> {
    let renames = renames_on_either_side(git, dir)?;
    let share = (BASE_COMMITS_IN_ALL / conflicted.len().max(1)).clamp(1, BASE_COMMITS_PER_FILE);
    let mut room = BASE_COMMITS_IN_ALL;
    let mut found = Vec::new();
    for file in conflicted {
        let earlier_names = renames
            .iter()
            .filter(|(_, new)| new == file)
            .map(|(old, _)| old.as_str());
        let mut args = vec![
            "--literal-pathspecs",
            "log",
            "-z",
            "--no-show-signature",
            "--format=%h%n%s%n%b",
            "HEAD..MERGE_HEAD",
            "--",
            file,
        ];
        args.extend(earlier_names);
        let log = git.run(dir, &args)?;
        let changed: Vec<&str> = log.split('\0').filter(|entry| !entry.is_empty()).collect();
        if changed.is_empty() {
            continue;
        }
        let listed = changed.len().min(share).min(room);
        room -= listed;
        found.push(BaseCommits {
            file: file.clone(),
            newest: changed.iter().take(listed).copied().map(read).collect(),
            left_out: changed.len() - listed,
        });
    }
    Ok(found)
}

fn renames_on_either_side(git: &Git, dir: &Path) -> Result<Vec<(String, String)>, ToolError> {
    let mut renames = Vec::new();
    for side in ["HEAD...MERGE_HEAD", "MERGE_HEAD...HEAD"] {
        let listed = git.run(
            dir,
            &[
                "diff",
                "-z",
                "--name-status",
                "--find-renames",
                "--diff-filter=R",
                side,
            ],
        )?;
        let mut fields = listed.split('\0');
        while let (Some(_), Some(old), Some(new)) = (fields.next(), fields.next(), fields.next()) {
            renames.push((old.to_owned(), new.to_owned()));
        }
    }
    Ok(renames)
}

fn read(entry: &str) -> BaseCommit {
    let mut parts = entry.splitn(3, '\n');
    let mut next = || parts.next().unwrap_or_default().trim();
    BaseCommit {
        commit: next().to_owned(),
        subject: start_of(next(), BASE_COMMIT_SUBJECT_CHARS),
        body: start_of(next(), BASE_COMMIT_BODY_CHARS),
    }
}

pub(crate) fn start_of(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.to_owned();
    }
    let kept: String = text.chars().take(chars).collect();
    format!("{}…", kept.trim_end())
}

pub(crate) fn listed_under_each_file(conflicted: &[String], found: &[BaseCommits]) -> String {
    let mut lines = Vec::new();
    for file in conflicted {
        lines.push(format!("- {file}"));
        if let Some(commits) = found.iter().find(|commits| commits.file == *file) {
            commits.push_lines(&mut lines);
        }
    }
    lines.join("\n")
}

impl BaseCommits {
    fn push_lines(&self, lines: &mut Vec<String>) {
        lines.push(String::from(
            "  Commits on the branch it lands on that changed this file since the two parted, newest first:",
        ));
        for commit in &self.newest {
            lines.push(format!("  - {} {}", commit.commit, commit.subject));
            lines.extend(
                commit
                    .body
                    .lines()
                    .filter(|line| !line.trim().is_empty())
                    .map(|line| format!("      {line}")),
            );
        }
        if self.left_out > 0 {
            lines.push(format!("  - older commits left out: {}", self.left_out));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use super::{
        BASE_COMMIT_BODY_CHARS, BASE_COMMITS_IN_ALL, BASE_COMMITS_PER_FILE, listed_under_each_file,
        of_the_merge_under_way, start_of,
    };
    use crate::git::{AUTHOR, Git};

    const GIT: Git = Git::limited_to(Duration::from_secs(60));
    const TEN_LINES: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";

    fn git(dir: &Path, args: &[&str]) {
        GIT.run(dir, &[&AUTHOR[..], args].concat()).unwrap();
    }

    fn commit(dir: &Path, files: &[&str], content: &str, message: &str) {
        for file in files {
            std::fs::write(dir.join(file), content).unwrap();
        }
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", message]);
    }

    fn parted(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        commit(dir.path(), files, TEN_LINES, "before they parted");
        git(dir.path(), &["branch", "ours"]);
        dir
    }

    fn told_after_merging_main(dir: &Path, conflicted: &[&str]) -> String {
        let merge = [&AUTHOR[..], &["merge", "-q", "main"]].concat();
        assert_eq!(GIT.ran(dir, &merge).unwrap().code, Some(1));
        let conflicted: Vec<String> = conflicted.iter().map(|file| (*file).to_owned()).collect();
        let found = of_the_merge_under_way(&GIT, dir, &conflicted).unwrap();
        listed_under_each_file(&conflicted, &found)
    }

    #[test]
    fn a_file_the_pull_request_renamed_lists_the_base_commits_made_under_its_old_name() {
        let dir = parted(&["old.txt"]);
        let dir = dir.path();
        let base = TEN_LINES.replace("5\n", "base\n");
        commit(dir, &["old.txt"], &base, "say base");
        git(dir, &["checkout", "-q", "ours"]);
        git(dir, &["mv", "old.txt", "new.txt"]);
        let ours = TEN_LINES.replace("5\n", "ours\n");
        commit(dir, &["new.txt"], &ours, "move it");
        let told = told_after_merging_main(dir, &["new.txt"]);
        assert!(told.contains("say base"), "{told}");
        assert!(!told.contains("move it"), "{told}");
        assert!(!told.contains("before they parted"), "{told}");
    }

    #[test]
    fn a_name_git_would_quote_or_read_as_a_pattern_lists_only_its_own_commits() {
        let dir = parted(&["é[a].txt", "éa.txt"]);
        let dir = dir.path();
        commit(dir, &["éa.txt"], "another", "touch another");
        commit(dir, &["é[a].txt"], "base", "touch the pattern");
        git(dir, &["checkout", "-q", "ours"]);
        commit(dir, &["é[a].txt"], "ours", "ours");
        let told = told_after_merging_main(dir, &["é[a].txt"]);
        assert!(told.contains("touch the pattern"), "{told}");
        assert!(!told.contains("touch another"), "{told}");
    }

    #[test]
    fn many_conflicted_files_share_one_bound() {
        let names: Vec<String> = (0..BASE_COMMITS_IN_ALL / 2)
            .map(|n| format!("{n}.txt"))
            .collect();
        let files: Vec<&str> = names.iter().map(String::as_str).collect();
        let dir = parted(&files);
        let dir = dir.path();
        for n in 0..BASE_COMMITS_PER_FILE {
            commit(dir, &files, &format!("base {n}"), &format!("touch all {n}"));
        }
        git(dir, &["checkout", "-q", "ours"]);
        commit(dir, &files, "ours", "ours");
        let told = told_after_merging_main(dir, &files);
        assert_eq!(told.matches("touch all").count(), BASE_COMMITS_IN_ALL);
        let left_out = format!("older commits left out: {}", BASE_COMMITS_PER_FILE - 2);
        assert_eq!(told.matches(&left_out).count(), files.len(), "{told}");
    }

    #[test]
    fn a_long_body_is_cut_between_characters() {
        let kept = "é".repeat(BASE_COMMIT_BODY_CHARS);
        assert_eq!(start_of(&kept, BASE_COMMIT_BODY_CHARS), kept);
        assert_eq!(
            start_of(&format!("{kept}é"), BASE_COMMIT_BODY_CHARS),
            format!("{kept}…")
        );
    }

    #[test]
    fn a_sync_recorded_without_base_commits_still_lists_its_files_as_it_did() {
        let files = [String::from("a.txt"), String::from("b.txt")];
        assert_eq!(listed_under_each_file(&files, &[]), "- a.txt\n- b.txt");
    }
}
