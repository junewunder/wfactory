use std::path::PathBuf;

use super::checkout::{ago, some_of};
use super::{Says, Start, StartLine};
use crate::last_look::{LeftHere, left_here};

pub const LEFT: StartLine = StartLine {
    name: "left",
    rank: 75,
    says: left,
};

fn left(start: &Start) -> anyhow::Result<Says> {
    let Some(asked_by) = &start.asked_by else {
        return Ok(Says::Nothing);
    };
    Ok(match left_here(asked_by, &start.folder, start.now)? {
        Some(left) => Says::OnItsOwnLine(in_words(&left, start)),
        None => Says::Nothing,
    })
}

fn in_words(left: &LeftHere, start: &Start) -> String {
    let stopped = ago(start.now, left.at);
    let mut says = vec![if left.is_still_open {
        format!("A session still open here last stopped {stopped}.")
    } else {
        format!("The last session to leave something here stopped {stopped}.")
    }];
    says.extend(files(
        &left.as_it_left_them,
        "is as it left it",
        "are as it left them",
    ));
    says.extend(files(
        &left.changed_since,
        "it left was changed since",
        "it left were changed since",
    ));
    says.extend(files(
        &left.perhaps_older,
        "may be older than it",
        "may be older than it",
    ));
    says.extend(files(
        &left.perhaps_older_and_changed_since,
        "may be older than it and was changed since",
        "may be older than it and were changed since",
    ));
    match left.commits_on_no_remote {
        0 => {}
        1 => says.push(String::from(
            "1 commit made during it is on no remote branch.",
        )),
        more => says.push(format!(
            "{more} commits made during it are on no remote branch."
        )),
    }
    let jobs: Vec<String> = left
        .running_jobs
        .iter()
        .map(|job| job.0.to_string())
        .collect();
    match jobs.as_slice() {
        [] => {}
        [job] => says.push(format!("Its job {job} still runs.")),
        jobs => says.push(format!("Its jobs {} still run.", some_of(jobs))),
    }
    says.join(" ")
}

fn files(places: &[PathBuf], one: &str, several: &str) -> Option<String> {
    let names: Vec<String> = places
        .iter()
        .map(|place| place.to_string_lossy().into_owned())
        .collect();
    let what = match names.len() {
        0 => return None,
        1 => format!("1 uncommitted file {one}"),
        many => format!("{many} uncommitted files {several}"),
    };
    Some(format!("{what}: {}.", some_of(&names)))
}
