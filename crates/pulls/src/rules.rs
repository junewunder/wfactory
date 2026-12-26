pub mod branch;
pub mod files;
mod merged;
pub mod release_notes;
pub mod titles;

use std::path::Path;

use anyhow::Context;
use lane::Gh;
use serde::{Deserialize, Serialize};

use crate::reading::{OfRepository, asked};
use crate::rules::files::{Contributing, Files, Template};
use crate::rules::release_notes::ReleaseNotes;
use crate::rules::titles::Titles;
use crate::text::one_line;

const FEWEST_TO_TELL: usize = 5;
const HABIT_PERCENT: usize = 80;
pub const SHORT_COMMIT: usize = 9;

const REPOSITORY: &str = "query=query RepositoryAsks($owner:String!,$name:String!,$ref:String!){\
    repository(owner:$owner,name:$name){nameWithOwner url mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed webCommitSignoffRequired \
    defaultBranchRef{name target{oid}} ref(qualifiedName:$ref){name target{oid}}}}";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Known<T> {
    Read(T),
    NotRead(String),
}

impl<T> Known<T> {
    fn is_read_and(&self, holds: impl FnOnce(&T) -> bool) -> bool {
        match self {
            Known::Read(value) => holds(value),
            Known::NotRead(_) => false,
        }
    }
}

impl<T> From<anyhow::Result<T>> for Known<T> {
    fn from(read: anyhow::Result<T>) -> Known<T> {
        match read {
            Ok(value) => Known::Read(value),
            Err(error) => Known::NotRead(one_line(&format!("{error:#}"))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Share {
    pub count: usize,
    pub of: usize,
}

fn too_few(counted: usize) -> bool {
    counted < FEWEST_TO_TELL
}

impl Share {
    pub fn is_a_habit(self) -> bool {
        !too_few(self.of) && self.count * 100 >= self.of * HABIT_PERCENT
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all(serialize = "snake_case", deserialize = "SCREAMING_SNAKE_CASE"))]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

impl MergeMethod {
    pub(crate) const ALL: [MergeMethod; 3] =
        [MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase];

    pub(crate) fn human(self) -> &'static str {
        match self {
            MergeMethod::Merge => "merge commit",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Requires {
    pub checks: Vec<String>,
    pub approving_reviews: u64,
    pub review_by_a_code_owner: bool,
    pub threads_resolved: bool,
    pub signed_commits: bool,
    pub linear_history: bool,
    pub merge_queue: bool,
}

impl Requires {
    fn human(&self) -> String {
        let checks: Vec<String> = self.checks.iter().map(|check| one_line(check)).collect();
        let checks = match checks.as_slice() {
            [] => String::from("no check"),
            [check] => format!("the check \"{check}\""),
            checks => format!("the checks \"{}\"", checks.join("\", \"")),
        };
        let reviews = match self.approving_reviews {
            0 => String::from("no approving review"),
            1 => String::from("1 approving review"),
            many => format!("{many} approving reviews"),
        };
        let others = [
            (self.review_by_a_code_owner, "a review by a code owner"),
            (self.threads_resolved, "every thread resolved"),
            (self.signed_commits, "commits with a verified signature"),
            (self.linear_history, "a history without merge commits"),
            (self.merge_queue, "the merge queue"),
        ];
        let others = others
            .into_iter()
            .filter(|(required, _)| *required)
            .map(|(_, what)| what.to_owned());
        let all: Vec<String> = [checks, reviews].into_iter().chain(others).collect();
        all.join("; ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SignOff {
    pub required_on_the_web: bool,
    pub merged: Known<Share>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RulesLine {
    pub what: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rules {
    pub repository: String,
    pub url: String,
    pub base: String,
    pub default_branch: Option<String>,
    pub commit: String,
    pub templates: Known<Vec<Template>>,
    pub contributing: Known<Option<Contributing>>,
    pub merged_only_among_updated_last: Option<usize>,
    pub titles: Known<Titles>,
    pub merge_methods: Vec<MergeMethod>,
    pub requires: Known<Requires>,
    pub sign_off: SignOff,
    pub release_notes: Known<Vec<ReleaseNotes>>,
}

fn not_read(what: &str, why: &str) -> String {
    format!("{what}: could not be read ({why})")
}

impl Rules {
    fn asks_nothing(&self) -> bool {
        self.templates.is_read_and(Vec::is_empty)
            && self.contributing.is_read_and(Option::is_none)
            && self.merged_only_among_updated_last.is_none()
            && self.titles.is_read_and(Titles::asks_nothing)
            && self.merge_methods == MergeMethod::ALL
            && self
                .requires
                .is_read_and(|requires| *requires == Requires::default())
            && !self.sign_off.required_on_the_web
            && self.sign_off.merged.is_read_and(|share| share.count == 0)
            && self.release_notes.is_read_and(Vec::is_empty)
    }

    fn files(&self) -> String {
        let commit = self.commit.get(..SHORT_COMMIT).unwrap_or(&self.commit);
        format!("the files of {} at {commit}", self.base)
    }

    fn merged(&self) -> String {
        let into = format!("merged into {} by people", self.base);
        match &self.titles {
            Known::Read(titles) if titles.counted == 0 => format!("no pull request {into}"),
            Known::Read(titles) if titles.counted == 1 => format!("the one pull request {into}"),
            Known::Read(titles) => {
                let among = self
                    .merged_only_among_updated_last
                    .map(|read| format!(" among the {read} updated last"))
                    .unwrap_or_default();
                format!("the latest {} pull requests {into}{among}", titles.counted)
            }
            Known::NotRead(_) => format!("the latest pull requests {into}"),
        }
    }

    fn file(&self, repository: &str, commit: &str, path: &str) -> String {
        let path = one_line(path);
        if (repository, commit) == (&self.repository, &self.commit) {
            path
        } else {
            format!("{path} of {repository}")
        }
    }

    fn template_lines(&self) -> Vec<RulesLine> {
        let places = "the root, .github and docs, then the owner's repository .github";
        let line = |what: String, source: &str| RulesLine {
            what,
            source: source.to_owned(),
        };
        let file = |of: &Template| self.file(&of.repository, &of.commit, &of.path);
        match &self.templates {
            Known::NotRead(why) => vec![line(not_read("description template", why), places)],
            Known::Read(templates) => match templates.as_slice() {
                [] => vec![line(String::from("description template: none"), places)],
                [only] => vec![line(
                    format!("description template: {}", file(only)),
                    &only.url,
                )],
                several => several
                    .iter()
                    .enumerate()
                    .map(|(at, template)| {
                        let (at, all) = (at + 1, several.len());
                        line(
                            format!(
                                "description template {at} of {all}, none of them chosen: {}",
                                file(template)
                            ),
                            &template.url,
                        )
                    })
                    .collect(),
            },
        }
    }

    fn contributing_line(&self) -> RulesLine {
        let guide = match &self.contributing {
            Known::Read(Some(guide)) => guide,
            Known::Read(None) => {
                return RulesLine {
                    what: String::from("contributing guide: none"),
                    source: String::from(
                        "the root, .github and docs, then the owner's repository .github",
                    ),
                };
            }
            Known::NotRead(why) => {
                return RulesLine {
                    what: not_read("contributing guide", why),
                    source: self.files(),
                };
            }
        };
        let headings = match &guide.about_pull_requests {
            Known::NotRead(why) => format!("its headings could not be read ({why})"),
            Known::Read(headings) if headings.is_empty() => {
                String::from("no heading names pull requests")
            }
            Known::Read(headings) => {
                let quoted: Vec<String> = headings.iter().map(|one| format!("\"{one}\"")).collect();
                format!("about pull requests under {}", quoted.join(", "))
            }
        };
        RulesLine {
            what: format!(
                "contributing guide: {}, {headings}",
                self.file(&guide.repository, &guide.commit, &guide.path)
            ),
            source: guide.url.clone(),
        }
    }

    fn methods_line(&self) -> RulesLine {
        let methods: Vec<&str> = self.merge_methods.iter().map(|one| one.human()).collect();
        let methods = match methods.as_slice() {
            [] => String::from("none that the repository and its branch rules both allow"),
            [only] => format!("only {only}"),
            several => several.join(", "),
        };
        let (more, source) = match &self.requires {
            Known::Read(_) => ("", "the repository's settings and the rules of its branch"),
            Known::NotRead(_) => (
                ", unless the rules of the branch, which could not be read, allow fewer",
                "the repository's settings",
            ),
        };
        RulesLine {
            what: format!("merge methods: {methods}{more}"),
            source: source.to_owned(),
        }
    }

    fn sign_off_line(&self) -> RulesLine {
        let counted = match &self.sign_off.merged {
            Known::NotRead(why) => not_read("commits signed off", why),
            Known::Read(share) => {
                let Share { count, of } = *share;
                let says = if too_few(of) {
                    "commits signed off, too few to tell"
                } else if share.is_a_habit() {
                    "commits signed off: yes"
                } else if count == 0 {
                    "commits signed off: no"
                } else {
                    "commits signed off: no one habit"
                };
                format!("{says}, every commit in {count} of {of}")
            }
        };
        let (required, source) = match self.sign_off.required_on_the_web {
            true => (
                ". GitHub requires it of commits made on its website",
                format!("{}, and the repository's settings", self.merged()),
            ),
            false => ("", self.merged()),
        };
        RulesLine {
            what: format!("{counted}{required}"),
            source,
        }
    }

    pub fn lines(&self) -> Vec<RulesLine> {
        let by_merged = |what: String| RulesLine {
            what,
            source: self.merged(),
        };
        let mut lines = self.template_lines();
        lines.push(self.contributing_line());
        lines.push(by_merged(match &self.titles {
            Known::Read(titles) => format!("titles: {}", titles.human()),
            Known::NotRead(why) => not_read("titles", why),
        }));
        lines.push(self.methods_line());
        let required = format!("required by {}", self.base);
        lines.push(RulesLine {
            what: match &self.requires {
                Known::Read(requires) => format!("{required}: {}", requires.human()),
                Known::NotRead(why) => not_read(&required, why),
            },
            source: format!("the rules GitHub gives for {}", self.base),
        });
        lines.push(self.sign_off_line());
        match &self.release_notes {
            Known::NotRead(why) => lines.push(by_merged(not_read("release notes", why))),
            Known::Read(notes) if notes.is_empty() => lines.push(by_merged(String::from(
                "release notes: none touched along with other files",
            ))),
            Known::Read(notes) => lines.extend(
                notes
                    .iter()
                    .map(|notes| by_merged(format!("release notes: {}", one_line(&notes.human())))),
            ),
        }
        lines
    }

    pub fn human(&self) -> String {
        let of = format!("{} asks", self.repository);
        if self.asks_nothing() {
            return format!(
                "{of} nothing of a pull request into {} that could be found: no template, contributing guide, form of titles, limit on merging, sign-off or release note (source: {}, its rules, and {})",
                self.base,
                self.files(),
                self.merged()
            );
        }
        let lines = self.lines();
        let lines = lines
            .iter()
            .map(|line| format!("- {} (source: {})", line.what, line.source));
        let heading = format!(
            "What {of} of a pull request into {}, from {}:",
            self.base,
            self.files()
        );
        [heading]
            .into_iter()
            .chain(lines)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Deserialize)]
struct Target {
    oid: String,
}

#[derive(Deserialize)]
struct Branch {
    name: String,
    target: Target,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    name_with_owner: String,
    url: String,
    merge_commit_allowed: bool,
    squash_merge_allowed: bool,
    rebase_merge_allowed: bool,
    web_commit_signoff_required: bool,
    default_branch_ref: Option<Branch>,
    #[serde(rename = "ref")]
    named: Option<Branch>,
}

impl Repository {
    fn at(gh: &Gh, root: &Path, base: Option<&str>) -> anyhow::Result<Repository> {
        let named = format!("ref=refs/heads/{}", base.unwrap_or_default());
        let answer: OfRepository<Repository> = asked(gh, root, REPOSITORY, &["-f", &named], &[])?;
        Ok(answer.repository)
    }

    fn allows(&self, method: MergeMethod) -> bool {
        match method {
            MergeMethod::Merge => self.merge_commit_allowed,
            MergeMethod::Squash => self.squash_merge_allowed,
            MergeMethod::Rebase => self.rebase_merge_allowed,
        }
    }
}

pub fn asks_for_rebased_branches(gh: &Gh, root: &Path, base: &str) -> anyhow::Result<bool> {
    let repository = Repository::at(gh, root, Some(base))?;
    let only_rebases = |methods: &[MergeMethod]| {
        methods
            .iter()
            .filter(|method| repository.allows(**method))
            .eq([&MergeMethod::Rebase])
    };
    Ok(only_rebases(&MergeMethod::ALL) || only_rebases(&branch::read(gh, root, base)?.methods))
}

fn allowed(
    repository: &Repository,
    of_the_branch: &anyhow::Result<branch::OfTheBranch>,
) -> Vec<MergeMethod> {
    of_the_branch
        .as_ref()
        .map_or(MergeMethod::ALL.to_vec(), |of| of.methods.clone())
        .into_iter()
        .filter(|method| repository.allows(*method))
        .collect()
}

pub fn merge_methods(gh: &Gh, root: &Path, base: &str) -> anyhow::Result<Vec<MergeMethod>> {
    let repository = Repository::at(gh, root, Some(base))?;
    Ok(allowed(&repository, &branch::read(gh, root, base)))
}

pub fn read(gh: &Gh, root: &Path, base: Option<&str>) -> anyhow::Result<Rules> {
    let mut repository = Repository::at(gh, root, base)?;
    let name = &repository.name_with_owner;
    let default_branch = repository
        .default_branch_ref
        .as_ref()
        .map(|branch| branch.name.clone());
    let base = match base {
        Some(base) => repository
            .named
            .take()
            .with_context(|| format!("{name} has no branch {base}"))?,
        None => repository
            .default_branch_ref
            .take()
            .with_context(|| format!("{name} has no commit yet"))?,
    };
    let commit = base.target.oid;
    let files = Files::of_the_base(gh, root, name, &repository.url, &commit);
    let asks = files::asks(&files);
    let of_the_branch = branch::read(gh, root, &base.name);
    let latest = merged::latest_by_people(gh, root, &base.name);
    let (titles, details) = match &latest {
        Ok(latest) => (
            Known::Read(Titles::counted(
                latest.by_people.iter().map(|one| one.title.as_str()),
            )),
            merged::details(gh, root, &latest.by_people)
                .map_err(|error| one_line(&format!("{error:#}"))),
        ),
        Err(error) => {
            let why = one_line(&format!("{error:#}"));
            (Known::NotRead(why.clone()), Err(why))
        }
    };
    let (signed_off, release_notes) = match details {
        Ok(details) => (
            Known::Read(merged::signed_off(&details)),
            release_notes::release_notes(&details, |path| files.has(path)).into(),
        ),
        Err(why) => (Known::NotRead(why.clone()), Known::NotRead(why)),
    };
    Ok(Rules {
        merge_methods: allowed(&repository, &of_the_branch),
        sign_off: SignOff {
            required_on_the_web: repository.web_commit_signoff_required,
            merged: signed_off,
        },
        repository: repository.name_with_owner,
        url: repository.url,
        base: base.name,
        default_branch,
        commit,
        templates: asks.templates,
        contributing: asks.contributing,
        merged_only_among_updated_last: latest
            .ok()
            .and_then(|latest| latest.only_among_updated_last),
        titles,
        requires: of_the_branch.map(|of| of.requires).into(),
        release_notes,
    })
}
