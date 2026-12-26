use std::path::Path;

use wf::report::shell::git::{Act, Does, Push, RefChange};

use super::tree::{BRANCHES, HEAD, Tree, revision};
use super::{Moment, Sending};
use crate::git::Git;
use crate::git_words::subcommand;

const TRACKED: &str = "refs/remotes/";
const SAYS_A_PUSH_MOVED_IT: &str = "update by push";
const HASH_AND_WHY: &str = "--format=%H %gs";

impl Moment {
    pub(super) fn reads(self, git_command: &str) -> bool {
        match self {
            Moment::BeforeItRuns => true,
            Moment::AfterItCommitted => git_command == "commit",
            Moment::AfterItSent => git_command == "push",
        }
    }
}

impl Sending<'_> {
    pub(super) fn committed(
        &mut self,
        does: &Does,
        folder: &Path,
        tree: &Tree,
    ) -> anyhow::Result<()> {
        if *does == Does::OnlyReads || tree.now.tip.is_none() {
            return Ok(());
        }
        self.tells_the_branch(tree);
        let commits = self
            .call
            .ran
            .iter()
            .filter(|found| {
                found.ran.program == "git"
                    && found.folder.as_deref() == Some(folder)
                    && subcommand(&found.ran.args).is_some_and(|(name, _)| name == "commit")
            })
            .count()
            .max(1);
        let newest = format!("--max-count={commits}");
        self.log_of(&tree.top, &["--first-parent", &newest, HEAD], &|_| true)
    }

    pub(super) fn pushed(&mut self, does: &Does, tree: &Tree) -> anyhow::Result<()> {
        let Does::Acts(acts) = does else {
            return Ok(());
        };
        for act in acts {
            if let Act::Pushes(push) = act {
                self.last_pushed(push, tree)?;
            }
        }
        Ok(())
    }

    fn last_pushed(&mut self, push: &Push, tree: &Tree) -> anyhow::Result<()> {
        let top = &tree.top;
        let Some(remote) = super::push::remote_at(top, &push.remote)? else {
            return Ok(());
        };
        let mut sent = Vec::new();
        let mut had_before = Vec::new();
        let mut moved = vec![format!("--exclude={remote}/{HEAD}")];
        for pushed in &push.refs {
            let Some(branch) = pushed.on_the_remote.strip_prefix(BRANCHES) else {
                continue;
            };
            if !matches!(pushed.change, RefChange::Updates { .. }) {
                continue;
            }
            let tracked = format!("{TRACKED}{remote}/{branch}");
            if revision(top, &tracked)?.is_none() {
                continue;
            }
            let args = [
                "log",
                "--walk-reflogs",
                "--max-count=2",
                "--no-show-signature",
                "--no-patch",
                HASH_AND_WHY,
                &tracked,
                "--",
            ];
            let moves = Git::new(top, &args).text()?;
            let mut moves = moves.lines().filter_map(|line| line.split_once(' '));
            let Some((now, _)) = moves
                .next()
                .filter(|(_, why)| why.starts_with(SAYS_A_PUSH_MOVED_IT))
            else {
                continue;
            };
            sent.push(now.to_owned());
            had_before.extend(moves.next().map(|(before, _)| format!("^{before}")));
            moved.push(format!("--exclude={remote}/{branch}"));
        }
        if sent.is_empty() {
            return Ok(());
        }
        let mut revisions = sent;
        revisions.extend(had_before);
        revisions.push(String::from("--not"));
        revisions.extend(moved);
        revisions.push(format!("--remotes={remote}"));
        let revisions: Vec<&str> = revisions.iter().map(String::as_str).collect();
        self.log_of(top, &revisions, &|_| true)
    }
}
