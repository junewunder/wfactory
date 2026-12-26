use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{Context, ensure};
use lane::{DEFAULT_GIT_LIMIT, Git, WordsFrom, age_in_words, github_repositories};
use regex::Regex;
use serde::Serialize;
use tracker::{BRANCH_PREFIX, STORE_UNIT_WORD, branch_from_key};
use wf::{Checkout, Timestamp};

use crate::issue::link::{Asked, Link};
use crate::issue::tried::pull_requests::Head;
use crate::issue::tried::{LEAST_OF_A_TEXT, Text, listed};
use crate::text::one_line;

const HEADS: &str = "refs/heads/";
const HERE: &str = "this checkout";
const THE_FORK: &str = "the fork it pushes to";
const OF_ANOTHER_ISSUE: &str = "github-";
const MOST_COMPARED: usize = 30;
const MOST_COMMITS_TRIED: usize = 100;
const MOST_PATHS_ASKED_ABOUT: usize = 100;
const SHORT_COMMIT: usize = 9;
const FIELD_ENDS: char = '\0';

static NO_NUMBER_OF_AN_ISSUE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\d{4}-\d\d-\d\d|\d+(?:\.\d+)+").ok());

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftBranch {
    pub name: String,
    pub found_in: Vec<String>,
    pub commit: String,
    pub committed_at: Timestamp,
    pub age: String,
    pub subject: Option<String>,
    pub head_of: Option<String>,
    pub all_of_the_base_was_compared: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Branches {
    pub base: String,
    pub looked_in: Vec<String>,
    pub left: Vec<LeftBranch>,
    pub unread: Vec<String>,
    pub subjects_left_out: bool,
}

struct Tip {
    name: String,
    commit: String,
    found_in: Vec<String>,
}

type Heads = Vec<(String, String)>;

struct OnTheRemote {
    base: Option<String>,
    heads: Heads,
}

enum Compared {
    OnTheBase,
    Lacking { all_was_compared: bool },
}

struct Names {
    number: String,
    exact: BTreeSet<String>,
    by_number: bool,
}

impl Names {
    fn of(at: &Link, of_units: Vec<String>, by_number: bool) -> Names {
        let mut exact: BTreeSet<String> = of_units.into_iter().collect();
        exact.insert(branch_from_key(&at.issue().key()));
        Names {
            number: at.number.to_string(),
            exact,
            by_number,
        }
    }

    fn include(&self, branch: &str) -> bool {
        if self.exact.contains(branch) {
            return true;
        }
        let named_by_wf = branch.strip_prefix(BRANCH_PREFIX).is_some_and(|name| {
            name.starts_with(STORE_UNIT_WORD) || name.starts_with(OF_ANOTHER_ISSUE)
        });
        self.by_number && !named_by_wf && self.has_the_number(branch)
    }

    fn has_the_number(&self, branch: &str) -> bool {
        let branch = match &*NO_NUMBER_OF_AN_ISSUE {
            Some(other) => other.replace_all(branch, "/"),
            None => branch.into(),
        };
        branch
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word.trim_start_matches(|c: char| c.is_ascii_alphabetic()) == self.number)
    }

    fn patterns(&self) -> Vec<String> {
        let by_number = self.by_number.then(|| format!("{HEADS}*{}*", self.number));
        let exact = self.exact.iter().map(|name| format!("{HEADS}{name}"));
        by_number.into_iter().chain(exact).collect()
    }
}

struct Looking<'a> {
    git: Git<'static>,
    root: &'a Path,
}

fn heads_in(listed: &str, separator: char) -> impl Iterator<Item = (&str, &str)> {
    listed.lines().filter_map(move |line| {
        let (commit, name) = line.split_once(separator)?;
        Some((commit, name.strip_prefix(HEADS)?))
    })
}

impl Looking<'_> {
    fn run(&self, args: &[&str]) -> anyhow::Result<String> {
        Ok(self.git.run(self.root, args)?)
    }

    fn unless_it_exits_with_1(&self, args: &[&str]) -> anyhow::Result<Option<String>> {
        let ran = self.git.ran(self.root, args)?;
        match ran.code {
            Some(0) => Ok(Some(ran.stdout.trim_end().to_owned())),
            Some(1) => Ok(None),
            _ => anyhow::bail!("git {} failed: {}", args[0], ran.stderr.trim()),
        }
    }

    fn has(&self, commit: &str) -> anyhow::Result<bool> {
        let object = format!("{commit}^{{commit}}");
        Ok(self.git.ran(self.root, &["cat-file", "-e", &object])?.code == Some(0))
    }

    fn on_the_remote(
        &self,
        remote: &str,
        names: &Names,
        base: &str,
    ) -> anyhow::Result<OnTheRemote> {
        let patterns = names.patterns();
        let base_ref = format!("{HEADS}{base}");
        let mut args = vec!["ls-remote", remote, &base_ref];
        args.extend(patterns.iter().map(String::as_str));
        let listed = self.run(&args)?;
        let mut base_tip = None;
        let mut found = Vec::new();
        for (commit, name) in heads_in(&listed, '\t') {
            if name == base {
                base_tip = Some(commit.to_owned());
            } else if names.include(name) {
                found.push((name.to_owned(), commit.to_owned()));
            }
        }
        let mut lacking = Vec::new();
        let with_the_base = base_tip.iter().map(|tip| (base, tip.as_str()));
        let of_branches = found
            .iter()
            .map(|(name, tip)| (name.as_str(), tip.as_str()));
        for (name, tip) in with_the_base.chain(of_branches) {
            if !self.has(tip)? {
                lacking.push(format!("{HEADS}{name}"));
            }
        }
        if !lacking.is_empty() {
            let mut fetch = vec![
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-write-fetch-head",
                "--no-auto-maintenance",
                "--no-recurse-submodules",
                "--refmap=",
                remote,
            ];
            fetch.extend(lacking.iter().map(String::as_str));
            self.run(&fetch)?;
        }
        Ok(OnTheRemote {
            base: base_tip,
            heads: found,
        })
    }

    fn here(&self, names: &Names, base: &str) -> anyhow::Result<Heads> {
        let format = "--format=%(objectname) %(refname)";
        let listed = self.run(&["for-each-ref", format, HEADS])?;
        Ok(heads_in(&listed, ' ')
            .filter(|(_, name)| *name != base && names.include(name))
            .map(|(commit, name)| (name.to_owned(), commit.to_owned()))
            .collect())
    }

    fn adds_nothing_to(&self, onto: &str, tip: &str) -> anyhow::Result<bool> {
        let merge = ["merge-tree", "--write-tree", onto, tip];
        let Some(merged) = self.unless_it_exits_with_1(&merge)? else {
            return Ok(false);
        };
        let tree = self.run(&["rev-parse", "--verify", &format!("{onto}^{{tree}}")])?;
        Ok(merged == tree)
    }

    fn compared(&self, base: &str, tip: &str) -> anyhow::Result<Compared> {
        let Some(start) = self.unless_it_exits_with_1(&["merge-base", base, tip])? else {
            return Ok(Compared::Lacking {
                all_was_compared: true,
            });
        };
        if self.adds_nothing_to(base, tip)? {
            return Ok(Compared::OnTheBase);
        }
        let changed = self.run(&[
            "diff",
            "--name-only",
            "--no-renames",
            "--no-relative",
            "-z",
            &start,
            tip,
            "--",
        ])?;
        let range = format!("{start}..{base}");
        let most = format!("--max-count={}", MOST_COMMITS_TRIED + 1);
        let mut log = vec![
            "--literal-pathspecs",
            "rev-list",
            "--first-parent",
            &most,
            &range,
            "--",
        ];
        let paths_from_the_top = changed
            .split(FIELD_ENDS)
            .filter(|path| !path.is_empty())
            .take(MOST_PATHS_ASKED_ABOUT);
        log.extend(paths_from_the_top);
        let top = self.run(&["rev-parse", "--show-toplevel"])?;
        let commits = self.git.run(Path::new(&top), &log)?;
        let commits: Vec<&str> = commits.lines().collect();
        for commit in commits.iter().take(MOST_COMMITS_TRIED) {
            if self.adds_nothing_to(commit, tip)? {
                return Ok(Compared::OnTheBase);
            }
        }
        Ok(Compared::Lacking {
            all_was_compared: commits.len() <= MOST_COMMITS_TRIED,
        })
    }

    fn left(
        &self,
        tip: &Tip,
        base: &str,
        now: Timestamp,
        subjects_are_read: bool,
    ) -> anyhow::Result<Option<LeftBranch>> {
        ensure!(self.has(&tip.commit)?, "its last commit is not here");
        let Compared::Lacking { all_was_compared } = self.compared(base, &tip.commit)? else {
            return Ok(None);
        };
        let format = "--format=%ct %s";
        let last = self.run(&[
            "log",
            "-1",
            "--no-show-signature",
            format,
            &tip.commit,
            "--",
        ])?;
        let (at, subject) = last.split_once(' ').unwrap_or((&last, ""));
        let committed_at = Timestamp::from_second(at.parse()?)?;
        Ok(Some(LeftBranch {
            name: tip.name.clone(),
            found_in: tip.found_in.clone(),
            commit: tip.commit.clone(),
            committed_at,
            age: age_in_words(now.duration_since(committed_at)),
            subject: subjects_are_read.then(|| one_line(subject)),
            head_of: None,
            all_of_the_base_was_compared: all_was_compared,
        }))
    }
}

impl LeftBranch {
    fn human(&self) -> String {
        let mut says = format!(
            "- {} in {}: last commit {} of {}, {} old",
            one_line(&self.name),
            self.found_in.join(" and "),
            &self.commit[..self.commit.len().min(SHORT_COMMIT)],
            self.committed_at,
            self.age
        );
        if let Some(head) = &self.head_of {
            says.push_str(&format!("; the branch of {head}"));
        }
        if !self.all_of_the_base_was_compared {
            says.push_str(&format!(
                "; the base has more than {MOST_COMMITS_TRIED} commits to the same files since, and the older ones were not compared"
            ));
        }
        says
    }
}

fn found(tips: &mut Vec<Tip>, place: &str, heads: Heads) {
    for (name, commit) in heads {
        let same = tips
            .iter_mut()
            .find(|tip| tip.name == name && tip.commit == commit);
        match same {
            Some(tip) => tip.found_in.push(place.to_owned()),
            None => tips.push(Tip {
                name,
                commit,
                found_in: vec![place.to_owned()],
            }),
        }
    }
}

impl Branches {
    pub fn read(
        checkout: &Checkout<'_>,
        at: &Link,
        asked: &Asked,
        of_units: Vec<String>,
        heads: &[Head],
    ) -> Branches {
        let repo = &checkout.starting.repo;
        let is_here = match asked {
            Asked::Number(_) => true,
            Asked::Link(_) => github_repositories(checkout.root, Some(&repo.remote))
                .into_iter()
                .flatten()
                .any(|name| name.eq_ignore_ascii_case(&at.repository())),
        };
        let names = Names::of(at, of_units, is_here);
        let looking = Looking {
            git: Git::limited_to(DEFAULT_GIT_LIMIT),
            root: checkout.root,
        };
        let subjects_are_read = checkout.gh.words_from == WordsFrom::Everyone;
        let mut branches = Branches {
            base: format!("{}/{}", repo.remote, repo.branch),
            looked_in: Vec::new(),
            left: Vec::new(),
            unread: Vec::new(),
            subjects_left_out: false,
        };
        if !is_here {
            branches.unread.push(format!(
                "{}: its branches were not read, since this checkout's remote {} is not known to be that repository; looked for here were only the names wf gives to branches for this issue and those of its units",
                at.repository(),
                repo.remote
            ));
        }
        let mut tips = Vec::new();
        let mut base = None;
        let mut remotes = vec![(repo.remote.as_str(), repo.remote.as_str())];
        if let Some(fork) = repo.fork.as_deref().filter(|fork| *fork != repo.remote) {
            remotes.push((fork, THE_FORK));
        }
        for (remote, place) in remotes {
            match looking.on_the_remote(remote, &names, &repo.branch) {
                Ok(OnTheRemote { base: tip, heads }) => {
                    base = base.or(tip.filter(|_| remote == repo.remote));
                    found(&mut tips, place, heads);
                    branches.looked_in.push(place.to_owned());
                }
                Err(error) => branches.not_read(place, &error),
            }
        }
        match looking.here(&names, &repo.branch) {
            Ok(heads) => {
                found(&mut tips, HERE, heads);
                branches.looked_in.push(HERE.to_owned());
            }
            Err(error) => branches.not_read(HERE, &error),
        }
        if tips.is_empty() {
            return branches;
        }
        let tracked = || {
            let tracking = format!("refs/remotes/{}^{{commit}}", branches.base);
            looking
                .run(&["rev-parse", "--verify", "--quiet", &tracking])
                .with_context(|| format!("{} is not here to compare with", branches.base))
        };
        let base = match base.map_or_else(tracked, Ok) {
            Ok(base) => base,
            Err(error) => {
                let names: Vec<&str> = tips.iter().map(|tip| tip.name.as_str()).collect();
                branches.not_read(&names.join(", "), &error);
                return branches;
            }
        };
        if tips.len() > MOST_COMPARED {
            branches.unread.push(format!(
                "{} more branches that name it were not compared",
                tips.len() - MOST_COMPARED
            ));
            tips.truncate(MOST_COMPARED);
        }
        for tip in &tips {
            let was_merged = heads.iter().any(|head| {
                head.commit == tip.commit && head.merged_into.as_ref() == Some(&repo.branch)
            });
            if was_merged {
                continue;
            }
            match looking.left(tip, &base, checkout.gh.clock.now(), subjects_are_read) {
                Ok(left) => branches.left.extend(left.map(|left| {
                    LeftBranch {
                        head_of: heads
                            .iter()
                            .find(|head| head.branch == tip.name)
                            .map(|head| head.name.clone()),
                        ..left
                    }
                })),
                Err(error) => branches.not_read(&tip.name, &error),
            }
        }
        branches
            .left
            .sort_by_key(|left| std::cmp::Reverse(left.committed_at));
        branches.subjects_left_out = !subjects_are_read && !branches.left.is_empty();
        branches
    }

    fn not_read(&mut self, place: &str, error: &anyhow::Error) {
        self.unread.push(format!(
            "{place}: unread ({})",
            one_line(&format!("{error:#}"))
        ));
    }

    pub fn own_words(&self) -> Vec<String> {
        let what = format!("Branches that name it and hold changes {} lacks", self.base);
        let mut lines = match (self.left.is_empty(), self.looked_in.is_empty()) {
            (true, true) => vec![format!("{what}: unread")],
            (true, false) => vec![format!("{what}: none in {}", self.looked_in.join(" or "))],
            (false, _) => listed(&what, &self.left, LeftBranch::human),
        };
        if self.subjects_left_out {
            lines.push(String::from(
                "- the titles of these commits are left out, since GitHub does not say whose words they are: read them with git log",
            ));
        }
        lines.extend(self.unread.iter().map(|unread| format!("- {unread}")));
        lines
    }

    pub fn text(&self) -> Option<Text> {
        let subjects: Vec<String> = self
            .left
            .iter()
            .take(super::MOST_LISTED)
            .filter_map(|left| {
                Some(format!(
                    "{}: {}",
                    one_line(&left.name),
                    left.subject.as_ref()?
                ))
            })
            .collect();
        (!subjects.is_empty()).then(|| Text {
            source: String::from("the title of the last commit on each of these branches"),
            text: subjects.join("\n"),
            how: String::from("; the whole: git log"),
            least: LEAST_OF_A_TEXT,
        })
    }
}

#[cfg(test)]
mod tests {
    use tracker::{UnitId, branch_in_store};

    use super::Names;
    use crate::issue::link::Link;

    fn of_unit(unit: i64) -> String {
        branch_in_store("ab12", UnitId(unit))
    }

    fn names(by_number: bool) -> Names {
        let at: Link = "https://github.com/O/r/issues/42"
            .parse()
            .unwrap_or_else(|why| panic!("{why}"));
        Names::of(&at, vec![of_unit(7)], by_number)
    }

    #[test]
    fn a_branch_names_an_issue_by_its_whole_number_and_never_by_a_unit_a_date_or_a_version() {
        for branch in [
            "42",
            "fix-42",
            "issue42/lamp",
            "ada/gh-42_lamp",
            "wf/fix-42",
            "wf/github-o-r-42",
            &of_unit(7),
        ] {
            assert!(names(true).include(branch), "{branch}");
        }
        for branch in [
            "main",
            "fix-421",
            "fix-142",
            "8a42f",
            "v1.42",
            "of-2026-12-42",
            &of_unit(42),
            "wf/github-o-other-42",
        ] {
            assert!(!names(true).include(branch), "{branch}");
        }
    }

    #[test]
    fn in_a_checkout_of_another_repository_a_bare_number_names_nothing() {
        assert!(!names(false).include("fix-42"));
        assert!(names(false).include("wf/github-o-r-42"));
    }
}
