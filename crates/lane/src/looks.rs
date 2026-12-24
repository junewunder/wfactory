use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use machines::look::{Event, State};
use machines::{Machine, step};
use serde::{Deserialize, Serialize};

use crate::sign_in::GITHUB_HOST;
use crate::usage::{change_kept, read_kept};
use crate::{Error, Setup};

pub const LOOKS_FILE: &str = "looks.json";
const GH_ASKS_FOR_A_SIGN_IN: &str = "gh auth login";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedLook {
    pub since: Timestamp,
    pub at: Timestamp,
    pub in_a_row: u32,
    pub why: String,
    pub signed_out_of: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Looks {
    failed: BTreeMap<String, FailedLook>,
}

enum Ended<'a> {
    Succeeded,
    Failed {
        why: &'a str,
        signed_out_of: Option<String>,
    },
}

impl Ended<'_> {
    fn event(&self) -> Event {
        match self {
            Ended::Succeeded => Event::Succeeded,
            Ended::Failed {
                signed_out_of: None,
                ..
            } => Event::Failed,
            Ended::Failed {
                signed_out_of: Some(_),
                ..
            } => Event::SignInMissing,
        }
    }
}

fn file(state_dir: &Path) -> PathBuf {
    state_dir.join(LOOKS_FILE)
}

pub fn looks(state_dir: &Path) -> Looks {
    read_kept(&file(state_dir))
}

impl Looks {
    pub fn failed(&self, kind: &str) -> Option<&FailedLook> {
        self.failed.get(kind)
    }

    pub fn state(&self, kind: &str) -> State {
        match self.failed(kind) {
            None => State::INITIAL,
            Some(FailedLook {
                signed_out_of: None,
                ..
            }) => State::Failing,
            Some(FailedLook {
                signed_out_of: Some(_),
                ..
            }) => State::SignedOut,
        }
    }

    fn moved(&mut self, kind: &str, ended: &Ended<'_>, now: Timestamp) -> bool {
        let from = self.state(kind);
        let event = ended.event();
        let Ok(to) = step(from, event) else {
            return false;
        };
        let before = self.failed.remove(kind);
        if let Ended::Failed { why, signed_out_of } = ended {
            self.failed.insert(
                kind.to_owned(),
                FailedLook {
                    since: before.as_ref().map_or(now, |last| last.since),
                    at: now,
                    in_a_row: before.map_or(0, |last| last.in_a_row).saturating_add(1),
                    why: (*why).to_owned(),
                    signed_out_of: signed_out_of.clone(),
                },
            );
        }
        let failed = self.failed(kind);
        tracing::info!(
            name: "look.moved",
            machine = State::NAME,
            kind,
            from = %from,
            event = %event,
            to = %to,
            why = failed.map(|last| last.why.as_str()),
            in_a_row = failed.map(|last| last.in_a_row),
            since = failed.map(|last| last.since.to_string()),
            "look.moved"
        );
        true
    }
}

fn keep(setup: &Setup<'_>, kind: &str, ended: &Ended<'_>) {
    let now = setup.clock.now();
    let kept = change_kept(&file(&setup.state_dir), |looks: &mut Looks| {
        looks.moved(kind, ended, now)
    });
    if let Err(error) = kept {
        log_not_kept(setup, kind, &error);
    }
}

fn log_not_kept(setup: &Setup<'_>, kind: &str, error: &Error) {
    tracing::warn!(
        name: "look.not_kept",
        holder = setup.settings.holder,
        kind,
        why = %error,
        "look.not_kept"
    );
}

pub(crate) fn failed(setup: &Setup<'_>, kind: &str, why: &str) {
    let signed_out_of = why.contains(GH_ASKS_FOR_A_SIGN_IN).then(|| {
        setup
            .settings
            .gh
            .host_of(&setup.repo.root, &setup.repo.remote)
            .unwrap_or_else(|_| GITHUB_HOST.to_owned())
    });
    keep(setup, kind, &Ended::Failed { why, signed_out_of });
}

pub(crate) fn succeeded(setup: &Setup<'_>, kind: &str) {
    if looks(&setup.state_dir).failed(kind).is_some() {
        keep(setup, kind, &Ended::Succeeded);
    }
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};
    use machines::look::State;

    use super::{Ended, Looks};

    const START: Timestamp = Timestamp::UNIX_EPOCH;

    fn fails(why: &'static str, host: Option<&str>) -> Ended<'static> {
        Ended::Failed {
            why,
            signed_out_of: host.map(str::to_owned),
        }
    }

    #[test]
    fn a_failure_keeps_its_start_and_its_last_reason_until_one_look_succeeds() {
        let mut looks = Looks::default();
        let later = START + SignedDuration::from_mins(1);
        assert!(looks.moved("issues", &fails("no route", None), START));
        assert_eq!(looks.state("issues"), State::Failing);
        assert!(looks.moved("issues", &fails("signed out", Some("github.com")), later));
        assert_eq!(looks.state("issues"), State::SignedOut);
        let failed = looks.failed("issues").unwrap();
        assert_eq!(
            (failed.since, failed.at, failed.in_a_row),
            (START, later, 2)
        );
        assert_eq!(failed.why, "signed out");
        assert!(looks.moved("issues", &Ended::Succeeded, later));
        assert_eq!(looks, Looks::default());
        assert!(!looks.moved("issues", &Ended::Succeeded, later));
    }

    #[test]
    fn a_look_of_one_kind_of_lane_says_nothing_about_another_kinds() {
        let mut looks = Looks::default();
        looks.moved("issues", &fails("no route", None), START);
        looks.moved("queue", &Ended::Succeeded, START);
        assert_eq!(looks.state("issues"), State::Failing);
        assert_eq!(looks.state("queue"), State::Answered);
    }
}
