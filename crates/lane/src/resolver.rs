use std::path::Path;
use std::time::Duration;

use serde::Serialize;

use crate::base_commits::of_the_merge_under_way;
use crate::check::Globs;
use crate::git::{AUTHOR, Git, ToolError, ran_with_limit};
use crate::pull_request::{LOG_TAIL_CHARS, Synced, merging, tail, unmerged};
use crate::session::shell_join;
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

pub const RESOLVE_STEP: &str = "pull_request_resolve";

pub type ResolveFn = fn(work_tree: &Path, conflicted: &[String]) -> Result<(), String>;

#[derive(Debug, Clone)]
pub struct Resolver {
    name: String,
    how: How,
}

#[derive(Debug, Clone)]
enum How {
    Settles { files: Globs, resolve: ResolveFn },
    WritesAgain(WrittenFile),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WrittenFile {
    path: String,
    program: String,
    args: Vec<String>,
}

impl PartialEq for Resolver {
    fn eq(&self, other: &Resolver) -> bool {
        self.name == other.name
            && match (&self.how, &other.how) {
                (
                    How::Settles { files, resolve },
                    How::Settles {
                        files: other_files,
                        resolve: other_resolve,
                    },
                ) => files == other_files && std::ptr::fn_addr_eq(*resolve, *other_resolve),
                (How::WritesAgain(file), How::WritesAgain(other)) => file == other,
                _ => false,
            }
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
            how: How::Settles {
                files: Globs::new(settles, |pattern, why| Error::BadResolverPattern {
                    resolver: name.clone(),
                    pattern,
                    why,
                })?,
                resolve,
            },
            name,
        })
    }

    pub fn writes_again(
        name: impl Into<String>,
        path: impl Into<String>,
        program: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Resolver {
        Resolver {
            name: name.into(),
            how: How::WritesAgain(WrittenFile {
                path: path.into(),
                program: program.into(),
                args: args.into_iter().map(Into::into).collect(),
            }),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn patterns(&self) -> &[String] {
        match &self.how {
            How::Settles { files, .. } => files.patterns(),
            How::WritesAgain(file) => std::slice::from_ref(&file.path),
        }
    }

    pub fn settles(&self, path: &str) -> bool {
        match &self.how {
            How::Settles { files, .. } => files.matches(path),
            How::WritesAgain(file) => file.path == path,
        }
    }

    pub fn resolve(&self, work_tree: &Path, conflicted: &[String]) -> Result<(), String> {
        match &self.how {
            How::Settles { resolve, .. } => resolve(work_tree, conflicted),
            How::WritesAgain(file) if conflicted.contains(&file.path) => {
                file.takes_the_base_side(work_tree)?;
                file.write(work_tree).map_err(NotWritten::why)
            }
            How::WritesAgain(_) => Ok(()),
        }
    }

    fn written(&self) -> Option<&WrittenFile> {
        match &self.how {
            How::Settles { .. } => None,
            How::WritesAgain(file) => Some(file),
        }
    }
}

pub(crate) enum NotWritten {
    CommandFailed(String),
    CommandGaveNoAnswer(String),
}

impl NotWritten {
    pub(crate) fn why(self) -> String {
        match self {
            NotWritten::CommandFailed(why) | NotWritten::CommandGaveNoAnswer(why) => why,
        }
    }
}

impl WrittenFile {
    fn takes_the_base_side(&self, work_tree: &Path) -> Result<(), String> {
        let base_side = "--theirs";
        self.git(work_tree, &["checkout", base_side])?;
        self.git(work_tree, &["add"])
    }

    fn write(&self, work_tree: &Path) -> Result<(), NotWritten> {
        let args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        let mut words = vec![self.program.clone()];
        words.extend_from_slice(&self.args);
        let command = shell_join(&words);
        let ran = ran_with_limit(Path::new(&self.program), work_tree, &args, WRITE_LIMIT, &[])
            .map_err(|why| NotWritten::CommandGaveNoAnswer(why.to_string()))?;
        let ended_with = |how: &str| {
            let said = tail(ran.stderr.trim(), LOG_TAIL_CHARS);
            format!(
                "`{command}`, which writes {} again, ended with {how}: {said}",
                self.path
            )
        };
        match ran.code {
            Some(0) => self
                .git(work_tree, &["add"])
                .map_err(NotWritten::CommandGaveNoAnswer),
            Some(code) => Err(NotWritten::CommandFailed(ended_with(&format!(
                "exit {code}"
            )))),
            None => Err(NotWritten::CommandGaveNoAnswer(ended_with("a signal"))),
        }
    }

    fn is_tracked(&self, git: &Git<'_>, work_tree: &Path) -> Result<bool, ToolError> {
        let listed = ["--literal-pathspecs", "ls-files", "--", &self.path];
        Ok(!git.run(work_tree, &listed)?.is_empty())
    }

    fn git(&self, work_tree: &Path, verb: &[&str]) -> Result<(), String> {
        let args = [&["--literal-pathspecs"], verb, &["--", &self.path]].concat();
        Git::limited_to(crate::DEFAULT_GIT_LIMIT)
            .run(work_tree, &args)
            .map(|_| ())
            .map_err(|why| why.to_string())
    }
}

pub(crate) fn write_again_after_a_merge(
    git: &Git<'_>,
    path: &Path,
    before: &str,
    merged_in: &str,
    resolvers: &[Resolver],
) -> Result<Option<NotWritten>, ToolError> {
    if !resolvers.iter().any(|by| by.written().is_some()) {
        return Ok(None);
    }
    let (merged, parents) = head_and_parents(git, path)?;
    let merged_in = git.run(path, &["rev-parse", "--verify", merged_in])?;
    if parents != [before, &merged_in] {
        return Ok(None);
    }
    for resolver in resolvers {
        let Some(file) = resolver.written() else {
            continue;
        };
        if !file.is_tracked(git, path)? {
            continue;
        }
        if let Err(why) = file.write(path) {
            git.restore(path, &merged)?;
            return Ok(Some(why));
        }
    }
    let staged = ["diff", "--cached", "--quiet"];
    if git.ran(path, &staged)?.code != Some(0) {
        let mut amend: Vec<&str> = AUTHOR.to_vec();
        amend.extend(["commit", "-q", "--amend", "--no-edit"]);
        git.run(path, &amend)?;
        tracing::info!(name: "merge.wrote_again", merged, amended = git.head(path)?, "merge.wrote_again");
    }
    let written = git.head(path)?;
    git.restore(path, &written)?;
    Ok(None)
}

fn head_and_parents(git: &Git<'_>, path: &Path) -> Result<(String, Vec<String>), ToolError> {
    let listed = git.run(path, &["rev-list", "--parents", "-n", "1", "HEAD"])?;
    let mut commits = listed.split(' ').map(str::to_owned);
    Ok((commits.next().unwrap_or_default(), commits.collect()))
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

pub(crate) struct Settlement {
    pub(crate) conflicted: Vec<String>,
    pub(crate) not_written: Option<String>,
}

struct Settled {
    file: String,
    staged: Option<Staged>,
}

struct Staged {
    mode: String,
    object: String,
}

const WRITE_LIMIT: Duration = Duration::from_secs(10 * 60);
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
        let Settlement { conflicted, .. } = merge.settle_with(resolvers, |ran| {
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
    ) -> Result<Settlement, ToolError> {
        let mut settled: Vec<Settled> = Vec::new();
        let mut conflicted = self.start_with(&settled)?;
        for resolver in resolvers.iter().filter(|by| by.written().is_none()) {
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
        let not_written = self.write_again(resolvers, &conflicted, &mut settled, &told)?;
        if resolvers.iter().any(|by| by.written().is_some()) {
            conflicted = self.start_with(&settled)?;
        }
        Ok(Settlement {
            conflicted,
            not_written,
        })
    }

    fn write_again(
        &self,
        resolvers: &[Resolver],
        conflicted: &[String],
        settled: &mut Vec<Settled>,
        told: &impl Fn(&ResolverRan<'_>),
    ) -> Result<Option<String>, ToolError> {
        let mut files: Vec<(&Resolver, &WrittenFile)> = Vec::new();
        for resolver in resolvers {
            if let Some(file) = resolver.written()
                && file.is_tracked(&self.git, self.path)?
            {
                files.push((resolver, file));
            }
        }
        let tell = |resolver: &Resolver, file: &WrittenFile, left: &str| {
            told(&ResolverRan {
                resolver: resolver.name(),
                handed: file.path.clone(),
                settled: usize::from(left.is_empty()),
                left: left.to_owned(),
            });
        };
        let unmerged: Vec<&str> = conflicted
            .iter()
            .filter(|path| !files.iter().any(|(_, file)| file.path == **path))
            .map(String::as_str)
            .collect();
        if !unmerged.is_empty() {
            let left = format!(
                "it is written again only after these files are merged: {}",
                unmerged.join(", ")
            );
            for (resolver, file) in &files {
                if conflicted.contains(&file.path) {
                    tell(resolver, file, &left);
                }
            }
            return Ok(None);
        }
        for (resolver, file) in &files {
            if conflicted.contains(&file.path)
                && let Err(why) = file.takes_the_base_side(self.path)
            {
                tell(resolver, file, &why);
                return Ok(Some(why));
            }
        }
        for (resolver, file) in &files {
            let written = match file.write(self.path) {
                Err(not_written) => Err(not_written.why()),
                Ok(()) if !merging(&self.git, self.path)? => Err(String::from(NOT_MERGING)),
                Ok(()) => self
                    .left_by_resolver(&file.path)?
                    .map_err(|why| format!("{}: {why}", file.path)),
            };
            match written {
                Ok(staged) => {
                    settled.push(Settled {
                        file: file.path.clone(),
                        staged,
                    });
                    tell(resolver, file, "");
                }
                Err(why) => {
                    tell(resolver, file, &why);
                    return Ok(Some(why));
                }
            }
        }
        Ok(None)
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
        let (merged, parents) = head_and_parents(&self.git, self.path)?;
        Ok((parents == [self.head, self.base]).then_some(merged))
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
    use std::path::Path;

    use super::{Resolver, holds_markers, write_again_after_a_merge};
    use crate::git::{AUTHOR, Git};

    const LISTING: &str = "listing.txt";

    fn commits(git: &Git<'_>, dir: &Path, file: &str, text: &str) {
        std::fs::write(dir.join(file), text).unwrap();
        git.run(dir, &["add", "-A"]).unwrap();
        let commit = ["commit", "-q", "-m", file];
        git.run(dir, &[&AUTHOR[..], &commit].concat()).unwrap();
    }

    #[test]
    fn a_resolver_of_either_kind_names_the_files_it_settles() {
        let settles = Resolver::new("list", ["*.list", "all.txt"], |_, _| Ok(())).unwrap();
        assert_eq!(settles.patterns(), ["*.list", "all.txt"]);
        let writes = Resolver::writes_again("listing", LISTING, "sh", ["-c", "true"]);
        assert_eq!(writes.patterns(), [LISTING]);
        assert!(writes.settles(LISTING));
    }

    #[test]
    fn a_merge_someone_else_made_and_a_fast_forward_reached_is_not_written_again() {
        let git = Git::limited_to(crate::DEFAULT_GIT_LIMIT);
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let run = |args: &[&str]| git.run(dir, args).unwrap();
        let merges = |other: &str| {
            let merge = ["merge", "-q", "--no-edit", other];
            run(&[&AUTHOR[..], &merge].concat());
        };
        run(&["init", "-q", "-b", "ours"]);
        commits(&git, dir, LISTING, "stale\n");
        run(&["branch", "main"]);
        commits(&git, dir, "ours.txt", "ours\n");
        let ours = git.head(dir).unwrap();
        run(&["checkout", "-q", "main"]);
        commits(&git, dir, "main.txt", "main\n");
        run(&["checkout", "-q", "-b", "updated-elsewhere", &ours]);
        merges("main");
        let updated_elsewhere = git.head(dir).unwrap();
        let writes = [Resolver::writes_again(
            "listing",
            LISTING,
            "sh",
            ["-c", "echo written > listing.txt"],
        )];
        let written_again = |merged_in: &str| {
            assert!(
                write_again_after_a_merge(&git, dir, &ours, merged_in, &writes)
                    .unwrap()
                    .is_none()
            );
            git.head(dir).unwrap()
        };

        run(&["checkout", "-q", "ours"]);
        merges("updated-elsewhere");
        assert_eq!(git.head(dir).unwrap(), updated_elsewhere);
        assert_eq!(run(&["rev-parse", "HEAD^1"]), ours);
        assert_eq!(written_again("updated-elsewhere"), updated_elsewhere);

        run(&["reset", "-q", "--hard", &ours]);
        merges("main");
        let merged = git.head(dir).unwrap();
        assert_ne!(written_again("main"), merged);
        assert_eq!(run(&["show", "HEAD:listing.txt"]), "written");
        assert_eq!(run(&["rev-parse", "HEAD^1"]), ours);
    }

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
