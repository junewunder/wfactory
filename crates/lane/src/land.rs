pub(crate) mod stack;

use machines::Machine;
use machines::landing::{Event, State, after_rebase};
use serde::{Deserialize, Serialize};
use tracker::{BranchTurns, CandidateId, Cause, LANDING_PUSH_STEP, TurnAsked, TurnId, UnitId};

use crate::check::{Check, Checked, Findings, Judging, Verdict};
use crate::ending::EndedBy;
use crate::fence::Spliced;
use crate::git::failed;
use crate::lander_of::{LanderOf, lander_seems_gone};
use crate::pull_request::MergedFiles;
use crate::session::Candidate;
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

pub(crate) const LANDING_REBASE_STEP: &str = "rebase";

pub const LAND_ROUNDS: u32 = 3;
pub const MOVED_WITHOUT_LANDING_CHECK: &str = "the branch moved and no landing check was given";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Landed {
    pub(crate) commit: String,
    pub(crate) merged_files: Option<MergedFiles>,
}

impl Landed {
    pub fn merged_files(&self) -> Option<MergedFiles> {
        self.merged_files
    }

    pub fn commit(&self) -> &str {
        &self.commit
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "refusal", rename_all = "snake_case")]
pub enum Refusal {
    Conflict { onto: String },
    Failed(Findings),
    NoVerdict { check: String, why: String },
    KeptMoving { rounds: u32 },
    Broken { why: String },
    BranchBroken { base: String, findings: Findings },
    BringsBack { why: String },
    LeftTheStack { why: String },
}

impl Refusal {
    pub fn is_verdict_on_the_work(&self) -> bool {
        matches!(self, Refusal::Conflict { .. } | Refusal::Failed(_))
    }

    pub(crate) fn cause(&self) -> Cause {
        match self {
            Refusal::Conflict { .. } => EndedBy::LandingConflict.into(),
            Refusal::Failed(_) => EndedBy::LandingCheckFailed.into(),
            Refusal::NoVerdict { .. } => EndedBy::NoCheckVerdict.into(),
            Refusal::KeptMoving { .. } => Cause::BaseKeptMoving,
            Refusal::Broken { .. } => Cause::Harness,
            Refusal::BranchBroken { .. } => Cause::broken_base(),
            Refusal::BringsBack { .. } => Cause::brings_back(),
            Refusal::LeftTheStack { .. } => EndedBy::LeftTheStack.into(),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Refusal::Conflict { onto } => format!("the work conflicts with {onto}"),
            Refusal::Failed(findings) => format!(
                "the landing check {} failed ({})",
                findings.check, findings.why
            ),
            Refusal::NoVerdict { check, why } if check.is_empty() => why.clone(),
            Refusal::NoVerdict { check, why } => {
                format!("the landing check {check} gave no verdict: {why}")
            }
            Refusal::KeptMoving { rounds } => {
                format!("the branch moved {rounds} times while it landed")
            }
            Refusal::BringsBack { why } | Refusal::LeftTheStack { why } => why.clone(),
            Refusal::Broken { why } => format!("the lander could not finish: {why}"),
            Refusal::BranchBroken { base, findings } => format!(
                "the landing check {} fails at the branch's tip {base} too, so the branch is broken, not the work",
                findings.check
            ),
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Refusal::Conflict { .. } => "conflict",
            Refusal::Failed(_) => "failed",
            Refusal::NoVerdict { .. } => "no_verdict",
            Refusal::KeptMoving { .. } => "kept_moving",
            Refusal::Broken { .. } => "broken",
            Refusal::BranchBroken { .. } => "branch_broken",
            Refusal::BringsBack { .. } => "brings_back",
            Refusal::LeftTheStack { .. } => "left_the_stack",
        }
    }
}

#[derive(Serialize)]
struct RebaseInput<'a> {
    round: u32,
    remote: &'a str,
    branch: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "rebase", rename_all = "snake_case")]
enum Rebased {
    Conflict {
        onto: String,
    },
    Onto {
        head: String,
        onto: String,
        changed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        came_in: Option<Vec<String>>,
    },
}

enum CameInSince {
    LastTip(String),
    WhereItMeetsTheBranch,
}

#[derive(Serialize)]
struct PushInput<'a> {
    commit: &'a str,
    onto: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "push", rename_all = "snake_case")]
enum Pushed {
    Landed { already: bool },
    Moved,
}

type Ended = Result<Result<Landed, Refusal>, Stop>;

enum Next {
    Goes(Event),
    Ends(Event, Result<Landed, Refusal>),
}

struct Rounds {
    from: String,
    rounds: u32,
    head: String,
    onto: String,
    changed: bool,
    checks_passed_at: Option<String>,
}

struct LandingWalk {
    state: State,
    unit: UnitId,
    attempt: u32,
    candidate: Option<CandidateId>,
    previewing: bool,
}

impl LandingWalk {
    fn state(&self) -> State {
        self.state
    }

    fn on(&mut self, event: Event) -> Result<(), Error> {
        let to = machines::step(self.state, event).map_err(Error::LandingIllegal)?;
        if !self.previewing {
            tracing::info!(
                name: "landing.moved",
                unit = self.unit.0,
                attempt = self.attempt,
                candidate = self.candidate.map(|candidate| candidate.0),
                from = %self.state,
                event = %event,
                to = %to,
                "landing.moved"
            );
        }
        self.state = to;
        Ok(())
    }
}

fn event_of(stop: &Stop) -> Event {
    match stop {
        Stop::Recalled => Event::Recall,
        Stop::ClaimLost | Stop::FenceLost { .. } | Stop::FenceLetGo { .. } => Event::Lost,
        _ => Event::Broke,
    }
}

fn event_of_refusal(refusal: &Refusal) -> Event {
    match refusal {
        Refusal::Conflict { .. } => Event::Conflict,
        Refusal::Failed(_) => Event::Failed,
        Refusal::BranchBroken { .. } => Event::FailsAtTheTipToo,
        Refusal::KeptMoving { .. } => Event::KeptMoving,
        Refusal::NoVerdict { .. } | Refusal::Broken { .. } | Refusal::BringsBack { .. } => {
            Event::NoVerdict
        }
        Refusal::LeftTheStack { .. } => Event::StackSplits,
    }
}

pub(crate) fn read_by_a_key(checks: &[Check], came_in: &[String]) -> bool {
    checks.iter().any(|check| match check {
        Check::Run(run) => run
            .keyed
            .as_ref()
            .is_some_and(|keyed| came_in.iter().any(|path| keyed.selects(path))),
        Check::MayChange(_) => false,
    })
}

impl Cx<'_> {
    pub fn land(
        &mut self,
        workspace: &Workspace,
        checked: Checked,
        checks: &[Check],
    ) -> Result<Result<Landed, Refusal>, Stop> {
        if self.scopes.is_some() && self.fence == crate::Fence::Claim {
            return Err(Error::LandsThroughItsScope { called: "cx.land" }.into());
        }
        if let Some(fork) = &self.repo.fork {
            return Err(Error::LandsOnlyByPullRequest { fork: fork.clone() }.into());
        }
        let started = self.clock.now();
        let mut rounds = Rounds {
            from: checked.commit().to_owned(),
            rounds: 0,
            head: String::new(),
            onto: String::new(),
            changed: false,
            checks_passed_at: None,
        };
        let mut turn = None;
        let walked = self.walk_the_landing(workspace, checks, &mut rounds, &mut turn);
        if let Some(turn) = turn {
            self.give_back_the_branch(turn);
        }
        let ended = walked?;
        if self.previewing {
            return Ok(ended);
        }
        self.says_the_landing_ended(&ended, rounds.rounds, started)?;
        Ok(ended)
    }

    fn says_the_landing_ended(
        &self,
        ended: &Result<Landed, Refusal>,
        rounds: u32,
        started: jiff::Timestamp,
    ) -> Result<(), Error> {
        let (commit, refusal) = match ended {
            Ok(landed) => {
                crate::pull_request::close_original(
                    self.store,
                    &self.unit,
                    &self.settings.gh,
                    self.repo,
                    landed.commit(),
                    None,
                );
                (Some(landed.commit.as_str()), None)
            }
            Err(refusal) => (None, Some(refusal.name())),
        };
        tracing::info!(
            name: "land.ended",
            unit = self.unit.id.0,
            attempt = self.attempt,
            landed = ended.is_ok(),
            commit,
            refusal,
            rounds,
            further_findings = self.further_findings_filed()?,
            ms = self.clock.now().duration_since(started).as_millis(),
            "land.ended"
        );
        Ok(())
    }

    fn walk_the_landing(
        &mut self,
        workspace: &Workspace,
        checks: &[Check],
        rounds: &mut Rounds,
        turn: &mut Option<TurnId>,
    ) -> Ended {
        let mut walk = LandingWalk {
            state: State::INITIAL,
            unit: self.unit.id,
            attempt: self.attempt,
            candidate: match self.fence {
                crate::Fence::Candidate(candidate) => Some(candidate),
                crate::Fence::Claim => None,
            },
            previewing: self.previewing,
        };
        loop {
            let (event, ended) =
                match self.landing_round(walk.state(), workspace, checks, rounds, turn) {
                    Ok(Next::Goes(event)) => (event, None),
                    Ok(Next::Ends(event, ended)) => (event, Some(Ok(ended))),
                    Err(stop) => (event_of(&stop), Some(Err(stop))),
                };
            walk.on(event)?;
            if let Some(ended) = ended {
                return ended;
            }
        }
    }

    fn landing_round(
        &mut self,
        state: State,
        workspace: &Workspace,
        checks: &[Check],
        rounds: &mut Rounds,
        turn: &mut Option<TurnId>,
    ) -> Result<Next, Stop> {
        match state {
            State::Taken => Ok(Next::Goes(
                if self.lander.as_ref().is_none_or(LanderOf::goes_alone) {
                    Event::SharedScope
                } else {
                    Event::UnitScope
                },
            )),
            State::WaitingBesideOtherScopes | State::WaitingAlone => {
                self.wait_for_the_branch(turn)?;
                Ok(Next::Goes(Event::BranchHeld))
            }
            State::Rebasing => self.rebase_round(workspace, checks, rounds),
            State::Checking => self.check_round(workspace, checks, rounds),
            State::Pushing => self.push_round(workspace, rounds),
            State::Landed | State::Refused | State::PutBack | State::Stopped => {
                Ok(Next::Goes(Event::Broke))
            }
        }
    }

    fn wait_for_the_branch(&mut self, turn: &mut Option<TurnId>) -> Result<(), Stop> {
        if self.previewing {
            return Ok(());
        }
        let (Some(lander), crate::Fence::Candidate(candidate)) = (self.lander.clone(), self.fence)
        else {
            return Ok(());
        };
        let branch = self.repo.branch.clone();
        let clock = self.clock;
        let asked = TurnAsked {
            branch: &branch,
            lander: lander.scope(),
            alone: lander.goes_alone(),
            unit: self.unit.id,
            candidate,
        };
        let id = BranchTurns::new(self.store)
            .ask(&asked, || clock.now())
            .map_err(Error::from)?;
        *turn = Some(id);
        let state_dir = self.state_dir.clone();
        let own = lander.scope();
        let gone =
            |other: Option<&str>| other != own && lander_seems_gone(&state_dir, &branch, other);
        loop {
            if BranchTurns::new(self.store)
                .may_go(id)
                .map_err(Error::from)?
            {
                return Ok(());
            }
            let removed = BranchTurns::new(self.store)
                .remove_dead(&branch, &gone)
                .map_err(Error::from)?;
            if !removed.is_empty() {
                continue;
            }
            if self.fenced(self.store.sql()?)?.state == machines::unit::State::Recalling {
                return Err(Stop::Recalled);
            }
            self.clock.sleep(self.settings.poll);
        }
    }

    fn give_back_the_branch(&mut self, turn: TurnId) {
        if let Err(error) = BranchTurns::new(self.store).give_back(turn) {
            tracing::warn!(
                name: "branch.turn_kept",
                turn = turn.0,
                unit = self.unit.id.0,
                attempt = self.attempt,
                why = %error,
                "branch.turn_kept"
            );
        }
    }

    fn rebase_round(
        &mut self,
        workspace: &Workspace,
        checks: &[Check],
        rounds: &mut Rounds,
    ) -> Result<Next, Stop> {
        let input = RebaseInput {
            round: rounds.rounds,
            remote: &self.repo.remote,
            branch: &self.repo.branch,
        };
        let from = rounds.from.clone();
        let nothing_to_check_in_a_scope = self.scopes.is_some() && checks.is_empty();
        let since = if rounds.rounds > 0 {
            Some(CameInSince::LastTip(rounds.onto.clone()))
        } else if nothing_to_check_in_a_scope {
            Some(CameInSince::WhereItMeetsTheBranch)
        } else {
            None
        };
        rounds.rounds += 1;
        let rebased: Rebased = self.step(LANDING_REBASE_STEP, &input, |cx, in_flight| {
            if in_flight.resuming {
                cx.undo_rebase(workspace, &from)?;
            }
            Ok(cx.rebase(workspace, &from, in_flight.resuming, since.as_ref())?)
        })?;
        let (head, onto, changed, came_in) = match rebased {
            Rebased::Conflict { onto } => {
                return Ok(Next::Ends(Event::Conflict, Err(Refusal::Conflict { onto })));
            }
            Rebased::Onto {
                head,
                onto,
                changed,
                came_in,
            } => (head, onto, changed, came_in),
        };
        let touched = came_in
            .as_deref()
            .is_none_or(|came_in| self.reaches_its_checks(came_in, checks));
        let nothing_left_to_check =
            rounds.checks_passed_at.is_some() || nothing_to_check_in_a_scope;
        let event = after_rebase(touched, nothing_left_to_check);
        if event == Event::RebasedAroundWhatItsChecksRead && !self.previewing {
            tracing::info!(
                name: "land.checks_kept",
                unit = self.unit.id.0,
                attempt = self.attempt,
                commit = head,
                checks_passed_at = rounds.checks_passed_at,
                came_in = came_in.as_ref().map_or(0, Vec::len),
                "land.checks_kept"
            );
        }
        rounds.head = head;
        rounds.onto = onto;
        rounds.changed = changed;
        Ok(Next::Goes(event))
    }

    fn reaches_its_checks(&self, came_in: &[String], checks: &[Check]) -> bool {
        match (self.scopes, &self.landing_scope) {
            (Some(scopes), Some(scope)) => {
                scopes.checks_run_again(scope, came_in) || read_by_a_key(checks, came_in)
            }
            _ => !came_in.is_empty(),
        }
    }

    fn check_round(
        &mut self,
        workspace: &Workspace,
        checks: &[Check],
        rounds: &mut Rounds,
    ) -> Result<Next, Stop> {
        if checks.is_empty() {
            if rounds.changed {
                return Ok(Next::Ends(
                    Event::NoVerdict,
                    Err(Refusal::NoVerdict {
                        check: String::new(),
                        why: String::from(MOVED_WITHOUT_LANDING_CHECK),
                    }),
                ));
            }
            return Ok(Next::Goes(Event::Passed));
        }
        let refusal = match self.check_with(
            workspace,
            &Candidate::of(rounds.head.clone()),
            checks,
            Judging::Landing,
        )? {
            Verdict::Pass(_) => {
                rounds.checks_passed_at = Some(rounds.head.clone());
                return Ok(Next::Goes(Event::Passed));
            }
            Verdict::Fail(findings) => {
                let onto = rounds.onto.clone();
                self.blame(findings, checks, &onto)?
            }
            Verdict::NoVerdict { check, why } => Refusal::NoVerdict { check, why },
        };
        Ok(Next::Ends(event_of_refusal(&refusal), Err(refusal)))
    }

    fn push_round(&mut self, workspace: &Workspace, rounds: &mut Rounds) -> Result<Next, Stop> {
        let head = rounds.head.clone();
        let input = PushInput {
            commit: &head,
            onto: &rounds.onto,
        };
        let pushed: Pushed = self.step(LANDING_PUSH_STEP, &input, |cx, in_flight| {
            cx.push(workspace, &head, in_flight.resuming)
        })?;
        Ok(match pushed {
            Pushed::Landed { .. } => Next::Ends(
                Event::Pushed,
                Ok(Landed {
                    commit: head,
                    merged_files: None,
                }),
            ),
            Pushed::Moved if rounds.rounds == LAND_ROUNDS => Next::Ends(
                Event::KeptMoving,
                Err(Refusal::KeptMoving {
                    rounds: rounds.rounds,
                }),
            ),
            Pushed::Moved => {
                rounds.from = head;
                Next::Goes(Event::Moved)
            }
        })
    }

    fn undo_rebase(&self, workspace: &Workspace, from: &str) -> Result<(), Stop> {
        let git = self.git();
        let path = &workspace.path;
        let trees = self.hold_tree_while_claimed()?;
        if git.rebasing(path).map_err(Error::from)? {
            git.run(path, &["rebase", "--abort"]).map_err(Error::from)?;
        }
        git.run(path, &["reset", "-q", "--hard", from])
            .map_err(Error::from)?;
        drop(trees);
        Ok(())
    }

    fn rebase(
        &self,
        workspace: &Workspace,
        from: &str,
        resuming: bool,
        since: Option<&CameInSince>,
    ) -> Result<Rebased, Error> {
        let git = self.git();
        let path = &workspace.path;
        if !resuming {
            let head = git.head(path)?;
            let clean = git.is_clean(path)?;
            if head != from || !clean {
                return Err(Error::NotLandable {
                    path: path.clone(),
                    head,
                    clean,
                    checked: from.to_owned(),
                });
            }
        }
        git.run(path, &["fetch", "-q", &self.repo.remote])?;
        let upstream = format!("{}/{}", self.repo.remote, self.repo.branch);
        let onto = git.run(path, &["rev-parse", &upstream])?;
        self.refuse_to_bring_back(path, from)?;
        let head = match tracker::fence_of(self.store.sql()?, self.unit.id)? {
            Some(fence) => {
                let key = crate::fence::fence_key(&fence);
                let spliced = crate::fence::splice(&git, path, &key, &onto, from)?;
                let Spliced::Onto {
                    tip,
                    claims_dropped,
                } = spliced
                else {
                    return Ok(Rebased::Conflict { onto });
                };
                if tip != from {
                    git.run(path, &["reset", "-q", "--hard", &tip])?;
                }
                if claims_dropped > 0 {
                    tracing::info!(
                        name: "land.claim_dropped",
                        unit = self.unit.id.0,
                        attempt = self.attempt,
                        claim = fence.claim,
                        from,
                        head = tip,
                        "land.claim_dropped"
                    );
                }
                tip
            }
            None => match git.rebase(path, &onto)? {
                Some(head) => head,
                None => return Ok(Rebased::Conflict { onto }),
            },
        };
        let tree_of = |commit: &str| git.run(path, &["rev-parse", &format!("{commit}^{{tree}}")]);
        let since = match since {
            None => None,
            Some(CameInSince::LastTip(tip)) => Some(tip.clone()),
            Some(CameInSince::WhereItMeetsTheBranch) => {
                Some(git.run(path, &["merge-base", from, &onto])?)
            }
        };
        let came_in = match since {
            None => None,
            Some(since) => Some(
                git.run(
                    path,
                    &["diff", "--name-only", "--no-renames", &since, &onto],
                )?
                .lines()
                .map(String::from)
                .collect(),
            ),
        };
        Ok(Rebased::Onto {
            changed: tree_of(&head)? != tree_of(from)?,
            head,
            onto,
            came_in,
        })
    }

    fn push(&self, workspace: &Workspace, commit: &str, resuming: bool) -> Result<Pushed, Stop> {
        self.push_unless_stopped(workspace, commit, resuming)?
    }

    fn push_unless_stopped(
        &self,
        workspace: &Workspace,
        commit: &str,
        resuming: bool,
    ) -> Result<Result<Pushed, Stop>, Error> {
        let git = self.git();
        let path = &workspace.path;
        let remote = self.repo.remote.as_str();
        git.run(path, &["fetch", "-q", remote])?;
        let upstream = format!("{remote}/{}", self.repo.branch);
        let contains = ["merge-base", "--is-ancestor", commit, &upstream];
        let ran = git.ran(path, &contains)?;
        match ran.code {
            Some(0) => return Ok(Ok(Pushed::Landed { already: true })),
            Some(1) => {
                if resuming && let Err(stop) = self.unless_the_owner_stops_it() {
                    return Ok(Err(stop));
                }
            }
            _ => return Err(failed(path, &contains, &ran).into()),
        }
        self.refuse_to_bring_back(path, commit)?;
        let refspec = format!("{commit}:refs/heads/{}", self.repo.branch);
        let mut push = vec!["push", "-q"];
        let fence = tracker::fence_of(self.store.sql()?, self.unit.id)?;
        let (lease, kept) = match &fence {
            Some(fence) => {
                let mirror = crate::pull_request::pr_ref(self.unit.id);
                let tip =
                    crate::pull_request::fetch_branch(&git, path, remote, &fence.branch, &mirror)?;
                crate::pull_request::still_held(&git, path, fence, tip.as_deref())?;
                let tip = tip.unwrap_or_default();
                (
                    format!("--force-with-lease=refs/heads/{}:{tip}", fence.branch),
                    format!("{tip}:refs/heads/{}", fence.branch),
                )
            }
            None => (String::new(), String::new()),
        };
        if fence.is_some() {
            push.extend(["--atomic", lease.as_str()]);
        }
        push.extend([remote, refspec.as_str()]);
        if fence.is_some() {
            push.push(kept.as_str());
        }
        let ran = git.ran(path, &push)?;
        if ran.code == Some(0) {
            return Ok(Ok(Pushed::Landed { already: false }));
        }
        if let Some(fence) = &fence {
            let mirror = crate::pull_request::pr_ref(self.unit.id);
            let tip =
                crate::pull_request::fetch_branch(&git, path, remote, &fence.branch, &mirror)?;
            crate::pull_request::still_held(&git, path, fence, tip.as_deref())?;
        }
        let refused = ran.stderr.contains("[rejected]")
            && (ran.stderr.contains("non-fast-forward")
                || ran.stderr.contains("fetch first")
                || ran.stderr.contains("stale info")
                || ran.stderr.contains("atomic push failed"));
        if refused {
            Ok(Ok(Pushed::Moved))
        } else {
            Err(failed(path, &push, &ran).into())
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::read_by_a_key;
    use crate::check::{Check, RunCheck};
    use crate::keyed::Keyed;

    fn handed_off(keyed: Option<Keyed>) -> Check {
        Check::Run(RunCheck {
            name: String::from("frames"),
            command: vec![String::from("true")],
            time_limit: SignedDuration::from_mins(5),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed,
            red_at_base: None,
            must_run_tests: crate::MustRunTests::OnATarget,
        })
    }

    #[test]
    fn a_handed_off_check_whose_key_reads_a_file_that_came_in_runs_again() {
        let keyed = handed_off(Some(Keyed::reads(["fighters/link/frames/**"]).unwrap()));
        let came_in = [String::from("fighters/link/frames/jab.json")];
        let elsewhere = [String::from("fighters/link/moves.json")];
        assert!(read_by_a_key(std::slice::from_ref(&keyed), &came_in));
        assert!(!read_by_a_key(std::slice::from_ref(&keyed), &elsewhere));
        assert!(!read_by_a_key(&[handed_off(None)], &came_in));
        assert!(!read_by_a_key(&[], &came_in));
    }
}
