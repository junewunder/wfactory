use std::path::Path;

use serde::Serialize;

use crate::base_commits::of_the_merge_under_way;
use crate::check::Globs;
use crate::git::{AUTHOR, Git, ToolError};
use crate::pull_request::{Synced, merging, unmerged};
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

pub const RESOLVE_STEP: &str = "pull_request_resolve";

pub type ResolveFn = fn(work_tree: &Path, conflicted: &[String]) -> Result<(), String>;

#[derive(Debug, Clone)]
pub struct Resolver {
    name: String,
    settles: Globs,
    resolve: ResolveFn,
}

impl PartialEq for Resolver {
    fn eq(&self, other: &Resolver) -> bool {
        self.name == other.name
            && self.settles == other.settles
            && std::ptr::fn_addr_eq(self.resolve, other.resolve)
    }
}

impl Eq for Resolver {}

impl Resolver {
    pub fn new(
        name: impl Into<String>,
        settles: impl IntoIterator<Item = impl Into<String>>,
        resolve: ResolveFn,
    ) -> Result<Resolver, Error> {
        let name = name.into();
        Ok(Resolver {
            settles: Globs::new(settles, |pattern, why| Error::BadResolverPattern {
                resolver: name.clone(),
                pattern,
                why,
            })?,
            name,
            resolve,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn patterns(&self) -> &[String] {
        self.settles.patterns()
    }

    pub fn settles(&self, path: &str) -> bool {
        self.settles.matches(path)
    }

    pub fn resolve(&self, work_tree: &Path, conflicted: &[String]) -> Result<(), String> {
        (self.resolve)(work_tree, conflicted)
    }
}

#[derive(Serialize)]
struct ResolveInput<'a> {
    number: u64,
    head: &'a str,
    base: &'a str,
    conflicted: &'a [String],
}

pub(crate) struct Merge<'a> {
    pub(crate) git: Git<'a>,
    pub(crate) path: &'a Path,
    pub(crate) head: &'a str,
    pub(crate) base: &'a str,
}

pub(crate) struct ResolverRan<'a> {
    pub(crate) resolver: &'a str,
    pub(crate) handed: String,
    pub(crate) settled: usize,
    pub(crate) left: String,
}

struct Settled {
    file: String,
    staged: Option<Staged>,
}

struct Staged {
    mode: String,
    object: String,
}

const NOT_MERGING: &str = "it left no merge in progress";
const UNMERGED: &str = "it left the file unmerged: stage it with git add, or git rm to delete it";
const MARKERS: &str = "it staged the file with conflict markers";
const MARKER_SIZE: usize = 7;
const SUBMODULE_MODE: &str = "160000";

impl Cx<'_> {
    pub(crate) fn resolve_conflicts(
        &mut self,
        workspace: &Workspace,
        number: u64,
        synced: Synced,
        resolvers: &[Resolver],
    ) -> Result<Synced, Stop> {
        let Some(base) = synced.base.clone() else {
            return Ok(synced);
        };
        if !synced
            .conflicted
            .iter()
            .any(|file| resolvers.iter().any(|resolver| resolver.settles(file)))
        {
            return Ok(synced);
        }
        let input = ResolveInput {
            number,
            head: &synced.head,
            base: &base,
            conflicted: &synced.conflicted,
        };
        self.step(RESOLVE_STEP, &input, |cx, _| {
            let merge = Merge {
                git: cx.git(),
                path: &workspace.path,
                head: &synced.head,
                base: &base,
            };
            let message = format!("Merge {}/{}", cx.repo.remote, cx.repo.branch);
            Ok(cx.settle_conflicts(&merge, number, resolvers, &message)?)
        })
    }

    fn settle_conflicts(
        &self,
        merge: &Merge<'_>,
        number: u64,
        resolvers: &[Resolver],
        message: &str,
    ) -> Result<Synced, Error> {
        if let Some(head) = merge.committed()? {
            return Ok(merge.settled_as(head));
        }
        let conflicted = merge.settle_with(resolvers, |ran| {
            tracing::info!(
                name: "pull_request.resolver_ran",
                unit = self.unit.id.0,
                attempt = self.attempt,
                number,
                resolver = ran.resolver,
                handed = ran.handed,
                settled = ran.settled,
                left = ran.left,
                "pull_request.resolver_ran"
            );
        })?;
        if !conflicted.is_empty() {
            return Ok(merge.left_to_a_session(conflicted)?);
        }
        let mut commit: Vec<&str> = AUTHOR.to_vec();
        commit.extend(["commit", "-q", "-m", message]);
        merge.git.run(merge.path, &commit)?;
        Ok(merge.settled_as(merge.git.head(merge.path)?))
    }
}

impl Merge<'_> {
    pub(crate) fn settle_with(
        &self,
        resolvers: &[Resolver],
        told: impl Fn(&ResolverRan<'_>),
    ) -> Result<Vec<String>, ToolError> {
        let mut settled: Vec<Settled> = Vec::new();
        let mut conflicted = self.start_with(&settled)?;
        for resolver in resolvers {
            let handed: Vec<String> = conflicted
                .iter()
                .filter(|file| resolver.settles(file))
                .cloned()
                .collect();
            if handed.is_empty() {
                continue;
            }
            let before = settled.len();
            let mut left: Vec<String> = Vec::new();
            match resolver.resolve(self.path, &handed) {
                Err(why) => left.push(why),
                Ok(()) if !merging(&self.git, self.path)? => {
                    left.push(String::from(NOT_MERGING));
                }
                Ok(()) => {
                    for file in &handed {
                        match self.left_by_resolver(file)? {
                            Ok(staged) => settled.push(Settled {
                                file: file.clone(),
                                staged,
                            }),
                            Err(why) => left.push(format!("{file}: {why}")),
                        }
                    }
                }
            }
            told(&ResolverRan {
                resolver: resolver.name(),
                handed: handed.join(", "),
                settled: settled.len() - before,
                left: left.join("; "),
            });
            conflicted = self.start_with(&settled)?;
        }
        Ok(conflicted)
    }

    fn settled_as(&self, head: String) -> Synced {
        Synced {
            head,
            conflicted: Vec::new(),
            base: Some(self.base.to_owned()),
            base_commits: Vec::new(),
        }
    }

    fn left_to_a_session(&self, conflicted: Vec<String>) -> Result<Synced, ToolError> {
        let base_commits = of_the_merge_under_way(&self.git, self.path, &conflicted)?;
        Ok(Synced {
            head: self.head.to_owned(),
            conflicted,
            base: Some(self.base.to_owned()),
            base_commits,
        })
    }

    fn committed(&self) -> Result<Option<String>, ToolError> {
        let commit = self
            .git
            .run(self.path, &["rev-list", "--parents", "-n", "1", "HEAD"])?;
        Ok(match commit.split(' ').collect::<Vec<_>>()[..] {
            [merged, first, second] if first == self.head && second == self.base => {
                Some(merged.to_owned())
            }
            _ => None,
        })
    }

    fn start_with(&self, settled: &[Settled]) -> Result<Vec<String>, ToolError> {
        self.git.restore(self.path, self.head)?;
        let mut args: Vec<&str> = AUTHOR.to_vec();
        args.extend(["merge", "-q", "--no-edit", self.base]);
        let ran = self.git.ran(self.path, &args)?;
        if !merging(&self.git, self.path)? {
            return Err(crate::git::failed(self.path, &args, &ran));
        }
        for Settled { file, staged } in settled {
            match staged {
                Some(Staged { mode, object }) => {
                    let entry = format!("{mode},{object},{file}");
                    self.git
                        .run(self.path, &["update-index", "--add", "--cacheinfo", &entry])?;
                    self.git
                        .run(self.path, &["checkout-index", "-q", "-f", "--", file])?;
                }
                None => {
                    self.git.run(
                        self.path,
                        &["--literal-pathspecs", "rm", "-q", "-f", "--", file],
                    )?;
                }
            }
        }
        unmerged(&self.git, self.path)
    }

    fn left_by_resolver(
        &self,
        file: &str,
    ) -> Result<Result<Option<Staged>, &'static str>, ToolError> {
        let listed = self.git.run(
            self.path,
            &["--literal-pathspecs", "ls-files", "-s", "-z", "--", file],
        )?;
        let Some(entry) = listed.split('\0').find(|entry| !entry.is_empty()) else {
            return Ok(Ok(None));
        };
        let described = entry.split('\t').next().unwrap_or_default();
        let [mode, object, "0"] = described.split(' ').collect::<Vec<_>>()[..] else {
            return Ok(Err(UNMERGED));
        };
        if mode != SUBMODULE_MODE {
            let content = self
                .git
                .bytes(self.path, &["cat-file", "blob", object], None)?;
            if holds_markers(&content, self.marker_size(file)?) {
                return Ok(Err(MARKERS));
            }
        }
        Ok(Ok(Some(Staged {
            mode: mode.to_owned(),
            object: object.to_owned(),
        })))
    }

    fn marker_size(&self, file: &str) -> Result<usize, ToolError> {
        let said = self.git.run(
            self.path,
            &["check-attr", "-z", "conflict-marker-size", "--", file],
        )?;
        Ok(said
            .split('\0')
            .nth(2)
            .and_then(|size| size.parse().ok())
            .filter(|size| *size > 0)
            .unwrap_or(MARKER_SIZE))
    }
}

fn holds_markers(content: &[u8], size: usize) -> bool {
    content.split(|byte| *byte == b'\n').any(|line| {
        line.first().is_some_and(|first| {
            b"<|=>".contains(first)
                && line
                    .get(..size)
                    .is_some_and(|marker| marker.iter().all(|byte| byte == first))
                && line.get(size).is_none_or(u8::is_ascii_whitespace)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::holds_markers;

    #[test]
    fn a_line_of_any_marker_git_writes_is_found_at_the_size_the_file_uses() {
        for left in [
            "a\n<<<<<<< HEAD\nb\n",
            "a\n||||||| 0123abc\nb\n",
            "a\r\n=======\r\nb\r\n",
            "a\n>>>>>>> origin/main",
        ] {
            assert!(holds_markers(left.as_bytes(), 7), "{left:?}");
        }
        assert!(holds_markers(b"<<<<<<<<<< HEAD\n", 10));
        for clean in ["", "a\nb\n", "<<<<<<\n", "========\n", "x <<<<<<< HEAD\n"] {
            assert!(!holds_markers(clean.as_bytes(), 7), "{clean:?}");
        }
    }
}
