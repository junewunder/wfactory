use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::Path;

use crate::forced_push::clone::CloneHere;
use crate::git::{fields, path_of};
use crate::kept::Branch;

const MOST_MERGES_TRIED: usize = 40;
const MOST_COMMITS_ASKED_ABOUT: &str = "--max-count=20";
const MOST_PATHS_ASKED_ABOUT: usize = 100;
const SHORT_ID: usize = 9;

pub struct Default {
    pub shown: String,
    pub tip: String,
}

pub fn told_of_changes_found_there(
    folder: &Path,
    defaults: &[Default],
    branches: &[Branch],
) -> String {
    let look = Look {
        clone: CloneHere { folder },
        defaults,
        merges_left: Cell::new(MOST_MERGES_TRIED),
    };
    let mut found: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for branch in branches {
        match look.where_its_changes_are(&branch.commit) {
            Ok(Some(place)) => found.entry(place).or_default().push(&branch.name),
            Ok(None) => {}
            Err(error) => tracing::warn!(
                name: "kept.not_compared",
                branch = branch.name,
                error = format!("{error:#}"),
                "kept.not_compared"
            ),
        }
    }
    found
        .into_iter()
        .map(|(place, names)| {
            format!(
                " The changes of {} {place}, judged by content.",
                super::some_of(&names)
            )
        })
        .collect()
}

struct Look<'a> {
    clone: CloneHere<'a>,
    defaults: &'a [Default],
    merges_left: Cell<usize>,
}

impl Look<'_> {
    fn where_its_changes_are(&self, tip: &str) -> anyhow::Result<Option<String>> {
        let mut bases = Vec::new();
        for default in self.defaults {
            let asked = ["merge-base", &default.tip, tip];
            let Some(base) = self.clone.git(&asked).bytes_or_none_at_exit_1()? else {
                continue;
            };
            if self.adds_nothing_to(&default.tip, tip)? {
                return Ok(Some(format!("are already on {}", default.shown)));
            }
            bases.push((default, String::from_utf8_lossy(&base).trim().to_owned()));
        }
        for (default, base) in bases {
            for commit in self.commits_that_touch_the_same(&base, tip, &default.tip)? {
                if self.adds_nothing_to(&commit, tip)? {
                    let short = commit.get(..SHORT_ID).unwrap_or(&commit);
                    return Ok(Some(format!("went into {} with {short}", default.shown)));
                }
            }
        }
        Ok(None)
    }

    fn adds_nothing_to(&self, onto: &str, tip: &str) -> anyhow::Result<bool> {
        let Some(left) = self.merges_left.get().checked_sub(1) else {
            return Ok(false);
        };
        self.merges_left.set(left);
        let merge = ["merge-tree", "--write-tree", onto, tip];
        let Some(merged) = self.clone.git(&merge).bytes_or_none_at_exit_1()? else {
            return Ok(false);
        };
        let tree = format!("{onto}^{{tree}}");
        let tree = self.clone.git(&["rev-parse", "--verify", &tree]).text()?;
        Ok(String::from_utf8_lossy(&merged).trim() == tree)
    }

    fn commits_that_touch_the_same(
        &self,
        base: &str,
        tip: &str,
        default: &str,
    ) -> anyhow::Result<Vec<String>> {
        let changed = ["diff", "--name-only", "--no-renames", "--no-relative", "-z"];
        let changed = [&changed[..], &[base, tip, "--"]].concat();
        let changed = self.clone.git(&changed).bytes()?;
        let range = format!("{base}..{default}");
        let paths = fields(&changed).take(MOST_PATHS_ASKED_ABOUT);
        let log = self.clone.git(&[
            "--literal-pathspecs",
            "rev-list",
            "--first-parent",
            MOST_COMMITS_ASKED_ABOUT,
            &range,
        ]);
        let log = log.paths(paths.map(path_of));
        Ok(log.text()?.lines().map(str::to_owned).collect())
    }
}
