use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use store::Store;
use tracker::{Above, Tracker, UnitId};

use super::{AskedLine, Fault, FolderLine, LaneLine, SessionLine, Status, StuckLine, WaitingLine};
use crate::html_page::{Html, replace_whole};
use crate::output::Render;

pub const LANDED_ON_THE_PAGE: SignedDuration = SignedDuration::from_hours(24);
const COMMIT_SHOWN: usize = 12;
const HEAD: &str = concat!(
    "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n",
    "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\n",
    "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n",
    "<meta name=\"color-scheme\" content=\"light dark\">\n<style>\n",
    include_str!("page.css"),
    "</style>\n<title>"
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shows {
    Everything,
    TitlesOnly,
}

fn capitalized(words: &str) -> String {
    let mut letters = words.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

pub struct Page<'a> {
    factory: &'a str,
    status: &'a Status,
    titles: BTreeMap<UnitId, String>,
    shows: Shows,
    zone: TimeZone,
}

impl<'a> Page<'a> {
    pub fn of(
        factory: &'a str,
        status: &'a Status,
        store: &mut Store,
        shows: Shows,
        zone: TimeZone,
    ) -> anyhow::Result<Page<'a>> {
        let titles = Tracker::new(store)
            .list(None)?
            .into_iter()
            .map(|unit| (unit.id, unit.title))
            .collect();
        Ok(Page {
            factory,
            status,
            titles,
            shows,
            zone,
        })
    }

    pub fn html(&self) -> String {
        let mut html = Html::default();
        html.markup(HEAD)
            .text(self.factory)
            .markup(": factory status</title>\n</head>\n<body>\n<main>\n<header><h1>")
            .text(self.factory)
            .markup("</h1>");
        self.made(&mut html);
        html.markup("</header>\n");
        self.waits(&mut html);
        self.lanes(&mut html);
        self.landed(&mut html);
        self.stuck(&mut html);
        self.queue(&mut html);
        html.markup("</main>\n</body>\n</html>\n");
        html.0
    }

    fn now(&self) -> Timestamp {
        self.status.evidence.now
    }

    fn at(&self, at: Timestamp) -> String {
        let shown = at.to_zoned_datetime(self.zone.clone());
        let format = if shown.date() == self.now().to_zoned_datetime(self.zone.clone()).date() {
            "%H:%M"
        } else {
            "%Y-%m-%d %H:%M"
        };
        shown.strftime(format).to_string()
    }

    fn since(&self, at: Timestamp) -> String {
        format!(
            "since {} ({})",
            self.at(at),
            lasted(self.now().duration_since(at))
        )
    }

    fn said(&self, html: &mut Html, said: &str) {
        if self.shows == Shows::Everything && !said.is_empty() {
            html.markup("<p class=\"said\">").text(said).markup("</p>");
        }
    }

    fn title_of(&self, unit: UnitId) -> &str {
        self.titles.get(&unit).map_or("", String::as_str)
    }

    fn made(&self, html: &mut Html) {
        html.quiet(&format!(
            "Made {}",
            self.now()
                .to_zoned_datetime(self.zone.clone())
                .strftime("%Y-%m-%d %H:%M %:z")
        ));
        let counts: Vec<String> = self
            .status
            .counts
            .iter()
            .filter(|(_, count)| **count > 0)
            .map(|(state, count)| format!("{count} {state}"))
            .collect();
        if !counts.is_empty() {
            html.quiet(&format!("Units: {}", counts.join(", ")));
        }
    }

    fn waits(&self, html: &mut Html) {
        let owner = &self.status.needs_the_owner;
        let faults: Vec<&Fault> = self
            .status
            .faults
            .iter()
            .filter(|fault| fault.waits_on_the_owner())
            .collect();
        let moved_by_the_owner: Vec<&WaitingLine> = self
            .status
            .waits
            .waiting
            .iter()
            .filter(|line| line.waits_on_you() && !self.shown_with_what_it_waits_on(line))
            .collect();
        html.markup("<section id=\"waits\"><h2>Waits for you</h2>\n");
        if faults.is_empty()
            && owner.no_lander.is_empty()
            && owner.questions.is_empty()
            && owner.planned_commands.is_empty()
            && moved_by_the_owner.is_empty()
            && owner.stuck.is_empty()
        {
            html.markup("<p>Nothing waits for you.</p>");
        }
        self.faults(html, &faults);
        self.no_lander(html);
        self.planned_gone_wrong(html);
        for asked in &owner.questions {
            self.question(html, asked);
        }
        if !moved_by_the_owner.is_empty() {
            html.markup("<ul class=\"items\">\n");
            for line in moved_by_the_owner {
                self.waiting(html, line, &line.yours);
            }
            html.markup("</ul>");
        }
        match owner.stuck.len() {
            0 => {}
            count => {
                html.markup("<p><a href=\"#stuck\">")
                    .text(&counted(count, "unit is stuck", "units are stuck"))
                    .markup("</a></p>");
            }
        }
        html.markup("</section>\n");
        let by_person = self.status.waits.by_person();
        if !by_person.is_empty() {
            html.markup("<section id=\"others\"><h2>Waits for others</h2>\n");
            for (name, waits) in by_person {
                if self.shows == Shows::Everything {
                    html.markup("<h3>").text(name).markup("</h3>");
                }
                for question in waits.questions {
                    self.question(html, question);
                }
                if !waits.units.is_empty() {
                    html.markup("<ul class=\"items\">\n");
                    for (line, details) in waits.units {
                        self.waiting(html, line, details);
                    }
                    html.markup("</ul>");
                }
            }
            html.markup("</section>\n");
        }
    }

    fn shown_with_what_it_waits_on(&self, line: &WaitingLine) -> bool {
        let owner = &self.status.needs_the_owner;
        line.on.len() == 1
            && owner
                .questions
                .iter()
                .map(|asked| &asked.above)
                .chain(owner.stuck.iter().map(|stuck| &stuck.above))
                .any(|above| holds(above, line.unit))
    }

    fn faults(&self, html: &mut Html, faults: &[&Fault]) {
        if faults.is_empty() {
            return;
        }
        html.markup("<ul class=\"items\">\n");
        for fault in faults {
            html.markup("<li><span class=\"title\">")
                .text(&fault.key)
                .markup("</span>")
                .quiet(&self.since(fault.since));
            self.said(html, &fault.reason);
            html.markup("</li>\n");
        }
        html.markup("</ul>\n");
    }

    fn no_lander(&self, html: &mut Html) {
        let lines = &self.status.needs_the_owner.no_lander;
        if lines.is_empty() {
            return;
        }
        html.markup("<ul class=\"items\">\n");
        for line in lines {
            html.markup("<li><span class=\"title\">")
                .text(&format!("{}, and no lander runs", line.waiting()))
                .markup("</span>")
                .quiet(&self.since(line.since));
            self.said(html, &line.what_to_do());
            html.markup("</li>\n");
        }
        html.markup("</ul>\n");
    }

    fn planned_gone_wrong(&self, html: &mut Html) {
        let commands = &self.status.needs_the_owner.planned_commands;
        if commands.is_empty() {
            return;
        }
        html.markup("<ul class=\"items\">\n");
        for wrong in commands {
            html.markup("<li><span class=\"title\">")
                .text(&format!(
                    "Planned command {} {}",
                    wrong.command.id, wrong.command.state
                ))
                .markup("</span>")
                .quiet(&format!("Planned for {}", self.at(wrong.command.at)));
            self.said(html, &wrong.says());
            self.said(html, &wrong.last_lines.join("\n"));
            html.markup("</li>\n");
        }
        html.markup("</ul>\n");
    }

    fn question(&self, html: &mut Html, asked: &AskedLine) {
        let question = &asked.full;
        let by = question
            .asked_by
            .map(|by| format!(", asked by unit {}", by.unit))
            .unwrap_or_default();
        html.markup("<article><h3>")
            .text(&asked.title)
            .markup("</h3>")
            .quiet(&format!(
                "{}{by}, open {}{}",
                asked.question,
                self.since(asked.asked_at),
                asked.takes_default_in_words()
            ));
        if let Some(why) = asked.kept_local {
            html.quiet(&format!("kept local because it {why}"));
        }
        if let (Some(login), Some(posted)) = (&asked.asked_of, asked.posted_at) {
            self.said(
                html,
                &format!("Awaiting an answer from {login} {}", self.since(posted)),
            );
        }
        self.said(html, &question.detail);
        match self.shows {
            Shows::Everything if !question.options.is_empty() => {
                html.markup("<ul class=\"options\">\n");
                for option in &question.options {
                    html.markup("<li><span class=\"title\">")
                        .text(&option.label)
                        .markup("</span> <span class=\"quiet\">")
                        .text(&option.key);
                    if question.default.as_ref() == Some(&option.key) {
                        html.markup(", what the asker would pick");
                    }
                    html.markup("</span>");
                    self.said(html, &option.changes);
                    html.markup("</li>\n");
                }
                html.markup("</ul>\n");
            }
            _ => {}
        }
        self.above(html, asked.waiting, &asked.above);
        html.markup("</article>\n");
    }

    fn above(&self, html: &mut Html, waiting: u32, above: &[Above]) {
        if waiting > 0 {
            html.quiet(&format!("{} on it:", super::units(waiting)));
            above_list(html, above);
        }
    }

    fn unit(&self, html: &mut Html, unit: UnitId, title: &str) {
        html.markup("<span class=\"title\">")
            .text(title)
            .markup("</span> <span class=\"quiet\">unit ")
            .text(&unit.to_string())
            .markup("</span>");
    }

    fn waiting(&self, html: &mut Html, line: &WaitingLine, details: &super::WaitDetails) {
        html.markup("<li>");
        self.unit(html, line.unit, &line.title);
        if let Some(kept) = line.kept_after_its_wait() {
            html.quiet("Done waiting: no lane resumes it, and its session takes it again");
            self.said(html, &kept);
        } else if line.ready {
            html.quiet("Done waiting: a lane resumes it next");
        } else {
            html.quiet(&format!("Waits {}", self.since(details.since)));
            self.said(html, &details.on.join("\n"));
        }
        html.markup("</li>\n");
    }

    fn lanes(&self, html: &mut Html) {
        let status = self.status;
        html.markup("<section id=\"lanes\"><h2>Lanes</h2>\n");
        match &status.run {
            Some(run) => html.quiet(&format!(
                "Run {}, open {}{}",
                run.id,
                self.since(run.started_at),
                run.until
                    .map(|until| format!(", stops at {}", self.at(until)))
                    .unwrap_or_default()
            )),
            None => html.quiet("No run is open"),
        };
        if status.run.as_ref().is_some_and(|run| run.mine) {
            html.quiet(&format!("With --mine, {}", crate::up::MINE));
            if let Some(line) = crate::up::outside_mine_line(&status.outside_mine) {
                html.quiet(&line);
            }
        }
        for command in &status.planned_commands {
            html.quiet(&match self.shows {
                Shows::Everything => format!(
                    "Planned command {}",
                    super::planned::stands(command, self.now())
                ),
                Shows::TitlesOnly => {
                    format!("Planned command {} at {}", command.id, self.at(command.at))
                }
            });
        }
        if let Some(held) = &status.held_by_hand {
            let ends = held
                .until
                .map_or_else(|| String::from("go-on"), |until| self.at(until));
            html.quiet(&format!(
                "{} holds new claims until {ends}",
                tracker::actor_in_words(&held.by)
            ));
            self.said(html, super::why_held(held));
        }
        if let Some(moving) = status.run.as_ref().and_then(|run| run.moving.as_ref()) {
            html.quiet(&format!(
                "Lanes and landers hold still for a move to wf build {}, since {}",
                moving.to,
                self.at(moving.since)
            ));
        }
        if let Some(held) = &status.claims_held {
            html.quiet(&format!(
                "Lanes take nothing new until {} at the latest",
                self.at(held.until)
            ));
            self.said(html, &held.why);
        }
        if let Some(outside) = &status.outside_hours {
            html.quiet(&format!(
                "Outside the hours {}, lanes take nothing new until {}",
                outside.hours,
                self.at(outside.until)
            ));
        }
        if let Some(finishing) = &status.finishing {
            let latest = status
                .run
                .as_ref()
                .and_then(tracker::Run::finish_is_cut_off_at)
                .map(|at| format!(", or stops at {}", self.at(at)));
            html.quiet(&format!(
                "The run ends once nothing is in flight any more{}, and lanes take nothing new",
                latest.unwrap_or_default()
            ));
            for unit in &finishing.waits_for {
                html.quiet(&format!("It waits for unit {}, {}", unit.unit, unit.title));
            }
            for unit in &finishing.left_waiting {
                html.quiet(&format!(
                    "It does not wait for unit {}, {}",
                    unit.unit, unit.title
                ));
            }
        }
        for line in &status.waits.usage {
            let paused = &status.waits.paused;
            if let Some(says) = line.paused_with_no_lane_waiting(paused, |at| self.at(at)) {
                html.quiet(&says);
                self.said(html, line.why_unnamed());
                if let Some(next) = line.next_try {
                    html.quiet(&crate::usage::next_try(&self.at(next)));
                }
            }
        }
        html.markup("<ul class=\"items\">\n");
        for line in status.members() {
            let goal = status
                .goal_lanes
                .iter()
                .find(|goal| goal.line.lane == line.lane)
                .map(|goal| &goal.goal);
            self.lane(html, line, goal);
        }
        for line in &status.owner_sessions {
            html.markup("<li><h3>Session someone opened: ")
                .text(&line.session)
                .markup("</h3>");
            self.unit(html, UnitId(line.unit), &line.title);
            self.step(html, line.attempt, line.step.as_deref(), line.since);
            html.markup("</li>\n");
        }
        for session in status.sessions_of_no_member() {
            html.markup("<li><h3>A session no lane shown holds</h3>");
            let unit = UnitId(session.unit);
            self.unit(html, unit, self.title_of(unit));
            self.step(html, session.attempt, Some(&session.step), None);
            self.session(html, session);
            html.markup("</li>\n");
        }
        html.markup("</ul>\n");
        let faults: Vec<&Fault> = status
            .faults
            .iter()
            .filter(|fault| !fault.waits_on_the_owner())
            .collect();
        if !faults.is_empty() || !status.broken_branch.is_empty() {
            html.markup("<details open><summary>Faults</summary>\n");
            for broken in &status.broken_branch {
                html.markup("<p><span class=\"down\">The branch is broken</span> at ")
                    .text(&short(&broken.commit))
                    .markup("</p>")
                    .quiet(&format!(
                        "{}: {}",
                        self.since(broken.since),
                        broken.failing.join(", ")
                    ));
            }
            self.faults(html, &faults);
            html.markup("</details>\n");
        }
        let elsewhere: Vec<&WaitingLine> = status
            .waits
            .waiting
            .iter()
            .filter(|line| !line.waits_on_you() && line.others.is_empty())
            .collect();
        group(html, "Begun, and waiting", &elsewhere, |html, line| {
            self.waiting(html, line, &line.yours);
        });
        html.markup("</section>\n");
    }

    fn lane(&self, html: &mut Html, line: &LaneLine, goal: Option<&tracker::GoalLane>) {
        html.markup("<li><h3>");
        if let Some(goal) = goal {
            html.text(&goal.name).markup(", ");
        }
        html.text(&line.lane).markup(" ");
        html.markup(if line.running {
            "<span class=\"quiet\">running</span></h3>"
        } else {
            "<span class=\"down\">down</span></h3>"
        });
        if let Some(goal) = goal {
            self.said(html, &goal.goal.text);
            html.quiet(&crate::up::readings(goal));
        }
        if let Some(unit) = line.unit.map(UnitId) {
            self.unit(html, unit, self.title_of(unit));
            self.step(
                html,
                line.attempt.unwrap_or_default(),
                line.step.as_deref(),
                line.since,
            );
            if let Some(job) = &line.step_job {
                html.quiet(&capitalized(&job.in_words()));
            }
            for session in self.status.sessions_of(line) {
                self.session(html, session);
            }
        } else if line.running {
            html.quiet("Holds no unit");
        }
        if let Some(at) = line.next_try {
            html.quiet(&format!("Next try at {}", self.at(at)));
        }
        for why in [&line.left_down, &line.idle].into_iter().flatten() {
            self.said(html, why);
        }
        let waits = &self.status.waits;
        for wait in waits.room.iter().filter(|wait| wait.lane == line.lane) {
            html.quiet(&format!("Waits for room {}", self.since(wait.since)));
            self.said(html, &wait.why);
        }
        for wait in waits.builds.iter().filter(|wait| wait.lane == line.lane) {
            html.quiet(&format!("Waits for a build {}", self.since(wait.since)));
            self.said(html, &wait.why);
        }
        let waits_in_unit =
            |wait: &&FolderLine| line.unit.is_some() && wait.unit.map(|unit| unit.0) == line.unit;
        for wait in waits.folders.iter().filter(waits_in_unit) {
            html.quiet(&format!(
                "A job waits for a build folder {}",
                self.since(wait.wait.since)
            ));
            self.said(html, &wait.why());
        }
        for pause in waits.paused.iter().filter(|pause| pause.lane == line.lane) {
            html.quiet(&format!("Paused until {}", self.at(pause.until)));
            self.said(html, &pause.why);
            let on = waits.usage.iter().find(|on| on.provider == pause.provider);
            if let Some(next) = on.and_then(|on| on.next_try) {
                html.quiet(&crate::usage::next_try(&self.at(next)));
            }
        }
        html.markup("</li>\n");
    }

    fn session(&self, html: &mut Html, session: &SessionLine) {
        html.quiet(&session.without_its_input(self.now()));
        for line in session.runs_at_lines("") {
            html.quiet(&line);
        }
        if let Some(input) = session.last_call.as_ref().and_then(|call| call.input()) {
            self.said(html, input);
        }
    }

    fn step(&self, html: &mut Html, attempt: u32, step: Option<&str>, since: Option<Timestamp>) {
        let mut says = format!("Attempt {attempt}");
        if let Some(step) = step {
            says.push_str(&format!(", {step}"));
        }
        if let Some(since) = since {
            says.push_str(&format!(" {}", self.since(since)));
        }
        html.quiet(&says);
    }

    fn landed(&self, html: &mut Html) {
        html.markup("<section id=\"landed\"><h2>");
        let Some(landed) = &self.status.landed else {
            html.markup("Landed</h2><p>Nothing yet.</p></section>\n");
            return;
        };
        if self.now().duration_since(landed.since) == LANDED_ON_THE_PAGE {
            html.markup("Landed in the last day");
        } else {
            html.markup("Landed since ").text(&self.at(landed.since));
        }
        html.markup(": ")
            .text(&landed.units.len().to_string())
            .markup("</h2>\n<ul class=\"items\">\n");
        for super::LandedLine { landed: unit, .. } in landed.units.iter().rev() {
            html.markup("<li>");
            self.unit(html, unit.unit, &unit.title);
            html.quiet(&match &unit.commit {
                Some(commit) => format!("{} as {}", self.at(unit.at), short(commit)),
                None => self.at(unit.at),
            });
            html.markup("</li>\n");
        }
        html.markup("</ul></section>\n");
    }

    fn stuck(&self, html: &mut Html) {
        let stuck = &self.status.needs_the_owner.stuck;
        html.markup("<section id=\"stuck\"><h2>Stuck</h2>\n");
        if stuck.is_empty() {
            html.markup("<p>Nothing is stuck.</p>");
        }
        if self.shows == Shows::Everything {
            for (cause, lines) in super::shared_causes(stuck) {
                html.quiet(&format!("{} units stuck for cause {cause}", lines.len()));
            }
        }
        html.markup("<ul class=\"items\">\n");
        for line in stuck {
            self.stuck_unit(html, line);
        }
        html.markup("</ul></section>\n");
    }

    fn stuck_unit(&self, html: &mut Html, line: &StuckLine) {
        html.markup("<li>");
        self.unit(html, line.unit, &line.title);
        html.quiet(&format!("Stuck {}", self.since(line.since)));
        self.said(html, &line.why);
        if self.shows == Shows::Everything {
            if let Some(cause) = line.cause_in_words() {
                html.quiet(&capitalized(&cause));
            }
            if let Some(check) = &line.failed_check {
                html.quiet(&capitalized(&check.to_string()));
            }
            group(html, "Tried", &line.tried, |html, tried| {
                html.markup("<li>").quiet(&format!(
                    "{} by {} at {}",
                    tried.event,
                    tracker::actor_in_words(&tried.actor),
                    self.at(tried.at)
                ));
                self.said(html, &tried.note);
                html.markup("</li>\n");
            });
        }
        self.above(html, line.waiting, &line.above);
        html.markup("</li>\n");
    }

    fn queue(&self, html: &mut Html) {
        let queue = &self.status.queue;
        html.markup("<section id=\"queue\"><h2>Queue</h2>\n");
        for notice in &queue.work_continues {
            self.said(html, notice);
        }
        if let Some(line) = queue.others_line() {
            html.quiet(&line);
        }
        if queue.approved_by_others.is_empty()
            && queue.takeable.is_empty()
            && queue.new.is_empty()
            && queue.waiting.is_empty()
            && queue.held_back.is_empty()
            && queue.held_elsewhere.is_empty()
            && queue.under_their_level.is_empty()
            && queue.to_land_under_their_level.is_empty()
            && queue.stale.is_empty()
            && queue.kept_for_sessions.is_empty()
            && queue.exempt.is_empty()
        {
            html.markup("<p>Nothing is queued.</p>");
        }
        group(html, "Ready to take", &queue.takeable, |html, line| {
            html.markup("<li>");
            self.unit(html, line.unit, &line.title);
            html.markup("</li>\n");
        });
        group(
            html,
            "Ready on GitHub, with no unit yet",
            &queue.new,
            |html, line| self.issue(html, &line.key, &line.title, ""),
        );
        group(
            html,
            "Needs something first",
            &queue.waiting,
            |html, unit| {
                html.markup("<li>");
                self.unit(html, *unit, self.title_of(*unit));
                if let Some(needs) = self
                    .status
                    .waits
                    .needs
                    .iter()
                    .find(|line| line.unit == *unit)
                {
                    self.said(html, &format!("Needs {}", needs.on.join(", ")));
                }
                html.markup("</li>\n");
            },
        );
        group(
            html,
            "Held back on GitHub, with no unit yet",
            &queue.held_back,
            |html, line| self.issue(html, &line.key, &line.title, &line.why),
        );
        group(
            html,
            "Passed over for its pause level",
            &queue.under_their_level,
            |html, line| self.under_its_level(html, line),
        );
        group(
            html,
            "Waits to land, passed over for its pause level",
            &queue.to_land_under_their_level,
            |html, line| self.under_its_level(html, line),
        );
        group(
            html,
            "Held elsewhere",
            &queue.held_elsewhere,
            |html, line| {
                let why = match line.pull_request {
                    Some(number) => format!("Pull request #{number} closes it"),
                    None => line.why.clone().unwrap_or_default(),
                };
                self.issue(html, &line.key, &line.title, &why);
            },
        );
        group(
            html,
            "Kept for the session that asked for it",
            &queue.kept_for_sessions,
            |html, line| {
                html.markup("<li>");
                self.unit(html, line.unit, &line.title);
                self.said(html, &line.why());
                html.markup("</li>\n");
            },
        );
        group(
            html,
            "Closed or no longer labelled on GitHub, so no lane takes it",
            &queue.stale,
            |html, line| {
                let kept = line.why_kept().unwrap_or_default();
                self.issue(html, &line.key, &line.title, &kept);
            },
        );
        group(
            html,
            "Exempt from the factory's hold",
            &queue.exempt,
            |html, line| {
                let title = line.exemption.title.as_deref().unwrap_or_default();
                self.issue(html, &line.exemption.key, title, &line.said());
            },
        );
        if !queue.unknown.is_empty() {
            html.quiet("This list may be wrong: not all it is made from could be read");
            self.said(html, &queue.unknown.join("\n"));
        }
        html.markup("</section>\n");
    }

    fn under_its_level(&self, html: &mut Html, line: &super::queue::UnderLevelLine) {
        match (line.unit, &line.key) {
            (Some(unit), _) => {
                html.markup("<li>");
                self.unit(html, unit, &line.title);
                self.said(html, &line.why);
                html.markup("</li>\n");
            }
            (None, key) => {
                let key = key.as_deref().unwrap_or_default();
                self.issue(html, key, &line.title, &line.why);
            }
        }
    }

    fn issue(&self, html: &mut Html, key: &str, title: &str, why: &str) {
        html.markup("<li><span class=\"title\">")
            .text(title)
            .markup("</span> <span class=\"quiet\">")
            .text(key)
            .markup("</span>");
        self.said(html, why);
        html.markup("</li>\n");
    }
}

fn group<T>(html: &mut Html, name: &'static str, items: &[T], show: impl Fn(&mut Html, &T)) {
    if items.is_empty() {
        return;
    }
    html.markup("<details open><summary>")
        .markup(name)
        .markup(": ")
        .text(&items.len().to_string())
        .markup("</summary>\n<ul class=\"items\">\n");
    for item in items {
        show(html, item);
    }
    html.markup("</ul></details>\n");
}

fn above_list(html: &mut Html, above: &[Above]) {
    if above.is_empty() {
        return;
    }
    html.markup("<ul class=\"above\">\n");
    for one in above {
        html.markup("<li>")
            .text(&one.title)
            .markup(" <span class=\"quiet\">unit ")
            .text(&format!("{} {}", one.unit, one.by))
            .markup("</span>");
        above_list(html, &one.above);
        html.markup("</li>\n");
    }
    html.markup("</ul>\n");
}

fn holds(above: &[Above], unit: UnitId) -> bool {
    above
        .iter()
        .any(|one| one.unit == unit || holds(&one.above, unit))
}

fn counted(count: usize, one: &str, many: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        count => format!("{count} {many}"),
    }
}

fn short(commit: &str) -> String {
    commit.chars().take(COMMIT_SHOWN).collect()
}

pub(super) fn lasted(time: SignedDuration) -> String {
    let minutes = time.as_mins().max(0);
    match (minutes / (24 * 60), minutes / 60 % 24, minutes % 60) {
        (0, 0, 0) => String::from("under a minute"),
        (0, 0, minutes) => format!("{minutes} min"),
        (0, hours, minutes) => format!("{hours} h {minutes} min"),
        (days, hours, _) => format!("{days} d {hours} h"),
    }
}

#[derive(Debug, Serialize)]
pub struct PageWritten {
    pub page: PathBuf,
    pub made_at: Timestamp,
}

impl Render for PageWritten {
    fn human(&self) -> String {
        format!("wrote the status page to {}\n", self.page.display())
    }
}

pub fn write(page: &Page<'_>, to: &Path) -> anyhow::Result<PageWritten> {
    let cannot = || format!("cannot write the status page to {}", to.display());
    let path = replace_whole(to, &page.html()).with_context(cannot)?;
    tracing::info!(name: "status.page_written", page = %path.display(), "status.page_written");
    Ok(PageWritten {
        page: path,
        made_at: page.now(),
    })
}
