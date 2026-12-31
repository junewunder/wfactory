use std::collections::HashSet;
use std::path::Path;

use tracker::UnitId;

use crate::git::{Git, ToolError};
use crate::needed_checks::changed_files;
use crate::old_spelling::shell_word;
use crate::{Cx, Error, Repo, STACK_LANDER_STATUS, unit_branch};

pub const LET_THROUGH_REFS: &str = "refs/wf/let-through/";
pub const OWN_WORK_DIR: &str = "own-work";
const NAMED_AT_MOST: usize = 10;

pub(crate) struct Lost {
    pub(crate) named: String,
    pub(crate) let_through: String,
    newest: Vec<String>,
    commits: HashSet<String>,
}

impl Lost {
    pub(crate) fn ids_named(&self) -> String {
        let ids = self.named.lines().map(|line| match line.split_once(' ') {
            Some((id, _)) if self.commits.contains(id) => id,
            _ => line,
        });
        ids.collect::<Vec<_>>().join("\n")
    }
}

struct Kept {
    picks: String,
    carried: Vec<String>,
    left_out: Vec<String>,
}

fn tracking_ref(repo: &Repo) -> String {
    format!("refs/remotes/{}/{}", repo.remote, repo.branch)
}

fn dropped_from(
    git: &Git,
    dir: &Path,
    repo: &Repo,
    tip: &str,
    also_once: Vec<String>,
) -> Result<HashSet<String>, ToolError> {
    let mut once = tips_fetched(git, dir, &tracking_ref(repo))?;
    once.extend(also_once);
    once.push(format!("^{tip}\n"));
    let args = ["rev-list", "--ignore-missing", "--stdin"];
    let dropped = git.bytes(dir, &args, Some(once.join("\n").as_bytes()))?;
    let dropped = String::from_utf8_lossy(&dropped);
    Ok(dropped.lines().map(str::to_owned).collect())
}

fn held_by(
    git: &Git,
    dir: &Path,
    tip: &str,
    heads: &[&str],
) -> Result<Vec<Vec<String>>, ToolError> {
    let not_tip = format!("^{tip}");
    let mut args = vec!["rev-list", "--topo-order", "--parents", &not_tip];
    args.extend(heads);
    let held = git.run(dir, &args)?;
    Ok(held
        .lines()
        .map(|line| line.split(' ').map(str::to_owned).collect())
        .collect())
}

fn newest_of(lost: &[&Vec<String>]) -> Vec<String> {
    let under_another: HashSet<&String> = lost.iter().flat_map(|ids| &ids[1..]).collect();
    lost.iter()
        .map(|ids| &ids[0])
        .filter(|commit| !under_another.contains(commit))
        .cloned()
        .collect()
}

pub(crate) fn lost_in(
    git: &Git,
    dir: &Path,
    repo: &Repo,
    branch: &str,
    heads: &[&str],
    also_once: Vec<String>,
) -> Result<Option<Lost>, ToolError> {
    let tip = git.run(dir, &["rev-parse", "--verify", &tracking_ref(repo)])?;
    let mut dropped = dropped_from(git, dir, repo, &tip, also_once)?;
    if dropped.is_empty() {
        return Ok(None);
    }
    for head in heads {
        let commit = format!("{head}^{{commit}}");
        if git.ran(dir, &["cat-file", "-e", &commit])?.code != Some(0) {
            return Ok(None);
        }
    }
    let held = held_by(git, dir, &tip, heads)?;
    let lost_of = |dropped: &HashSet<String>| -> Vec<&Vec<String>> {
        held.iter()
            .filter(|ids| dropped.contains(&ids[0]))
            .collect()
    };
    if lost_of(&dropped).is_empty() {
        return Ok(None);
    }
    let allowed = let_through(git, dir, repo, branch)?;
    dropped.retain(|commit| !allowed.contains(commit));
    let lost = lost_of(&dropped);
    if lost.is_empty() {
        return Ok(None);
    }
    let mut show = vec!["show", "-s", "--format=%H %s"];
    show.extend(lost.iter().take(NAMED_AT_MOST).map(|ids| ids[0].as_str()));
    let mut named = git.run(dir, &show)?;
    if lost.len() > NAMED_AT_MOST {
        named.push_str(&format!("\nand {} more", lost.len() - NAMED_AT_MOST));
    }
    Ok(Some(Lost {
        named,
        commits: lost.iter().map(|ids| ids[0].clone()).collect(),
        let_through: format!("{}:{LET_THROUGH_REFS}{branch}/{tip}", heads[0]),
        newest: newest_of(&lost),
    }))
}

fn keeping_its_own(
    git: &Git,
    dir: &Path,
    tree: &str,
    onto: &str,
    heads: &[&str],
    lost: &Lost,
) -> Result<Kept, ToolError> {
    let mut below = vec![format!("^{onto}")];
    below.extend(lost.newest.iter().map(|id| format!("^{id}")));
    let listed = |of: &[&str], heads: &[&str], below: &[String]| {
        let args = ["rev-list", "--topo-order", "--reverse"].iter().chain(of);
        let args = args.chain(heads).copied();
        git.run(
            dir,
            &args
                .chain(below.iter().map(String::as_str))
                .collect::<Vec<_>>(),
        )
    };
    let pick = |heads: &[&str], below: &[String]| {
        let below: String = below.iter().map(|id| format!(" '{id}'")).collect();
        format!(
            "git -C {tree} cherry-pick --keep-redundant-commits --no-merges --topo-order {}{below} &&\n",
            heads.join(" ")
        )
    };
    let merges = listed(&["--merges", "--parents"], heads, &below)?;
    let mut kept = Kept {
        picks: String::new(),
        carried: Vec::new(),
        left_out: Vec::new(),
    };
    for merge in merges.lines() {
        let ids: Vec<&str> = merge.split(' ').collect();
        let merge = ids[0];
        let written_in_it = ["show", "--remerge-diff", "--format=", merge];
        if ids.len() == 3 && git.run(dir, &written_in_it)?.is_empty() {
            continue;
        }
        let besides_the_merged = listed(&[], &[merge], &[format!("^{}", ids[ids.len() - 1])])?;
        if ids.len() != 3
            || besides_the_merged
                .lines()
                .any(|id| lost.commits.contains(id))
        {
            kept.left_out.push(merge.to_owned());
            continue;
        }
        if !listed(&["--no-merges"], &[merge], &below)?.is_empty() {
            kept.picks.push_str(&pick(&[merge], &below));
        }
        kept.picks.push_str(&format!(
            "git -C {tree} cherry-pick --keep-redundant-commits -m 2 {merge} &&\n"
        ));
        kept.carried.push(merge.to_owned());
        below.push(format!("^{merge}"));
    }
    if !listed(&["--no-merges"], heads, &below)?.is_empty() {
        kept.picks.push_str(&pick(heads, &below));
    }
    Ok(kept)
}

fn all_held(git: &Git, dir: &Path, tip: &str, heads: &[&str]) -> Result<bool, ToolError> {
    let mut args = vec!["rev-list", "--max-count=1", tip, "--not"];
    args.extend(heads);
    let missing = git.ran(dir, &args)?;
    Ok(missing.code == Some(0) && missing.stdout.trim().is_empty())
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
    let listed = git.run(dir, &["ls-remote", repo.pushes_to(), &pattern])?;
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
    pub(crate) fn next_check_is_fresh(&self) -> Result<bool, Error> {
        Ok(!self.previewing && !self.next_step_is_over()?)
    }

    pub(crate) fn fetch_unless_the_remote_is_away(&self) {
        let fetch = ["fetch", "-q", &self.repo.remote];
        if let Err(error) = self.git().run(&self.repo.root, &fetch) {
            tracing::warn!(
                name: "check.fetch_failed",
                unit = self.unit.id.0,
                attempt = self.attempt,
                why = %error,
                "check.fetch_failed: the checks go on with the default branch as last fetched, and landing fetches it again"
            );
        }
    }

    pub(crate) fn refuse_to_check_what_would_come_back(&self, commit: &str) -> Result<(), Error> {
        if self.dropped_from_the_tip()?.is_some() {
            self.refuse_to_bring_back(&self.repo.root, commit)?;
        }
        Ok(())
    }

    pub(crate) fn changed_by_the_unit(
        &self,
        base: &str,
        commit: &str,
    ) -> Result<Vec<String>, Error> {
        let git = self.git();
        let root = &self.repo.root;
        let mut changed = changed_files(&git, root, base, commit)?;
        let Some((tip, dropped)) = self.dropped_from_the_tip()? else {
            return Ok(changed);
        };
        let held = held_by(&git, root, &tip, &[commit])?;
        let let_through: Vec<&Vec<String>> = held
            .iter()
            .filter(|ids| dropped.contains(&ids[0]))
            .collect();
        for newest in newest_of(&let_through) {
            let since: HashSet<String> = changed_files(&git, root, &newest, commit)?
                .into_iter()
                .collect();
            changed.retain(|path| since.contains(path));
        }
        Ok(changed)
    }

    fn dropped_from_the_tip(&self) -> Result<Option<(String, HashSet<String>)>, Error> {
        let git = self.git();
        let root = &self.repo.root;
        let tracking = tracking_ref(self.repo);
        let tip = git.ran(root, &["rev-parse", "--verify", "--quiet", &tracking])?;
        if tip.code != Some(0) {
            return Ok(None);
        }
        let tip = tip.stdout.trim().to_owned();
        let dropped = dropped_from(
            &git,
            root,
            self.repo,
            &tip,
            self.bases_it_had(self.unit.id)?,
        )?;
        Ok((!dropped.is_empty()).then_some((tip, dropped)))
    }

    fn bases_it_had(&self, unit: UnitId) -> Result<Vec<String>, Error> {
        Ok(self
            .store
            .sql()?
            .prepare(
                "SELECT DISTINCT json_extract(result, '$.base') FROM effect WHERE unit = ?1
                 AND kind IN ('workspace', 'workspace_at_tip') AND result IS NOT NULL",
            )?
            .query_map([unit.0], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    pub(crate) fn refuse_to_bring_back(&self, dir: &Path, head: &str) -> Result<(), Error> {
        self.refuse_to_bring_back_keeping(dir, head, None)
    }

    pub(crate) fn refuse_to_bring_back_keeping(
        &self,
        dir: &Path,
        head: &str,
        unpushed_fix: Option<&str>,
    ) -> Result<(), Error> {
        self.refuse_that_a_unit_brings_back((self.unit.id, self.attempt), dir, head, unpushed_fix)
    }

    pub(crate) fn refuse_that_a_unit_brings_back(
        &self,
        (unit, attempt): (UnitId, u32),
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
            ..
        } = self.repo;
        let pushes_to = self.repo.pushes_to();
        let branch = unit_branch(self.store, unit)?;
        let Some(lost) = lost_in(
            &git,
            dir,
            self.repo,
            &branch,
            &heads,
            self.bases_it_had(unit)?,
        )?
        else {
            return Ok(());
        };
        tracing::warn!(
            name: "land.would_bring_back",
            unit = unit.0,
            attempt,
            head,
            commits = lost.ids_named(),
            "land.would_bring_back"
        );
        let shown = |path: &Path| {
            let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
            shell_word(&path.to_string_lossy())
        };
        let tree = self.state_dir.join(OWN_WORK_DIR).join(&branch);
        let (root, tree) = (shown(root), shown(&tree));
        let kept = keeping_its_own(&git, dir, &tree, &format!("{remote}/{onto}"), &heads, &lost)?;
        let on_the_remote = format!("refs/heads/{branch}");
        let pushed = git.run(dir, &["ls-remote", pushes_to, &on_the_remote])?;
        let pushed = pushed.split_whitespace().next();
        let finish = format!(
            "git -C {root} branch -f {branch} \"$(git -C {tree} rev-parse HEAD)\" &&\ngit -C {root} worktree remove {tree}"
        );
        let push_over = |seen: &str| {
            format!(
                "git -C {tree} push --force-with-lease={on_the_remote}:{seen} {pushes_to} HEAD:{on_the_remote} &&\n"
            )
        };
        let overwritten = match pushed {
            Some(tip) if !all_held(&git, dir, tip, &heads)? => format!(
                "{}The branch on {pushes_to} is at {tip}, which holds commits this unit's work does not. These commands do not pick them, and the push overwrites them. Before you run them, see what each holds and save what you need:\ngit -C {root} fetch {pushes_to} {on_the_remote} && git -C {root} log -p {tip} --not {}\n\n",
                if kept.left_out.is_empty() { "\n\n" } else { "" },
                heads.join(" ")
            ),
            _ => String::new(),
        };
        let (push, clear_the_status) = if let Some(tip) = pushed {
            let added = format!("FETCH_HEAD '^{tip}' '^{remote}/{onto}'");
            (
                push_over(tip),
                format!(
                    "\n\nIf the push is refused because the branch moved, someone pushed to it since and nothing was overwritten. To add their commits without merges and finish, run these and requeue the unit:\ngit -C {tree} fetch {remote} &&\ngit -C {tree} fetch {pushes_to} {on_the_remote} &&\n{{ test -z \"$(git -C {tree} rev-list --no-merges {added})\" || git -C {tree} cherry-pick --keep-redundant-commits --no-merges --topo-order {added}; }} &&\n{}{finish}\n\nIf its pull request shows a failed {STACK_LANDER_STATUS} status, run this too:\n(cd {root} && gh api 'repos/{{owner}}/{{repo}}/statuses/{head}' --silent -f state=success -f context={STACK_LANDER_STATUS})",
                    push_over(&format!("\"$(git -C {tree} rev-parse FETCH_HEAD)\""))
                ),
            )
        } else {
            (String::new(), String::new())
        };
        let except = if kept.left_out.is_empty() {
            ""
        } else {
            ", except what the merges named next hold"
        };
        let fix_kept = unpushed_fix
            .map(|fix| format!(" The unit's last fix, {fix}, was never pushed. These commands keep it and push it with the rest{except}."))
            .unwrap_or_default();
        let left_out = if kept.left_out.is_empty() {
            String::from(" ")
        } else {
            let shows: String = kept
                .left_out
                .iter()
                .map(|merge| format!("\ngit -C {root} show --remerge-diff {merge}"))
                .collect();
            format!(
                "\n\nThese commands lose what was written in the merges {}, because carrying it over could bring the dropped commits back. Before you run them, see what each holds and save what you need:{shows}\n\n",
                kept.left_out.join(", ")
            )
        };
        let carried = if kept.carried.is_empty() {
            String::new()
        } else {
            format!(
                ", but what was written in {} is carried over",
                kept.carried.join(", ")
            )
        };
        let picks = kept.picks;
        Err(Error::BringsBack {
            why: format!(
                "{onto} was moved back, and this unit's work at {} still holds commits it dropped, so landing it would bring them back. Nothing landed. The commits:\n{}\n\nA copy of one that a session rebased has another id and is not listed.\n\nTo keep only the unit's own work, run these and requeue the unit.{fix_kept}{left_out}{overwritten}Merge commits are left out{carried}, so look over the result:\ngit -C {root} fetch {remote} &&\ngit -C {root} worktree add --detach {tree} {remote}/{onto} &&\n{picks}{push}{finish}\n\nTo land the dropped commits with this unit after all, run this and requeue it. It covers these commits for this unit and nothing dropped later:\ngit -C {root} push {pushes_to} {}{clear_the_status}",
                heads[0], lost.named, lost.let_through
            ),
        })
    }
}
