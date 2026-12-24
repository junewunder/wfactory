use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::git::{Git, ToolError};
use crate::resolver::{Settled, Staged};
use crate::usage::{read_kept, write_kept};

pub const SOLVED_CONFLICTS_DIR: &str = "solved-conflicts";
const MOST_SETTLEMENTS_KEPT: usize = 16;
const MARKER_SIZE: usize = 40;
const SUBMODULE_MODE: &str = "160000";
const REGULAR_MODES: [&str; 2] = ["100644", "100755"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Text {
    mode: String,
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Change {
    file: String,
    before: Option<Text>,
    after: Option<Text>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct KeptSettlement {
    conflicted: Vec<Change>,
    mended_beside_them: Vec<Change>,
}

type Index = BTreeMap<String, Staged>;

pub(super) struct AsBegun {
    conflicted: BTreeMap<String, Text>,
    merged_cleanly: Index,
}

#[derive(Default)]
pub(super) struct Solved {
    pub(super) files: Vec<String>,
    pub(super) staged: Vec<Settled>,
}

pub(super) struct SolvedBefore {
    dir: PathBuf,
}

#[derive(Clone, Copy)]
pub(super) struct InTree<'a> {
    pub(super) git: &'a Git<'a>,
    pub(super) tree: &'a Path,
}

struct MergedBlob {
    object: String,
    conflicts: bool,
}

fn hunks(text: &Text) -> BTreeSet<String> {
    let opens = format!("{} ", "<".repeat(MARKER_SIZE));
    let closes = format!("{} ", ">".repeat(MARKER_SIZE));
    let mut found = BTreeSet::new();
    let mut open: Option<String> = None;
    for line in text.text.split_inclusive('\n') {
        if line.starts_with(&opens) {
            open = Some(String::new());
        }
        if let Some(hunk) = &mut open {
            hunk.push_str(line.trim_end_matches('\n'));
            hunk.push('\n');
        }
        if line.starts_with(&closes) {
            found.extend(open.take());
        }
    }
    found
}

impl InTree<'_> {
    fn index(&self, more: &[&str]) -> Result<Vec<(String, String, Staged)>, ToolError> {
        let args = [&["--literal-pathspecs", "ls-files", "-s", "-z"], more].concat();
        let listed = self.git.run(self.tree, &args)?;
        Ok(listed
            .split('\0')
            .filter_map(|entry| {
                let (described, file) = entry.split_once('\t')?;
                let [mode, object, stage] = described.split(' ').collect::<Vec<_>>()[..] else {
                    return None;
                };
                let staged = Staged {
                    mode: mode.to_owned(),
                    object: object.to_owned(),
                };
                Some((file.to_owned(), stage.to_owned(), staged))
            })
            .collect())
    }

    fn merged_files(&self) -> Result<Index, ToolError> {
        let listed = self.index(&[])?.into_iter();
        Ok(listed
            .filter(|(_, stage, _)| stage == "0")
            .map(|(file, _, staged)| (file, staged))
            .collect())
    }

    fn text(&self, staged: &Staged) -> Result<Option<Text>, ToolError> {
        if staged.mode == SUBMODULE_MODE {
            return Ok(None);
        }
        let shows = ["cat-file", "blob", &staged.object];
        let content = self.git.bytes(self.tree, &shows, None)?;
        Ok(String::from_utf8(content).ok().map(|text| Text {
            mode: staged.mode.clone(),
            text,
        }))
    }

    fn object(&self, text: &str) -> Result<String, ToolError> {
        let writes = ["hash-object", "-w", "--stdin"];
        let named = self.git.bytes(self.tree, &writes, Some(text.as_bytes()))?;
        Ok(String::from_utf8_lossy(&named).trim().to_owned())
    }

    fn merged(
        &self,
        [ours, base, theirs]: [&str; 3],
        more: &[&str],
    ) -> Result<Option<MergedBlob>, ToolError> {
        let merges = [
            &["merge-file", "-q", "--object-id"],
            more,
            &[ours, base, theirs],
        ]
        .concat();
        let ran = self.git.ran(self.tree, &merges)?;
        Ok(match ran.code {
            Some(conflicts @ 0..=127) => Some(MergedBlob {
                object: ran.stdout.trim().to_owned(),
                conflicts: conflicts > 0,
            }),
            _ => None,
        })
    }

    fn conflicted_text(&self, file: &str) -> Result<Option<Text>, ToolError> {
        let mut stages: BTreeMap<String, Staged> = self
            .index(&["-u", "--", file])?
            .into_iter()
            .map(|(_, stage, staged)| (stage, staged))
            .collect();
        let (Some(ours), Some(theirs)) = (stages.remove("2"), stages.remove("3")) else {
            return Ok(None);
        };
        if ours.mode != theirs.mode || !REGULAR_MODES.contains(&ours.mode.as_str()) {
            return Ok(None);
        }
        let base = match stages.remove("1") {
            Some(base) => base.object,
            None => self.object("")?,
        };
        let marker_size = format!("--marker-size={MARKER_SIZE}");
        let shown = [
            "--zdiff3",
            &marker_size,
            "-L",
            "ours",
            "-L",
            "base",
            "-L",
            "theirs",
        ];
        let merged = self.merged([&ours.object, &base, &theirs.object], &shown)?;
        let Some(MergedBlob {
            object,
            conflicts: true,
        }) = merged
        else {
            return Ok(None);
        };
        self.text(&Staged {
            mode: ours.mode,
            object,
        })
    }

    pub(super) fn as_begun(&self, conflicted: &[String]) -> Result<AsBegun, ToolError> {
        let mut texts = BTreeMap::new();
        for file in conflicted {
            if let Some(text) = self.conflicted_text(file)? {
                texts.insert(file.clone(), text);
            }
        }
        Ok(AsBegun {
            conflicted: texts,
            merged_cleanly: self.merged_files()?,
        })
    }

    fn made_again(
        &self,
        change: &Change,
        now: Option<&Text>,
    ) -> Result<Option<Option<Text>>, ToolError> {
        if now == change.before.as_ref() || now == change.after.as_ref() {
            return Ok(Some(change.after.clone()));
        }
        let (Some(before), Some(after), Some(now)) = (&change.before, &change.after, now) else {
            return Ok(None);
        };
        if now.mode != before.mode {
            return Ok(None);
        }
        let mut objects = Vec::new();
        for one in [after, before, now] {
            objects.push(self.object(&one.text)?);
        }
        let [ours, base, theirs] = &objects[..] else {
            return Ok(None);
        };
        let Some(MergedBlob {
            object,
            conflicts: false,
        }) = self.merged([ours, base, theirs], &[])?
        else {
            return Ok(None);
        };
        let made = self.text(&Staged {
            mode: after.mode.clone(),
            object,
        })?;
        Ok(made.map(Some))
    }

    fn solved_again(&self, change: &Change, now: &Text) -> Result<Option<Option<Text>>, ToolError> {
        let solved = change.before.as_ref().map(hunks).unwrap_or_default();
        let asked = hunks(now);
        if asked.is_empty() || !asked.is_subset(&solved) {
            return Ok(None);
        }
        let made = self.made_again(change, Some(now))?;
        Ok(made.filter(|made| made.as_ref().is_none_or(|text| hunks(text).is_empty())))
    }

    fn mended_again(
        &self,
        kept: &KeptSettlement,
        begun: &AsBegun,
        conflicted: &[String],
        made: &BTreeMap<String, Option<Text>>,
    ) -> Result<Option<BTreeMap<String, Option<Text>>>, ToolError> {
        let mut mended = BTreeMap::new();
        for change in &kept.mended_beside_them {
            if conflicted.contains(&change.file) {
                return Ok(None);
            }
            let now = match (
                made.get(&change.file),
                begun.merged_cleanly.get(&change.file),
            ) {
                (Some(made), _) => made.clone(),
                (None, None) => None,
                (None, Some(staged)) => match self.text(staged)? {
                    Some(text) => Some(text),
                    None => return Ok(None),
                },
            };
            let Some(made) = self.made_again(change, now.as_ref())? else {
                return Ok(None);
            };
            if made != now {
                mended.insert(change.file.clone(), made);
            }
        }
        Ok(Some(mended))
    }

    fn settlement_to_keep(
        &self,
        begun: &AsBegun,
        conflicted: &[String],
        written: impl Fn(&str) -> bool,
    ) -> Result<Option<KeptSettlement>, ToolError> {
        let settled = self.merged_files()?;
        let mut kept = KeptSettlement {
            conflicted: Vec::new(),
            mended_beside_them: Vec::new(),
        };
        for (file, before) in &begun.conflicted {
            let after = match settled.get(file) {
                None => None,
                Some(staged) => match self.text(staged)? {
                    Some(text) => Some(text),
                    None => return Ok(None),
                },
            };
            kept.conflicted.push(Change {
                file: file.clone(),
                before: Some(before.clone()),
                after,
            });
        }
        let files: BTreeSet<&String> = begun.merged_cleanly.keys().chain(settled.keys()).collect();
        for file in files {
            let sides = [begun.merged_cleanly.get(file), settled.get(file)];
            if sides[0] == sides[1] || conflicted.contains(file) || written(file) {
                continue;
            }
            let mut texts = Vec::new();
            for side in sides {
                let text = match side {
                    None => None,
                    Some(staged) => match self.text(staged)? {
                        Some(text) => Some(text),
                        None => return Ok(None),
                    },
                };
                texts.push(text);
            }
            let after = texts.pop().flatten();
            kept.mended_beside_them.push(Change {
                file: file.clone(),
                before: texts.pop().flatten(),
                after,
            });
        }
        Ok((!kept.conflicted.is_empty()).then_some(kept))
    }
}

impl SolvedBefore {
    pub(super) fn of_branch(state_dir: &Path, branch: &str) -> SolvedBefore {
        SolvedBefore {
            dir: state_dir
                .join(SOLVED_CONFLICTS_DIR)
                .join(branch.replace('/', "%2F")),
        }
    }

    fn file(&self, pull_request: u64) -> PathBuf {
        self.dir.join(format!("{pull_request}.json"))
    }

    fn of(&self, pull_request: u64) -> Vec<KeptSettlement> {
        read_kept(&self.file(pull_request))
    }

    fn write(&self, pull_request: u64, kept: &[KeptSettlement]) {
        let written = std::fs::create_dir_all(&self.dir)
            .map_err(|error| error.to_string())
            .and_then(|()| {
                write_kept(&self.file(pull_request), &kept).map_err(|error| error.to_string())
            });
        if let Err(why) = written {
            tracing::warn!(name: "conflict.solution_not_kept", pull_request, why, "conflict.solution_not_kept");
        }
    }

    pub(super) fn solves(
        &self,
        pull_request: u64,
        begun: &AsBegun,
        conflicted: &[String],
        at: InTree<'_>,
    ) -> Result<Solved, ToolError> {
        let mut solved = Solved::default();
        let mut made: BTreeMap<String, Option<Text>> = BTreeMap::new();
        for kept in self.of(pull_request).iter().rev() {
            let mut now_solved = BTreeMap::new();
            for change in &kept.conflicted {
                if solved.files.contains(&change.file) {
                    continue;
                }
                if let Some(now) = begun.conflicted.get(&change.file)
                    && let Some(text) = at.solved_again(change, now)?
                {
                    now_solved.insert(change.file.clone(), text);
                }
            }
            if now_solved.is_empty() {
                continue;
            }
            let Some(mended) = at.mended_again(kept, begun, conflicted, &made)? else {
                continue;
            };
            solved.files.extend(now_solved.keys().cloned());
            made.extend(now_solved);
            made.extend(mended);
        }
        for (file, text) in made {
            let staged = match text {
                None => None,
                Some(Text { mode, text }) => Some(Staged {
                    mode,
                    object: at.object(&text)?,
                }),
            };
            solved.staged.push(Settled { file, staged });
        }
        Ok(solved)
    }

    pub(super) fn keeps(
        &self,
        pull_request: u64,
        begun: &AsBegun,
        conflicted: &[String],
        written: impl Fn(&str) -> bool,
        at: InTree<'_>,
    ) -> Result<(), ToolError> {
        let Some(settlement) = at.settlement_to_keep(begun, conflicted, written)? else {
            return Ok(());
        };
        let mut kept = self.of(pull_request);
        kept.retain(|one| *one != settlement);
        kept.push(settlement);
        let too_many = kept.len().saturating_sub(MOST_SETTLEMENTS_KEPT);
        kept.drain(..too_many);
        self.write(pull_request, &kept);
        Ok(())
    }

    pub(super) fn offers_no_more(&self, pull_request: u64, begun: &AsBegun, files: &[String]) {
        let refused: BTreeMap<&String, BTreeSet<String>> = files
            .iter()
            .filter_map(|file| Some((file, hunks(begun.conflicted.get(file)?))))
            .collect();
        let mut kept = self.of(pull_request);
        for one in &mut kept {
            one.conflicted.retain(|change| {
                let solved = change.before.as_ref().map(hunks).unwrap_or_default();
                refused
                    .get(&change.file)
                    .is_none_or(|refused| refused.is_disjoint(&solved))
            });
        }
        kept.retain(|one| !one.conflicted.is_empty());
        self.write(pull_request, &kept);
    }

    pub(super) fn keeps_only(&self, open: &BTreeSet<u64>) {
        let Ok(kept) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let still: BTreeSet<PathBuf> = open.iter().map(|number| self.file(*number)).collect();
        for path in kept.flatten().map(|entry| entry.path()) {
            if !still.contains(&path)
                && let Err(why) = std::fs::remove_file(&path)
            {
                tracing::warn!(name: "conflict.solution_not_forgotten", path = %path.display(), %why, "conflict.solution_not_forgotten");
            }
        }
    }
}
