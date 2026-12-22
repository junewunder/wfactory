use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use lane::{
    BASE_SYNC_STEP, BaseMoved, Between, Clock, Cx, MergeMethod, Merges, Mode, Outcome,
    PULL_REQUEST_PUSH_STEP, PULL_REQUEST_SYNC_STEP, Program, Programs, PullRequest, Stop,
    Submitted, VirtualClock,
};
use machines::unit::State;
use os::{JobSpec, Observed};
use serde_json::Value;
use store::Store;
use synthetic::{CHECK, Change, ChangeId, Edit, Kind, Meeting, Repository, Script};
use tracker::{Cause, On, Tracker, Unit, UnitId};

use crate::support::fake_gh::FakeGh;
use crate::support::{self, Harness, SessionPlan, exited, git, prompt_of};

const KIND: &str = "change";
const POLL: SignedDuration = SignedDuration::from_millis(5);
const LONGEST_SLEEP: SignedDuration = SignedDuration::from_mins(15);
const MORE_RECHECKS_THAN_ANY_SCRIPT_HAS_CHANGES: u32 = 1000;
pub const LANDS_HOWEVER_OFTEN_THE_BASE_MOVES: Program =
    lands::<MORE_RECHECKS_THAN_ANY_SCRIPT_HAS_CHANGES, { lane::CONFLICT_ROUNDS }>;
pub const LANDS_WITHIN_BOUNDS: Program =
    lands::<{ lane::CONFLICT_ROUNDS }, { lane::CONFLICT_ROUNDS }>;
pub const STOPS_AT_THE_FIRST_CONFLICT: Program = lands::<{ lane::CONFLICT_ROUNDS }, 0>;
const PASSED: &str =
    r#"[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"SUCCESS"}]"#;

struct SharedByLanes {
    inner: Arc<VirtualClock>,
}

impl Clock for SharedByLanes {
    fn now(&self) -> Timestamp {
        self.inner.now()
    }

    fn awake(&self) -> SignedDuration {
        self.inner.awake()
    }

    fn sleep(&self, duration: SignedDuration) {
        assert!(
            self.awake() < LONGEST_SLEEP,
            "the lanes slept {LONGEST_SLEEP:#} between them: a unit waits on something the driver never brings about"
        );
        std::thread::sleep(duration.unsigned_abs());
        self.inner.advance(duration);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub unit: UnitId,
    pub state: State,
    pub attempt: u32,
    pub note: String,
    pub cause: Option<Cause>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rounds {
    pub conflicts: usize,
    pub rechecks: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRan {
    pub head: String,
    pub passed: bool,
    pub default_branch_after: String,
}

pub struct Landing {
    pub harness: Harness,
    pub gh: FakeGh,
    pub script: Arc<Script>,
    pub repository: Repository,
    pub ended: BTreeMap<ChangeId, Ended>,
    pub asked: Vec<String>,
    pub checks: Vec<CheckRan>,
}

pub fn works_its_change(script: &Script, change: &Change, spec: &JobSpec) -> SessionPlan {
    let tree = spec.dir.as_path();
    let prompt = prompt_of(spec);
    if let Some((_, needed)) = prompt.split_once(lane::FIX_HEADING)
        && !merge_under_way(tree)
        && change.is_held_by(tree).unwrap()
    {
        let why = format!("the script has no fix for {}: {}", change.id, needed.trim());
        return SessionPlan::says(Submitted::Cant, &why);
    }
    let worked = match &change.kind {
        _ if !merge_under_way(tree) => change.apply(tree),
        Kind::SameFile {
            with,
            meeting: Meeting::Conflicts,
        } => script.settle(tree, &change.id, with),
        Kind::Crowd { .. } => {
            keeps_side_of_conflicts("--theirs", tree);
            change.apply(tree)
        }
        kind => {
            let why = format!("the script settles no conflict of {}: {kind:?}", change.id);
            return SessionPlan::says(Submitted::Cant, &why);
        }
    };
    match worked {
        Ok(()) => SessionPlan::says(Submitted::Done, &change.title),
        Err(error) => SessionPlan::says(Submitted::Cant, &error.to_string()),
    }
}

pub fn keeps_only_its_own_side(_: &Script, change: &Change, spec: &JobSpec) -> SessionPlan {
    let tree = spec.dir.as_path();
    if merge_under_way(tree) {
        keeps_side_of_conflicts("--ours", tree);
    } else {
        change.apply(tree).unwrap();
    }
    SessionPlan::says(Submitted::Done, &change.title)
}

fn keeps_side_of_conflicts(side: &str, tree: &Path) {
    for path in git(tree, &["diff", "--name-only", "--diff-filter=U"]).lines() {
        git(tree, &["checkout", side, "--", path]);
    }
}

fn merge_under_way(tree: &Path) -> bool {
    Command::new("git")
        .args(["rev-parse", "--quiet", "--verify", "MERGE_HEAD"])
        .current_dir(tree)
        .output()
        .unwrap()
        .status
        .success()
}

fn lands<const RECHECKS: u32, const CONFLICT_ROUNDS: u32>(
    cx: &mut Cx<'_>,
    unit: &Unit,
) -> Result<Outcome, Stop> {
    let gate = vec![support::check("check", &CHECK.join(" "))];
    match support::fix_and_gate_with(cx, unit, &gate)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                title: unit.title.clone(),
                body: unit.body.clone(),
                merges: Merges::Factory,
                method: MergeMethod::Merge,
                fix: support::ask("Fix what the pull request needs."),
                review: None,
                gate,
                after_review: Vec::new(),
                rounds: 3,
                base_moved: BaseMoved::Rechecks { times: RECHECKS },
                conflict_rounds: CONFLICT_ROUNDS,
                resolvers: Vec::new(),
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn tip_of_the_default_branch(origin: &Path) -> String {
    git(origin, &["rev-parse", synthetic::BRANCH])
}

fn runs_for_real(spec: &JobSpec, origin: &Path, checks: &Mutex<Vec<CheckRan>>) -> Vec<Observed> {
    let ran = Command::new(&spec.command[0])
        .args(&spec.command[1..])
        .current_dir(&spec.dir)
        .output()
        .unwrap();
    std::fs::write(&spec.output, [ran.stdout, ran.stderr].concat()).unwrap();
    checks.lock().unwrap().push(CheckRan {
        head: git(&spec.dir, &["rev-parse", "HEAD"]),
        passed: ran.status.success(),
        default_branch_after: tip_of_the_default_branch(origin),
    });
    vec![exited(ran.status.code().unwrap())]
}

pub fn land(script: Script, lanes: usize) -> Landing {
    land_with(script, lanes, works_its_change)
}

pub fn land_with(
    script: Script,
    lanes: usize,
    session: impl Fn(&Script, &Change, &JobSpec) -> SessionPlan + Send + Sync + 'static,
) -> Landing {
    land_as(LANDS_HOWEVER_OFTEN_THE_BASE_MOVES, script, lanes, session)
}

pub fn land_meeting(
    script: Script,
    lanes: usize,
    arrange_outside_pushes: impl FnOnce(&FakeGh),
    session: impl Fn(&Script, &Change, &JobSpec) -> SessionPlan + Send + Sync + 'static,
) -> Landing {
    land_through(
        LANDS_HOWEVER_OFTEN_THE_BASE_MOVES,
        script,
        lanes,
        arrange_outside_pushes,
        session,
    )
}

pub fn land_as(
    program: Program,
    script: Script,
    lanes: usize,
    session: impl Fn(&Script, &Change, &JobSpec) -> SessionPlan + Send + Sync + 'static,
) -> Landing {
    land_through(program, script, lanes, |_| (), session)
}

fn land_through(
    program: Program,
    script: Script,
    lanes: usize,
    arrange_outside_pushes: impl FnOnce(&FakeGh),
    session: impl Fn(&Script, &Change, &JobSpec) -> SessionPlan + Send + Sync + 'static,
) -> Landing {
    let dir = tempfile::tempdir().unwrap();
    let repository = script.create_repository_in(dir.path()).unwrap();
    let harness =
        Harness::with_repositories(dir, repository.remote.clone(), repository.clone.clone());
    let gh = FakeGh::new(&harness);
    std::fs::write(gh.state.join("checks"), PASSED).unwrap();
    arrange_outside_pushes(&gh);
    let checks = Arc::new(Mutex::new(Vec::new()));
    let (origin, checked) = (harness.origin.clone(), checks.clone());
    harness.check_does(&CHECK.join(" "), move |spec| {
        runs_for_real(spec, &origin, &checked)
    });

    let script = Arc::new(script);
    let units = queue(&harness, &script);
    let change_of = units.clone();
    let scripted = script.clone();
    harness.sessions_know_their_unit(move |unit, spec| {
        let change = scripted.change(&change_of[&unit]).unwrap();
        session(&scripted, change, spec)
    });

    let clock = SharedByLanes {
        inner: harness.clock.clone(),
    };
    std::thread::scope(|scope| {
        for lane in 1..=lanes {
            let (harness, gh, clock) = (&harness, &gh, &clock);
            scope.spawn(move || {
                works_until_empty(program, harness, gh, clock, &format!("lane-{lane}"));
            });
        }
    });

    let mut store = harness.store();
    let stuck = tracker::stuck_units(store.sql().unwrap()).unwrap();
    let ended = units
        .into_iter()
        .map(|(id, change)| {
            let (unit, history) = Tracker::new(&mut store).show(id).unwrap();
            let ended = Ended {
                unit: id,
                state: unit.state,
                attempt: unit.attempt,
                note: history
                    .last()
                    .map(|last| last.note.clone())
                    .unwrap_or_default(),
                cause: stuck
                    .iter()
                    .find(|stuck| stuck.unit == id)
                    .map(|stuck| stuck.cause.clone()),
            };
            (change, ended)
        })
        .collect();
    let asked = gh.calls();
    let checks = checks.lock().unwrap().clone();
    Landing {
        harness,
        gh,
        script,
        repository,
        ended,
        asked,
        checks,
    }
}

fn queue(harness: &Harness, script: &Script) -> BTreeMap<UnitId, ChangeId> {
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    let now = harness.clock.now();
    let mut unit_of: BTreeMap<&ChangeId, UnitId> = BTreeMap::new();
    for change in script.changes() {
        let unit = tracker
            .add(&change.title, change.id.as_str(), KIND, now)
            .unwrap();
        if let Kind::Chained { after: Some(after) } = &change.kind {
            tracker.need(unit, &On::Unit(unit_of[after]), now).unwrap();
        }
        unit_of.insert(&change.id, unit);
    }
    unit_of
        .into_iter()
        .map(|(change, unit)| (unit, change.clone()))
        .collect()
}

fn works_until_empty(
    program: Program,
    harness: &Harness,
    gh: &FakeGh,
    clock: &SharedByLanes,
    holder: &str,
) {
    let probes = lane::pull_request_probes(&gh.shared(), &lane::Repo::new(&harness.root), POLL);
    let run_probes =
        |store: &mut Store| -> Between { support::ask_probes(store, &probes, &|| clock.now()) };
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.settings.holder = holder.to_owned();
    setup.settings.gh = gh.shared();
    setup.settings.probes = probes.iter().map(|probe| probe.name.clone()).collect();
    setup.settings.poll = POLL;
    setup.between_polls = Some(&run_probes);
    lane::work(
        &mut setup,
        &Programs::new().with(KIND, program),
        Mode::UntilEmpty,
    )
    .unwrap();
}

fn says_why(cause: &Cause, note: &str) -> bool {
    match cause {
        Cause::ConflictRounds => note.contains("still conflicts with"),
        Cause::BaseKeptMoving => note.contains("moved again before"),
        _ => false,
    }
}

type ChangedLines = BTreeMap<String, Vec<String>>;

fn lines_changed_by(change: &Change) -> ChangedLines {
    let mut changed = ChangedLines::new();
    for edit in &change.edits {
        let lines = changed.entry(edit.path().to_owned()).or_default();
        match edit {
            Edit::Write { text, .. } => lines.extend(text.lines().map(|line| format!("+{line}"))),
            Edit::ReplaceLine { old, new, .. } => {
                lines.extend([format!("-{old}"), format!("+{new}")]);
            }
            Edit::AppendLine { line, .. } => lines.push(format!("+{line}")),
        }
    }
    changed
}

impl Landing {
    pub fn commits_on_the_default_branch(&self) -> Vec<String> {
        let range = format!("{}..{}", self.repository.base_commit, synthetic::BRANCH);
        let listed = git(
            &self.harness.origin,
            &["rev-list", "--first-parent", "--reverse", &range],
        );
        std::iter::once(self.repository.base_commit.clone())
            .chain(listed.lines().map(String::from))
            .collect()
    }

    pub fn pull_requests_of(&self, change: &ChangeId) -> Vec<u64> {
        let unit = self.ended[change].unit;
        self.gh.on_branch(&self.harness.store_branch(unit.0))
    }

    pub fn merge_commit_of(&self, change: &ChangeId) -> String {
        let numbers = self.pull_requests_of(change);
        let [number] = numbers[..] else {
            panic!("{change} opened {numbers:?}, not one pull request");
        };
        assert_eq!(self.gh.state_of(number), "MERGED", "{change}'s #{number}");
        self.gh.merge_commit(number)
    }

    fn lines_merged_at(&self, commit: &str) -> ChangedLines {
        let origin = &self.harness.origin;
        let before = format!("{commit}^1");
        let compare = |options: &[&str]| {
            let args = [&["diff-tree", "-r", "--no-renames"], options].concat();
            git(origin, &args)
        };
        compare(&["--name-only", &before, commit])
            .lines()
            .map(|path| {
                let patch = compare(&["-p", "--unified=0", &before, commit, "--", path]);
                let lines = patch
                    .lines()
                    .skip_while(|line| !line.starts_with("@@"))
                    .filter(|line| line.starts_with(['+', '-']))
                    .map(String::from)
                    .collect();
                (path.to_owned(), lines)
            })
            .collect()
    }

    pub fn merged_as_another_change(&self) -> Vec<ChangeId> {
        self.script
            .changes()
            .iter()
            .filter(|change| {
                self.lines_merged_at(&self.merge_commit_of(&change.id)) != lines_changed_by(change)
            })
            .map(|change| change.id.clone())
            .collect()
    }

    pub fn assert_every_change_landed_once(&self) {
        for (change, ended) in &self.ended {
            assert_eq!(
                (ended.state, ended.attempt),
                (State::Done, 1),
                "{change}: {ended:?}"
            );
        }
        let mut merged: Vec<String> = self
            .script
            .changes()
            .iter()
            .map(|change| self.merge_commit_of(&change.id))
            .collect();
        merged.sort_unstable();
        let mut landed = self.commits_on_the_default_branch().split_off(1);
        landed.sort_unstable();
        assert_eq!(landed, merged, "one merge on the default branch per change");
    }

    pub fn in_state(&self, state: State) -> Vec<&Change> {
        self.script
            .changes()
            .iter()
            .filter(|change| self.ended[&change.id].state == state)
            .collect()
    }

    pub fn rounds_of(&self, change: &ChangeId) -> Rounds {
        let steps: Vec<(String, Value, Value)> = self
            .harness
            .sql()
            .prepare("SELECT kind, input, result FROM effect WHERE unit = ?1 ORDER BY attempt, seq")
            .unwrap()
            .query_map([self.ended[change].unit.0], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap()
            .map(|row| {
                let (kind, input, result): (String, String, Option<String>) = row.unwrap();
                let read = |text: &str| serde_json::from_str(text).unwrap();
                (
                    kind,
                    read(&input),
                    result.as_deref().map_or(Value::Null, read),
                )
            })
            .collect();
        let conflicts = steps
            .iter()
            .filter(|(kind, input, _)| {
                kind == PULL_REQUEST_SYNC_STEP && input["merge_base_branch"] == true
            })
            .count();
        let rechecks = steps
            .windows(2)
            .filter(|pair| {
                let [(kind, _, synced), (next, pushed, _)] = pair else {
                    return false;
                };
                kind == BASE_SYNC_STEP
                    && next == PULL_REQUEST_PUSH_STEP
                    && pushed["head"] == synced["head"]
            })
            .count();
        Rounds {
            conflicts,
            rechecks,
        }
    }

    pub fn told_by_change(&self) -> String {
        self.script
            .changes()
            .iter()
            .map(|change| {
                let ended = &self.ended[&change.id];
                let Rounds {
                    conflicts,
                    rechecks,
                } = self.rounds_of(&change.id);
                let why = if ended.state == State::Done {
                    String::new()
                } else {
                    format!(" because {}", ended.note)
                };
                format!(
                    "{} ({}): {}, {conflicts} conflict rounds, {rechecks} rechecks{why}\n",
                    change.title, change.id, ended.state
                )
            })
            .collect()
    }

    fn lost_or_unexplained(&self) -> Vec<String> {
        let around = tempfile::tempdir().unwrap();
        let origin = self.harness.origin.to_str().unwrap();
        git(around.path(), &["clone", "-q", origin, "ended"]);
        let tree = around.path().join("ended");
        let is_on = |change: &Change, branch: &str| {
            let tip = format!("refs/remotes/origin/{branch}");
            if git(&tree, &["for-each-ref", &tip]).is_empty() {
                return false;
            }
            git(&tree, &["checkout", "-q", "--detach", &tip]);
            change.is_held_by(&tree).unwrap()
        };
        self.script
            .changes()
            .iter()
            .filter_map(|change| {
                let ended = &self.ended[&change.id];
                let wrong = match (ended.state, &ended.cause) {
                    (State::Done, _) => (!is_on(change, synthetic::BRANCH)).then(|| {
                        format!(
                            "ended done, but {} lost its lines {:?}",
                            synthetic::BRANCH,
                            lines_changed_by(change)
                        )
                    }),
                    (State::Stuck, Some(cause)) if says_why(cause, &ended.note) => {
                        let branch = self.harness.store_branch(ended.unit.0);
                        (!is_on(change, &branch)).then(|| {
                            format!("ended stuck, but its branch {branch} does not hold it")
                        })
                    }
                    _ => Some(format!(
                        "ended neither done nor stuck at one of its bounds: {ended:?}"
                    )),
                };
                wrong.map(|wrong| format!("{} ({}) {wrong}", change.title, change.id))
            })
            .collect()
    }

    pub fn assert_every_change_landed_or_stopped_with_its_reason(&self) {
        let wrong = self.lost_or_unexplained();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        let done = self.in_state(State::Done);
        assert_eq!(
            done.len() + self.in_state(State::Stuck).len(),
            self.script.changes().len()
        );
        let mut merged: Vec<String> = done
            .iter()
            .map(|change| self.merge_commit_of(&change.id))
            .collect();
        merged.sort_unstable();
        let mut landed = self.commits_on_the_default_branch().split_off(1);
        landed.sort_unstable();
        assert_eq!(
            landed, merged,
            "one merge on the default branch per done change"
        );
    }

    pub fn times_asked_to_merge(&self, change: &ChangeId) -> usize {
        self.pull_requests_of(change)
            .into_iter()
            .map(|number| {
                let asks = format!("pr merge {number} ");
                self.asked
                    .iter()
                    .filter(|call| call.starts_with(&asks))
                    .count()
            })
            .sum()
    }

    pub fn assert_the_check_passes_at_every_commit(&self) {
        let dir = self.harness.dir.path();
        let origin = self.harness.origin.to_str().unwrap();
        git(dir, &["clone", "-q", origin, "walked"]);
        let tree = dir.join("walked");
        for commit in self.commits_on_the_default_branch() {
            git(&tree, &["checkout", "-q", "--detach", &commit]);
            let ran = Command::new(CHECK[0])
                .args(&CHECK[1..])
                .current_dir(&tree)
                .output()
                .unwrap();
            assert!(
                ran.status.success(),
                "the check fails at {commit} on the default branch: {}",
                String::from_utf8_lossy(&ran.stdout)
            );
        }
    }
}
