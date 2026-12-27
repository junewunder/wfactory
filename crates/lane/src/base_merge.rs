mod gone;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use machines::base_merge::{Event, State};
use machines::{Illegal, Machine};
use serde::{Deserialize, Serialize};

use crate::base_commits::{BaseCommits, of_the_merge_under_way};
use crate::git::{Git, ToolError};
use crate::pull_request::{fetch_branch, is_ancestor, merging, unmerged};
use crate::resolver::{
    Merge, Resolver, ResolverRan, SUBMODULE_MODE, Settlement, head_and_parents, lines_with_markers,
};

pub use self::gone::{GoneName, Side};

use self::gone::{Parted, is_used_in};

const RECORD: &str = "wf-base-merge.json";

#[derive(Debug, thiserror::Error)]
pub enum BaseMergeError {
    #[error(transparent)]
    Tool(#[from] ToolError),
    #[error(transparent)]
    Illegal(#[from] Illegal),
    #[error("cannot keep how far the merge got in {}: {why}", file.display())]
    Record { file: PathBuf, why: String },
    #[error("HEAD is on no branch here, so there is none to bring the base into: switch to one")]
    NoBranch,
    #[error("{0} is the base itself, checked out here: switch to the branch of the pull request")]
    OnTheBase(String),
    #[error(
        "nothing was started, since these files have changes that are not committed: commit them or set them aside first\n{}", listed(.0)
    )]
    NotCommitted(Vec<String>),
    #[error("{remote} has no branch {branch}")]
    NoBase { remote: String, branch: String },
    #[error("this clone has no branch {0}")]
    NoBaseHere(String),
    #[error(
        "a merge that was begun another way is under way here: finish it with git commit or drop it with git merge --abort first"
    )]
    AnotherMerge,
    #[error(
        "an earlier call is still merging {0}, or was cut off while it did, and what it had left to settle is not known: wait for it if it runs, else undo this merge and bring the base in again"
    )]
    CutOff(String),
    #[error("{under_way} is being merged here, not {asked}: finish that merge or undo it first")]
    AnotherBase { under_way: String, asked: String },
    #[error(
        "the merge of {base} is not finished yet, and nothing was committed\n{}",
        listed(faults)
    )]
    NotSettled { base: String, faults: Vec<String> },
    #[error(
        "the merge of {base} is not finished yet, and nothing was committed: {why}. Mend that and call again, or write the file yourself and finish with git commit"
    )]
    NotWritten { base: String, why: String },
    #[error("no merge of the base is under way here")]
    NothingUnderWay,
    #[error("there is no merge of the base here to undo")]
    NothingToUndo,
    #[error(
        "the merge to undo was made on {merged_on}, and {here} is checked out: switch to {merged_on} first"
    )]
    MadeOnAnotherBranch { merged_on: String, here: String },
    #[error(
        "{branch} has moved on since the merge {merge}, and undoing it would drop the later commits: revert the merge with git revert -m 1 {merge} instead"
    )]
    MovedOn { branch: String, merge: String },
}

fn listed(items: &[String]) -> String {
    let lines: Vec<String> = items.iter().map(|item| format!("- {item}")).collect();
    lines.join("\n")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettledFile {
    pub file: String,
    pub by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftFile {
    pub file: String,
    pub has_markers: bool,
    pub base_commits: Option<BaseCommits>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LookAt {
    pub file: String,
    pub changed_on_both_sides: bool,
    pub names_gone: Vec<GoneName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum BroughtIn {
    AlreadyThere,
    Merged {
        commit: String,
    },
    Left {
        files: Vec<LeftFile>,
        written_at_the_end: Vec<String>,
        why_not_settled: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BaseBroughtIn {
    pub branch: String,
    pub base: String,
    pub base_commit: String,
    pub before: String,
    pub settled: Vec<SettledFile>,
    pub look_at: Vec<LookAt>,
    #[serde(flatten)]
    pub now: BroughtIn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BaseUndone {
    pub branch: String,
    pub base: String,
    pub commit: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Kept {
    file: String,
    has_markers: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    #[serde(with = "in_words")]
    state: State,
    branch: String,
    base: String,
    base_commit: String,
    before: String,
    merged: Option<String>,
    settled: Vec<SettledFile>,
    left: Vec<Kept>,
}

mod in_words {
    use machines::base_merge::State;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(state: &State, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(state)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<State, D::Error> {
        String::deserialize(from)?.parse().map_err(D::Error::custom)
    }
}

pub struct BaseMerge<'a> {
    root: &'a Path,
    resolvers: &'a [Resolver],
    git: Git<'a>,
}

impl<'a> BaseMerge<'a> {
    pub fn in_checkout(root: &'a Path, resolvers: &'a [Resolver]) -> BaseMerge<'a> {
        BaseMerge {
            root,
            resolvers,
            git: Git::limited_to(crate::DEFAULT_GIT_LIMIT),
        }
    }

    pub fn with_commits(mut self, commits: &'a crate::Commits) -> Self {
        self.git = self.git.with_commits(commits);
        self
    }

    pub fn is_under_way(&self) -> Result<bool, BaseMergeError> {
        Ok(self
            .record()?
            .is_some_and(|record| record.state.is_under_way()))
    }

    pub fn branch_to_bring_it_into(&self) -> Result<String, BaseMergeError> {
        if merging(&self.git, self.root)? {
            return Err(BaseMergeError::AnotherMerge);
        }
        let branch = self.branch()?;
        self.require_clean()?;
        Ok(branch)
    }

    fn require_clean(&self) -> Result<(), BaseMergeError> {
        let not_committed = self.not_committed()?;
        if !not_committed.is_empty() {
            return Err(BaseMergeError::NotCommitted(not_committed));
        }
        Ok(())
    }

    pub fn brings_in(
        &self,
        remote: &str,
        base_branch: &str,
    ) -> Result<BaseBroughtIn, BaseMergeError> {
        let branch = self.branch_to_bring_it_into()?;
        let tracking = format!("refs/remotes/{remote}/{base_branch}");
        let base_commit = fetch_branch(&self.git, self.root, remote, base_branch, &tracking)?
            .ok_or_else(|| BaseMergeError::NoBase {
                remote: remote.to_owned(),
                branch: base_branch.to_owned(),
            })?;
        self.brings_in_the_commit(branch, format!("{remote}/{base_branch}"), base_commit)
    }

    pub fn brings_in_a_branch_of_this_clone(
        &self,
        base_branch: &str,
    ) -> Result<BaseBroughtIn, BaseMergeError> {
        let branch = self.branch_to_bring_it_into()?;
        let tip = format!("refs/heads/{base_branch}^{{commit}}");
        let asked = ["rev-parse", "--verify", "--quiet", &tip];
        let found = self.git.ran(self.root, &asked)?;
        if found.code != Some(0) {
            return Err(BaseMergeError::NoBaseHere(base_branch.to_owned()));
        }
        let base_commit = found.stdout.trim().to_owned();
        self.brings_in_the_commit(branch, base_branch.to_owned(), base_commit)
    }

    fn brings_in_the_commit(
        &self,
        branch: String,
        base: String,
        base_commit: String,
    ) -> Result<BaseBroughtIn, BaseMergeError> {
        let before = self.git.head(self.root)?;
        let mut record = Record {
            state: State::INITIAL,
            branch,
            base,
            base_commit,
            before,
            merged: None,
            settled: Vec::new(),
            left: Vec::new(),
        };
        if is_ancestor(&self.git, self.root, &record.base_commit, &record.before)? {
            return Ok(record.answers(Vec::new(), BroughtIn::AlreadyThere));
        }
        self.keep(&record)?;
        let merged = self.merges(&mut record);
        if merged.is_err() && record.state == State::Merging && !merging(&self.git, self.root)? {
            self.moves(&mut record, Event::Undo)?;
        }
        merged
    }

    fn merges(&self, record: &mut Record) -> Result<BaseBroughtIn, BaseMergeError> {
        self.require_clean()?;
        let added = self.git.bytes(
            self.root,
            &[
                "diff-tree",
                "-r",
                "-z",
                "--name-only",
                "--no-renames",
                "--diff-filter=A",
                &record.before,
                &record.base_commit,
            ],
            None,
        )?;
        let in_the_way: Vec<_> = added
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
            .map(std::ffi::OsStr::from_bytes)
            .filter(|file| self.root.join(file).symlink_metadata().is_ok())
            .map(|file| file.to_string_lossy().into_owned())
            .collect();
        if !in_the_way.is_empty() {
            return Err(BaseMergeError::NotCommitted(in_the_way));
        }
        if is_ancestor(&self.git, self.root, &record.before, &record.base_commit)? {
            let forward = [
                "merge",
                "-q",
                "--ff-only",
                "--no-autostash",
                "--no-overwrite-ignore",
                &record.base_commit,
            ];
            self.git.run(self.root, &forward)?;
            return self.is_merged(record, Vec::new());
        }
        let of = record.clone();
        let merge = self.merge(&of);
        let conflicted_at_first = merge.begin()?;
        let failures = RefCell::new(Vec::new());
        let Settlement {
            conflicted,
            not_written,
        } = merge.settle_started(conflicted_at_first.clone(), self.resolvers, |ran| {
            told(ran, &failures)
        })?;
        record.settled = conflicted_at_first
            .into_iter()
            .filter(|file| !conflicted.contains(file))
            .filter_map(|file| {
                let by = self.resolvers.iter().find(|by| by.settles(&file))?;
                Some(SettledFile {
                    by: by.name().to_owned(),
                    file,
                })
            })
            .collect();
        let (written, left): (Vec<String>, Vec<String>) =
            conflicted.into_iter().partition(|file| self.writes(file));
        for file in &left {
            record.left.push(Kept {
                has_markers: !self.marker_lines(record, file)?.is_empty(),
                file: file.clone(),
            });
        }
        if left.is_empty() && written.is_empty() && not_written.is_none() {
            let committed = self.commits(record);
            if committed.is_err() {
                self.moves(record, Event::Leave)?;
            }
            return committed;
        }
        let look_at = self.to_look_at(record)?;
        let mut base_commits: BTreeMap<String, BaseCommits> =
            of_the_merge_under_way(&self.git, self.root, &left)?
                .into_iter()
                .map(|commits| (commits.file.clone(), commits))
                .collect();
        let files = record
            .left
            .iter()
            .map(|kept| LeftFile {
                file: kept.file.clone(),
                has_markers: kept.has_markers,
                base_commits: base_commits.remove(&kept.file),
            })
            .collect();
        self.moves(record, Event::Leave)?;
        let why_not_settled = failures
            .into_inner()
            .into_iter()
            .filter(|failed| left.is_empty() || !self.writes_a_file(&failed.resolver))
            .map(|failed| format!("{}: {}", failed.resolver, failed.why))
            .collect();
        Ok(record.answers(
            look_at,
            BroughtIn::Left {
                files,
                written_at_the_end: written,
                why_not_settled,
            },
        ))
    }

    pub fn finishes(&self, asked: Option<&str>) -> Result<BaseBroughtIn, BaseMergeError> {
        let mut record = self
            .record()?
            .filter(|record| record.state.is_under_way())
            .ok_or(BaseMergeError::NothingUnderWay)?;
        let base = record.base.clone();
        if let Some(asked) = asked
            && base != asked
            && !base
                .strip_suffix(asked)
                .is_some_and(|remote| remote.ends_with('/'))
        {
            return Err(BaseMergeError::AnotherBase {
                under_way: base,
                asked: asked.to_owned(),
            });
        }
        if record.state == State::Merging {
            return Err(BaseMergeError::CutOff(base));
        }
        let faults = self.faults(&record)?;
        if !faults.is_empty() {
            return Err(BaseMergeError::NotSettled { base, faults });
        }
        let written: Vec<String> = unmerged(&self.git, self.root)?
            .into_iter()
            .filter(|file| self.writes(file))
            .collect();
        let not_moved = self.submodules_only_the_base_moved(&record)?;
        let left_out: Vec<String> = written
            .iter()
            .chain(&not_moved)
            .map(|file| format!(":(top,exclude,literal){file}"))
            .collect();
        let mut stage = vec!["add", "-u", "--", ":/"];
        stage.extend(left_out.iter().map(String::as_str));
        self.git.run(self.root, &stage)?;
        let of = record.clone();
        let not_written =
            self.merge(&of)
                .write_again(self.resolvers, &written, &mut Vec::new(), &|ran| {
                    told(ran, &RefCell::default());
                })?;
        if let Some(why) = not_written {
            return Err(BaseMergeError::NotWritten { base, why });
        }
        for file in written {
            let by = self.resolvers.iter().find(|by| by.writes(&file));
            record.settled.extend(by.map(|by| SettledFile {
                by: by.name().to_owned(),
                file: file.clone(),
            }));
        }
        self.commits(&mut record)
    }

    pub fn undoes(&self) -> Result<BaseUndone, BaseMergeError> {
        let mut record = self
            .record()?
            .filter(|record| !record.state.is_final())
            .ok_or(BaseMergeError::NothingToUndo)?;
        if let Some(merge) = &record.merged {
            let here = self.branch()?;
            if here != record.branch {
                return Err(BaseMergeError::MadeOnAnotherBranch {
                    merged_on: record.branch,
                    here,
                });
            }
            if self.git.head(self.root)? != *merge {
                return Err(BaseMergeError::MovedOn {
                    branch: here,
                    merge: merge.clone(),
                });
            }
            self.branch_to_bring_it_into()?;
        }
        self.git
            .run(self.root, &["reset", "-q", "--hard", &record.before])?;
        self.moves(&mut record, Event::Undo)?;
        Ok(BaseUndone {
            branch: record.branch,
            base: record.base,
            commit: record.before,
        })
    }

    fn merge<'r>(&'r self, record: &'r Record) -> Merge<'r> {
        Merge {
            git: self.git,
            path: self.root,
            head: &record.before,
            base: &record.base_commit,
            waits_to_be_committed: true,
        }
    }

    fn writes(&self, file: &str) -> bool {
        self.resolvers.iter().any(|by| by.writes(file))
    }

    fn writes_a_file(&self, resolver: &str) -> bool {
        self.resolvers
            .iter()
            .any(|by| by.name() == resolver && by.written().is_some())
    }

    fn branch(&self) -> Result<String, BaseMergeError> {
        let asked = ["symbolic-ref", "--quiet", "--short", "HEAD"];
        let ran = self.git.ran(self.root, &asked)?;
        match ran.code {
            Some(0) => Ok(ran.stdout.trim().to_owned()),
            _ => Err(BaseMergeError::NoBranch),
        }
    }

    fn not_committed(&self) -> Result<Vec<String>, ToolError> {
        let asked = [
            "status",
            "--porcelain",
            "-z",
            "--untracked-files=all",
            "--no-renames",
            "--ignore-submodules=none",
        ];
        Ok(self
            .git
            .run(self.root, &asked)?
            .split_terminator('\0')
            .filter_map(|entry| entry.get(3..))
            .map(str::to_owned)
            .collect())
    }

    fn faults(&self, record: &Record) -> Result<Vec<String>, BaseMergeError> {
        let mut faults = Vec::new();
        let unmerged = unmerged(&self.git, self.root)?;
        for Kept { file, has_markers } in &record.left {
            let lines = self.marker_lines(record, file)?;
            if !lines.is_empty() {
                let lines: Vec<String> = lines.iter().map(usize::to_string).collect();
                let which = if lines.len() == 1 { "line" } else { "lines" };
                faults.push(format!(
                    "{file}: conflict markers at {which} {}",
                    lines.join(", ")
                ));
            } else if !has_markers && unmerged.contains(file) {
                faults.push(format!(
                    "{file}: git put no markers in it, so say how it is settled: git add it to keep it as it stands, or git rm it"
                ));
            }
        }
        let asked = ["ls-files", "-z", "--others", "--exclude-standard"];
        let new = self.git.run(self.root, &asked)?;
        faults.extend(new.split_terminator('\0').map(|file| {
            format!("{file}: a new file that is not staged: git add it if the merge needs it, else move it away")
        }));
        Ok(faults)
    }

    fn submodules_only_the_base_moved(&self, record: &Record) -> Result<Vec<String>, ToolError> {
        let asked = [
            "diff-index",
            "--cached",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--ignore-submodules=none",
            &record.before,
        ];
        let listed = self.git.run(self.root, &asked)?;
        let mut fields = listed.split_terminator('\0');
        let mut not_moved = Vec::new();
        while let (Some(entry), Some(file)) = (fields.next(), fields.next()) {
            let [_, SUBMODULE_MODE, before, ..] = entry.split(' ').collect::<Vec<_>>()[..] else {
                continue;
            };
            let checkout = self.root.join(file);
            if checkout.is_dir() && self.git.head(&checkout)? == before {
                not_moved.push(file.to_owned());
            }
        }
        Ok(not_moved)
    }

    fn marker_lines(&self, record: &Record, file: &str) -> Result<Vec<usize>, ToolError> {
        let path = self.root.join(file);
        if !std::fs::symlink_metadata(&path).is_ok_and(|found| found.is_file()) {
            return Ok(Vec::new());
        }
        let Ok(content) = std::fs::read(&path) else {
            return Ok(Vec::new());
        };
        let size = self.merge(record).marker_size(file)?;
        let found = lines_with_markers(&content, size);
        if found.is_empty() {
            return Ok(Vec::new());
        }
        let mut sides = Vec::new();
        for side in [&record.before, &record.base_commit] {
            let blob = ["cat-file", "blob", &format!("{side}:{file}")];
            sides.extend(self.git.bytes(self.root, &blob, None).ok());
        }
        let is_the_files_own = |line: &[u8]| {
            sides
                .iter()
                .any(|side| side.split(|byte| *byte == b'\n').any(|own| own == line))
        };
        if found.iter().all(|(_, line)| is_the_files_own(line)) {
            return Ok(Vec::new());
        }
        Ok(found.into_iter().map(|(number, _)| number).collect())
    }

    fn commits(&self, record: &mut Record) -> Result<BaseBroughtIn, BaseMergeError> {
        let look_at = self.to_look_at(record)?;
        let message = format!("Merge {} into {}", record.base, record.branch);
        if matches!(self.git.commits, crate::Commits::Wf) {
            self.git.run(self.root, &["commit", "-q", "-m", &message])?;
        } else {
            self.git.commit_staged(self.root, &message)?;
        }
        self.is_merged(record, look_at)
    }

    fn is_merged(
        &self,
        record: &mut Record,
        look_at: Vec<LookAt>,
    ) -> Result<BaseBroughtIn, BaseMergeError> {
        let commit = self.git.head(self.root)?;
        record.merged = Some(commit.clone());
        self.moves(record, Event::Commit)?;
        Ok(record.answers(look_at, BroughtIn::Merged { commit }))
    }

    fn to_look_at(&self, record: &Record) -> Result<Vec<LookAt>, ToolError> {
        let found = ["merge-base", &record.before, &record.base_commit];
        let from = self.git.run(self.root, &found)?;
        if from == record.before {
            return Ok(Vec::new());
        }
        let settled = |file: &str| {
            self.writes(file) || record.settled.iter().any(|settled| settled.file == file)
        };
        let mut look_at: BTreeMap<String, LookAt> = BTreeMap::new();
        for file in self.changed_on_both_sides(&from, record)? {
            if !settled(&file) && !record.left.iter().any(|kept| kept.file == file) {
                look_at.insert(
                    file.clone(),
                    LookAt {
                        file,
                        changed_on_both_sides: true,
                        names_gone: Vec::new(),
                    },
                );
            }
        }
        let parted = Parted {
            git: &self.git,
            root: self.root,
            from: &from,
            branch: &record.before,
            base: &record.base_commit,
        };
        for (file, mut names) in parted.names_gone_yet_newly_used(&settled)? {
            let now = std::fs::read(self.root.join(&file)).unwrap_or_default();
            let now = String::from_utf8_lossy(&now);
            names.retain(|gone| is_used_in(&gone.name, &now));
            if names.is_empty() {
                continue;
            }
            look_at
                .entry(file.clone())
                .or_insert(LookAt {
                    file,
                    changed_on_both_sides: false,
                    names_gone: Vec::new(),
                })
                .names_gone = names;
        }
        Ok(look_at.into_values().collect())
    }

    fn changed_on_both_sides(&self, from: &str, record: &Record) -> Result<Vec<String>, ToolError> {
        let by_branch = self.changed(from, &record.before)?;
        let by_base = self.changed(from, &record.base_commit)?;
        Ok(by_branch
            .into_iter()
            .filter_map(|(old, ours)| {
                let theirs = by_base.get(&old)?;
                let name = if ours == old { theirs } else { &ours };
                Some(name.clone())
            })
            .filter(|file| self.root.join(file).symlink_metadata().is_ok())
            .collect())
    }

    fn changed(&self, from: &str, to: &str) -> Result<BTreeMap<String, String>, ToolError> {
        let args = ["diff", "-z", "--name-status", "--find-renames", from, to];
        let listed = self.git.run(self.root, &args)?;
        let mut fields = listed.split_terminator('\0');
        let mut changed = BTreeMap::new();
        while let (Some(how), Some(old)) = (fields.next(), fields.next()) {
            let new = match how.starts_with(['R', 'C']) {
                true => fields.next().unwrap_or(old),
                false => old,
            };
            changed.insert(old.to_owned(), new.to_owned());
        }
        Ok(changed)
    }

    fn file(&self) -> Result<PathBuf, ToolError> {
        let path = self
            .git
            .run(self.root, &["rev-parse", "--git-path", RECORD])?;
        Ok(self.root.join(path))
    }

    fn record(&self) -> Result<Option<Record>, BaseMergeError> {
        let file = self.file()?;
        let unreadable = |why: String| BaseMergeError::Record {
            file: file.clone(),
            why,
        };
        let text = match std::fs::read(&file) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            text => text.map_err(|error| unreadable(error.to_string()))?,
        };
        let mut record: Record =
            serde_json::from_slice(&text).map_err(|error| unreadable(error.to_string()))?;
        if record.state.is_under_way() {
            self.sees_what_became_of(&mut record)?;
        }
        Ok(Some(record))
    }

    fn sees_what_became_of(&self, record: &mut Record) -> Result<(), BaseMergeError> {
        let (head, parents) = head_and_parents(&self.git, self.root)?;
        if merging(&self.git, self.root)? {
            let merged_in = self.git.run(self.root, &["rev-parse", "MERGE_HEAD"])?;
            if head == record.before && merged_in == record.base_commit {
                return Ok(());
            }
        } else if head == record.base_commit
            || parents == [record.before.as_str(), record.base_commit.as_str()]
        {
            record.merged = Some(head);
            return self.moves(record, Event::Commit);
        }
        self.moves(record, Event::EndElsewhere)
    }

    fn moves(&self, record: &mut Record, on: Event) -> Result<(), BaseMergeError> {
        let from = record.state;
        record.state = machines::step(from, on)?;
        self.keep(record)?;
        tracing::info!(
            name: "base_merge.moved",
            machine = State::NAME,
            branch = record.branch,
            base = record.base,
            base_commit = record.base_commit,
            before = record.before,
            merged = record.merged,
            settled = record.settled.len(),
            left = record.left.len(),
            from = %from,
            event = %on,
            to = %record.state,
            "base_merge.moved"
        );
        Ok(())
    }

    fn keep(&self, record: &Record) -> Result<(), BaseMergeError> {
        let file = self.file()?;
        let next = file.with_extension("next");
        serde_json::to_vec(record)
            .map_err(std::io::Error::from)
            .and_then(|text| std::fs::write(&next, text))
            .and_then(|()| std::fs::rename(&next, &file))
            .map_err(|error| BaseMergeError::Record {
                file,
                why: error.to_string(),
            })
    }
}

struct Failed {
    resolver: String,
    why: String,
}

fn told(ran: &ResolverRan<'_>, failures: &RefCell<Vec<Failed>>) {
    tracing::info!(name: "base_merge.resolver_ran", resolver = ran.resolver, handed = ran.handed, settled = ran.settled, left = ran.left, "base_merge.resolver_ran");
    if !ran.left.is_empty() {
        failures.borrow_mut().push(Failed {
            resolver: ran.resolver.to_owned(),
            why: ran.left.clone(),
        });
    }
}

impl Record {
    fn answers(&self, look_at: Vec<LookAt>, now: BroughtIn) -> BaseBroughtIn {
        BaseBroughtIn {
            branch: self.branch.clone(),
            base: self.base.clone(),
            base_commit: self.base_commit.clone(),
            before: self.before.clone(),
            settled: self.settled.clone(),
            look_at,
            now,
        }
    }
}
