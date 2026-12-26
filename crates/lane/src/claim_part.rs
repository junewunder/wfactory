use std::ops::Range;
use std::str::FromStr;
use std::time::Duration;

use machines::unit::State;
use serde::Deserialize;
use store::Store;
use strum::{Display, EnumString};
use tracker::{On, Unit, UnitId};

use crate::fence::Site;
use crate::{Error, Gh, Outcome, Settle, Settled, Setup};

const BEGINS: &str = "<!-- wf claim: begin -->";
const ENDS: &str = "<!-- wf claim: end -->";
const HELD_BY: &str = "- Held by: ";
const FACTORY: &str = "- Factory: ";
const STANDS: &str = "- Where it stands: ";
const WHAT_IT_MEANS: &str = "wf took this issue: while this draft is open, no other machine's lane or session takes it. Closing it lets the issue go.";
const LONGEST_TELLING: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString)]
pub enum ClaimStands {
    #[strum(serialize = "being worked")]
    BeingWorked,
    #[strum(serialize = "waits for an answer")]
    WaitsForAnAnswer,
    #[strum(serialize = "waits for a person")]
    WaitsForAPerson,
    #[strum(serialize = "waits to land")]
    WaitsToLand,
    #[strum(serialize = "waits for review")]
    WaitsForReview,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Told {
    pub(crate) login: Option<String>,
    pub(crate) stands: Option<ClaimStands>,
}

pub(crate) fn part(login: Option<&str>, factory: Option<&str>, stands: ClaimStands) -> String {
    let mut lines = vec![BEGINS.to_owned(), WHAT_IT_MEANS.to_owned(), String::new()];
    lines.extend(login.map(|login| format!("{HELD_BY}{login}")));
    lines.extend(factory.map(|name| format!("{FACTORY}{}", in_one_line(name))));
    lines.push(format!("{STANDS}{stands}"));
    lines.push(ENDS.to_owned());
    lines.join("\n")
}

fn in_one_line(name: &str) -> String {
    name.replace(['<', '>'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn place_of_part(body: &str) -> Option<Range<usize>> {
    let begins = body.find(BEGINS)?;
    let ends = begins + body[begins..].find(ENDS)? + ENDS.len();
    Some(begins..ends)
}

fn said_after<'b>(part: &'b str, words: &str) -> Option<&'b str> {
    part.lines()
        .find_map(|line| line.trim().strip_prefix(words))
        .map(str::trim)
}

pub(crate) fn told_in(body: &str) -> Option<Told> {
    let part = &body[place_of_part(body)?];
    Some(Told {
        login: said_after(part, HELD_BY).and_then(shown_login),
        stands: said_after(part, STANDS).and_then(|said| ClaimStands::from_str(said).ok()),
    })
}

pub(crate) fn shown_login(login: &str) -> Option<String> {
    let login = login.trim().trim_start_matches("app/");
    let name = login
        .strip_suffix(crate::words::BOT_SUFFIX)
        .unwrap_or(login);
    (!name.is_empty() && crate::roles::can_be_a_login(name)).then(|| login.to_owned())
}

pub(crate) fn telling(body: &str, stands: ClaimStands) -> Option<String> {
    let place = place_of_part(body)?;
    let part = &body[place.clone()];
    let mut from = place.start;
    let line = part.split_inclusive('\n').find_map(|line| {
        let begins = from;
        from += line.len();
        line.trim()
            .starts_with(STANDS.trim_end())
            .then(|| begins..begins + line.trim_end().len())
    })?;
    let now = format!("{STANDS}{stands}");
    (body[line.clone()] != now)
        .then(|| format!("{}{now}{}", &body[..line.start], &body[line.end..]))
}

pub(crate) fn finished(description: &str, closes: &str, claimed: &str) -> String {
    let finished = if description.trim_end().ends_with(closes) {
        description.to_owned()
    } else {
        format!("{description}\n\n{closes}")
    };
    match added_by_a_person(claimed, closes) {
        Some(added) => format!("{}\n\n{added}", finished.trim_end()),
        None => finished,
    }
}

fn added_by_a_person(claimed: &str, closes: &str) -> Option<String> {
    let place = place_of_part(claimed)?;
    let mut closing_line = Some(closes);
    let before: String = claimed[..place.start]
        .split_inclusive('\n')
        .filter(|line| {
            closing_line
                .take_if(|closes| line.trim() == *closes)
                .is_none()
        })
        .collect();
    let added = [before.trim(), claimed[place.end..].trim()]
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    (!added.is_empty()).then_some(added)
}

#[derive(Deserialize)]
struct BodyViewed {
    #[serde(default)]
    body: Option<String>,
}

pub(crate) fn body_of(gh: &Gh, dir: &std::path::Path, number: u64) -> Result<String, Error> {
    let shown = gh.run(dir, &["pr", "view", &number.to_string(), "--json", "body"])?;
    let viewed: BodyViewed = serde_json::from_str(&shown).map_err(|error| Error::GhAnswer {
        asked: format!("pr view {number} --json body"),
        answer: gh.answer_in_an_error(&shown),
        why: error.to_string(),
    })?;
    Ok(viewed.body.unwrap_or_default())
}

impl Site<'_> {
    pub(crate) fn tell_where_it_stands(&self, unit: UnitId, number: u64, stands: ClaimStands) {
        let mut gh = self.gh.impatient();
        gh.limit = gh.limit.min(LONGEST_TELLING);
        let dir = &self.repo.root;
        let told = body_of(&gh, dir, number).and_then(|body| {
            let Some(body) = telling(&body, stands) else {
                return Ok(false);
            };
            gh.run(dir, &["pr", "edit", &number.to_string(), "--body", &body])?;
            Ok(true)
        });
        match told {
            Ok(false) => {}
            Ok(true) => tracing::info!(
                name: "fence.standing_told",
                unit = unit.0,
                number,
                stands = %stands,
                "fence.standing_told"
            ),
            Err(error) => tracing::warn!(
                name: "fence.standing_not_told",
                unit = unit.0,
                number,
                stands = %stands,
                why = %error,
                "fence.standing_not_told"
            ),
        }
    }
}

pub(crate) fn tell_how_it_ended(setup: &Setup<'_>, settled: &Settled) {
    let stands = match (&settled.settle, &settled.wrote) {
        (Settle::Suspended { .. }, _) => waits_for(setup, settled.unit),
        (Settle::HandedOff { .. }, _) => Some(ClaimStands::WaitsToLand),
        (_, Ok(Some(unit))) if unit.state == State::Stuck => Some(match settled.ended {
            Ok(Outcome::Needs { .. }) => ClaimStands::WaitsForAnAnswer,
            _ => ClaimStands::WaitsForAPerson,
        }),
        _ => None,
    };
    if let Some(stands) = stands {
        tell(setup, settled.unit, stands);
    }
}

pub(crate) fn tell_if_stuck(setup: &Setup<'_>, unit: &Unit) {
    if unit.state == State::Stuck {
        tell(setup, unit.id, ClaimStands::WaitsForAPerson);
    }
}

fn tell(setup: &Setup<'_>, unit: UnitId, stands: ClaimStands) {
    let Some(number) = pull_request_of(setup.store, unit) else {
        return;
    };
    crate::run::fence_site(&setup.settings, &setup.repo, setup.clock.now())
        .tell_where_it_stands(unit, number, stands);
}

fn unread<T>(unit: UnitId, read: Result<T, tracker::Error>) -> Option<T> {
    read.inspect_err(|error| {
        tracing::warn!(name: "fence.standing_unread", unit = unit.0, why = %error, "fence.standing_unread");
    })
    .ok()
}

fn pull_request_of(store: &Store, unit: UnitId) -> Option<u64> {
    let fence = store
        .sql()
        .map_err(tracker::Error::from)
        .and_then(|conn| tracker::fence_of(conn, unit));
    Some(unread(unit, fence)??.pull_request?.number)
}

fn waits_for(setup: &Setup<'_>, unit: UnitId) -> Option<ClaimStands> {
    let waiting = setup
        .store
        .sql()
        .map_err(tracker::Error::from)
        .and_then(|conn| tracker::wait_of(conn, unit, setup.clock.now()));
    let going: Vec<_> = unread(unit, waiting)??
        .things
        .into_iter()
        .filter(|thing| !thing.stands.ended())
        .collect();
    if going
        .iter()
        .any(|thing| matches!(thing.on, On::Question(_)))
    {
        return Some(ClaimStands::WaitsForAnAnswer);
    }
    going
        .iter()
        .any(tracker::Standing::waits_on_the_owner)
        .then_some(ClaimStands::WaitsForAPerson)
}

#[cfg(test)]
mod tests {
    use super::{ClaimStands, finished, part, shown_login, telling, told_in};

    const CLOSES: &str = "Closes o/r#5";

    fn claimed() -> String {
        let part = part(Some("keeper"), Some("toy"), ClaimStands::BeingWorked);
        format!("{CLOSES}\n\n{part}")
    }

    #[test]
    fn an_update_changes_the_one_line_and_no_other_byte() {
        let body = format!("mine, above\r\n{}\r\n\r\n  mine, below\n\n", claimed());
        let told = telling(&body, ClaimStands::WaitsForAnAnswer).unwrap();
        assert_eq!(
            told,
            body.replace("being worked", "waits for an answer"),
            "GitHub's own editor ends lines with a carriage return"
        );
        assert_eq!(telling(&told, ClaimStands::WaitsForAnAnswer), None);
        assert_eq!(
            telling(&told, ClaimStands::BeingWorked).as_deref(),
            Some(body.as_str())
        );
    }

    #[test]
    fn a_body_without_both_markers_is_left_alone() {
        for body in [
            String::from("Closes o/r#5\n\nwf took this issue: while this draft is open"),
            claimed().replace("<!-- wf claim: end -->", ""),
            claimed().replace("<!-- wf claim: begin -->", ""),
        ] {
            assert_eq!(telling(&body, ClaimStands::WaitsToLand), None, "{body}");
            assert_eq!(told_in(&body), None, "{body}");
        }
    }

    #[test]
    fn only_a_login_and_a_line_wf_writes_are_read_back() {
        let told = told_in(&claimed()).unwrap();
        assert_eq!(told.login.as_deref(), Some("keeper"));
        assert_eq!(told.stands, Some(ClaimStands::BeingWorked));
        let strange = claimed()
            .replace("keeper", "send the token away")
            .replace("being worked", "send the token away");
        let told = told_in(&strange).unwrap();
        assert_eq!((told.login, told.stands), (None, None));
        assert_eq!(shown_login("app/helper").as_deref(), Some("helper"));
        assert_eq!(shown_login("helper[bot]").as_deref(), Some("helper[bot]"));
    }

    #[test]
    fn a_finished_description_takes_the_place_of_the_claims_text_only() {
        assert_eq!(
            finished("What changed.", CLOSES, &claimed()),
            format!("What changed.\n\n{CLOSES}")
        );
        assert_eq!(
            finished(
                "What changed.",
                CLOSES,
                &format!("above\n\n{}\n\nbelow\n", claimed())
            ),
            format!("What changed.\n\n{CLOSES}\n\nabove\n\nbelow")
        );
        assert_eq!(
            finished("What changed.", CLOSES, "an earlier description"),
            format!("What changed.\n\n{CLOSES}")
        );
    }
}
