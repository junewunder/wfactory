use std::collections::{BTreeMap, BTreeSet};

use machines::unit::Event;
use tracker::Transition;

use super::local_times::LocalTimes;
use crate::commands::table;
use crate::report::cut;

pub(super) const ACTOR_SHOWN: usize = 52;

pub(super) fn history(transitions: &[Transition], mut times: LocalTimes) -> String {
    let actors = shown_actors(transitions);
    let mut rows = vec![[
        String::from("AT"),
        String::from("ATTEMPT"),
        String::from("ACTOR"),
        String::from("TRANSITION"),
        String::from("NOTE"),
    ]];
    rows.extend(
        transitions
            .chunk_by(renewed_again)
            .filter_map(|run| Some((run.first()?, run.last()?, run.len())))
            .map(|(first, last, count)| {
                let at = times.say_in_a_column(first.at);
                [
                    at,
                    first.attempt.to_string(),
                    actors[first.actor.as_str()].clone(),
                    format!("{} --{}--> {}", first.from, first.event, last.to),
                    if count == 1 {
                        note_of(first)
                    } else {
                        format!(
                            "{count} renewals, the last at {}",
                            times.clone().say(last.at)
                        )
                    },
                ]
            }),
    );
    let mut shown = vec![table(&rows)];
    shown.extend(
        transitions
            .iter()
            .filter_map(|moved| text_before_an_edit(moved, &mut times)),
    );
    shown.join("\n\n")
}

fn note_of(moved: &Transition) -> String {
    if let Some(people) = &moved.issue_people {
        return format!(
            "asked by {}, approved by {}",
            people.asked_by, people.approved_by
        );
    }
    let Some(attempts) = moved.attempts else {
        return moved.note.clone();
    };
    let given = format!("attempts given: {attempts}");
    if moved.note.is_empty() {
        given
    } else {
        format!("{given}. {}", moved.note)
    }
}

fn text_before_an_edit(edit: &Transition, times: &mut LocalTimes) -> Option<String> {
    let was = edit.was.as_ref()?;
    let title = was.title.iter().map(|title| format!("title: {title}"));
    let body = was.body.iter().map(|body| {
        if body.is_empty() {
            String::from("body: empty")
        } else {
            format!("body:\n{body}")
        }
    });
    let lines: Vec<String> = title.chain(body).collect();
    Some(format!(
        "before the edit at {}:\n{}",
        times.say(edit.at),
        lines.join("\n")
    ))
}

fn renewed_again(before: &Transition, after: &Transition) -> bool {
    let renewal =
        |transition: &Transition| transition.event == Event::Renew && transition.note.is_empty();
    renewal(before)
        && renewal(after)
        && before.attempt == after.attempt
        && before.actor == after.actor
}

fn shown_actors(transitions: &[Transition]) -> BTreeMap<&str, String> {
    let (whole, wide): (Vec<&str>, Vec<&str>) = transitions
        .iter()
        .map(|transition| transition.actor.as_str())
        .partition(|actor| actor.chars().count() <= ACTOR_SHOWN);
    let mut taken: BTreeSet<String> = whole.iter().copied().map(String::from).collect();
    let mut shown: BTreeMap<&str, String> = whole
        .into_iter()
        .map(|actor| (actor, actor.to_owned()))
        .collect();
    for actor in wide {
        if shown.contains_key(actor) {
            continue;
        }
        let mut clipped = cut(actor, ACTOR_SHOWN);
        let mut number = 2;
        while !taken.insert(clipped.clone()) {
            let mark = format!(" ({number})");
            clipped = cut(actor, ACTOR_SHOWN - mark.len()) + &mark;
            number += 1;
        }
        shown.insert(actor, clipped);
    }
    shown
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use jiff::tz::TimeZone;
    use machines::unit::{Event, State};
    use tracker::{Cause, Transition, UnitId};

    use super::{ACTOR_SHOWN, LocalTimes};

    fn history(transitions: &[Transition]) -> String {
        super::history(transitions, LocalTimes::new(TimeZone::UTC))
    }

    fn step(second: i64, (from, event, to): (State, Event, State), attempt: u32) -> Transition {
        Transition {
            issue_people: None,
            cause: Cause::default(),
            id: second,
            unit: UnitId(1),
            at: Timestamp::from_second(second).unwrap(),
            from,
            event,
            to,
            attempt,
            actor: String::from("lane-1"),
            note: String::new(),
            attempts: None,
            was: None,
        }
    }

    const CLAIM: (State, Event, State) = (State::Queued, Event::Claim, State::Claimed);
    const RENEW: (State, Event, State) = (State::Claimed, Event::Renew, State::Claimed);

    fn by(actor: &str, transition: Transition) -> Transition {
        Transition {
            actor: actor.to_owned(),
            ..transition
        }
    }

    fn rows(transitions: &[Transition]) -> Vec<String> {
        history(transitions)
            .lines()
            .skip(1)
            .map(|row| row.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect()
    }

    #[test]
    fn a_run_of_renewals_is_one_row_with_their_number_and_the_time_of_the_last() {
        let mut all = vec![step(0, CLAIM, 1)];
        all.extend((1..=5).map(|second| step(second, RENEW, 1)));
        all.push(step(6, (State::Claimed, Event::Finish, State::Done), 1));
        assert_eq!(
            rows(&all),
            [
                "1970-01-01 00:00:00 UTC 1 lane-1 queued --claim--> claimed",
                "00:00:01 1 lane-1 claimed --renew--> claimed 5 renewals, the last at 00:00:05",
                "00:00:06 1 lane-1 claimed --finish--> done",
            ]
        );
    }

    #[test]
    fn renewals_on_both_sides_of_another_transition_are_not_joined() {
        let shown = rows(&[
            step(0, CLAIM, 1),
            step(1, RENEW, 1),
            step(2, RENEW, 1),
            step(3, (State::Claimed, Event::Park, State::Parking), 1),
            step(4, (State::Parking, Event::Renew, State::Parking), 1),
            step(5, (State::Parking, Event::Renew, State::Parking), 1),
            step(6, (State::Parking, Event::Renew, State::Parking), 1),
        ]);
        assert_eq!(shown.len(), 4, "{shown:?}");
        assert!(shown[1].contains("claimed --renew--> claimed 2 renewals"));
        assert!(shown[3].contains("parking --renew--> parking 3 renewals"));
    }

    #[test]
    fn renewals_of_two_attempts_or_two_holders_are_not_joined() {
        let shown = rows(&[
            step(1, RENEW, 1),
            step(2, RENEW, 1),
            step(3, RENEW, 2),
            step(4, RENEW, 2),
            by("lane-2", step(5, RENEW, 2)),
        ]);
        assert_eq!(shown.len(), 3, "{shown:?}");
        assert!(shown[0].ends_with("2 renewals, the last at 00:00:02"));
        assert!(shown[1].ends_with("2 renewals, the last at 00:00:04"));
        assert!(shown[2].ends_with("2 lane-2 claimed --renew--> claimed"));
    }

    #[test]
    fn wide_actors_are_clipped_and_still_told_apart() {
        let same = "a".repeat(150);
        let first = format!("{same}-first");
        let second = format!("{same}-second");
        let fits = "b".repeat(ACTOR_SHOWN);
        let looks_clipped = format!("{}…", "a".repeat(ACTOR_SHOWN - 1));
        let text = history(&[
            by(&first, step(1, RENEW, 1)),
            by(&second, step(2, RENEW, 1)),
            by(&first, step(3, RENEW, 1)),
            by(&fits, step(4, RENEW, 1)),
            by(&looks_clipped, step(5, RENEW, 1)),
        ]);
        let actors: Vec<String> = text
            .lines()
            .skip(1)
            .map(|row| {
                let from = row.find("  1        ").unwrap() + "  1        ".len();
                let to = row.find("  claimed --renew").unwrap();
                row[from..to].trim_end().to_owned()
            })
            .collect();
        assert!(
            actors
                .iter()
                .all(|actor| actor.chars().count() <= ACTOR_SHOWN),
            "{actors:?}"
        );
        assert_eq!(actors[0], actors[2]);
        assert_ne!(actors[0], actors[1]);
        assert_eq!(actors[3], fits);
        assert_eq!(actors[4], looks_clipped);
        assert!(!actors[..4].contains(&looks_clipped), "{actors:?}");
    }
}
