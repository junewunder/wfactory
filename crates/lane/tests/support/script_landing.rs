use std::collections::BTreeMap;
use std::path::Path;
<<<<<<< HEAD
use std::process::{Command, Output};
use std::sync::Arc;
use std::time::Duration;
=======
use std::process::Command;
use std::sync::{Arc, Mutex};
>>>>>>> bcf7a61a0eb1d8bca0c72f3935ee9780fa25c1c0

use jiff::{SignedDuration, Timestamp};
use lane::{
    BASE_SYNC_STEP, BaseMoved, Between, Clock, Cx, Gated, MergeMethod, Merges, Mode, Outcome,
    PULL_REQUEST_PUSH_STEP, PULL_REQUEST_SYNC_STEP, Program, Programs, PullRequest, Repo,
    STACK_FINDINGS, StackLander, Stop, Submitted, ToGate, VirtualClock,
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
pub const LANDS_BY_STACKS: Program = lands_by_stacks;
pub const MERGES_AS_CHECKED: Program = merges_as_checked;
pub const GATE: &str = "check";
const GATE_STATUS: &str = "gate/passes";
const LANDS: &str = "lands";
const BETWEEN_IDLE_ROUNDS: Duration = Duration::from_millis(200);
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
<<<<<<< HEAD
pub struct StackGate {
    pub pull_requests: Vec<u64>,
    pub passed: bool,
}

#[derive(Debug, Default)]
pub struct Stacks {
    pub gates: Vec<StackGate>,
    pub sent_back: Vec<u64>,
}

pub struct Race {
    pub program: Program,
    pub lanes: usize,
    pub lands_stacks: bool,
    pub shown_together: Vec<Vec<ChangeId>>,
=======
pub struct CheckRan {
    pub head: String,
    pub passed: bool,
    pub default_branch_after: String,
>>>>>>> bcf7a61a0eb1d8bca0c72f3935ee9780fa25c1c0
}

pub struct Landing {
    pub harness: Harness,
    pub gh: FakeGh,
    pub script: Arc<Script>,
    pub repository: Repository,
    pub ended: BTreeMap<ChangeId, Ended>,
    pub asked: Vec<String>,
<<<<<<< HEAD
    pub stacks: Stacks,
=======
    pub checks: Vec<CheckRan>,
>>>>>>> bcf7a61a0eb1d8bca0c72f3935ee9780fa25c1c0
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

<<<<<<< HEAD
pub fn repairs_what_is_sent_back(
    without_a_repair: Vec<ChangeId>,
) -> impl Fn(&Script, &Change, &JobSpec) -> SessionPlan + Send + Sync + 'static {
    move |script, change, spec| {
        let prompt = support::prompt_of(spec);
        let Some((_, found)) = prompt.split_once(STACK_FINDINGS) else {
            return works_its_change(script, change, &spec.dir);
        };
        if without_a_repair.contains(&change.id) {
            let refusal = found
                .lines()
                .find(|line| line.contains("the gate failed"))
                .unwrap_or_else(|| panic!("the session is not told what failed: {found}"));
            return SessionPlan::says(
                Submitted::Cant,
                &format!("the script has no repair: {refusal}"),
            );
        }
        match change.repair(&spec.dir) {
            Ok(()) => SessionPlan::says(Submitted::Done, "repaired"),
            Err(error) => SessionPlan::says(Submitted::Cant, &error.to_string()),
        }
    }
}

pub fn keeps_only_its_own_side(_: &Script, change: &Change, tree: &Path) -> SessionPlan {
=======
pub fn keeps_only_its_own_side(_: &Script, change: &Change, spec: &JobSpec) -> SessionPlan {
    let tree = spec.dir.as_path();
>>>>>>> bcf7a61a0eb1d8bca0c72f3935ee9780fa25c1c0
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
    let base_moved = BaseMoved::Rechecks { times: RECHECKS };
    lands_with(cx, unit, Merges::Factory, base_moved, CONFLICT_ROUNDS)
}

fn lands_by_stacks(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let base_moved = BaseMoved::MergesAsChecked;
    lands_with(
        cx,
        unit,
        Merges::StackLander,
        base_moved,
        lane::CONFLICT_ROUNDS,
    )
}

fn merges_as_checked(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let base_moved = BaseMoved::MergesAsChecked;
    lands_with(cx, unit, Merges::Factory, base_moved, lane::CONFLICT_ROUNDS)
}

fn lands_with(
    cx: &mut Cx<'_>,
    unit: &Unit,
    merges: Merges,
    base_moved: BaseMoved,
    conflict_rounds: u32,
) -> Result<Outcome, Stop> {
    let gate = vec![support::check(GATE, &CHECK.join(" "))];
    match support::fix_and_gate_with(cx, unit, &gate)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                title: unit.title.clone(),
                body: unit.body.clone(),
                merges,
                method: MergeMethod::Merge,
                fix: support::ask("Fix what the pull request needs."),
                review: None,
                gate,
                after_review: Vec::new(),
                rounds: 3,
                base_moved,
                conflict_rounds,
                resolvers: Vec::new(),
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

<<<<<<< HEAD
fn runs_the_check_in(tree: &Path) -> Output {
    Command::new(CHECK[0])
        .args(&CHECK[1..])
        .current_dir(tree)
=======
fn tip_of_the_default_branch(origin: &Path) -> String {
    git(origin, &["rev-parse", synthetic::BRANCH])
}

fn runs_for_real(spec: &JobSpec, origin: &Path, checks: &Mutex<Vec<CheckRan>>) -> Vec<Observed> {
    let ran = Command::new(&spec.command[0])
        .args(&spec.command[1..])
        .current_dir(&spec.dir)
>>>>>>> bcf7a61a0eb1d8bca0c72f3935ee9780fa25c1c0
        .output()
        .unwrap()
}

fn runs_for_real(spec: &JobSpec) -> Vec<Observed> {
    let ran = runs_the_check_in(&spec.dir);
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
    land_in(
        script,
        &Race {
            program,
            lanes,
            lands_stacks: false,
            shown_together: Vec::new(),
        },
        move |script, change, spec| session(script, change, &spec.dir),
    )
}

fn says_each_pass_to(gh: FakeGh) -> impl Fn(&JobSpec) -> Vec<Observed> + Send + Sync + 'static {
    move |spec| {
        let ran = runs_for_real(spec);
        if ran == [exited(0)] {
            let checked = git(&spec.dir, &["rev-parse", "HEAD"]);
            gh.status(&checked, GATE_STATUS, "success");
        }
        ran
    }
}

fn notes_each_landing_among_the_calls(gh: &FakeGh) {
    let hooks = gh.origin.join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    os::write_program(
        hooks.join("reference-transaction"),
        format!(
            "#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\nwhile read -r _ new ref; do\n    if [ \"$ref\" = refs/heads/{} ]; then echo \"{LANDS} $new\" >> '{}'; fi\ndone\n",
            synthetic::BRANCH,
            gh.state.join("calls").display()
        ),
    )
    .unwrap();
}

pub fn land_in(
    script: Script,
    race: &Race,
    session: impl Fn(&Script, &Change, &JobSpec) -> SessionPlan + Send + Sync + 'static,
) -> Landing {
    let dir = tempfile::tempdir().unwrap();
    let repository = script.create_repository_in(dir.path()).unwrap();
    let harness =
        Harness::with_repositories(dir, repository.remote.clone(), repository.clone.clone());
    let gh = FakeGh::new(&harness);
    std::fs::write(gh.state.join("checks"), PASSED).unwrap();
<<<<<<< HEAD
    if race.shown_together.is_empty() {
        harness.check_does(&CHECK.join(" "), runs_for_real);
    } else {
        harness.check_does(&CHECK.join(" "), says_each_pass_to(gh.clone()));
        notes_each_landing_among_the_calls(&gh);
    }

    let script = Arc::new(script);
    let units: BTreeMap<UnitId, ChangeId> = script
        .changes()
        .iter()
        .map(|change| {
            let unit = Tracker::new(&mut harness.store())
                .add(&change.title, change.id.as_str(), KIND, harness.clock.now())
                .unwrap();
            (unit, change.id.clone())
        })
        .collect();
    for (at, together) in race.shown_together.iter().enumerate() {
        let branches: Vec<String> = units
            .iter()
            .filter(|(_, change)| together.contains(change))
            .map(|(unit, _)| harness.store_branch(unit.0))
            .collect();
        gh.holds_until_all_are_green(&format!("together-{at}"), &branches);
    }
=======
    arrange_outside_pushes(&gh);
    let checks = Arc::new(Mutex::new(Vec::new()));
    let (origin, checked) = (harness.origin.clone(), checks.clone());
    harness.check_does(&CHECK.join(" "), move |spec| {
        runs_for_real(spec, &origin, &checked)
    });

    let script = Arc::new(script);
    let units = queue(&harness, &script);
>>>>>>> bcf7a61a0eb1d8bca0c72f3935ee9780fa25c1c0
    let change_of = units.clone();
    let scripted = script.clone();
    harness.sessions_know_their_unit(move |unit, spec| {
        let change = scripted.change(&change_of[&unit]).unwrap();
        session(&scripted, change, spec)
    });

    let clock = SharedByLanes {
        inner: harness.clock.clone(),
    };
    let stacks = std::thread::scope(|scope| {
        let lanes: Vec<_> = (1..=race.lanes)
            .map(|lane| {
                let (harness, gh, clock) = (&harness, &gh, &clock);
                scope.spawn(move || {
                    works_until_empty(race.program, harness, gh, clock, &format!("lane-{lane}"));
                })
            })
            .collect();
        if race.lands_stacks {
            lands_stacks_while(&harness, &gh, || {
                lanes.iter().any(|lane| !lane.is_finished())
            })
        } else {
            Stacks::default()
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
<<<<<<< HEAD
        stacks,
    }
}

fn lands_stacks_while(harness: &Harness, gh: &FakeGh, lanes_work: impl Fn() -> bool) -> Stacks {
    gh.notices_pushed_merges();
    let mut lander = StackLander::new(
        gh.shared(),
        Repo::new(&harness.root),
        &harness.state_dir,
        GATE_STATUS,
    );
    let mut stacks = Stacks::default();
    while lanes_work() {
        let round = lander
            .round(&mut |asked: &ToGate<'_>| {
                let ran = runs_the_check_in(asked.tree);
                stacks.gates.push(StackGate {
                    pull_requests: asked.pull_requests.to_vec(),
                    passed: ran.status.success(),
                });
                Ok::<_, lane::Error>(if ran.status.success() {
                    Gated::Passed
                } else {
                    Gated::Failed {
                        why: format!("{GATE}: {}", ran.status),
                        output: String::from_utf8(ran.stdout).unwrap(),
                    }
                })
            })
            .unwrap();
        stacks.sent_back.extend(&round.sent_back);
        if !round.look_again_now() {
            std::thread::sleep(BETWEEN_IDLE_ROUNDS);
        }
    }
    stacks
=======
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
>>>>>>> bcf7a61a0eb1d8bca0c72f3935ee9780fa25c1c0
}

fn works_until_empty(
    program: Program,
    harness: &Harness,
    gh: &FakeGh,
    clock: &SharedByLanes,
    holder: &str,
) {
    let probes = lane::pull_request_probes(&gh.shared(), &Repo::new(&harness.root), POLL);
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

pub fn pairs_of(script: &Script) -> Vec<[ChangeId; 2]> {
    script
        .changes()
        .iter()
        .filter_map(|change| match &change.kind {
            Kind::Breaks { with, .. } if change.id < *with => {
                Some([change.id.clone(), with.clone()])
            }
            _ => None,
        })
        .collect()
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
        assert_eq!(
            self.in_state(State::Done).len() + self.in_state(State::Stuck).len(),
            self.script.changes().len()
        );
        self.assert_one_merge_per_done_change();
    }

    pub fn assert_one_merge_per_done_change(&self) {
        let done = self.in_state(State::Done);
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

    pub fn breaking_pairs(&self) -> Vec<[&Change; 2]> {
        let mut pairs: Vec<[&Change; 2]> = pairs_of(&self.script)
            .into_iter()
            .map(|pair| pair.map(|id| self.script.change(&id).unwrap()))
            .collect();
        for pair in &mut pairs {
            pair.sort_by_key(|change| self.pull_requests_of(&change.id));
        }
        pairs
    }

    fn first_pass_of(&self, change: &ChangeId) -> usize {
        let opened: String = self
            .harness
            .sql()
            .query_row(
                "SELECT json_extract(result, '$.head') FROM effect WHERE unit = ?1 AND kind = ?2",
                rusqlite::params![self.ended[change].unit.0, tracker::PULL_REQUEST_STEP],
                |row| row.get(0),
            )
            .unwrap();
        self.asked
            .iter()
            .position(|call| {
                call.contains(&format!("/statuses/{opened} "))
                    && call.contains("state=success")
                    && call.contains(&format!("context={GATE_STATUS}"))
            })
            .unwrap_or_else(|| panic!("no gate passed on {opened}, which {change} opened with"))
    }

    fn landed_at(&self, change: &ChangeId) -> usize {
        let commits = self.commits_on_the_default_branch();
        let nth = |commit: &str| commits.iter().position(|one| one == commit);
        let merged = nth(&self.merge_commit_of(change)).unwrap();
        self.asked
            .iter()
            .position(|call| {
                call.strip_prefix(LANDS)
                    .and_then(|tip| nth(tip.trim()))
                    .is_some_and(|tip| tip >= merged)
            })
            .unwrap()
    }

    pub fn assert_both_of_each_pair_passed_before_either_landed(&self) {
        for pair in self.breaking_pairs() {
            let passed = pair.map(|change| self.first_pass_of(&change.id));
            let landed = pair
                .iter()
                .filter(|change| self.ended[&change.id].state == State::Done)
                .map(|change| self.landed_at(&change.id))
                .min()
                .unwrap();
            assert!(
                passed.iter().all(|passed| *passed < landed),
                "one of {} and {} landed (line {landed}) before both had passed (lines {passed:?}), so nothing raced:\n{}",
                pair[0].id,
                pair[1].id,
                self.asked.join("\n")
            );
        }
    }

    pub fn commits_the_check_fails_at(&self) -> Vec<(String, String)> {
        let dir = self.harness.dir.path();
        let origin = self.harness.origin.to_str().unwrap();
        git(dir, &["clone", "-q", origin, "walked"]);
        let tree = dir.join("walked");
        let mut failing = Vec::new();
        for commit in self.commits_on_the_default_branch() {
            git(&tree, &["checkout", "-q", "--detach", &commit]);
            let ran = runs_the_check_in(&tree);
            if !ran.status.success() {
                failing.push((commit, String::from_utf8(ran.stdout).unwrap()));
            }
        }
        failing
    }

    pub fn assert_the_check_passes_at_every_commit(&self) {
        let failing = self.commits_the_check_fails_at();
        assert!(
            failing.is_empty(),
            "the check fails on the default branch at {failing:?}"
        );
    }
}
