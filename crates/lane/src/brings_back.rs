use std::collections::HashSet;
use std::path::Path;

use crate::git::{Git, ToolError};
use crate::old_spelling::shell_word;
use crate::{Cx, Error, Repo, STACK_LANDER_STATUS, unit_branch};

pub const LET_THROUGH_REFS: &str = "refs/wf/let-through/";
pub const OWN_WORK_DIR: &str = "own-work";
const NAMED_AT_MOST: usize = 10;

pub(crate) struct Lost {
    pub(crate) named: String,
    pub(crate) let_through: String,
    newest: Vec<String>,
}

pub(crate) fn lost_in(
    git: &Git,
    dir: &Path,
    repo: &Repo,
    branch: &str,
    heads: &[&str],
    also_once: Vec<String>,
) -> Result<Option<Lost>, ToolError> {
    let tracking = format!("refs/remotes/{}/{}", repo.remote, repo.branch);
    let tip = git.run(dir, &["rev-parse", "--verify", &tracking])?;
    let mut once = tips_fetched(git, dir, &tracking)?;
    once.extend(also_once);
    once.push(format!("^{tip}\n"));
    let args = ["rev-list", "--ignore-missing", "--stdin"];
    let dropped = git.bytes(dir, &args, Some(once.join("\n").as_bytes()))?;
    let dropped = String::from_utf8_lossy(&dropped);
    let mut dropped: HashSet<&str> = dropped.lines().collect();
    if dropped.is_empty() {
        return Ok(None);
    }
    for head in heads {
        let commit = format!("{head}^{{commit}}");
        if git.ran(dir, &["cat-file", "-e", &commit])?.code != Some(0) {
            return Ok(None);
        }
    }
    let not_tip = format!("^{tip}");
    let mut args = vec!["rev-list", "--topo-order", "--parents", &not_tip];
    args.extend(heads);
    let held = git.run(dir, &args)?;
    let lost_of = |dropped: &HashSet<&str>| -> Vec<Vec<&str>> {
        held.lines()
            .map(|line| line.split(' ').collect::<Vec<_>>())
            .filter(|ids| dropped.contains(ids[0]))
            .collect()
    };
    if lost_of(&dropped).is_empty() {
        return Ok(None);
    }
    let allowed = let_through(git, dir, repo, branch)?;
    dropped.retain(|commit| !allowed.contains(*commit));
    let lost = lost_of(&dropped);
    if lost.is_empty() {
        return Ok(None);
    }
    let mut show = vec!["show", "-s", "--format=%H %s"];
    show.extend(lost.iter().take(NAMED_AT_MOST).map(|ids| ids[0]));
    let mut named = git.run(dir, &show)?;
    if lost.len() > NAMED_AT_MOST {
        named.push_str(&format!("\nand {} more", lost.len() - NAMED_AT_MOST));
    }
    let under_another: HashSet<&str> = lost.iter().flat_map(|ids| &ids[1..]).copied().collect();
    let newest = lost.iter().map(|ids| ids[0]);
    Ok(Some(Lost {
        named,
        let_through: format!("{}:{LET_THROUGH_REFS}{branch}/{tip}", heads[0]),
        newest: newest
            .filter(|commit| !under_another.contains(commit))
            .map(str::to_owned)
            .collect(),
    }))
}

fn tips_fetched(git: &Git, dir: &Path, tracking: &str) -> Result<Vec<String>, ToolError> {
    let shown = git.ran(dir, &["reflog", "show", "--format=%H", tracking])?;
    let mut tips: Vec<String> = shown.stdout.lines().map(str::to_owned).collect();
    let before_the_oldest = format!("{tracking}@{{{}}}", tips.len());
    let args = ["rev-parse", "--verify", "--quiet", &before_the_oldest];
    let oldest = git.ran(dir, &args)?.stdout.trim().to_owned();
    if oldest.bytes().any(|byte| byte != b'0') {
        tips.push(oldest);
    }
    Ok(tips)
}

fn let_through(
    git: &Git,
    dir: &Path,
    repo: &Repo,
    branch: &str,
) -> Result<HashSet<String>, ToolError> {
    let pattern = format!("{LET_THROUGH_REFS}{branch}/*");
    let listed = git.run(dir, &["ls-remote", &repo.remote, &pattern])?;
    let mut commits = HashSet::new();
    for line in listed.lines() {
        if let Some((head, name)) = line.split_once('\t')
            && let Some((_, tip)) = name.rsplit_once('/')
        {
            let covered = git.ran(dir, &["rev-list", head, &format!("^{tip}")])?;
            commits.extend(covered.stdout.lines().map(str::to_owned));
        }
    }
    Ok(commits)
}

impl Cx<'_> {
    pub(crate) fn refuse_to_bring_back(&self, dir: &Path, head: &str) -> Result<(), Error> {
        self.refuse_to_bring_back_keeping(dir, head, None)
    }

    pub(crate) fn refuse_to_bring_back_keeping(
        &self,
        dir: &Path,
        head: &str,
        unpushed_fix: Option<&str>,
    ) -> Result<(), Error> {
        let heads: Vec<&str> = unpushed_fix.into_iter().chain([head]).collect();
        let git = self.git();
        let Repo {
            root,
            remote,
            branch: onto,
        } = self.repo;
        let branch = unit_branch(self.store, self.unit.id)?;
        let bases = self
            .store
            .sql()?
            .prepare(
                "SELECT DISTINCT json_extract(result, '$.base') FROM effect WHERE unit = ?1
                 AND kind IN ('workspace', 'workspace_at_tip') AND result IS NOT NULL",
            )?
            .query_map([self.unit.id.0], |row| row.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        let Some(lost) = lost_in(&git, dir, self.repo, &branch, &heads, bases)? else {
            return Ok(());
        };
        tracing::warn!(
            name: "land.would_bring_back",
            unit = self.unit.id.0,
            attempt = self.attempt,
            head,
            commits = lost.named,
            "land.would_bring_back"
        );
        let shown = |path: &Path| {
            let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
            shell_word(&path.to_string_lossy())
        };
        let tree = self.state_dir.join(OWN_WORK_DIR).join(&branch);
        let (root, tree) = (shown(root), shown(&tree));
        let without: String = lost.newest.iter().map(|id| format!(" '^{id}'")).collect();
        let on_the_remote = format!("refs/heads/{branch}");
        let is_pushed = !git
            .run(dir, &["ls-remote", remote, &on_the_remote])?
            .is_empty();
        let (push, clear_the_status) = if is_pushed {
            (
                format!("git -C {tree} push --force {remote} HEAD:{on_the_remote} &&\n"),
                format!(
                    "\n\nIf its pull request shows a failed {STACK_LANDER_STATUS} status, run this too:\n(cd {root} && gh api 'repos/{{owner}}/{{repo}}/statuses/{head}' --silent -f state=success -f context={STACK_LANDER_STATUS})"
                ),
            )
        } else {
            (String::new(), String::new())
        };
        let picked = heads.join(" ");
        let fix_kept = unpushed_fix
            .map(|fix| format!(" The unit's last fix, {fix}, was never pushed, because a review refused it or a check failed on it. These commands keep it and push it with the rest."))
            .unwrap_or_default();
        Err(Error::BringsBack {
            why: format!(
                "{onto} was moved back, and this unit's work at {} still holds commits it dropped, so landing it would bring them back. Nothing landed. The commits:\n{}\n\nTo keep only the unit's own work, run these and requeue the unit.{fix_kept} Merge commits are left out, so look over the result:\ngit -C {root} fetch {remote} &&\ngit -C {root} worktree add --detach {tree} {remote}/{onto} &&\ngit -C {tree} cherry-pick --keep-redundant-commits --no-merges --topo-order {picked} '^{remote}/{onto}'{without} &&\ngit -C {root} branch -f {branch} \"$(git -C {tree} rev-parse HEAD)\" &&\n{push}git -C {root} worktree remove {tree}\n\nTo land the dropped commits with this unit after all, run this and requeue it. It covers these commits for this unit and nothing dropped later:\ngit -C {root} push {remote} {}{clear_the_status}",
                heads[0], lost.named, lost.let_through
            ),
        })
    }
}
