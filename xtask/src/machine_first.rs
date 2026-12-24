use std::collections::BTreeSet;
use std::path::Path;

use anyhow::bail;

use crate::files::{git, read_git};

const MACHINE_SOURCES: &str = "crates/machines/src/";
const MACHINES_OWN: [&str; 2] = ["crates/machines/", "machines/"];
const REMOTE: &str = "origin";
const BRANCH_WITHOUT_A_REMOTE_HEAD: &str = "main";
const SHOWN_OTHERS: usize = 5;

const RULE: &str = "a state machine and its diagram come before the code that uses them, in a commit that touches only crates/machines/ and machines/";

#[derive(Debug, PartialEq, Eq)]
enum Compared {
    Nothing(String),
    With(String),
}

#[derive(Debug, PartialEq, Eq)]
struct Mixed {
    machines: Vec<String>,
    others: Vec<String>,
}

impl Mixed {
    fn describe(&self) -> String {
        let mut others = self
            .others
            .iter()
            .take(SHOWN_OTHERS)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let unshown = self.others.len().saturating_sub(SHOWN_OTHERS);
        if unshown > 0 {
            others.push_str(&format!(" and {unshown} more"));
        }
        format!("{} together with {others}", self.machines.join(", "))
    }
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    match compare(root)? {
        Compared::Nothing(why) => println!("machine first: compared nothing, since {why}"),
        Compared::With(base) => println!("machine first: compared with {base}"),
    }
    Ok(())
}

fn compare(root: &Path) -> anyhow::Result<Compared> {
    let default = default_branch(root)?;
    let checked_out = asked(root, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    if checked_out.as_ref() == Some(&default) {
        return Ok(Compared::Nothing(format!(
            "{default}, the default branch, is checked out"
        )));
    }
    let bases = refs_of(root, &default)?;
    if bases.is_empty() {
        return Ok(Compared::Nothing(format!(
            "HEAD shares no commit with {REMOTE}/{default} or {default}: fetch {default} to compare"
        )));
    }

    let mut judged = BTreeSet::new();
    let mut refused = Vec::new();
    for commit in commits_that_change_machines(root, &bases)? {
        let changed = changed_by(root, &commit)?;
        if let Some(mixed) = first_change_mixed(&changed, &judged) {
            refused.push((commit, mixed));
        }
        judged.extend(changed.into_iter().filter(|path| is_machine(path)));
    }
    let uncommitted = first_change_mixed(&uncommitted(root)?, &judged);

    let mut problems: Vec<String> = refused
        .iter()
        .map(|(commit, mixed)| format!("commit {commit} changes {}", mixed.describe()))
        .collect();
    problems.extend(
        uncommitted
            .iter()
            .map(|mixed| format!("the uncommitted tree changes {}", mixed.describe())),
    );
    let fix = match refused.first() {
        Some((commit, _)) => format!(
            "To split {commit}, first commit or remove whatever is uncommitted, run these, then check again:\n{}",
            split(root, commit, checked_out.as_deref())?
        ),
        None if uncommitted.is_some() => {
            format!("Commit the machine first:\n{COMMIT_THE_MACHINE}")
        }
        None => return Ok(Compared::With(bases.join(" and "))),
    };
    bail!("{RULE}, but\n{}\n{fix}", problems.join("\n"))
}

const COMMIT_THE_MACHINE: &str = "  cargo xtask machines
  git add -- :/crates/machines :/machines
  git commit -m 'Add the machine' -- :/crates/machines :/machines";

fn split(root: &Path, commit: &str, branch: Option<&str>) -> anyhow::Result<String> {
    let parent = line(read_git(root, &["rev-parse", &format!("{commit}^")])?);
    let tip = match branch {
        Some(branch) => branch.to_owned(),
        None => line(read_git(root, &["rev-parse", "HEAD"])?),
    };
    Ok(format!(
        "  git switch --detach {parent}
  git restore --source {commit} --staged --worktree -- :/crates/machines :/machines
  git commit -m 'Add the machine'
  git restore --source {commit} --staged --worktree -- :/
  git commit -C {commit}
  git rebase --rebase-merges --onto HEAD {commit} {tip}"
    ))
}

fn is_machine(path: &str) -> bool {
    path.starts_with(MACHINE_SOURCES)
}

fn first_change_mixed(changed: &[String], judged: &BTreeSet<String>) -> Option<Mixed> {
    let machines: Vec<String> = changed
        .iter()
        .filter(|path| is_machine(path) && !judged.contains(*path))
        .cloned()
        .collect();
    let others: Vec<String> = changed
        .iter()
        .filter(|path| !MACHINES_OWN.iter().any(|own| path.starts_with(own)))
        .cloned()
        .collect();
    (!machines.is_empty() && !others.is_empty()).then_some(Mixed { machines, others })
}

fn default_branch(root: &Path) -> anyhow::Result<String> {
    let remote_head = format!("refs/remotes/{REMOTE}/HEAD");
    let named = asked(root, &["symbolic-ref", "--quiet", &remote_head])?;
    Ok(named
        .as_deref()
        .and_then(|name| name.strip_prefix(&format!("refs/remotes/{REMOTE}/")))
        .unwrap_or(BRANCH_WITHOUT_A_REMOTE_HEAD)
        .to_owned())
}

pub fn default_branch_refs(root: &Path) -> anyhow::Result<Vec<String>> {
    refs_of(root, &default_branch(root)?)
}

pub fn commits_this_work_started_from(root: &Path) -> anyhow::Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    for branch in default_branch_refs(root)? {
        for side in ["HEAD", "MERGE_HEAD"] {
            found.extend(asked(root, &["merge-base", side, &branch])?);
        }
    }
    Ok(found)
}

pub fn changed_since_the_default_branch(root: &Path) -> anyhow::Result<BTreeSet<String>> {
    let mut since_each = default_branch_refs(root)?
        .into_iter()
        .map(|base| {
            let range = format!("{base}...HEAD");
            let listed = read_git(root, &["diff", "--name-only", "--no-renames", "-z", &range])?;
            Ok(between_nuls(&listed).into_iter().collect())
        })
        .collect::<anyhow::Result<Vec<BTreeSet<String>>>>()?
        .into_iter();
    let mut changed = since_each.next().unwrap_or_default();
    for since_another in since_each {
        changed.retain(|path| since_another.contains(path));
    }
    changed.extend(uncommitted(root)?);
    Ok(changed)
}

fn refs_of(root: &Path, default: &str) -> anyhow::Result<Vec<String>> {
    let mut found = Vec::new();
    for name in [
        format!("refs/remotes/{REMOTE}/{default}"),
        format!("refs/heads/{default}"),
    ] {
        if asked(root, &["merge-base", "HEAD", &name])?.is_some() {
            found.push(name);
        }
    }
    Ok(found)
}

fn commits_that_change_machines(root: &Path, bases: &[String]) -> anyhow::Result<Vec<String>> {
    let mut args = vec![
        "rev-list",
        "--reverse",
        "--topo-order",
        "--full-history",
        "--no-merges",
        "HEAD",
        "--not",
    ];
    args.extend(bases.iter().map(String::as_str));
    args.extend(["--", MACHINE_SOURCES]);
    Ok(String::from_utf8_lossy(&read_git(root, &args)?)
        .lines()
        .map(str::to_owned)
        .collect())
}

fn changed_by(root: &Path, commit: &str) -> anyhow::Result<Vec<String>> {
    let listed = read_git(
        root,
        &[
            "diff-tree",
            "--root",
            "--no-commit-id",
            "--name-only",
            "--no-renames",
            "-r",
            "-z",
            commit,
        ],
    )?;
    Ok(between_nuls(&listed))
}

fn uncommitted(root: &Path) -> anyhow::Result<Vec<String>> {
    let merge_under_way = asked(root, &["rev-parse", "--quiet", "--verify", "MERGE_HEAD"])?;
    if merge_under_way.is_some() {
        return Ok(Vec::new());
    }
    let listed = read_git(
        root,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--no-renames",
            "-z",
        ],
    )?;
    Ok(between_nuls(&listed)
        .iter()
        .filter_map(|entry| entry.get(3..))
        .map(str::to_owned)
        .collect())
}

fn between_nuls(listed: &[u8]) -> Vec<String> {
    listed
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| String::from_utf8_lossy(entry).into_owned())
        .collect()
}

pub fn asked(root: &Path, args: &[&str]) -> anyhow::Result<Option<String>> {
    let output = git(root, args)?;
    Ok(output.status.success().then(|| line(output.stdout)))
}

fn line(output: Vec<u8>) -> String {
    String::from_utf8_lossy(&output).trim().to_owned()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    use super::{Compared, check, compare};
    use crate::files::read_git;
    use crate::files::tests::git;

    const OLD: &str = "crates/machines/src/old.rs";
    const NEW: &str = "crates/machines/src/new.rs";
    const DIAGRAM: &str = "machines/new.mmd";
    const USER: &str = "crates/user/src/lib.rs";

    struct Repo(tempfile::TempDir);

    impl Repo {
        fn on_main() -> Repo {
            let repo = Repo(tempfile::tempdir().unwrap());
            repo.git(&["init", "-q", "-b", "main"]);
            for (key, value) in [
                ("user.name", "synthetic"),
                ("user.email", "synthetic@localhost"),
                ("commit.gpgsign", "false"),
                ("core.hooksPath", "/dev/null"),
            ] {
                repo.git(&["config", key, value]);
            }
            repo.commit(&[OLD, "machines/old.mmd", USER], "start");
            repo
        }

        fn on_a_branch() -> Repo {
            let repo = Repo::on_main();
            repo.git(&["switch", "-q", "-c", "work"]);
            repo
        }

        fn root(&self) -> &Path {
            self.0.path()
        }

        fn git(&self, args: &[&str]) {
            git(self.root(), args).unwrap();
        }

        fn read(&self, args: &[&str]) -> String {
            super::line(read_git(self.root(), args).unwrap())
        }

        fn write(&self, paths: &[&str], text: &str) {
            for path in paths {
                let path = self.root().join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, format!("{text}\n")).unwrap();
            }
        }

        fn commit(&self, paths: &[&str], text: &str) -> String {
            self.write(paths, text);
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", text]);
            self.read(&["rev-parse", "HEAD"])
        }

        fn refusal(&self) -> String {
            check(self.root()).unwrap_err().to_string()
        }

        fn passes_against(&self, base: &str) {
            assert_eq!(
                compare(self.root()).unwrap(),
                Compared::With(String::from(base))
            );
        }

        fn compares_nothing(&self) {
            let compared = compare(self.root()).unwrap();
            assert!(matches!(compared, Compared::Nothing(_)), "{compared:?}");
        }

        fn run_the_printed_commands(&self, refusal: &str) {
            let commands: Vec<&str> = refusal
                .lines()
                .filter(|line| line.starts_with("  git "))
                .collect();
            assert!(!commands.is_empty(), "{refusal}");
            let status = Command::new("sh")
                .args(["-ec", &commands.join("\n")])
                .current_dir(self.root())
                .status()
                .unwrap();
            assert!(status.success(), "{refusal}");
        }
    }

    #[test]
    fn a_machine_committed_before_its_implementation_passes() {
        let repo = Repo::on_a_branch();
        repo.commit(&[NEW, DIAGRAM], "machine");
        repo.commit(&[USER], "implementation");
        repo.passes_against("refs/heads/main");
        repo.commit(&[NEW, USER], "a later change to both");
        repo.write(&[NEW, USER], "a later change left uncommitted");
        repo.passes_against("refs/heads/main");
    }

    #[test]
    fn a_machine_committed_with_its_implementation_is_named_and_the_printed_commands_split_it() {
        let repo = Repo::on_a_branch();
        repo.commit(&["before.txt"], "before");
        let mixed = repo.commit(&[NEW, DIAGRAM, USER], "both");
        repo.git(&["rm", "-q", "before.txt"]);
        repo.commit(&["after.txt"], "after");
        let tree = repo.read(&["rev-parse", "HEAD^{tree}"]);

        let refusal = repo.refusal();
        assert!(
            refusal.contains(&format!(
                "commit {mixed} changes {NEW} together with {USER}"
            )),
            "{refusal}"
        );
        repo.run_the_printed_commands(&refusal);

        repo.passes_against("refs/heads/main");
        assert_eq!(repo.read(&["rev-parse", "HEAD^{tree}"]), tree);
        assert_eq!(repo.read(&["branch", "--show-current"]), "work");
        assert_eq!(
            repo.read(&["log", "--reverse", "--format=%s", "main.."]),
            "before\nAdd the machine\nboth\nafter"
        );
    }

    #[test]
    fn a_machine_uncommitted_beside_other_code_fails_until_the_printed_commands_run() {
        let repo = Repo::on_a_branch();
        repo.write(&[NEW, DIAGRAM], "machine");
        repo.passes_against("refs/heads/main");
        repo.write(&[USER, "crates/user/src/new.rs"], "implementation");
        repo.git(&["add", USER]);

        let refusal = repo.refusal();
        assert!(
            refusal.contains("the uncommitted tree changes")
                && refusal.contains("  cargo xtask machines\n"),
            "{refusal}"
        );
        repo.run_the_printed_commands(&refusal);

        repo.passes_against("refs/heads/main");
        assert_eq!(
            repo.read(&["show", "--name-only", "--format=", "HEAD"]),
            format!("{NEW}\n{DIAGRAM}")
        );
    }

    #[test]
    fn a_blank_line_to_an_existing_machine_does_not_excuse_a_new_one() {
        let repo = Repo::on_a_branch();
        repo.commit(&[OLD], "start\n");
        let mixed = repo.commit(&[OLD, NEW, DIAGRAM, USER], "both");
        let refusal = repo.refusal();
        assert!(
            refusal.contains(&format!(
                "commit {mixed} changes {NEW} together with {USER}"
            )),
            "{refusal}"
        );
    }

    #[test]
    fn a_merge_of_the_default_branch_is_not_judged_finished_or_under_way() {
        let repo = Repo::on_a_branch();
        repo.commit(&["work.txt"], "work");
        repo.git(&["switch", "-q", "main"]);
        repo.commit(&[NEW, DIAGRAM, USER], "both, on the default branch");
        repo.git(&["switch", "-q", "work"]);
        repo.git(&["merge", "-q", "--no-ff", "--no-commit", "main"]);
        repo.passes_against("refs/heads/main");
        repo.git(&["commit", "-q", "-m", "merge"]);
        repo.passes_against("refs/heads/main");

        let mixed = repo.commit(&[OLD, USER], "both, on the branch");
        assert!(repo.refusal().contains(&mixed));
    }

    #[test]
    fn the_default_branch_and_a_checkout_without_one_compare_nothing() {
        let repo = Repo::on_main();
        repo.commit(&[NEW, USER], "both");
        repo.compares_nothing();

        repo.git(&["branch", "-m", "trunk"]);
        repo.compares_nothing();
    }

    #[test]
    fn the_remotes_default_branch_is_the_base_whatever_its_name() {
        let repo = Repo::on_a_branch();
        repo.git(&["update-ref", "refs/remotes/origin/trunk", "main"]);
        repo.git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ]);
        repo.git(&["branch", "-q", "-D", "main"]);
        repo.passes_against("refs/remotes/origin/trunk");
        let mixed = repo.commit(&[NEW, USER], "both");
        assert!(repo.refusal().contains(&mixed));
    }
}
