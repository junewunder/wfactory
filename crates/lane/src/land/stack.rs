use jiff::Timestamp;
use machines::landing::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tracker::{CandidateId, LANDING_PUSH_STEP, TurnId, UnitId};

use super::{Landed, LandingWalk, PushInput, Pushed, Refusal, event_of};
use crate::check::{Check, Judging, Verdict};
use crate::git::failed;
use crate::journal::{Began, insert_effect};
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

    fn placed_members<'s>(
        &'s self,
        placed: &'s [Placed],
    ) -> impl Iterator<Item = (&'s Member, &'s Placed)> {
        self.members.iter().filter_map(|member| {
            placed
                .iter()
                .find(|placed| placed.candidate == member.candidate)
                .map(|placed| (member, placed))
        })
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

impl Placed {
    fn pushes(&self) -> PushInput<'_> {
        PushInput {
            commit: &self.head,
            onto: &self.onto,
        }
    }
}

impl Member {
    fn first_step(&self, conn: &Connection) -> Result<u32, Error> {
        tracker::load_candidate(conn, self.candidate)?
            .steps_from
            .ok_or_else(|| Error::CorruptCandidate {
                candidate: self.candidate.0,
                column: "steps_from",
                value: String::from("NULL"),
            })
    }
}

fn step_in(conn: &Connection, member: &Member, seq: u32) -> Result<Option<i64>, Error> {
    Ok(conn
        .query_row(
            "SELECT id FROM effect WHERE unit = ?1 AND attempt = ?2 AND seq = ?3",
            params![member.unit.0, member.attempt, seq],
            |row| row.get(0),
        )
        .optional()?)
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

struct Walks(Vec<LandingWalk>);

impl Walks {
    fn of(stack: &Stack, previewing: bool) -> Walks {
        let walks = stack.members.iter().map(|member| LandingWalk {
            state: State::Taken,
            unit: member.unit,
            attempt: member.attempt,
            candidate: Some(member.candidate),
            previewing,
        });
        Walks(walks.collect())
    }

    fn on(&mut self, event: Event) -> Result<(), Error> {
        self.0.iter_mut().try_for_each(|walk| walk.on(event))
    }

    fn of_one_and_the_rest(&mut self, one: UnitId, event: Event, rest: Event) -> Result<(), Error> {
        self.0
            .iter_mut()
            .try_for_each(|walk| walk.on(if walk.unit == one { event } else { rest }))
    }

    fn leaves(&mut self, candidate: CandidateId) -> Result<(), Error> {
        self.ends_for(candidate, Event::StackSplits)
    }

    fn is_recalled(&mut self, candidate: CandidateId) -> Result<(), Error> {
        self.ends_for(candidate, Event::Recall)
    }

    fn ends_for(&mut self, candidate: CandidateId, event: Event) -> Result<(), Error> {
        for walk in &mut self.0 {
            if walk.candidate == Some(candidate) {
                walk.on(event)?;
            }
        }
        self.0.retain(|walk| walk.candidate != Some(candidate));
        Ok(())
    }
}

impl Cx<'_> {
    pub(crate) fn land_stack(&mut self, stack: &Stack) -> Result<StackEnded, Stop> {
        let mut walks = Walks::of(stack, self.previewing);
        walks.on(Event::SharedScope)?;
        let mut turn = None;
        let ended = self.walk_the_stack(stack, &mut walks, &mut turn);
        if let Some(turn) = turn {
            self.give_back_the_branch(turn);
        }
        if let Err(stop) = &ended {
            walks.of_one_and_the_rest(self.unit.id, event_of(stop), Event::Broke)?;
        }
        ended
    }

    fn walk_the_stack(
        &mut self,
        stack: &Stack,
        walks: &mut Walks,
        turn: &mut Option<TurnId>,
    ) -> Result<StackEnded, Stop> {
        self.wait_for_the_branch(turn)?;
        walks.on(Event::BranchHeld)?;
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
        for left_out in &stacked.left_out {
            walks.leaves(left_out.candidate)?;
        }
        let ends = |fate: StackFate, why: String, stacked: Stacked| StackEnded {
            fate,
            why,
            placed: stacked.placed,
            left_out: stacked.left_out,
        };
        let Some(head) = stacked.placed.last().map(|top| top.head.clone()) else {
            let why = String::from("none of the changes stacked together could be placed");
            return Ok(ends(StackFate::Splits, why, stacked));
        };
        walks.on(Event::RebasedOntoWhatItsChecksRead)?;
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
            walks.on(Event::StackSplits)?;
            let why = format!(
                "the landing check {failed} on {} changes stacked together, so they are split and checked again",
                stacked.placed.len()
            );
            return Ok(ends(StackFate::Splits, why, stacked));
        }
        walks.on(Event::Passed)?;
        let input = PushInput {
            commit: &head,
            onto: &stacked.onto,
        };
        let pushed: Pushed = self.step(STACK_PUSH_STEP, &input, |cx, in_flight| {
            if !cx.recalled_members(stack)?.is_empty() && !cx.is_on_the_branch(&workspace, &head)? {
                return Ok(Pushed::Moved);
            }
            cx.begin_each_landing(stack, &stacked.placed)?;
            match cx.push(&workspace, &head, in_flight.resuming) {
                Err(Stop::Broken(error)) => {
                    if cx.is_on_the_branch(&workspace, &head).unwrap_or(false) {
                        Ok(Pushed::Landed { already: true })
                    } else {
                        Err(Stop::Broken(error))
                    }
                }
                pushed => pushed,
            }
        })?;
        self.answer_each_landing(stack, &stacked.placed, &pushed)?;
        match pushed {
            Pushed::Landed { .. } => {
                walks.on(Event::Pushed)?;
                Ok(ends(StackFate::Landed, String::new(), stacked))
            }
            Pushed::Moved => {
                let recalled = self.recalled_members(stack)?;
                for candidate in &recalled {
                    walks.is_recalled(*candidate)?;
                }
                walks.on(Event::KeptMoving)?;
                let (fate, why) = if recalled.is_empty() {
                    (
                        StackFate::Moved,
                        "the branch moved while the stack was checked, so its changes are checked again",
                    )
                } else {
                    (
                        StackFate::Recalled,
                        "a stacked change was recalled while the stack was checked, so the rest are stacked again",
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
            let whose = (member.unit, member.attempt);
            match self.refuse_that_a_unit_brings_back(whose, path, &member.commit, None) {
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

    fn recalled_members(&self, stack: &Stack) -> Result<Vec<CandidateId>, Error> {
        let conn = self.store.sql()?;
        let recalled = stack.members.iter().filter(|member| {
            tracker::fence_candidate(conn, member.unit, member.candidate)
                .is_ok_and(|unit| unit.state == machines::unit::State::Recalling)
        });
        Ok(recalled.map(|member| member.candidate).collect())
    }

    fn begin_each_landing(&mut self, stack: &Stack, placed: &[Placed]) -> Result<(), Stop> {
        let now = self.clock.now();
        let build = self.settings.build.build().map_err(Error::from)?;
        let (lead, its_seq) = (self.unit.id, self.next_seq);
        let change = self.store.change().map_err(Error::from)?;
        for (member, placed) in stack.placed_members(placed) {
            tracker::fence_candidate(change.sql(), member.unit, member.candidate)
                .map_err(Error::from)?;
            let seq = if member.unit == lead {
                its_seq
            } else {
                member.first_step(change.sql())?
            };
            if step_in(change.sql(), member, seq)?.is_some() {
                continue;
            }
            let began = Began {
                unit: member.unit,
                attempt: member.attempt,
                seq,
                kind: LANDING_PUSH_STEP,
                build: &build,
            };
            let input = serde_json::to_value(placed.pushes()).map_err(Error::from)?;
            insert_effect(change.sql(), &began, &input, now)?;
        }
        change.commit().map_err(Error::from)?;
        Ok(())
    }

    fn answer_each_landing(
        &mut self,
        stack: &Stack,
        placed: &[Placed],
        pushed: &Pushed,
    ) -> Result<(), Stop> {
        let now = self.clock.now();
        let answer = serde_json::to_string(pushed).map_err(Error::from)?;
        let change = self.store.change().map_err(Error::from)?;
        for (member, placed) in stack.placed_members(placed) {
            change
                .sql()
                .execute(
                    "UPDATE effect SET result = ?1, ended_at = ?2
                     WHERE unit = ?3 AND attempt = ?4 AND kind = ?5 AND result IS NULL
                       AND json_extract(input, '$.commit') = ?6",
                    params![
                        answer,
                        now.as_millisecond(),
                        member.unit.0,
                        member.attempt,
                        LANDING_PUSH_STEP,
                        placed.head
                    ],
                )
                .map_err(Error::from)?;
        }
        change.commit().map_err(Error::from)?;
        Ok(())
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

    pub(crate) fn ends_in_a_stack(
        &mut self,
        ended: &StackEnded,
        candidate: CandidateId,
        began: Timestamp,
    ) -> Result<Result<Landed, Refusal>, Stop> {
        let own = match ended.landed(candidate) {
            Some(placed) => self.landed_in_a_stack(placed)?,
            None => Err(ended.why_not(candidate)),
        };
        self.says_the_landing_ended(&own, 1, began)?;
        Ok(own)
    }

    fn landed_in_a_stack(&mut self, placed: &Placed) -> Result<Result<Landed, Refusal>, Stop> {
        let input = placed.pushes();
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
        Ok(Ok(Landed {
            commit: placed.head.clone(),
            merged_files: None,
        }))
    }
}
