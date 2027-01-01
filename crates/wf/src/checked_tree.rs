use std::fmt;
use std::path::Path;

use jiff::SignedDuration;
use lane::{
    AllNeededAsk, AllNeededRun, BeganHere, CheckRunner, DEFAULT_GIT_LIMIT, FinishedCheck, Git,
    Judged, NeededWait, OnTheseFiles, OperatorCheck, OwnerCheckRun, OwnerChecks, OwnerScope, Repo,
    Restart, Reuse, RunAsk, RunsHere, Unanswered,
};

const NO_CHECKS: &str = "this factory names no check, so nothing can say that these files are good: add one to its program with Factory::operator_check";
const ONLY_ON_TARGETS: &str = "every check of this factory runs only on a target, and none of those can judge a whole tree, so nothing can say that these files are good: add a check without targets to wf.toml, or to the factory's program with Factory::operator_check";

#[derive(Clone, Copy)]
pub struct TreeToCheck<'a> {
    pub tree: &'a Path,
    pub base: &'a str,
    pub commit: &'a str,
    pub puts_the_commit_there: &'a dyn Fn() -> anyhow::Result<()>,
}

impl fmt::Debug for TreeToCheck<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TreeToCheck")
            .field("tree", &self.tree)
            .field("base", &self.base)
            .field("commit", &self.commit)
            .finish_non_exhaustive()
    }
}

impl TreeToCheck<'_> {
    fn holds_the_commit(&self) -> bool {
        Git::limited_to(DEFAULT_GIT_LIMIT)
            .head(self.tree)
            .is_ok_and(|head| head == self.commit)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeVerdict {
    Passed { checks: Vec<String> },
    NotPassed { why: String },
    StillRunning { what: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeChecked {
    pub verdict: TreeVerdict,
    pub notes: Vec<String>,
}

pub(crate) fn scope_of(tree: &Path, scope: &OwnerScope) -> anyhow::Result<OwnerScope> {
    anyhow::ensure!(!scope.may_run.is_empty(), NO_CHECKS);
    anyhow::ensure!(
        scope.may_run.iter().any(OperatorCheck::runs_whole),
        ONLY_ON_TARGETS
    );
    let on_exact_files = scope
        .may_run
        .iter()
        .cloned()
        .map(OperatorCheck::passing_on_exact_files_alone)
        .collect();
    Ok(OwnerScope {
        checkout: tree.to_path_buf(),
        may_run: on_exact_files,
        ..scope.clone()
    }
    .where_no_job_is_started())
}

pub(crate) fn run_the_checks(
    asked: &TreeToCheck<'_>,
    scope: &OwnerScope,
    runner: &mut CheckRunner<'_>,
    repo: &Repo,
    wait: SignedDuration,
    (checks, unanswered): (&mut OwnerChecks, &mut Unanswered),
) -> anyhow::Result<TreeChecked> {
    let ends_at = runner.clock.now().saturating_add(wait)?;
    let left = |runner: &CheckRunner<'_>| {
        ends_at
            .duration_since(runner.clock.now())
            .max(SignedDuration::ZERO)
    };
    let runs_here = match asked.holds_the_commit() {
        true => RunsHere::GoOn,
        false => RunsHere::Stop,
    };
    match scope.settles_what_began_here(runner, runs_here, wait, checks, unanswered)? {
        BeganHere::NothingLeft => (asked.puts_the_commit_there)()?,
        BeganHere::Waits(waits) => {
            return Ok(TreeChecked {
                verdict: still_running(&waits),
                notes: Vec::new(),
            });
        }
        BeganHere::WentOnToTheEnd(ended) => {
            let why = not_good(&ended);
            if !why.is_empty() {
                return Ok(TreeChecked {
                    verdict: TreeVerdict::NotPassed {
                        why: why.join("\n"),
                    },
                    notes: Vec::new(),
                });
            }
        }
    }
    let ran = needed(scope, runner, repo, left(runner), (checks, unanswered))?;
    let Some(failed_before) = failed_before_this_call(&ran) else {
        return Ok(judged(&ran));
    };
    let again = RunAsk {
        check: failed_before.to_owned(),
        wait: left(runner),
        restart: Restart::Always,
    };
    match scope.run_check(runner, &again, checks, unanswered)?.run {
        OwnerCheckRun::Ended(ended) if ended.judged != Judged::Pass => Ok(TreeChecked {
            verdict: TreeVerdict::NotPassed {
                why: ended.in_words(),
            },
            notes: Vec::new(),
        }),
        OwnerCheckRun::NotReady { .. } | OwnerCheckRun::DidNotRun { .. } => Ok(judged(&ran)),
        _ => {
            let ran = needed(scope, runner, repo, left(runner), (checks, unanswered))?;
            Ok(judged(&ran))
        }
    }
}

fn needed(
    scope: &OwnerScope,
    runner: &mut CheckRunner<'_>,
    repo: &Repo,
    wait: SignedDuration,
    (checks, unanswered): (&mut OwnerChecks, &mut Unanswered),
) -> Result<AllNeededRun, lane::Error> {
    let ask = AllNeededAsk { wait, go_on: false };
    scope.run_all_needed(runner, repo, ask, checks, unanswered)
}

fn failed_before_this_call(ran: &AllNeededRun) -> Option<&str> {
    let nothing_else_is_wrong = ran.waits.is_none()
        && ran.not_ready.is_empty()
        && ran.ended.iter().all(|run| run.judged == Judged::Pass);
    ran.needed
        .checks
        .iter()
        .find(|needed| {
            nothing_else_is_wrong && matches!(needed.on_these_files, OnTheseFiles::Failed(_))
        })
        .map(|needed| needed.check.as_str())
}

fn judged(ran: &AllNeededRun) -> TreeChecked {
    let mut notes: Vec<String> = Vec::new();
    if !ran.needed.covered_by_no_check.is_empty() {
        notes.push(format!(
            "no check covers {}",
            ran.needed.covered_by_no_check.join(", ")
        ));
    }
    notes.extend(ran.needed.by_eye.iter().map(|by_eye| {
        let check = &by_eye.check;
        format!("no command can judge {check}, which a person looks at")
    }));
    TreeChecked {
        verdict: verdict(ran),
        notes,
    }
}

fn still_running(waits: &NeededWait) -> TreeVerdict {
    let what = match waits {
        NeededWait::For(OwnerCheckRun::Running { check, job, .. }) => {
            format!("the check {check} still runs, as job {job}")
        }
        NeededWait::For(OwnerCheckRun::WaitingForRoom { check, no_room, .. }) => {
            format!("the check {check} waits for room: {no_room}")
        }
        NeededWait::ToStop(run) if run.left_to_others => format!(
            "the check {}, which another session began on the files there, still runs as job {}",
            run.check, run.job
        ),
        NeededWait::For(_) | NeededWait::ToStop(_) => {
            String::from("an earlier run on other files is still stopping")
        }
    };
    TreeVerdict::StillRunning { what }
}

fn not_good(ended: &[FinishedCheck]) -> Vec<String> {
    let of = |run: &FinishedCheck| match (&run.judged, run.reuse) {
        (Judged::Pass, Some(Reuse::FilesChanged)) => {
            let changed = run.changed_since.as_ref();
            let names = changed.map_or_else(String::new, |files| {
                format!(": {}", files.names().join(", "))
            });
            Some(format!(
                "the check {} changed files while it ran, so its pass says nothing of the files it was given{names}",
                run.check
            ))
        }
        (Judged::Pass, _) => None,
        _ => Some(run.in_words()),
    };
    ended.iter().filter_map(of).collect()
}

fn verdict(ran: &AllNeededRun) -> TreeVerdict {
    if let Some(waits) = &ran.waits {
        return still_running(waits);
    }
    let unread = &ran.needed.packages_unread;
    if ran.all_passed() && unread.is_empty() {
        let checks = ran.needed.checks.iter();
        return TreeVerdict::Passed {
            checks: checks.map(|needed| needed.check.clone()).collect(),
        };
    }
    let mut why = not_good(&ran.ended);
    why.extend(ran.not_ready.iter().map(OwnerCheckRun::in_words));
    why.extend(unread.iter().map(lane::PackagesUnread::in_words));
    if why.is_empty() {
        let not_passed = ran
            .needed
            .checks
            .iter()
            .filter(|needed| !matches!(needed.on_these_files, OnTheseFiles::Passed(_)));
        let names: Vec<&str> = not_passed.map(|needed| needed.check.as_str()).collect();
        why.push(format!("no pass is on record for {}", names.join(", ")));
    }
    TreeVerdict::NotPassed {
        why: why.join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use jiff::{SignedDuration, Timestamp};
    use lane::{
        CheckRunner, ListedTargets, MustRunTests, OperatorCheck, OwnerChecks, OwnerScope, Repo,
        RunCheck, TargetsOf, Unanswered, VirtualClock,
    };
    use os::{End, How, Observed};
    use test_services::Scripted;

    use super::{TreeToCheck, TreeVerdict, run_the_checks, scope_of};

    const LAMP: &str = "lamp.txt";
    const RUNNING: Observed = Observed::Running {
        pid: 7,
        memory_in_use: None,
    };

    fn git(dir: &Path, args: &[&str]) -> String {
        let ran = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    struct Tree {
        dir: tempfile::TempDir,
        os: Scripted,
        clock: VirtualClock,
        scope: OwnerScope,
        checks: OwnerChecks,
        put_there: Cell<usize>,
    }

    impl Tree {
        fn new() -> Tree {
            let dir = tempfile::tempdir().unwrap();
            let tree = dir.path().join("tree");
            std::fs::create_dir(&tree).unwrap();
            std::fs::create_dir(dir.path().join("state")).unwrap();
            git(&tree, &["init", "-q", "-b", "main"]);
            git(&tree, &["config", "user.name", "ada"]);
            git(&tree, &["config", "user.email", "ada@example.com"]);
            git(&tree, &["commit", "-q", "--allow-empty", "-m", "Begin"]);
            git(&tree, &["switch", "-q", "--detach"]);
            std::fs::write(tree.join(LAMP), "lit\n").unwrap();
            git(&tree, &["add", LAMP]);
            git(&tree, &["commit", "-q", "-m", "Light the lamp"]);
            let check = RunCheck {
                name: String::from("lit"),
                command: vec![String::from("is-lit")],
                time_limit: SignedDuration::from_mins(30),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                keyed: None,
                red_at_base: None,
                must_run_tests: MustRunTests::OnATarget,
            };
            let scope = OwnerScope::new(tree.clone(), Vec::new(), None).with_checks([check]);
            let os = Scripted::new();
            os.on_start(|_| vec![RUNNING]);
            os.on_stop(|_| Some(Observed::Absent));
            Tree {
                scope: scope_of(&tree, &scope).unwrap(),
                dir,
                os,
                clock: VirtualClock::new(Timestamp::UNIX_EPOCH),
                checks: OwnerChecks::new(),
                put_there: Cell::new(0),
            }
        }

        fn path(&self) -> PathBuf {
            self.dir.path().join("tree")
        }

        fn is_checked(&mut self, commit: &str) -> TreeVerdict {
            let (tree, state_dir) = (self.path(), self.dir.path().join("state"));
            let mut store = crate::commands::open_store(&state_dir, Timestamp::UNIX_EPOCH).unwrap();
            let env = BTreeMap::new();
            let mut runner = CheckRunner {
                store: &mut store,
                inside_hold: None,
                os: &self.os,
                clock: &self.clock,
                state_dir: &state_dir,
                passed_env: &env,
                memory_reserve: 0,
                slot_limits: const { &std::collections::BTreeMap::new() },
                machine_file: None,
                stop_timeout: Duration::from_secs(10),
                poll: SignedDuration::from_secs(1),
                room_poll: SignedDuration::from_secs(1),
                prepare: None,
                max_attempts: 1,
            };
            let puts_it_there = || {
                self.put_there.set(self.put_there.get() + 1);
                git(&tree, &["reset", "-q", "--hard", commit]);
                git(&tree, &["clean", "-q", "-f", "-d"]);
                Ok(())
            };
            let asked = TreeToCheck {
                tree: &tree,
                base: "main",
                commit,
                puts_the_commit_there: &puts_it_there,
            };
            let repo = Repo {
                branch: String::from("main"),
                ..Repo::new(&tree)
            };
            run_the_checks(
                &asked,
                &self.scope,
                &mut runner,
                &repo,
                SignedDuration::from_secs(5),
                (&mut self.checks, &mut Unanswered::new()),
            )
            .unwrap()
            .verdict
        }

        fn the_check_passes(&self) {
            let name = self.os.starts().last().unwrap().name.clone();
            let end = End {
                how: How::Exited { code: 0 },
                ended_at: None,
                memory_peak: None,
                cpu_ns: None,
                timed_out: false,
                asleep: None,
            };
            self.os.set(&name, Observed::Ended(end));
        }
    }

    fn still_runs(verdict: &TreeVerdict) -> bool {
        matches!(verdict, TreeVerdict::StillRunning { .. })
    }

    #[test]
    fn files_are_not_put_back_under_a_running_check_and_a_pass_on_changed_files_is_none() {
        let mut tree = Tree::new();
        let commit = git(&tree.path(), &["rev-parse", "HEAD"]);
        assert!(still_runs(&tree.is_checked(&commit)));
        std::fs::write(tree.path().join(LAMP), "lit by the check\n").unwrap();
        assert!(still_runs(&tree.is_checked(&commit)));
        assert_eq!((tree.put_there.get(), tree.os.starts().len()), (1, 1));

        tree.the_check_passes();
        let TreeVerdict::NotPassed { why } = tree.is_checked(&commit) else {
            panic!("a pass on other files counted");
        };
        assert!(why.contains("the check lit changed files") && why.ends_with(LAMP));
        assert_eq!(tree.put_there.get(), 1);

        assert!(still_runs(&tree.is_checked(&commit)));
        assert_eq!((tree.put_there.get(), tree.os.starts().len()), (2, 2));
        let lamp = std::fs::read_to_string(tree.path().join(LAMP)).unwrap();
        assert_eq!(lamp, "lit\n");
    }

    #[test]
    fn a_check_that_kept_a_file_while_it_ran_passes_in_the_call_that_hears_its_end() {
        let mut tree = Tree::new();
        let commit = git(&tree.path(), &["rev-parse", "HEAD"]);
        tree.is_checked(&commit);
        let kept = tree.path().join("running.txt");
        std::fs::write(&kept, "kept while it runs\n").unwrap();
        assert!(still_runs(&tree.is_checked(&commit)));
        std::fs::remove_file(&kept).unwrap();
        tree.the_check_passes();
        let checks = vec![String::from("lit")];
        assert_eq!(tree.is_checked(&commit), TreeVerdict::Passed { checks });
        assert_eq!(tree.os.starts().len(), 1);
    }

    #[test]
    fn a_tree_is_not_judged_by_checks_that_run_only_on_a_target() {
        let tree = Tree::new();
        let whole = tree.scope.may_run[0].clone();
        let of = TargetsOf::Check(String::from("unit"));
        let on_targets = whole
            .clone()
            .on_a_listed_target(ListedTargets::matching(of, "packages/*"));
        let with = |checks: Vec<OperatorCheck>| {
            let scope = tree.scope.clone().with_checks(checks);
            scope_of(&tree.path(), &scope).map(|scope| scope.may_run.len())
        };
        let why = with(vec![on_targets.clone()]).unwrap_err().to_string();
        assert!(why.contains("runs only on a target"), "{why}");
        assert_eq!(with(vec![on_targets, whole]).unwrap(), 2);
    }

    #[test]
    fn a_check_of_another_commit_is_stopped_before_this_one_is_put_there() {
        let mut tree = Tree::new();
        let commit = git(&tree.path(), &["rev-parse", "HEAD"]);
        tree.is_checked(&commit);
        let other = git(
            &tree.path(),
            &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "Later"],
        );
        assert!(still_runs(&tree.is_checked(&other)));
        assert_eq!((tree.os.stops().len(), tree.os.starts().len()), (1, 2));
        assert_eq!(git(&tree.path(), &["rev-parse", "HEAD"]), other);
    }
}
