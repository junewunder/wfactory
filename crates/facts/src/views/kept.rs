use std::process::ExitCode;

use clap::{ArgMatches, Command};
use jiff::Timestamp;
use lane::Forgotten;
use serde::Serialize;
use wf::{Hand, json};

use super::{size_in_words, where_the_apps_keep_theirs};
use crate::kept::{FromPlace, Held, Keeping, Place, places};
use crate::view::View;

pub const fn view<K: Keeping>() -> View {
    View {
        declare: command,
        run: run::<K>,
    }
}

fn command() -> Command {
    Command::new("kept")
        .about("List each place that holds something of a person's or a lane's sessions, and how much")
        .after_help("Only places the factory names in facts::Keeping are listed and forgotten: one that registers together or guides adds together::CHANGED_FILES, and one that registers recaps adds recaps::RECAPS and recaps::WORDS.\n\nNothing is read into a prompt or sent anywhere. Counts and ids stay after facts forget: when a session ran, for which unit, how many calls it made and what it cost. So does the state database, which holds a unit's own records: its text, what a lane asked of its sessions, the reports they handed in and what they asked the operator. The next attempt of the unit is told from those. Why the factory's sender refused a message about such a question goes, since a sender may repeat the message there. It also holds the command of every job, which tells how much memory the next run of that command needs. A unit's commits stay too. What a job printed goes once the job has ended. Of what was typed, the log keeps what it cannot tie to a session: the title each unit was added with, the reason given for a command on a run, such as a grant, a hold or moving back a build, a command planned for later outside any session, and the error of a wf command that was refused. The reason of the last hold also stays in claim-hold/by-hand.json. A backup keeps what it copied, also of a session forgotten later.")
}

#[derive(Serialize)]
struct Line {
    #[serde(flatten)]
    counted: FromPlace,
    path: String,
    holds: &'static str,
    typed_by_a_person: bool,
    since: Option<Timestamp>,
}

impl Line {
    const COLUMNS: [&str; 6] = [
        "PLACE",
        "SESSIONS",
        "SINCE",
        "SIZE",
        "TYPED BY A PERSON",
        "HOLDS",
    ];

    fn of(place: &Place, held: &[Held], hand: &Hand<'_, ()>) -> Line {
        Line {
            counted: FromPlace::of(place, held),
            path: hand.state_dir().join(place.path).display().to_string(),
            holds: place.holds,
            typed_by_a_person: place.typed_by_a_person,
            since: held.iter().filter_map(|held| held.first).min(),
        }
    }

    fn row(&self) -> [String; 6] {
        let sessions = match self.counted.sessions_without_an_id {
            0 => self.counted.sessions.to_string(),
            more => format!("{} and {more} without an id", self.counted.sessions),
        };
        [
            self.counted.place.to_owned(),
            sessions,
            self.since
                .map_or_else(|| String::from("-"), |since| format!("{since:.0}")),
            size_in_words(self.counted.bytes),
            String::from(if self.typed_by_a_person { "yes" } else { "no" }),
            format!("{}, in {}", self.holds, self.path),
        ]
    }
}

fn run<K: Keeping>(_: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let kept = places::<K>()
        .map(|place| Ok(Line::of(place, &(place.count)(hand.state_dir())?, hand)))
        .collect::<anyhow::Result<Vec<Line>>>()?;
    let forgotten = Forgotten::read(hand.state_dir())?.len();
    let by_itself = match K::FORGET_AFTER {
        Some(age) => {
            format!("What is kept of a session goes by itself once it has been silent for {age:#}")
        }
        None => String::from("Nothing goes by itself: facts forget removes it on request"),
    };
    let mut rows = vec![Line::COLUMNS.map(String::from)];
    rows.extend(kept.iter().map(Line::row));
    let words = format!(
        "{}\n{forgotten} sessions were forgotten on request\n{by_itself}\n{}",
        wf::table(&rows),
        where_the_apps_keep_theirs()
    );
    hand.show(
        &words,
        &json!({
            "places": kept,
            "forgotten_sessions": forgotten,
            "forget_after_seconds": K::FORGET_AFTER.map(|age| age.as_secs()),
        }),
    )?;
    Ok(ExitCode::SUCCESS)
}
