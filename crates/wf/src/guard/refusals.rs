use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::guard_refusal::{Event as Change, State};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::at_git::ActIn;
use crate::hook::kept::KeptForSession;
use crate::hook::{Event, Moment};
use crate::up::local_time;

pub const DIR: &str = "guard-refusals";
pub const HOLDS_FOR: SignedDuration = SignedDuration::from_mins(30);
const A_CALL_MAY_COMMIT_WITHIN: SignedDuration = SignedDuration::from_mins(10);
const NAMED_AFTER_ITS_END_FOR: SignedDuration = SignedDuration::from_hours(24);
const LETTERS: &[u8; 31] = b"abcdefghjkmnpqrstuvwxyz23456789";
const LETTERS_IN_A_CODE: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub code: String,
    pub session: String,
    pub guards: BTreeSet<String>,
    call: String,
    pub words: Option<String>,
    #[serde(with = "super::by_name")]
    state: State,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    waits_for: BTreeSet<ActIn>,
    pub until: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Allowance {
    Once,
    QuietFor(SignedDuration),
}

#[derive(Debug, Clone, Copy)]
pub struct AllowedBy<'a> {
    pub name: &'a str,
    pub why: &'a str,
}

pub(crate) enum AskedBy<'a> {
    TheApp {
        will_do_in_git: &'a dyn Fn() -> BTreeSet<ActIn>,
    },
    Git(ActIn),
}

pub(crate) struct RefusedCall<'a> {
    pub asked_by: AskedBy<'a>,
    pub event: &'a Event,
    pub refused_by: BTreeSet<String>,
    pub words: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settled {
    pub silent: BTreeSet<String>,
    pub code: Option<String>,
    is_new: bool,
}

impl Refusal {
    fn moves(&mut self, change: Change, until: Timestamp) -> Result<(), machines::Illegal> {
        let from = self.state;
        let to = machines::step(from, change)?;
        tracing::info!(name: "guard.refusal", machine = State::NAME, code = self.code, session = self.session, from = %from, event = %change, to = %to, "guard.refusal");
        self.state = to;
        self.until = until;
        Ok(())
    }

    fn can_be_allowed_at(&self, now: Timestamp) -> bool {
        self.state == State::Refused && now < self.until
    }

    fn keeps_quiet(&self, guard: &str) -> bool {
        self.state == State::Quiet && self.guards.contains(guard)
    }

    fn lets_through(&self, call: &str, asked_by: &AskedBy<'_>, guard: &str) -> bool {
        let is_the_one_allowed = match (self.state, asked_by) {
            (State::AllowedOnce, _) => self.call == call,
            (State::WaitsForGit, AskedBy::Git(act)) => self.waits_for.contains(act),
            _ => false,
        };
        is_the_one_allowed && self.guards.contains(guard)
    }

    fn is_used_by(
        &mut self,
        asked_by: &AskedBy<'_>,
        now: Timestamp,
    ) -> Result<(), machines::Illegal> {
        match asked_by {
            AskedBy::TheApp { will_do_in_git } => {
                self.waits_for = will_do_in_git();
                if !self.waits_for.is_empty() {
                    return self.moves(Change::RunGit, now + A_CALL_MAY_COMMIT_WITHIN);
                }
            }
            AskedBy::Git(act) => {
                self.waits_for.remove(act);
                if !self.waits_for.is_empty() {
                    return self.moves(Change::PassOneHook, self.until);
                }
            }
        }
        self.moves(Change::Use, now)
    }

    pub fn call_in_short(&self) -> String {
        let Some(words) = &self.words else {
            return String::from("a call of a session forgotten on request");
        };
        super::in_short(words)
    }

    pub fn guards_in_words(&self) -> String {
        let names: Vec<&str> = self.guards.iter().map(String::as_str).collect();
        names.join(", ")
    }

    fn line(&self) -> String {
        format!(
            "  {}  {}, until {}, session {}: {}",
            self.code,
            self.guards_in_words(),
            local_time(self.until),
            self.session,
            self.call_in_short()
        )
    }
}

fn digest(event: &Event) -> Option<String> {
    let Moment::BeforeTool(call) = &event.moment else {
        return None;
    };
    let call = event.app.what_makes_it_the_same_call(call);
    Some(digest_of(json!([
        event.app.to_string(),
        event.folder,
        call
    ])))
}

pub fn digest_of(mut whole: Value) -> String {
    whole.sort_all_objects();
    format!("{:x}", Sha256::digest(whole.to_string()))
}

fn kept_for(state_dir: &Path, session: &str) -> KeptForSession {
    KeptForSession::in_folder(state_dir, DIR, session)
}

fn brought_up_to(now: Timestamp, refusals: &mut Vec<Refusal>) -> anyhow::Result<()> {
    for refusal in refusals.iter_mut() {
        if !refusal.state.is_final() && refusal.until <= now {
            refusal.moves(Change::Expire, refusal.until)?;
        }
    }
    refusals.retain(|refusal| now.duration_since(refusal.until) < NAMED_AFTER_ITS_END_FOR);
    Ok(())
}

fn files_in(state_dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let folder = state_dir.join(DIR);
    let unread = || format!("cannot list {}", folder.display());
    let entries = match folder.read_dir() {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.with_context(unread)?,
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.with_context(unread)?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            files.push(path);
        }
    }
    Ok(files)
}

fn read(file: &Path) -> anyhow::Result<Vec<Refusal>> {
    let unread = || format!("cannot read {}", file.display());
    match std::fs::read(file) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        text => serde_json::from_slice(&text.with_context(unread)?).with_context(unread),
    }
}

fn read_or_none(file: &Path) -> Vec<Refusal> {
    read(file).unwrap_or_else(|error| {
        tracing::warn!(name: "guard.refusals_unread", error = format!("{error:#}"), "guard.refusals_unread");
        Vec::new()
    })
}

fn of_every_session(state_dir: &Path) -> anyhow::Result<Vec<Refusal>> {
    let files = files_in(state_dir)?;
    Ok(files.iter().flat_map(|file| read_or_none(file)).collect())
}

fn new_code(taken: &[Refusal], now: Timestamp) -> String {
    loop {
        let mut left = crate::uuid_v7(now).as_u64_pair().1;
        let code: String = std::iter::repeat_with(|| {
            let letters = LETTERS.len() as u64;
            let letter = LETTERS[usize::try_from(left % letters).unwrap_or_default()];
            left /= letters;
            char::from(letter)
        })
        .take(LETTERS_IN_A_CODE)
        .collect();
        if taken.iter().all(|refusal| refusal.code != code) {
            return code;
        }
    }
}

pub(crate) fn settle(call: RefusedCall<'_>, state_dir: &Path, now: Timestamp) -> Settled {
    let kept = kept_for(state_dir, &call.event.session);
    if call.refused_by.is_empty() && !kept.file.exists() {
        return Settled::default();
    }
    settle_under_the_lock(call, &kept, state_dir, now).unwrap_or_else(|error| {
        tracing::warn!(name: "guard.refusal_not_kept", error = format!("{error:#}"), "guard.refusal_not_kept");
        Settled::default()
    })
}

fn settle_under_the_lock(
    call: RefusedCall<'_>,
    kept: &KeptForSession,
    state_dir: &Path,
    now: Timestamp,
) -> anyhow::Result<Settled> {
    let Some(same_call) = digest(call.event) else {
        return Ok(Settled::default());
    };
    let _lock = kept.lock()?;
    let before = read_or_none(&kept.file);
    let mut refusals = before.clone();
    brought_up_to(now, &mut refusals)?;
    let mut silent: BTreeSet<String> = refusals
        .iter()
        .filter(|refusal| refusal.state == State::Quiet)
        .flat_map(|refusal| refusal.guards.iter().cloned())
        .collect();
    let is_let_through = |guard: &String| {
        let mut refusals = refusals.iter();
        refusals.any(|refusal| {
            refusal.keeps_quiet(guard) || refusal.lets_through(&same_call, &call.asked_by, guard)
        })
    };
    let (let_through, still_refused): (BTreeSet<String>, BTreeSet<String>) =
        call.refused_by.into_iter().partition(is_let_through);
    let mut code = None;
    let known = refusals.len();
    if still_refused.is_empty() {
        for guard in let_through.difference(&silent) {
            let allowance = refusals
                .iter_mut()
                .find(|refusal| refusal.lets_through(&same_call, &call.asked_by, guard));
            if let Some(refusal) = allowance {
                refusal.is_used_by(&call.asked_by, now)?;
            }
        }
    } else if !still_refused.contains(super::ALLOWS_ITSELF) {
        code = Some(refused_again_or_anew(
            &mut refusals,
            Refusal {
                code: String::new(),
                session: call.event.session.clone(),
                guards: still_refused,
                call: same_call,
                words: call.words,
                state: State::INITIAL,
                waits_for: BTreeSet::new(),
                until: now + HOLDS_FOR,
            },
            || Ok(new_code(&of_every_session(state_dir)?, now)),
        )?);
    }
    if refusals != before {
        kept.write(&refusals, now)?;
    }
    silent.extend(let_through);
    Ok(Settled {
        silent,
        code,
        is_new: refusals.len() > known,
    })
}

pub(crate) fn take_back_the_untold(
    settled: &Settled,
    session: &str,
    state_dir: &Path,
    now: Timestamp,
) {
    let Some(code) = settled.code.as_ref().filter(|_| settled.is_new) else {
        return;
    };
    if let Err(error) = take_back_under_the_lock(code, &kept_for(state_dir, session), now) {
        tracing::warn!(name: "guard.refusal_not_taken_back", error = format!("{error:#}"), "guard.refusal_not_taken_back");
    }
}

fn take_back_under_the_lock(
    code: &str,
    kept: &KeptForSession,
    now: Timestamp,
) -> anyhow::Result<()> {
    let _lock = kept.lock()?;
    let mut refusals = read(&kept.file)?;
    refusals.retain(|refusal| refusal.code != code);
    if refusals.is_empty() {
        kept.remove(now)
    } else {
        kept.write(&refusals, now)
    }
}

fn refused_again_or_anew(
    refusals: &mut Vec<Refusal>,
    refused: Refusal,
    new_code: impl FnOnce() -> anyhow::Result<String>,
) -> anyhow::Result<String> {
    let earlier = refusals.iter_mut().find(|earlier| {
        earlier.state == State::Refused
            && earlier.call == refused.call
            && earlier.guards == refused.guards
    });
    if let Some(earlier) = earlier {
        earlier.until = refused.until;
        return Ok(earlier.code.clone());
    }
    let code = new_code()?;
    refusals.push(Refusal {
        code: code.clone(),
        ..refused
    });
    Ok(code)
}

pub fn allow(
    state_dir: &Path,
    code: &str,
    allowance: Allowance,
    by: AllowedBy<'_>,
    now: Timestamp,
) -> anyhow::Result<Refusal> {
    let code = code.trim().to_lowercase();
    let all = of_every_session(state_dir)?;
    let not_allowed = |why: String| anyhow::anyhow!("{why}{}", what_can_be_allowed(&all, now));
    let unknown = || not_allowed(format!("no refusal of the last day has the code {code}"));
    let named = all.iter().find(|refusal| refusal.code == code);
    let kept = kept_for(state_dir, &named.ok_or_else(unknown)?.session);
    let _lock = kept.lock()?;
    let mut refusals = read(&kept.file)?;
    let before = refusals.clone();
    brought_up_to(now, &mut refusals)?;
    let Some(refusal) = refusals.iter_mut().find(|refusal| refusal.code == code) else {
        return Err(unknown());
    };
    let (change, length) = match allowance {
        Allowance::Once => (Change::AllowOnce, HOLDS_FOR),
        Allowance::QuietFor(length) => (Change::KeepQuiet, length),
    };
    let until = now
        .checked_add(length)
        .with_context(|| format!("{length:#} from now is no date: give --for a shorter length"))?;
    let ended = local_time(refusal.until);
    if refusal.moves(change, until).is_err() {
        let why = match refusal.state {
            State::Expired => format!("the code {code} expired at {ended}"),
            State::Used => format!("the code {code} let its call through at {ended}, once"),
            State::WaitsForGit => format!("the code {code} let its call through already, once"),
            State::AllowedOnce => bail!(
                "the code {code} is allowed already: its call goes through once until {ended}"
            ),
            State::Quiet => bail!(
                "the code {code} is allowed already: it keeps {} quiet in that session until {ended}",
                refusal.guards_in_words()
            ),
            State::Refused => format!("the code {code} cannot be allowed"),
        };
        if refusals != before {
            kept.write(&refusals, now)?;
        }
        return Err(not_allowed(why));
    }
    let allowed = refusal.clone();
    kept.write(&refusals, now)?;
    for guard in &allowed.guards {
        tracing::info!(
            name: "guard.allowed",
            guard,
            code,
            session = allowed.session,
            call = allowed.words,
            by = by.name,
            why = by.why,
            quiet = matches!(allowance, Allowance::QuietFor(_)),
            until = %until,
            "guard.allowed"
        );
    }
    Ok(allowed)
}

fn what_can_be_allowed(refusals: &[Refusal], now: Timestamp) -> String {
    let mut open: Vec<&Refusal> = refusals
        .iter()
        .filter(|refusal| refusal.can_be_allowed_at(now))
        .collect();
    if open.is_empty() {
        return format!(
            ". No refusal can be allowed now: a code holds for {HOLDS_FOR:#} after its refusal, and the same call refused again gets a code to allow"
        );
    }
    open.sort_by_key(|refusal| std::cmp::Reverse(refusal.until));
    let lines: Vec<String> = open.into_iter().map(Refusal::line).collect();
    format!(". These can still be allowed:\n{}", lines.join("\n"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptRefusals {
    pub session: String,
    pub file: PathBuf,
}

pub fn kept_refusals(state_dir: &Path) -> anyhow::Result<Vec<KeptRefusals>> {
    let mut kept = Vec::new();
    for file in files_in(state_dir)? {
        if let Some(refusal) = read(&file)?.into_iter().next() {
            let session = refusal.session;
            kept.push(KeptRefusals { session, file });
        }
    }
    Ok(kept)
}

pub fn forget_refusals(
    state_dir: &Path,
    goes: impl Fn(&KeptRefusals) -> anyhow::Result<bool>,
) -> anyhow::Result<()> {
    if !state_dir.join(DIR).exists() {
        return Ok(());
    }
    let _lock = kept_for(state_dir, "").lock()?;
    for kept in kept_refusals(state_dir)? {
        if goes(&kept)? {
            std::fs::remove_file(&kept.file)
                .with_context(|| format!("cannot remove {}", kept.file.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
