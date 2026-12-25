use std::path::Path;

use experiments::Id;
use wf::{
    Gh, Hand, Issue, IssueRef, Issues, NewUnit, SignedDuration, Tracker, Transition, Unit,
    UnitEvent, UnitState, issue_key, json,
};

use super::unit::{Asked, KIND};
use crate::READY;

pub const LABEL: &str = "wf-experiment";
pub const FUNCTION: &str = "admit-experiments";
pub const EVERY: SignedDuration = SignedDuration::from_mins(1);
const NAMED_BY: &str = "Experiment:";
const WITHDRAWN: &str = "the approval to run this experiment is gone: ";

struct Listed {
    number: u64,
    experiment: Option<Id>,
}

struct Filed {
    unit: Unit,
    asked: Asked,
}

pub fn admit(hand: &mut Hand<'_>) -> Result<(), String> {
    let root = hand.root().map_err(|error| error.to_string())?.to_owned();
    let repo = (crate::QUEUE.repository)(&root)?;
    let gh = crate::github();
    let issues = Issues::new(&gh, &root, &repo);
    let mut approved: Vec<Listed> = issues
        .list(&format!("label:{LABEL} sort:created-asc"))
        .map_err(|error| format!("cannot list the issues labelled {LABEL}: {error}"))?
        .iter()
        .filter(|issue| is_approved(issue))
        .map(|issue| Listed {
            number: issue.number,
            experiment: asks_for(issue).ok(),
        })
        .collect();
    approved.sort_by_key(|listed| listed.number);
    let mut failed = set_aside_withdrawn(hand, &gh, &root, &repo, &approved)?;
    for issue in &approved {
        if let Err(why) = file(hand, &issues, issue) {
            failed.push(format!("{}: {why}", issue_key(&repo, issue.number)));
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("; "))
    }
}

fn is_approved(issue: &Issue) -> bool {
    issue.is_open() && issue.has_label(LABEL)
}

pub fn has_both_labels(has: impl Fn(&str) -> bool) -> bool {
    has(READY) && has(LABEL)
}

pub fn withdrawn(
    gh: &Gh,
    root: &Path,
    at: &IssueRef,
    experiment: Id,
) -> Result<Option<String>, String> {
    match Issues::new(gh, root, &at.repo).view(at.number) {
        Ok(issue) => Ok(withdrawn_by(&issue, at, experiment)),
        Err(error @ lane::Error::IssueByOthers { .. }) => {
            Ok(Some(format!("{WITHDRAWN}{}: {error}", at.key())))
        }
        Err(error) => Err(format!("cannot read {}: {error}", at.key())),
    }
}

fn withdrawn_by(issue: &Issue, at: &IssueRef, experiment: Id) -> Option<String> {
    let why = if !issue.is_open() {
        String::from("it was closed")
    } else if !issue.has_label(LABEL) {
        format!("it lost the label {LABEL}")
    } else {
        match asks_for(issue) {
            Ok(asked) if asked == experiment => return None,
            Ok(asked) => format!("it names {asked} now, not {experiment}"),
            Err(why) => why,
        }
    };
    Some(format!("{WITHDRAWN}{}: {why}", at.key()))
}

pub fn sample_line() -> String {
    format!("{NAMED_BY} {}", Id::FIRST)
}

fn asks_for(issue: &Issue) -> Result<Id, String> {
    if has_both_labels(|label| issue.has_label(label)) {
        return Err(format!(
            "it has the labels {READY} and {LABEL}, and one approves code work, the other spending on an experiment. Remove {READY} to have the experiment run, or {LABEL} to have the issue worked as code"
        ));
    }
    let mut named = issue
        .body
        .lines()
        .filter_map(|line| line.strip_prefix(NAMED_BY).map(str::trim));
    match (named.next(), named.next()) {
        (Some(id), None) => id
            .parse()
            .map_err(|bad: experiments::BadId| bad.to_string()),
        (None, _) => Err(format!(
            "its body names no experiment: add a line such as `{}`",
            sample_line()
        )),
        (Some(_), Some(_)) => Err(format!(
            "its body has more than one line that starts with `{NAMED_BY}`: keep one, and open an issue for each other experiment"
        )),
    }
}

fn filed(tracker: &Tracker<'_>) -> Result<Vec<Filed>, String> {
    let units = tracker.list(None).map_err(|error| error.to_string())?;
    Ok(units
        .into_iter()
        .filter(|unit| unit.kind == KIND)
        .filter_map(|unit| {
            let asked = unit.payload().ok()?;
            Some(Filed { unit, asked })
        })
        .collect())
}

fn set_aside_withdrawn(
    hand: &mut Hand<'_>,
    gh: &Gh,
    root: &Path,
    repo: &str,
    approved: &[Listed],
) -> Result<Vec<String>, String> {
    let now = hand.now();
    let mut tracker = hand.tracker();
    let mut failed = Vec::new();
    for Filed { unit, asked } in filed(&tracker)? {
        let Some(at) = asked.issue.filter(|_| unit.state == UnitState::Queued) else {
            continue;
        };
        let stands = approved.iter().any(|listed| {
            at.repo == repo
                && at.number == listed.number
                && listed.experiment == Some(asked.experiment)
        });
        if stands {
            continue;
        }
        let parked = withdrawn(gh, root, &at, asked.experiment).and_then(|why| match why {
            Some(why) => tracker
                .park_by_factory(unit.id, &why, now)
                .map(|_| ())
                .map_err(|error| format!("cannot set unit {} aside: {error}", unit.id)),
            None => Ok(()),
        });
        failed.extend(parked.err());
    }
    Ok(failed)
}

fn file(hand: &mut Hand<'_>, issues: &Issues, listed: &Listed) -> Result<(), String> {
    let at = IssueRef {
        repo: issues.repo().to_owned(),
        number: listed.number,
    };
    let now = hand.now();
    let mut tracker = hand.tracker();
    let filed = filed(&tracker)?;
    let mine = |experiment: Id| {
        filed
            .iter()
            .filter(|filed| filed.asked.experiment == experiment)
            .filter(|filed| filed.asked.issue.as_ref() == Some(&at))
            .max_by_key(|filed| filed.unit.id)
    };
    if let Some(filed) = listed.experiment.and_then(mine)
        && !was_withdrawn(&tracker, &filed.unit)?
    {
        return Ok(());
    }
    let issue = issues
        .view(listed.number)
        .map_err(|error| error.to_string())?;
    if !is_approved(&issue) {
        return Ok(());
    }
    let experiment = asks_for(&issue)?;
    let set_aside = match mine(experiment) {
        Some(filed) if was_withdrawn(&tracker, &filed.unit)? => Some(filed.unit.id),
        Some(_) => return Ok(()),
        None => None,
    };
    let open_for_another = filed
        .iter()
        .filter(|filed| filed.asked.experiment == experiment)
        .find(|filed| !matches!(filed.unit.state, UnitState::Done | UnitState::Dropped));
    if set_aside.is_none()
        && let Some(Filed { unit, asked }) = open_for_another
    {
        return asked.issue.as_ref().map_or(Ok(()), |first| {
            Err(format!(
                "it names {experiment}, which unit {} was filed for by {}: take {LABEL} off this issue, or, if the other no longer asks for it, drop that unit with `tracker drop {}`",
                unit.id,
                first.key(),
                unit.id
            ))
        });
    }
    if let Some(unit) = set_aside {
        let note = format!("{} asks for {experiment} again", at.key());
        return tracker
            .unpark_by_factory(unit, &note, now)
            .map(|_| ())
            .map_err(|error| format!("cannot queue unit {unit} again: {error}"));
    }
    let key = format!("{KIND}:{experiment}");
    tracker
        .ensure(
            &key,
            &NewUnit {
                title: &format!("Run {experiment} for #{}: {}", issue.number, issue.title),
                body: &issue.body,
                kind: KIND,
                payload: Some(&json!(Asked {
                    experiment,
                    issue: Some(at),
                })),
                ..NewUnit::default()
            },
            now,
        )
        .map(|_| ())
        .map_err(|error| format!("cannot file {key}: {error}"))
}

fn was_withdrawn(tracker: &Tracker<'_>, unit: &Unit) -> Result<bool, String> {
    if unit.state != UnitState::Parked {
        return Ok(false);
    }
    let (_, transitions) = tracker
        .show(unit.id)
        .map_err(|error| format!("cannot read unit {}: {error}", unit.id))?;
    Ok(parked_as_withdrawn(&transitions))
}

fn parked_as_withdrawn(transitions: &[Transition]) -> bool {
    transitions
        .iter()
        .rfind(|moved| !machines::unit::leaves_the_unit_where_it_is(moved.event))
        .is_some_and(|last| last.event == UnitEvent::Park && last.note.contains(WITHDRAWN))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(labels: &[&str], body: &str) -> Issue {
        let labels: Vec<_> = labels.iter().map(|name| json!({ "name": name })).collect();
        serde_json::from_value(json!({
            "number": 7, "title": "Try it", "state": "OPEN", "body": body, "labels": labels,
        }))
        .unwrap()
    }

    #[test]
    fn an_issue_names_its_experiment_on_one_line_of_its_body() {
        let asked = |body| asks_for(&issue(&[LABEL], body)).map(|id| id.to_string());
        for body in [
            "Experiment: E-001",
            "Why it matters.\r\n\r\nExperiment:  E-001 \r\nMore.",
        ] {
            assert_eq!(asked(body), Ok("E-001".into()), "{body:?}");
        }
        for (body, says) in [
            (
                "Run E-001, please",
                "add a line such as `Experiment: E-001`",
            ),
            ("Experiment: E-1", "such as E-001"),
            ("Experiment: E-001\nExperiment: E-002", "keep one"),
        ] {
            let why = asked(body).unwrap_err();
            assert!(why.contains(says), "{body:?}: {why}");
        }
    }

    #[test]
    fn approval_ends_with_the_label_the_issue_or_the_name_it_was_given_for() {
        let at = IssueRef {
            repo: "o/r".into(),
            number: 7,
        };
        let gone = |issue: &Issue| withdrawn_by(issue, &at, Id::FIRST);
        let stands = issue(&[LABEL], "Experiment: E-001");
        assert_eq!(gone(&stands), None);
        let closed = Issue {
            state: "CLOSED".into(),
            ..stands
        };
        for (changed, says) in [
            (closed, "github:o/r#7: it was closed"),
            (
                issue(&[], "Experiment: E-001"),
                "lost the label wf-experiment",
            ),
            (
                issue(&[LABEL, READY], "Experiment: E-001"),
                "Remove wf-ready to have the experiment run",
            ),
            (
                issue(&[LABEL], "Experiment: E-002"),
                "names E-002 now, not E-001",
            ),
            (issue(&[LABEL], ""), "names no experiment"),
        ] {
            let why = gone(&changed).unwrap_or_default();
            assert!(why.starts_with(WITHDRAWN) && why.contains(says), "{why}");
        }
    }
}
