use std::path::Path;

use wf::report::shell::RanIn;

use super::flags::Flags;
use super::tree::HEAD;
use super::{Place, Sending};
use crate::git::Git;

struct Command {
    group: &'static str,
    names: &'static [&'static str],
    flags: Flags,
    files_from_operand: Option<usize>,
}

const WRITES: Flags = Flags {
    text: &["--title", "-t", "--body", "-b"],
    file: &["--body-file", "-F"],
    other_with_a_value: &[
        "--repo",
        "-R",
        "--assignee",
        "-a",
        "--label",
        "-l",
        "--milestone",
        "-m",
        "--project",
        "-p",
        "--template",
        "-T",
        "--base",
        "-B",
        "--head",
        "-H",
        "--reviewer",
        "-r",
        "--recover",
        "--add-label",
        "--remove-label",
        "--add-assignee",
        "--remove-assignee",
        "--add-project",
        "--remove-project",
        "--add-reviewer",
        "--remove-reviewer",
    ],
};
const ANSWERS: Flags = Flags {
    text: &["--body", "-b"],
    file: &["--body-file", "-F"],
    other_with_a_value: &["--repo", "-R"],
};
const MERGES: Flags = Flags {
    text: &["--subject", "-t", "--body", "-b"],
    file: &["--body-file", "-F"],
    other_with_a_value: &[
        "--repo",
        "-R",
        "--author-email",
        "-A",
        "--match-head-commit",
    ],
};
const CLOSES: Flags = Flags {
    text: &["--comment", "-c"],
    file: &[],
    other_with_a_value: &["--repo", "-R", "--reason", "-r", "--duplicate-of"],
};
const RELEASES: Flags = Flags {
    text: &["--title", "-t", "--notes", "-n"],
    file: &["--notes-file", "-F"],
    other_with_a_value: &[
        "--repo",
        "-R",
        "--target",
        "--discussion-category",
        "--notes-start-tag",
        "--tag",
    ],
};
const GISTS: Flags = Flags {
    text: &["--desc", "-d"],
    file: &["--add", "-a"],
    other_with_a_value: &["--filename", "-f", "--remove", "-r"],
};

const NAMES_THE_REPOSITORY: [&str; 2] = ["--repo", "-R"];
const NAMES_THE_BRANCH: [&str; 2] = ["--head", "-H"];
const REPOSITORY_FROM_OUTSIDE: &str = "GH_REPO";
const GITHUB: &str = "github.com";

const SENDS: [Command; 8] = [
    Command {
        group: "issue",
        names: &["create", "new", "edit"],
        flags: WRITES,
        files_from_operand: None,
    },
    Command {
        group: "pr",
        names: &["create", "new", "edit"],
        flags: WRITES,
        files_from_operand: None,
    },
    Command {
        group: "issue",
        names: &["comment"],
        flags: ANSWERS,
        files_from_operand: None,
    },
    Command {
        group: "pr",
        names: &["comment", "review"],
        flags: ANSWERS,
        files_from_operand: None,
    },
    Command {
        group: "pr",
        names: &["merge"],
        flags: MERGES,
        files_from_operand: None,
    },
    Command {
        group: "release",
        names: &["create", "new", "edit"],
        flags: RELEASES,
        files_from_operand: None,
    },
    Command {
        group: "gist",
        names: &["create", "new"],
        flags: GISTS,
        files_from_operand: Some(0),
    },
    Command {
        group: "gist",
        names: &["edit"],
        flags: GISTS,
        files_from_operand: Some(1),
    },
];
const CLOSING: [&str; 2] = ["close", "reopen"];
const REPO_BEFORE_THE_GROUP: Flags = Flags {
    text: &[],
    file: &[],
    other_with_a_value: &["--repo", "-R"],
};

fn command_in(args: &[String]) -> Option<(Command, &[String])> {
    let words = REPO_BEFORE_THE_GROUP.read(args).operands;
    let [group, name, ..] = &words[..] else {
        return None;
    };
    let at = args.iter().position(|arg| arg == group)?;
    let rest = &args[at + 1..];
    let at = rest.iter().position(|arg| arg == name)?;
    let rest = &rest[at + 1..];
    if CLOSING.contains(&name.as_str()) && ["issue", "pr"].contains(&group.as_str()) {
        let closes = Command {
            group: "issue",
            names: &CLOSING,
            flags: CLOSES,
            files_from_operand: None,
        };
        return Some((closes, rest));
    }
    SENDS
        .into_iter()
        .find(|known| known.group == group && known.names.contains(&name.as_str()))
        .map(|known| (known, rest))
}

pub fn sends(args: &[String]) -> bool {
    command_in(args).is_some()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Repository {
    Named(String),
    OfTheFolder,
    NotOnGithub,
}

pub fn repository_of(found: &RanIn) -> Repository {
    let args = &found.ran.args;
    let Some((command, rest)) = command_in(args) else {
        return Repository::OfTheFolder;
    };
    if command.files_from_operand.is_some() {
        return Repository::NotOnGithub;
    }
    let before = &args[..args.len() - rest.len()];
    let read = command.flags.read(rest);
    let flag = read
        .other(&NAMES_THE_REPOSITORY)
        .map(str::to_owned)
        .or_else(|| {
            let before = REPO_BEFORE_THE_GROUP.read(before);
            before.other(&NAMES_THE_REPOSITORY).map(str::to_owned)
        });
    let by_address = || {
        let address = read.operands.first()?;
        address.contains("://").then(|| address.clone())
    };
    let from_outside = || {
        let set = found.variables.get(REPOSITORY_FROM_OUTSIDE).cloned();
        set.or_else(|| std::env::var(REPOSITORY_FROM_OUTSIDE).ok())
            .filter(|named| !named.is_empty())
    };
    match by_address().or(flag).or_else(from_outside) {
        Some(named) => repository_named(&named).map_or(Repository::NotOnGithub, Repository::Named),
        None => Repository::OfTheFolder,
    }
}

fn repository_named(named: &str) -> Option<String> {
    let path = named.split_once("://").map_or(named, |(_, path)| path);
    let parts: Vec<&str> = path.split('/').collect();
    let (owner, name) = match parts[..] {
        [owner, name] => (owner, name),
        [host, owner, name, ..] if host == GITHUB => (owner, name),
        _ => return None,
    };
    let name = name.strip_suffix(".git").unwrap_or(name);
    Some(format!("{owner}/{name}"))
}

impl Sending<'_> {
    fn tells_the_branch_of_a_new_pull_request(&mut self, head: Option<&str>, folder: &Path) {
        let branch = match head {
            Some(head) => Some(
                head.split_once(':')
                    .map_or(head, |(_, name)| name)
                    .to_owned(),
            ),
            None => Git::new(folder, &["symbolic-ref", "--quiet", "--short", HEAD])
                .text()
                .ok(),
        };
        if let Some(branch) = branch {
            self.tells(&Place::BranchName, &branch);
        }
    }

    pub(super) fn github(&mut self, found: &RanIn, folder: &Path) {
        let Some((command, args)) = command_in(&found.ran.args) else {
            return;
        };
        let read = command.flags.read(args);
        let named = found.ran.args.iter().rev().nth(args.len());
        let makes_a_new_one = named.is_some_and(|name| ["create", "new"].contains(&name.as_str()));
        if command.group == "pr" && makes_a_new_one {
            self.tells_the_branch_of_a_new_pull_request(read.other(&NAMES_THE_BRANCH), folder);
        }
        for (flag, text) in &read.texts {
            self.tells_a_word(&Place::Flag((*flag).to_owned()), text, folder);
        }
        let of_a_gist = command.files_from_operand.map(|from| {
            let files = read.operands.get(from..).unwrap_or_default();
            if files.is_empty() && from == 0 {
                vec![String::from(super::STANDARD_INPUT)]
            } else {
                files.to_vec()
            }
        });
        for file in read.files.iter().chain(of_a_gist.iter().flatten()) {
            self.tells_a_file_or_the_input(file, found, folder);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Option<(Vec<String>, Vec<String>)> {
        let args: Vec<String> = line.split(' ').map(str::to_owned).collect();
        let (command, args) = command_in(&args)?;
        let read = command.flags.read(args);
        let texts = read.texts.into_iter().map(|(_, text)| text).collect();
        Some((texts, read.files))
    }

    #[test]
    fn the_title_the_body_and_the_body_file_are_told_from_other_values() {
        for (line, texts, files) in [
            ("issue create -t a --body=b", vec!["a", "b"], vec![]),
            (
                "-R o/r pr create -dt a -F n.md -l --body",
                vec!["a"],
                vec!["n.md"],
            ),
            ("pr review 5 -rb no", vec!["no"], vec![]),
            ("pr review 5 --comment --body c", vec!["c"], vec![]),
            ("pr merge 5 -dm -t s", vec!["s"], vec![]),
            ("issue close 5 -r completed -c done", vec!["done"], vec![]),
            ("release create v1 -n x -F -", vec!["x"], vec!["-"]),
            ("gist create a.txt -d x", vec!["x"], vec![]),
        ] {
            let owned = |words: Vec<&str>| words.into_iter().map(str::to_owned).collect();
            assert_eq!(read(line), Some((owned(texts), owned(files))), "{line}");
        }
        for line in ["issue list", "pr view 5", "api user", "pr checkout 5"] {
            assert_eq!(read(line), None, "{line}");
        }
    }
}
