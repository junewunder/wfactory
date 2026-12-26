use jiff::Timestamp;
use wf::first_look::WorkTree;

use crate::git::{FileOfACommit, StillUncommitted};
use crate::note::{Content, Version};
use crate::on_disk::content_of;

enum Took {
    WhatWasThereAt(Timestamp),
    SomethingInNoNote { authored_at: i64 },
}

pub struct Taken {
    by_commits: Vec<Took>,
    there_now: Content,
}

impl Taken {
    pub fn of(
        tree: &WorkTree,
        file: &StillUncommitted,
        versions: &[Version],
    ) -> anyhow::Result<Taken> {
        let on_disk = || content_of(&tree.folder().join(&file.path));
        Taken::by(tree, &file.commits, versions, on_disk)
    }

    pub fn by(
        tree: &WorkTree,
        commits: &[FileOfACommit],
        versions: &[Version],
        there_now: impl FnOnce() -> anyhow::Result<Content>,
    ) -> anyhow::Result<Taken> {
        let mut by_commits = Vec::new();
        for commit in commits {
            by_commits.push(what_it_took(commit, &commit.content(tree)?, versions));
        }
        let is_in_doubt = by_commits
            .iter()
            .any(|took| matches!(took, Took::SomethingInNoNote { .. }));
        Ok(Taken {
            by_commits,
            there_now: if is_in_doubt {
                there_now()?
            } else {
                Content::NotRead
            },
        })
    }

    pub fn has(&self, version: &Version) -> bool {
        let is_still_there =
            version.content != Content::NotRead && version.content == self.there_now;
        self.by_commits.iter().any(|took| match took {
            Took::WhatWasThereAt(at) => version.at <= *at,
            Took::SomethingInNoNote { authored_at } => {
                version.at.as_second() <= *authored_at && !is_still_there
            }
        })
    }
}

fn what_it_took(commit: &FileOfACommit, content: &Content, versions: &[Version]) -> Took {
    versions
        .iter()
        .filter(|version| version.content != Content::NotRead && version.content == *content)
        .map(|version| version.at)
        .filter(|at| at.as_second() <= commit.committed_at)
        .max()
        .map_or(
            Took::SomethingInNoNote {
                authored_at: commit.authored_at,
            },
            Took::WhatWasThereAt,
        )
}
