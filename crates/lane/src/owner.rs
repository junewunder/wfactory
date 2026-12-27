use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, Jobs, NoRoom, Request, load_job};
use machines::Machine;
use machines::job::State;
use os::Os;
use rusqlite::Connection;
use store::Store;

use crate::asked_review::is_of_a_review;
use crate::check_by_eye::CheckByEye;
use crate::check_wait::{Leaves, Placed, hold_starts};
use crate::clock::{Clock, Stopwatch};
use crate::command::Run;
use crate::deciding_files::DecidingFiles;
use crate::early_failure::AnswersAt;
use crate::files_copy::FilesCopy;
use crate::left_to_ci::LeftToCi;
use crate::listed_targets::more_in;
use crate::needed_checks::OperatorCheck;
use crate::own_jobs::StartedAs;
use crate::session::WF_STATE_DIR;
use crate::session_jobs::{JobNow, JobStart, follow_job, why_never_started};
use crate::tools::{
    Budget, CheckRunner, Patience, REVIEW_TOOL, RoomWithin, SESSION_ACTOR, StartsLater, Unanswered,
    not_begun_meanwhile, past_its_limit, unless_begun_meanwhile,
};
use crate::tree_asked::tree_mark;
use crate::{Error, JOBS_DIR};

pub const OWNER_SESSION_ENDED: &str = "the session that started it has ended";
const LAST_SESSION_THAT_WAITED_ENDED: &str = "the last session that waited for it has ended";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerJobTag {
    pub server: String,
    pub holder: Option<String>,
    pub tree: Option<String>,
    pub fixes: Option<String>,
    pub of_checkout_as: Option<String>,
    pub offered: usize,
    pub run: u32,
    pub limit_ms: i64,
}

impl OwnerJobTag {
    pub const PREFIX: &str = "o";

    pub fn parse(tag: &str) -> Option<OwnerJobTag> {
        let rest = tag.strip_prefix(OwnerJobTag::PREFIX)?;
        let (server, rest) = rest.split_once('.')?;
        let (holder, rest) = match rest.strip_prefix('h') {
            Some(rest) => {
                let (holder, rest) = rest.split_once('.')?;
                (Some(text_from_hex(holder)?), rest)
            }
            None => (None, rest),
        };
        let (tree, rest) = hex_after('w', rest)?;
        let (fixes, rest) = hex_after('f', rest)?;
        let (of_checkout_as, rest) = hex_after('c', rest)?;
        let of_checkout_as = match of_checkout_as {
            Some(run) => Some(text_from_hex(&run)?),
            None => None,
        };
        let rest = rest.strip_prefix('j')?;
        let (offered, rest) = rest.split_once(".r")?;
        let (run, limit_ms) = rest.split_once(".l")?;
        let plain = !server.is_empty() && server.chars().all(|c| c.is_ascii_alphanumeric());
        plain.then_some(())?;
        Some(OwnerJobTag {
            server: server.to_owned(),
            holder,
            tree,
            fixes,
            of_checkout_as,
            offered: offered.parse().ok()?,
            run: run.parse().ok()?,
            limit_ms: limit_ms.parse().ok()?,
        })
    }

    pub fn of_server(server: &str) -> String {
        format!("{}{server}.", OwnerJobTag::PREFIX)
    }
}

impl OwnerJobTag {
    pub fn time_limit(&self) -> SignedDuration {
        SignedDuration::from_millis(self.limit_ms)
    }

    pub(crate) fn is_of_tree(&self, mark: &str, job: &Job) -> bool {
        match &self.tree {
            Some(tree) => tree == mark,
            None => tree_mark(&job.spec.dir) == mark,
        }
    }
}

impl std::fmt::Display for OwnerJobTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let holder = self
            .holder
            .as_deref()
            .map_or_else(String::new, |holder| format!("h{}.", text_in_hex(holder)));
        let tree = self
            .tree
            .as_deref()
            .map_or_else(String::new, |tree| format!("w{tree}."));
        let fixes = self
            .fixes
            .as_deref()
            .map_or_else(String::new, |files| format!("f{files}."));
        let of_checkout = self
            .of_checkout_as
            .as_deref()
            .map_or_else(String::new, |run| format!("c{}.", text_in_hex(run)));
        write!(
            f,
            "{}{}.{holder}{tree}{fixes}{of_checkout}j{}.r{}.l{}",
            OwnerJobTag::PREFIX,
            self.server,
            self.offered,
            self.run,
            self.limit_ms
        )
    }
}

fn hex_after(mark: char, rest: &str) -> Option<(Option<String>, &str)> {
    let Some(marked) = rest.strip_prefix(mark) else {
        return Some((None, rest));
    };
    let (hex, rest) = marked.split_once('.')?;
    let is_hex = !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit());
    is_hex.then(|| (Some(hex.to_owned()), rest))
}

fn text_in_hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02x}")).collect()
}

fn text_from_hex(hex: &str) -> Option<String> {
    if hex.is_empty() || !hex.len().is_multiple_of(2) {
        return None;
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}

const A_START_ARRIVES_WITHIN: SignedDuration =
    SignedDuration::from_millis(os::LAUNCH_LIMITS.first_try.as_millis() as i64);
const LOOKS_FOR_A_LATE_START_EVERY: SignedDuration = SignedDuration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerScope {
    pub server: String,
    pub took_over_from: Vec<String>,
    pub holder: Option<String>,
    pub checkout: PathBuf,
    pub may_start: Vec<Run>,
    pub jobs_of_the_checkout: BTreeSet<String>,
    pub may_run: Vec<OperatorCheck>,
    pub deciding_files: Option<DecidingFiles>,
    pub by_eye: Vec<CheckByEye>,
    pub left_to_ci: Vec<LeftToCi>,
    pub starts_jobs_here: bool,
}

struct Reached {
    tag: OwnerJobTag,
    job: Job,
    places: Vec<Placed>,
}

impl Reached {
    fn in_each_place(self) -> impl Iterator<Item = (OwnerJobTag, Job)> {
        let job = self.job;
        self.places
            .into_iter()
            .map(move |placed| (placed.tag, job.clone()))
    }
}

pub(crate) struct EarlierRuns {
    pub(crate) live: Option<JobId>,
    pub(crate) last_run: u32,
}

pub fn fresh_server_id() -> String {
    uuid::Uuid::now_v7().simple().to_string()
}

impl OwnerScope {
    pub fn new(checkout: PathBuf, may_start: Vec<Run>, holder: Option<String>) -> OwnerScope {
        OwnerScope {
            server: fresh_server_id(),
            took_over_from: Vec::new(),
            holder,
            checkout,
            may_start,
            jobs_of_the_checkout: BTreeSet::new(),
            may_run: Vec::new(),
            deciding_files: None,
            by_eye: Vec::new(),
            left_to_ci: Vec::new(),
            starts_jobs_here: true,
        }
    }

    pub fn with_jobs_of_the_checkout(self, names: BTreeSet<String>) -> OwnerScope {
        OwnerScope {
            jobs_of_the_checkout: names,
            ..self
        }
    }

    pub fn with_checks(
        self,
        checks: impl IntoIterator<Item = impl Into<OperatorCheck>>,
    ) -> OwnerScope {
        OwnerScope {
            may_run: checks.into_iter().map(Into::into).collect(),
            ..self
        }
    }

    pub fn with_deciding_files(self, deciding_files: Option<DecidingFiles>) -> OwnerScope {
        OwnerScope {
            deciding_files,
            ..self
        }
    }

    pub fn with_checks_by_eye(self, by_eye: Vec<CheckByEye>) -> OwnerScope {
        OwnerScope { by_eye, ..self }
    }

    pub fn with_steps_left_to_ci(self, left_to_ci: Vec<LeftToCi>) -> OwnerScope {
        OwnerScope { left_to_ci, ..self }
    }

    pub fn names_a_check(&self) -> bool {
        !self.may_run.is_empty() || !self.by_eye.is_empty()
    }

    pub fn taking_over_from(self, servers: Vec<String>) -> OwnerScope {
        OwnerScope {
            took_over_from: servers,
            ..self
        }
    }

    fn offers_as_started(&self, command: &[String]) -> Vec<Run> {
        let checks = self
            .may_run
            .iter()
            .map(|check| check.run_started_as(command));
        self.may_start
            .iter()
            .cloned()
            .chain(checks.map(|check| Run::from(&check)))
            .collect()
    }

    pub(crate) fn offer_of_check(&self, index: usize) -> usize {
        self.may_start.len() + index
    }

    pub(crate) fn offer_of_copies(&self) -> usize {
        self.may_start.len() + self.may_run.len()
    }

    pub(crate) fn offer_of_reviews(&self) -> usize {
        self.offer_of_copies() + 1
    }

    pub(crate) fn offer_of_fix(&self, index: usize) -> usize {
        self.offer_of_reviews() + 1 + index
    }

    fn offers_a_fix_at(&self, offered: usize) -> bool {
        offered >= self.offer_of_fix(0)
    }

    pub(crate) fn offers_a_check_at(&self, offered: usize) -> bool {
        (self.offer_of_check(0)..self.offer_of_copies()).contains(&offered)
    }

    pub(crate) fn is_of_this_tree(&self, tag: &OwnerJobTag, job: &Job) -> bool {
        tag.is_of_tree(&tree_mark(&self.checkout), job)
    }

    pub fn job_names(&self) -> Vec<&str> {
        self.may_start.iter().map(|run| run.name.as_str()).collect()
    }

    pub fn names_to_start(&self) -> Vec<&str> {
        let fixes = self.fixes().map(|fix| fix.run.name.as_str());
        self.job_names().into_iter().chain(fixes).collect()
    }

    pub(crate) fn live(job: &Job) -> bool {
        !job.state.is_final() && job.state != State::Stopping
    }

    pub(crate) fn offer_of(&self, tag: &OwnerJobTag, job: &Job) -> Option<(usize, Run)> {
        if FilesCopy::of_an_owner_is_worked_by(job) {
            return None;
        }
        let command = &job.spec.command;
        if let Some(name) = &tag.of_checkout_as {
            let (offered, run) = self
                .may_start
                .iter()
                .enumerate()
                .filter(|(_, run)| is_a_run_of(&run.name, name))
                .max_by_key(|(_, run)| run.name.len())?;
            let run = Run {
                name: name.clone(),
                command: command.clone(),
                ..run.clone()
            };
            return Some((offered, run));
        }
        if tag.fixes.is_some() {
            return self.fix_started_as(tag, command);
        }
        let offers = self.offers_as_started(command);
        let at_its_offer = |fits: &dyn Fn(&Run) -> bool| {
            offers
                .get(tag.offered)
                .is_some_and(fits)
                .then_some(tag.offered)
        };
        let the_same = |run: &Run| run.command == *command;
        let offered = if tag.server == self.server {
            tag.offered
        } else {
            at_its_offer(&the_same)
                .or_else(|| offers.iter().position(the_same))
                .or_else(|| at_its_offer(&|run| more_in(&run.command, command).is_some()))?
        };
        Some((offered, offers.get(offered)?.as_started(command)))
    }

    pub fn start_job(
        &self,
        runner: &mut CheckRunner<'_>,
        name: &str,
        wait_for_room: SignedDuration,
        unanswered: &mut Unanswered,
    ) -> Result<JobStart, Error> {
        self.start_job_with(runner, name, &[], wait_for_room, unanswered)
    }

    pub fn start_job_with(
        &self,
        runner: &mut CheckRunner<'_>,
        name: &str,
        more_args: &[String],
        wait_for_room: SignedDuration,
        unanswered: &mut Unanswered,
    ) -> Result<JobStart, Error> {
        let budget = Budget::start(runner.clock, wait_for_room);
        unless_begun_meanwhile(|| {
            let within = RoomWithin::TheCall(budget.left(runner.clock));
            self.start_with_room(runner, name, more_args, within, unanswered)
        })
    }

    pub fn start_job_later(
        &self,
        runner: &mut CheckRunner<'_>,
        name: &str,
        more_args: &[String],
        later: &StartsLater<'_>,
        unanswered: &mut Unanswered,
    ) -> Result<JobStart, Error> {
        let within = RoomWithin::TheJobsLimit(later);
        self.start_with_room(runner, name, more_args, within, unanswered)
    }

    fn start_with_room(
        &self,
        runner: &mut CheckRunner<'_>,
        name: &str,
        more_args: &[String],
        within: RoomWithin<'_>,
        unanswered: &mut Unanswered,
    ) -> Result<JobStart, Error> {
        let Some((offered, run)) = self
            .may_start
            .iter()
            .enumerate()
            .find(|(_, run)| run.name == name)
        else {
            return Err(Error::NotMayStart {
                name: name.to_owned(),
                names: self.names_to_start().join(", "),
            });
        };
        let run = run.with_args(more_args);
        let span = tracing::info_span!("start_job", owner_session = self.server, job_name = name);
        let _entered = span.enter();
        let now = runner.clock.now();
        let earlier = self.earlier_runs((runner.store, runner.os), now, offered, &run)?;
        if let Some(job) = earlier.live {
            let job = jobs::load_job(runner.store.sql()?, job)?;
            return JobStart::of_running(runner, run.name, &job, unanswered);
        }
        let nth = within.numbered_after(earlier.last_run);
        let patience = within.patience(runner.clock, &run);
        let of_checkout = self.jobs_of_the_checkout.contains(name);
        let mut found = None;
        let launched = self.begin_once(
            runner,
            &self.checkout,
            (offered, nth),
            (name, &run),
            (patience, |runner: &mut CheckRunner<'_>| {
                if !of_checkout {
                    return Ok(None);
                }
                let held = hold_starts(runner.state_dir)?;
                let now = runner.clock.now();
                let earlier = self.earlier_runs((runner.store, runner.os), now, offered, &run)?;
                match earlier.live {
                    Some(job) => {
                        found = Some(job);
                        Err(Error::RunsInTheCheckout {
                            name: run.name.clone(),
                            job: job.0,
                        })
                    }
                    None => Ok(Some(held)),
                }
            }),
        );
        if let Some(job) = found {
            let job = load_job(runner.store.sql()?, job)?;
            return JobStart::of_running(runner, run.name, &job, unanswered);
        }
        let launched = launched?.map(|(job, _held)| job);
        JobStart::of_launch(runner, run.name, launched)
    }

    pub fn latest_of_the_checkout_as(
        &self,
        store: &Store,
        name: &str,
    ) -> Result<BTreeMap<String, JobId>, Error> {
        let sql = store.sql()?;
        let mut on_any_target = BTreeMap::new();
        for job in jobs::jobs_tagged_from(sql, OwnerJobTag::PREFIX)? {
            let Some(tag) = job.tag.as_deref().and_then(OwnerJobTag::parse) else {
                continue;
            };
            if !self.has_as_the_checkouts(&tag, &job) || jobs::never_started(sql, job.id)? {
                continue;
            }
            if let Some(run) = tag.of_checkout_as.filter(|run| is_a_run_of(name, run)) {
                on_any_target.insert(run, job.id);
            }
        }
        Ok(match on_any_target.remove_entry(name) {
            Some(exactly) => BTreeMap::from([exactly]),
            None => on_any_target,
        })
    }

    pub fn is_run_of_the_checkout(&self, run: &str) -> bool {
        self.jobs_of_the_checkout
            .iter()
            .any(|job| is_a_run_of(job, run))
    }

    pub(crate) fn has_as_the_checkouts(&self, tag: &OwnerJobTag, job: &Job) -> bool {
        tag.of_checkout_as.is_some() && self.is_of_this_tree(tag, job)
    }

    pub(crate) fn earlier_runs(
        &self,
        (store, os): (&mut Store, &dyn Os),
        now: Timestamp,
        offered: usize,
        run: &Run,
    ) -> Result<EarlierRuns, Error> {
        let found = self.started_or_left(store.sql()?)?;
        let last_run = found
            .iter()
            .filter(|Reached { tag, job, .. }| {
                tag.server == self.server
                    && self.offer_of(tag, job).map(|(at, _)| at) == Some(offered)
            })
            .map(|reached| reached.tag.run)
            .max();
        let mut earlier = EarlierRuns {
            live: None,
            last_run: last_run.unwrap_or(0),
        };
        let is_a_fix = self.offers_a_fix_at(offered);
        let mut jobs = Jobs::new(store, os);
        for (tag, job) in found.into_iter().flat_map(Reached::in_each_place) {
            if self.offer_of(&tag, &job).map(|(at, _)| at) != Some(offered) {
                continue;
            }
            let is_the_same_run = match &tag.of_checkout_as {
                Some(name) => *name == run.name,
                None => is_a_fix || job.spec.command == run.command,
            };
            if earlier.live.is_some() || !is_the_same_run {
                continue;
            }
            if (is_a_fix || self.offers_a_check_at(offered)) && !self.is_of_this_tree(&tag, &job) {
                continue;
            }
            let job = jobs.observe(job.id, now)?;
            if OwnerScope::live(&job) {
                earlier.live = Some(job.id);
            }
        }
        Ok(earlier)
    }

    pub(crate) fn begin_in<'p>(
        &self,
        runner: &mut CheckRunner<'_>,
        dir: &Path,
        (offered, nth): (usize, u32),
        (called, run): (&str, &Run),
        (patience, still_wanted): (
            impl Into<Patience<'p>>,
            impl Fn(&Store) -> Result<(), Error>,
        ),
    ) -> Result<Result<Job, Box<NoRoom>>, Error> {
        let launched = self.begin_once(
            runner,
            dir,
            (offered, nth),
            (called, run),
            (patience, |runner: &mut CheckRunner<'_>| {
                still_wanted(runner.store)
            }),
        )?;
        Ok(launched.map(|(job, ())| job))
    }

    pub(crate) fn begin_once<'p, Held>(
        &self,
        runner: &mut CheckRunner<'_>,
        dir: &Path,
        (offered, nth): (usize, u32),
        (called, run): (&str, &Run),
        (patience, ready): (
            impl Into<Patience<'p>>,
            impl FnMut(&mut CheckRunner<'_>) -> Result<Held, Error>,
        ),
    ) -> Result<Result<(Job, Held), Box<NoRoom>>, Error> {
        let of_checkout_as = self
            .may_start
            .get(offered)
            .filter(|offer| self.jobs_of_the_checkout.contains(&offer.name))
            .map(|_| run.name.clone());
        let is_of_a_tree = of_checkout_as.is_some() || self.offers_a_check_at(offered);
        let tag = OwnerJobTag {
            server: self.server.clone(),
            holder: self.holder.clone(),
            tree: is_of_a_tree.then(|| tree_mark(&self.checkout)),
            fixes: None,
            of_checkout_as,
            offered,
            run: nth,
            limit_ms: limit_in_ms(run),
        };
        self.begin_tagged(runner, dir, &tag, (called, run), (patience, ready))
    }

    pub(crate) fn begin_fix(
        &self,
        runner: &mut CheckRunner<'_>,
        (offered, nth): (usize, u32),
        run: &Run,
        started_on: &str,
        budget: Budget,
    ) -> Result<Result<Job, Box<NoRoom>>, Error> {
        let tag = OwnerJobTag {
            server: self.server.clone(),
            holder: self.holder.clone(),
            tree: Some(tree_mark(&self.checkout)),
            fixes: Some(started_on.to_owned()),
            of_checkout_as: None,
            offered,
            run: nth,
            limit_ms: limit_in_ms(run),
        };
        let launched = self.begin_tagged(
            runner,
            &self.checkout,
            &tag,
            (&run.name, run),
            (budget, |runner: &mut CheckRunner<'_>| {
                let now = runner.clock.now();
                let earlier = self.earlier_runs((runner.store, runner.os), now, offered, run)?;
                match earlier.live.is_some() || earlier.last_run >= nth {
                    true => Err(Error::BegunMeanwhile),
                    false => Ok(()),
                }
            }),
        )?;
        Ok(launched.map(|(job, ())| job))
    }

    fn begin_tagged<'p, Held>(
        &self,
        runner: &mut CheckRunner<'_>,
        dir: &Path,
        tag: &OwnerJobTag,
        (called, run): (&str, &Run),
        (patience, mut ready): (
            impl Into<Patience<'p>>,
            impl FnMut(&mut CheckRunner<'_>) -> Result<Held, Error>,
        ),
    ) -> Result<Result<(Job, Held), Box<NoRoom>>, Error> {
        let tag = tag.to_string();
        let ready = |runner: &mut CheckRunner<'_>| {
            not_begun_meanwhile(runner.store, &tag)?;
            ready(runner)
        };
        let launched = launch(runner, dir, run, tag.clone(), (patience, ready))?;
        if let Ok((job, _)) = &launched
            && why_never_started(job).is_none()
        {
            tracing::info!(
                name: "job.started_by_owner_session",
                owner_session = self.server,
                run = called,
                job = job.id.0,
                "job.started_by_owner_session"
            );
        }
        Ok(launched)
    }

    pub(crate) fn started_with(&self, tag: &OwnerJobTag) -> bool {
        self.is_ours(&tag.server) || (self.holder.is_some() && tag.holder == self.holder)
    }

    pub(crate) fn is_ours(&self, server: &str) -> bool {
        server == self.server || self.took_over_from.iter().any(|before| before == server)
    }

    pub(crate) fn started(&self, sql: &Connection) -> Result<Vec<(OwnerJobTag, Job)>, Error> {
        Ok(self
            .started_or_left(sql)?
            .into_iter()
            .flat_map(Reached::in_each_place)
            .collect())
    }

    fn started_or_left(&self, sql: &Connection) -> Result<Vec<Reached>, Error> {
        let mut started = Vec::new();
        let waits = self.own_waits(sql)?;
        let prefix = match &self.holder {
            None if self.took_over_from.is_empty() && self.may_start.is_empty() => {
                OwnerJobTag::of_server(&self.server)
            }
            None | Some(_) => String::from(OwnerJobTag::PREFIX),
        };
        let mut found = jobs::jobs_tagged_from(sql, &prefix)?;
        let listed: BTreeSet<JobId> = found.iter().map(|job| job.id).collect();
        for joined in waits.jobs().filter(|job| !listed.contains(job)) {
            found.push(load_job(sql, joined)?);
        }
        for job in found {
            let Some(tag) = job.tag.as_deref().and_then(OwnerJobTag::parse) else {
                continue;
            };
            if tag.of_checkout_as.is_some() {
                if self.is_of_this_tree(&tag, &job) {
                    let places = waits.places(&tag, &job);
                    started.push(Reached { tag, job, places });
                }
                continue;
            }
            let ours = self.is_ours(&tag.server) || waits.began_by(self, job.id);
            let taken_over = !ours
                && !job.state.is_final()
                && (waits.hold(job.id) || (self.holder.is_some() && tag.holder == self.holder));
            if ours || taken_over {
                if taken_over {
                    tracing::debug!(
                        name: "job.taken_over_by_owner_session",
                        owner_session = self.server,
                        started_by = tag.server,
                        job = job.id.0,
                        "job.taken_over_by_owner_session"
                    );
                }
                let places = waits.places(&tag, &job);
                started.push(Reached { tag, job, places });
            }
        }
        Ok(started)
    }

    pub(crate) fn started_itself(
        &self,
        sql: &Connection,
    ) -> Result<Vec<(OwnerJobTag, Job)>, Error> {
        Ok(self
            .started_or_left(sql)?
            .into_iter()
            .filter(|reached| self.started_with(&reached.tag))
            .map(|reached| (reached.tag, reached.job))
            .collect())
    }

    pub(crate) fn started_as(
        &self,
        sql: &Connection,
        tag: &OwnerJobTag,
        job: &Job,
    ) -> Result<StartedAs, Error> {
        if FilesCopy::of_an_owner_is_worked_by(job) {
            return Ok(match is_of_a_review(sql, job.id)? {
                true => StartedAs::Review,
                false => StartedAs::OnACopy,
            });
        }
        if tag.of_checkout_as.is_some() {
            return Ok(StartedAs::Job);
        }
        Ok(match (&tag.fixes, &tag.tree) {
            (Some(_), _) => StartedAs::Fix,
            (None, Some(_)) => StartedAs::Check,
            (None, None) => StartedAs::Job,
        })
    }

    pub(crate) fn run_of(
        &self,
        sql: &Connection,
        tag: &OwnerJobTag,
        job: &Job,
    ) -> Result<Run, Error> {
        if let Some((_, run)) = self.offer_of(tag, job) {
            return Ok(Run {
                time_limit: tag.time_limit(),
                ..run
            });
        }
        let name = match self.started_as(sql, tag, job)? {
            StartedAs::Review => String::from(REVIEW_TOOL),
            _ => tag
                .of_checkout_as
                .clone()
                .unwrap_or_else(|| job.spec.command.join(" ")),
        };
        Ok(Run {
            name,
            command: job.spec.command.clone(),
            time_limit: tag.time_limit(),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        })
    }

    pub fn job(
        &self,
        runner: &mut CheckRunner<'_>,
        id: JobId,
        wait: SignedDuration,
        unanswered: &mut Unanswered,
    ) -> Result<JobNow, Error> {
        let started = self.started_or_left(runner.store.sql()?)?;
        let not_ours = || Error::NotStartedBySession {
            job: id.0,
            started: crate::session_jobs::job_list(
                &started.iter().map(|one| one.job.id).collect::<Vec<_>>(),
            ),
        };
        let Some(Reached { tag, job, .. }) = started.iter().find(|one| one.job.id == id) else {
            return Err(not_ours());
        };
        let run = self.run_of(runner.store.sql()?, tag, job)?;
        let answer = follow_job(
            runner,
            &run,
            id,
            (
                Budget::start(runner.clock, wait),
                AnswersAt::TheFirstFailure,
            ),
            unanswered,
        )?;
        tracing::info!(
            name: "job.looked_in_on",
            owner_session = self.server,
            job = id.0,
            state = answer.state(),
            "job.looked_in_on"
        );
        Ok(answer)
    }

    pub fn running(&self, runner: &mut CheckRunner<'_>) -> Result<Vec<JobId>, Error> {
        let mut running = Vec::new();
        for (tag, job) in self.started(runner.store.sql()?)? {
            let is_anothers = tag.of_checkout_as.is_some() && !self.started_with(&tag);
            if is_anothers || job.state.is_final() || running.contains(&job.id) {
                continue;
            }
            let now = runner.clock.now();
            let job = Jobs::new(runner.store, runner.os).observe(job.id, now)?;
            if OwnerScope::live(&job) {
                running.push(job.id);
            }
        }
        Ok(running)
    }

    pub fn stop_or_leave_started(
        &self,
        runner: &mut CheckRunner<'_>,
    ) -> Result<StoppedOrLeft, Error> {
        self.stop_or_leave_those(
            |job| !job.state.is_final(),
            runner.store,
            runner.os,
            runner.clock,
        )
    }

    pub fn stop_started(&self, runner: &mut CheckRunner<'_>) -> Result<Vec<JobId>, Error> {
        self.stop_started_in(runner.store, runner.os, runner.clock)
    }

    pub fn stop_started_in(
        &self,
        store: &mut Store,
        os: &dyn Os,
        clock: &dyn Clock,
    ) -> Result<Vec<JobId>, Error> {
        let ended = self.stop_or_leave_those(|job| !job.state.is_final(), store, os, clock)?;
        Ok(ended.stopped)
    }

    fn stop_or_leave_those(
        &self,
        wanted: impl Fn(&Job) -> bool,
        store: &mut Store,
        os: &dyn Os,
        clock: &dyn Clock,
    ) -> Result<StoppedOrLeft, Error> {
        let mut ended = StoppedOrLeft::default();
        for Reached { tag, job, .. } in self.started_or_left(store.sql()?)? {
            if tag.of_checkout_as.is_some() || !wanted(&job) {
                continue;
            }
            let now = clock.now();
            let job = Jobs::new(store, os).observe(job.id, now)?;
            if OwnerScope::live(&job) {
                let every = (Leaves::EveryCheckout, OWNER_SESSION_ENDED);
                if self.leaves_it_to_others(store, job.id, every, now)? {
                    ended.left_to_others.push(job.id);
                    continue;
                }
                let why = match self.started_with(&tag) {
                    true => OWNER_SESSION_ENDED,
                    false => LAST_SESSION_THAT_WAITED_ENDED,
                };
                let after = Jobs::new(store, os).stop(job.id, SESSION_ACTOR, why, now)?;
                ended.stopped.extend(after.asked.then_some(job.id));
            }
        }
        Ok(ended)
    }

    pub fn stop_what_the_ended_server_still_started(
        &self,
        runner: &mut CheckRunner<'_>,
    ) -> Result<Vec<JobId>, Error> {
        let mut stopped = self
            .stop_or_leave_those(OwnerScope::live, runner.store, runner.os, runner.clock)?
            .stopped;
        let now = runner.clock.now();
        let mut starting = Vec::new();
        for Reached { tag, job, .. } in self.started_or_left(runner.store.sql()?)? {
            if tag.of_checkout_as.is_some() {
                continue;
            }
            let every = (Leaves::EveryCheckout, OWNER_SESSION_ENDED);
            if runner.jobs().may_still_start(&job, now)?
                && !self.leaves_it_to_others(runner.store, job.id, every, now)?
            {
                starting.push(job.id);
            }
        }
        let jobs = Jobs::new(runner.store, runner.os);
        let waited = Stopwatch::start(runner.clock);
        loop {
            let mut not_there_yet = Vec::new();
            for id in starting {
                if !jobs.stop_if_it_started_late(id)? {
                    not_there_yet.push(id);
                } else if !stopped.contains(&id) {
                    stopped.push(id);
                }
            }
            starting = not_there_yet;
            if starting.is_empty() || waited.elapsed(runner.clock) >= A_START_ARRIVES_WITHIN {
                break;
            }
            runner.clock.sleep(LOOKS_FOR_A_LATE_START_EVERY);
        }
        for id in &stopped {
            log_stopped_left(&self.server, *id);
        }
        Ok(stopped)
    }

    pub fn stop_overrun(runner: &mut CheckRunner<'_>) -> Result<Vec<JobId>, Error> {
        let mut stopped = Vec::new();
        let every = Jobs::new(runner.store, runner.os).tagged_from(OwnerJobTag::PREFIX)?;
        for job in every {
            let Some(tag) = job.tag.as_deref().and_then(OwnerJobTag::parse) else {
                continue;
            };
            if job.state.is_final() {
                continue;
            }
            let now = runner.clock.now();
            let job = Jobs::new(runner.store, runner.os).observe(job.id, now)?;
            let limit = tag.time_limit();
            if OwnerScope::live(&job) && job.ran_so_far(runner.os, now) > limit {
                let after = Jobs::new(runner.store, runner.os).stop_past_limit(
                    job.id,
                    SESSION_ACTOR,
                    &past_its_limit(limit),
                    limit,
                    now,
                )?;
                if !after.asked {
                    continue;
                }
                log_stopped_left(&tag.server, job.id);
                stopped.push(job.id);
            }
        }
        Ok(stopped)
    }
}

fn is_a_run_of(job: &str, run: &str) -> bool {
    run.strip_prefix(job)
        .is_some_and(|target| target.is_empty() || target.starts_with(' '))
}

fn limit_in_ms(run: &Run) -> i64 {
    i64::try_from(run.time_limit.as_millis()).unwrap_or(i64::MAX)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoppedOrLeft {
    pub stopped: Vec<JobId>,
    pub left_to_others: Vec<JobId>,
}

fn log_stopped_left(server: &str, job: JobId) {
    tracing::info!(
        name: "job.stopped_left_by_owner_session",
        owner_session = server,
        job = job.0,
        "job.stopped_left_by_owner_session"
    );
}

fn launch<'p, Held>(
    runner: &mut CheckRunner<'_>,
    dir: &Path,
    run: &Run,
    tag: String,
    (patience, ready): (
        impl Into<Patience<'p>>,
        impl FnMut(&mut CheckRunner<'_>) -> Result<Held, Error>,
    ),
) -> Result<Result<(Job, Held), Box<NoRoom>>, Error> {
    let output_dir = runner.state_dir.join(JOBS_DIR);
    std::fs::create_dir_all(&output_dir).map_err(|source| Error::Io {
        what: "create",
        path: output_dir.clone(),
        source,
    })?;
    let mut env = runner.passed_env.clone();
    env.insert(
        String::from(WF_STATE_DIR),
        runner.state_dir.to_string_lossy().into_owned(),
    );
    let request = Request {
        merge_check: false,
        sandbox: None,
        command: run.command.clone(),
        dir: dir.to_path_buf(),
        env,
        output_dir,
        memory_max: run.memory_max,
        memory_needed: run.memory_needed,
        slots: run.slots.clone(),
        stop_timeout: runner.stop_timeout,
        time_limit: Some(run.time_limit),
        tag: Some(tag),
    };
    runner.launch_holding(&request, patience, ready)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::OwnerJobTag;
    use crate::tree_asked::tree_mark;
    use crate::work::{CheckRunTag, SessionCopyTag, SessionJobTag, StepTag};

    #[test]
    fn an_owner_job_tag_reads_back_and_is_never_taken_for_a_units() {
        let tag = OwnerJobTag {
            server: String::from("0193abcdef"),
            holder: None,
            tree: None,
            fixes: None,
            of_checkout_as: None,
            offered: 2,
            run: 3,
            limit_ms: 60_000,
        };
        let shown = tag.to_string();
        assert_eq!(shown, "o0193abcdef.j2.r3.l60000");
        assert_eq!(OwnerJobTag::parse(&shown), Some(tag.clone()));
        assert!(StepTag::parse(&shown).is_none());
        assert!(CheckRunTag::parse(&shown).is_none());
        assert!(SessionJobTag::parse(&shown).is_none());
        assert!(SessionCopyTag::parse(&shown).is_none());
        for unit_tag in [
            "t1.a1.s2",
            "t1.a1.e3.c0.r1",
            "t1.a1.e3.j0.r1",
            "t1.a1.e3.n1",
        ] {
            assert!(OwnerJobTag::parse(unit_tag).is_none(), "{unit_tag}");
        }
        let held = OwnerJobTag {
            holder: Some(String::from("t3-thread-a1")),
            ..tag.clone()
        };
        let shown = held.to_string();
        assert_eq!(shown, "o0193abcdef.h74332d7468726561642d6131.j2.r3.l60000");
        assert_eq!(OwnerJobTag::parse(&shown), Some(held));
        for holder in [
            "t3-thread-mcp:launch:5fe8dcab.4.x",
            "claude-session-0193b3c4-7e1a-7c3d-9f2c-41d2e8a1b5c6",
        ] {
            let held = OwnerJobTag {
                holder: Some(String::from(holder)),
                ..tag.clone()
            };
            assert_eq!(
                OwnerJobTag::parse(&held.to_string()),
                Some(held),
                "{holder}"
            );
        }
        for holder in [None, Some(String::from("t3-thread-a1"))] {
            let [one, other] = ["/repo", "/tree"].map(|tree| OwnerJobTag {
                holder: holder.clone(),
                tree: Some(tree_mark(Path::new(tree))),
                ..tag.clone()
            });
            assert_ne!(one.to_string(), other.to_string());
            let of_a_fix = OwnerJobTag {
                fixes: Some(String::from("4b825dc642cb6eb9a060e54bf8d69288fbee4904")),
                ..other.clone()
            };
            for of_a_tree in [one, other, of_a_fix] {
                let shown = of_a_tree.to_string();
                assert_eq!(OwnerJobTag::parse(&shown), Some(of_a_tree), "{shown}");
            }
        }
        let of_the_checkout = OwnerJobTag {
            holder: Some(String::from("t3-thread-a1")),
            tree: Some(tree_mark(Path::new("/repo"))),
            of_checkout_as: Some(String::from("load 'one.j2 file'")),
            ..tag.clone()
        };
        assert_eq!(
            OwnerJobTag::parse(&of_the_checkout.to_string()),
            Some(of_the_checkout)
        );
        assert!(OwnerJobTag::parse("o0193abcdef.czz.j2.r3.l60000").is_none());
        assert!(OwnerJobTag::parse("o0193abcdef.w.j2.r3.l60000").is_none());
        assert!(OwnerJobTag::parse("o0193abcdef.wxyz.j2.r3.l60000").is_none());
        assert!(OwnerJobTag::parse("o0193abcdef.fxyz.j2.r3.l60000").is_none());
        assert!(OwnerJobTag::parse("o0193abcdef.hzz.j2.r3.l60000").is_none());
        assert!(OwnerJobTag::parse("o0193abcdef.h.j2.r3.l60000").is_none());
    }
}
