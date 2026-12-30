use machines::landing::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tracker::{CandidateId, LANDING_PUSH_STEP, TurnId, UnitId};

use super::{Landed, LandingWalk, PushInput, Pushed, Refusal, event_of};
use crate::check::{Check, Judging, Verdict};
use crate::git::failed;
use crate::session::Candidate;
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

pub(crate) const STACK_STEP: &str = "stack";
pub(crate) const STACK_REBASE_STEP: &str = "stack_rebase";
pub(crate) const STACK_PUSH_STEP: &str = "stack_push";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Member {
    pub(crate) unit: UnitId,
    pub(crate) attempt: u32,
    pub(crate) candidate: CandidateId,
    pub(crate) commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Stack {
    pub(crate) members: Vec<Member>,
    pub(crate) checks: Vec<Check>,
}

impl Stack {
    pub(crate) fn led_by(
        conn: &Connection,
        unit: UnitId,
        attempt: u32,
        steps_from: u32,
    ) -> Result<Option<Stack>, Error> {
        let row: Option<(i64, String)> = conn
            .query_row(
                "SELECT id, input FROM effect
                 WHERE unit = ?1 AND attempt = ?2 AND seq = ?3 AND kind = ?4",
                params![unit.0, attempt, steps_from, STACK_STEP],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(row.and_then(|(effect, input)| {
            serde_json::from_str(&input)
                .inspect_err(|error| {
                    tracing::warn!(
                        name: "stack.unreadable",
                        unit = unit.0,
                        attempt,
                        effect,
                        why = %error,
                        "stack.unreadable"
                    );
                })
                .ok()
        }))
    }

    pub(crate) fn holds(&self, candidate: CandidateId) -> bool {
        self.members
            .iter()
            .any(|member| member.candidate == candidate)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Placed {
    candidate: CandidateId,
    onto: String,
    head: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct LeftOut {
    candidate: CandidateId,
    why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Stacked {
    onto: String,
    placed: Vec<Placed>,
    left_out: Vec<LeftOut>,
}

#[derive(Serialize, Deserialize)]
struct Begun {
    members: usize,
}

#[derive(Serialize)]
struct StackRebaseInput<'a> {
    remote: &'a str,
    branch: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StackFate {
    Landed,
    Splits,
    Moved,
    Recalled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StackEnded {
    pub(crate) fate: StackFate,
    pub(crate) why: String,
    placed: Vec<Placed>,
    left_out: Vec<LeftOut>,
}

impl StackEnded {
    pub(crate) fn landed(&self, candidate: CandidateId) -> Option<&Placed> {
        (self.fate == StackFate::Landed)
            .then(|| {
                self.placed
                    .iter()
                    .find(|placed| placed.candidate == candidate)
            })
            .flatten()
    }

    pub(crate) fn why_not(&self, candidate: CandidateId) -> Refusal {
        let left_out = self.left_out.iter().find(|one| one.candidate == candidate);
        Refusal::LeftTheStack {
            why: left_out.map_or_else(|| self.why.clone(), |one| one.why.clone()),
        }
    }

    pub(crate) fn placed_count(&self) -> usize {
        self.placed.len()
    }

    pub(crate) fn left_out_count(&self) -> usize {
        self.left_out.len()
    }
}

impl Cx<'_> {
    pub(crate) fn land_stack(&mut self, stack: &Stack) -> Result<StackEnded, Stop> {
        let mut walk = LandingWalk {
            state: State::Taken,
            unit: self.unit.id,
            attempt: self.attempt,
            candidate: match self.fence {
                crate::Fence::Candidate(candidate) => Some(candidate),
                crate::Fence::Claim => None,
            },
            previewing: self.previewing,
        };
        walk.on(Event::SharedScope)?;
        let mut turn = None;
        let ended = self.walk_the_stack(stack, &mut walk, &mut turn);
        if let Some(turn) = turn {
            self.give_back_the_branch(turn);
        }
        if let Err(stop) = &ended {
            walk.on(event_of(stop))?;
        }
        ended
    }

    fn walk_the_stack(
        &mut self,
        stack: &Stack,
        walk: &mut LandingWalk,
        turn: &mut Option<TurnId>,
    ) -> Result<StackEnded, Stop> {
        self.wait_for_the_branch(turn)?;
        walk.on(Event::BranchHeld)?;
        self.step(STACK_STEP, stack, |_, _| {
            Ok(Begun {
                members: stack.members.len(),
            })
        })?;
        let workspace = self.workspace_to_land()?;
        let input = StackRebaseInput {
            remote: &self.repo.remote,
            branch: &self.repo.branch,
        };
        let stacked: Stacked = self.step(STACK_REBASE_STEP, &input, |cx, _| {
            Ok(cx.stack_onto_the_branch(&workspace, stack)?)
        })?;
        let ends = |fate: StackFate, why: String, stacked: Stacked| StackEnded {
            fate,
            why,
            placed: stacked.placed,
            left_out: stacked.left_out,
        };
        let Some(head) = stacked.placed.last().map(|top| top.head.clone()) else {
            walk.on(Event::StackSplits)?;
            let why = String::from("none of the changes stacked together could be placed");
            return Ok(ends(StackFate::Splits, why, stacked));
        };
        walk.on(Event::RebasedOntoWhatItsChecksRead)?;
        let candidate = Candidate::of(head.clone());
        let failed =
            match self.check_with(&workspace, &candidate, &stack.checks, Judging::Landing)? {
                Verdict::Pass(_) => None,
                Verdict::Fail(findings) => {
                    Some(format!("{} failed ({})", findings.check, findings.why))
                }
                Verdict::NoVerdict { check, why } => {
                    Some(format!("{check} gave no verdict ({why})"))
                }
            };
        if let Some(failed) = failed {
            walk.on(Event::StackSplits)?;
            let why = format!(
                "the landing check {failed} on {} changes stacked together, so they are split and checked again",
                stacked.placed.len()
            );
            return Ok(ends(StackFate::Splits, why, stacked));
        }
        walk.on(Event::Passed)?;
        let input = PushInput {
            commit: &head,
            onto: &stacked.onto,
        };
        let pushed: Pushed = self.step(STACK_PUSH_STEP, &input, |cx, in_flight| {
            if cx.a_member_is_recalled(stack)? && !cx.is_on_the_branch(&workspace, &head)? {
                return Ok(Pushed::Moved);
            }
            cx.push(&workspace, &head, in_flight.resuming)
        })?;
        match pushed {
            Pushed::Landed { .. } => {
                walk.on(Event::Pushed)?;
                Ok(ends(StackFate::Landed, String::new(), stacked))
            }
            Pushed::Moved => {
                walk.on(Event::KeptMoving)?;
                let (fate, why) = if self.a_member_is_recalled(stack)? {
                    (
                        StackFate::Recalled,
                        "a stacked change was recalled while the stack was checked, so the rest are stacked again",
                    )
                } else {
                    (
                        StackFate::Moved,
                        "the branch moved while the stack was checked, so its changes are checked again",
                    )
                };
                Ok(ends(fate, String::from(why), stacked))
            }
        }
    }

    fn stack_onto_the_branch(
        &self,
        workspace: &Workspace,
        stack: &Stack,
    ) -> Result<Stacked, Error> {
        let git = self.git();
        let path = &workspace.path;
        if git.rebasing(path)? {
            git.run(path, &["rebase", "--abort"])?;
        }
        git.run(path, &["fetch", "-q", &self.repo.remote])?;
        let upstream = format!("{}/{}", self.repo.remote, self.repo.branch);
        let onto = git.run(path, &["rev-parse", &upstream])?;
        let mut below = onto.clone();
        let mut placed = Vec::new();
        let mut left_out = Vec::new();
        for member in &stack.members {
            let candidate = member.candidate;
            git.restore(path, &member.commit)?;
            match self.refuse_to_bring_back(path, &member.commit) {
                Ok(()) => {}
                Err(Error::BringsBack { why }) => {
                    left_out.push(LeftOut { candidate, why });
                    continue;
                }
                Err(error) => return Err(error),
            }
            match git.rebase(path, &below)? {
                Some(head) => {
                    placed.push(Placed {
                        candidate,
                        onto: std::mem::replace(&mut below, head.clone()),
                        head,
                    });
                }
                None => left_out.push(LeftOut {
                    candidate,
                    why: format!(
                        "the work conflicts with the stack beneath it at {below}, so it lands on its own"
                    ),
                }),
            }
        }
        git.restore(path, &below)?;
        Ok(Stacked {
            onto,
            placed,
            left_out,
        })
    }

    fn a_member_is_recalled(&self, stack: &Stack) -> Result<bool, Error> {
        let conn = self.store.sql()?;
        Ok(stack.members.iter().any(|member| {
            tracker::fence_candidate(conn, member.unit, member.candidate)
                .is_ok_and(|unit| unit.state == machines::unit::State::Recalling)
        }))
    }

    fn is_on_the_branch(&self, workspace: &Workspace, commit: &str) -> Result<bool, Error> {
        self.git()
            .run(&workspace.path, &["fetch", "-q", &self.repo.remote])?;
        self.is_in_the_branch_as_fetched(commit)
    }

    fn is_in_the_branch_as_fetched(&self, commit: &str) -> Result<bool, Error> {
        let root = &self.repo.root;
        let upstream = format!("{}/{}", self.repo.remote, self.repo.branch);
        let contains = ["merge-base", "--is-ancestor", commit, &upstream];
        let ran = self.git().ran(root, &contains)?;
        match ran.code {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(failed(root, &contains, &ran).into()),
        }
    }

    pub(crate) fn landed_in_a_stack(
        &mut self,
        placed: &Placed,
    ) -> Result<Result<Landed, Refusal>, Stop> {
        let input = PushInput {
            commit: &placed.head,
            onto: &placed.onto,
        };
        let recorded: Result<Pushed, Stop> = self.step(LANDING_PUSH_STEP, &input, |cx, _| {
            Ok(if cx.is_in_the_branch_as_fetched(&placed.head)? {
                Pushed::Landed { already: true }
            } else {
                Pushed::Moved
            })
        });
        match recorded {
            Ok(Pushed::Landed { .. }) | Err(Stop::Recalled) => {}
            Ok(Pushed::Moved) => {
                return Ok(Err(Refusal::LeftTheStack {
                    why: format!("{} is no longer on the branch", placed.head),
                }));
            }
            Err(stop) => return Err(stop),
        }
        if !self.previewing {
            crate::pull_request::close_original(
                self.store,
                &self.unit,
                &self.settings.gh,
                self.repo,
                &placed.head,
                None,
            );
        }
        Ok(Ok(Landed {
            commit: placed.head.clone(),
            merged_files: None,
        }))
    }
}
