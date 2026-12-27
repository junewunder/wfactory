use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

use crate::commands::DATABASE_FILE;
use crate::said_once::{in_words, said_once};

pub const LANE_IDLES_EVENT: &str = "lane.idles";
pub const LANDER_IDLES_EVENT: &str = "lander.idles";

const RUN_SPAN: &str = "run";
const LANDING_SPAN: &str = "landing";
const TITLE_SHOWN: usize = 60;
const START_OF_AN_ERROR_SHOWN: usize = 30;
const END_OF_AN_ERROR_SHOWN: usize = 60;

pub struct Steps<W> {
    state_dir: PathBuf,
    here: Option<PathBuf>,
    closing_line_is_seen: bool,
    write: W,
    told: Mutex<Told>,
}

#[derive(Default)]
struct Told {
    said: BTreeSet<String>,
    landed: Option<String>,
}

impl<W: Fn(&str)> Steps<W> {
    pub fn new(state_dir: &Path, closing_line_is_seen: bool, write: W) -> Steps<W> {
        Steps {
            state_dir: std::path::absolute(state_dir).unwrap_or_else(|_| state_dir.to_path_buf()),
            here: std::env::current_dir().ok(),
            closing_line_is_seen,
            write,
            told: Mutex::default(),
        }
    }

    fn told(&self) -> std::sync::MutexGuard<'_, Told> {
        self.told.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn say(&self, line: &str) {
        (self.write)(&line.replace(char::is_control, " "));
    }

    fn store(&self) -> Option<store::Store> {
        store::Store::open_to_read(&self.state_dir.join(DATABASE_FILE)).ok()
    }

    fn unit(&self, fields: &Fields) -> String {
        let id = fields.get("unit").unwrap_or_default();
        let title = id.parse().ok().and_then(|id| {
            let mut store = self.store()?;
            let (unit, _) = tracker::Tracker::new(&mut store)
                .show(tracker::UnitId(id))
                .ok()?;
            Some(unit.title)
        });
        match title {
            Some(title) => format!("unit {id} \"{}\"", shortened(&title)),
            None => format!("unit {id}"),
        }
    }

    fn how_long_the_session_took(&self, fields: &Fields) -> String {
        let by_its_job = || {
            let store = self.store()?;
            let job = jobs::load_job(store.sql().ok()?, jobs::JobId(fields.number("job")?)).ok()?;
            i64::try_from(job.ran()?.as_millis()).ok()
        };
        by_its_job()
            .or_else(|| fields.number("duration_ms"))
            .map(|ms| format!(", {}", lasted(ms)))
            .unwrap_or_default()
    }

    fn output_of(&self, job: i64) -> String {
        let path = jobs::output_in(&self.state_dir.join(lane::JOBS_DIR), jobs::JobId(job));
        let from_here = self
            .here
            .as_ref()
            .and_then(|here| path.strip_prefix(here).ok());
        from_here.unwrap_or(&path).display().to_string()
    }

    fn check(&self, fields: &Fields) -> Option<String> {
        let (check, verdict) = (fields.get("check")?, fields.get("verdict")?);
        let job = fields.number("job");
        let passed = verdict == "pass";
        if passed && job.is_none() {
            return None;
        }
        let took = job
            .and(fields.number("run_ms"))
            .map(|ms| format!(", {}", lasted(ms)))
            .unwrap_or_default();
        let output = job
            .filter(|_| !passed)
            .map(|job| format!(", output {}", self.output_of(job)))
            .unwrap_or_default();
        Some(format!(
            "  check {check}: {}{took}{output}",
            in_words(verdict)
        ))
    }

    fn landing_step(&self, fields: &Fields, in_the_lander: bool) -> Option<String> {
        if in_the_lander {
            return None;
        }
        if let Some(commit) = fields.get("commit") {
            self.told().landed = Some(commit.to_owned());
            return None;
        }
        let refusal = fields.get("refusal")?;
        Some(format!("  landing: refused, {}", in_words(refusal)))
    }

    fn end_of_the_run(&self, fields: &Fields) -> Option<String> {
        let landed = self.told().landed.take();
        let outcome = fields.get("outcome")?;
        let commit = landed.map(|commit| format!("landed {commit}"));
        if !self.closing_line_is_seen {
            let ended = match commit {
                Some(landed) => said_once(outcome, &landed),
                None => in_words(outcome),
            };
            return Some(format!("unit {}: {ended}", fields.get("unit")?));
        }
        commit
            .filter(|_| outcome != "landed")
            .map(|landed| format!("  {landed}"))
    }

    fn end_of_the_landing(&self, fields: &Fields) -> Option<String> {
        if self.closing_line_is_seen {
            return None;
        }
        let ended = said_once(fields.get("outcome")?, fields.get("note")?);
        Some(format!("unit {}: {ended}", fields.get("unit")?))
    }

    fn said_once_until_a_unit_starts(&self, line: String) -> Option<String> {
        self.told().said.insert(line.clone()).then_some(line)
    }

    fn line_of(&self, event: &str, fields: &Fields, in_the_lander: bool) -> Option<String> {
        match event {
            "session.ended" => Some(format!(
                "  session: {}{}",
                in_words(fields.get("said")?),
                self.how_long_the_session_took(fields)
            )),
            "review.ended" => Some(format!(
                "  review: {}{}",
                in_words(fields.get("reviewed")?),
                self.how_long_the_session_took(fields)
            )),
            "check.ended" => self.check(fields),
            "check.reused" => Some(format!(
                "  check {}: passed before on the same files",
                fields.get("check")?
            )),
            "land.ended" => self.landing_step(fields, in_the_lander),
            "run.ended" => self.end_of_the_run(fields),
            "landing.ended" => self.end_of_the_landing(fields),
            "take.queued_issue_passed_over" => self.said_once_until_a_unit_starts(format!(
                "passed over a queued issue: {}",
                error_in_short(fields.get("why").unwrap_or_default())
            )),
            "take.queued_issues_wait_out_github" => self.said_once_until_a_unit_starts(
                String::from("passed over queued issues: GitHub limits calls"),
            ),
            _ => {
                let why = why_it_idles(event, fields)?;
                self.said_once_until_a_unit_starts(format!("idle: {why}"))
            }
        }
    }
}

fn why_it_idles(event: &str, fields: &Fields) -> Option<String> {
    let because = |what: &str| match fields.get("why") {
        Some(why) => format!("{what}: {why}"),
        None => what.to_owned(),
    };
    let why = match event {
        LANE_IDLES_EVENT => "nothing to work now",
        LANDER_IDLES_EVENT => "nothing to land now",
        "lane.stops_claiming" => return Some(because("it takes nothing new")),
        "lane.claims_held" => return Some(because("lanes are kept from taking units")),
        "lane.paused_for_usage" => return Some(because("paused")),
        "lane.finishes_waits" => "the stop time passed, and it only finishes units that wait",
        "lane.queue_full" => "the landing queue is full",
        "lane.blocked" => "every queued unit waits for something",
        "lane.blocked_on_owner" => "what is left waits for a person to act: see status",
        "lane.left_running" => "a queued unit waits for a job its last attempt left running",
        "lane.approved_by_others" => "issues approved by others and not assigned to you",
        "lane.only_other_labels" => "no unit has labels this lane takes",
        "lane.take_failed" => {
            let error = error_in_short(fields.get("error").unwrap_or_default());
            return Some(format!("looking for work failed: {error}"));
        }
        "lane.waiting" => "nothing is queued, and other units wait",
        "lane.under_their_level" => {
            "every queued unit is passed over for its pause level: see status"
        }
        "lane.nothing_fits" => "no queued unit is expected to end before the stop time",
        "lane.every_listed_issue_held_elsewhere" => "every listed issue is held elsewhere",
        "lane.run_moves" | "lander.run_moves" => "the run moves to another build",
        "lane.waits_out_an_outage" => "GitHub gives no answer",
        "lane.take_waits_out_github" | "gh.waits_out_rate_limit" => "GitHub limits calls",
        "lane.room_wait_started" => "a job waits for room on this machine",
        "lane.build_wait_started" => "another lane makes the build this one needs",
        _ => return None,
    };
    Some(why.to_owned())
}

fn shortened(title: &str) -> String {
    if title.chars().count() <= TITLE_SHOWN {
        return title.to_owned();
    }
    let kept: String = title.chars().take(TITLE_SHOWN - 1).collect();
    format!("{}…", kept.trim_end())
}

fn error_in_short(error: &str) -> String {
    let line = error
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("no reason given");
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= START_OF_AN_ERROR_SHOWN + END_OF_AN_ERROR_SHOWN + 1 {
        return line.to_owned();
    }
    let start: String = chars[..START_OF_AN_ERROR_SHOWN].iter().collect();
    let end: String = chars[chars.len() - END_OF_AN_ERROR_SHOWN..]
        .iter()
        .collect();
    format!("{}…{}", start.trim_end(), end.trim_start())
}

fn lasted(ms: i64) -> String {
    let seconds = Duration::from_millis(ms.try_into().unwrap_or(0)).as_secs();
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, 0) => String::from("under 1s"),
        (0, 0, seconds) => format!("{seconds}s"),
        (0, minutes, seconds) => format!("{minutes}m {seconds}s"),
        (hours, minutes, _) => format!("{hours}h {minutes}m"),
    }
}

#[derive(Default)]
struct Fields(BTreeMap<&'static str, String>);

impl Fields {
    fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    fn number(&self, name: &str) -> Option<i64> {
        self.get(name)?.parse().ok()
    }
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name(), value.to_owned());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name(), format!("{value:?}"));
    }
}

impl<S, W> tracing_subscriber::Layer<S> for Steps<W>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    W: Fn(&str) + 'static,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, _: &Id, _: Context<'_, S>) {
        let does = match attrs.metadata().name() {
            RUN_SPAN => "started",
            LANDING_SPAN => "landing",
            _ => return,
        };
        let mut fields = Fields::default();
        attrs.record(&mut fields);
        *self.told() = Told::default();
        self.say(&format!("{}: {does}", self.unit(&fields)));
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        let in_the_lander = ctx
            .event_scope(event)
            .is_some_and(|mut scope| scope.any(|span| span.name() == LANDING_SPAN));
        if let Some(line) = self.line_of(event.metadata().name(), &fields, in_the_lander) {
            self.say(&line);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use super::{Steps, lasted};

    fn shown(closing_line_is_seen: bool, log: impl FnOnce()) -> Vec<String> {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&lines);
        let steps = Steps::new(
            Path::new("/no/such/state"),
            closing_line_is_seen,
            move |line: &str| kept.lock().unwrap().push(line.to_owned()),
        );
        test_log::captured_by(steps, log);
        lines.lock().unwrap().clone()
    }

    #[test]
    fn a_reason_to_idle_is_said_once_until_a_unit_starts() {
        let look = || {
            tracing::info!(name: "lane.only_other_labels", queued = 2, "look");
            tracing::info!(name: "lane.approved_by_others", count = 3, "look");
            tracing::info!(name: "lane.claims_held", why = "the operator: lunch", "look");
            tracing::info!(name: "lane.blocked_on_owner", "look");
        };
        let said = shown(true, || {
            look();
            look();
            drop(tracing::info_span!("run", unit = 7));
            look();
        });
        let reasons = [
            "idle: no unit has labels this lane takes",
            "idle: issues approved by others and not assigned to you",
            "idle: lanes are kept from taking units: the operator: lunch",
            "idle: what is left waits for a person to act: see status",
        ];
        assert_eq!(
            said,
            [&reasons[..], &["unit 7: started"], &reasons].concat()
        );
    }

    #[test]
    fn a_waiting_unit_under_other_labels_is_no_reason_to_idle() {
        let said = shown(true, || {
            tracing::info!(name: "lane.ready_under_other_labels", ready = 1, "look");
        });
        assert_eq!(said, [""; 0]);
    }

    #[test]
    fn a_failed_look_for_work_is_said_once_for_each_error_with_how_it_begins_and_ends() {
        let signed_out = "gh api graphql -f query=IssueRecords -f owner=o -f name=r in /home/u/r failed with exit code 4: To get started with GitHub CLI, please run:  gh auth login\nAlternatively, populate the GH_TOKEN environment variable";
        let said = shown(true, || {
            for error in [signed_out, signed_out, "expected owner/repo", signed_out] {
                tracing::warn!(name: "lane.take_failed", kind = "issues", error, "look");
            }
        });
        assert_eq!(
            said,
            [
                "idle: looking for work failed: gh api graphql -f query=IssueR…: To get started with GitHub CLI, please run:  gh auth login",
                "idle: looking for work failed: expected owner/repo",
            ]
        );
    }

    #[test]
    fn a_queued_issue_passed_over_is_said_once_for_each_error_and_not_as_idling() {
        let said = shown(true, || {
            for (unit, why) in [
                (1, "run gh auth login"),
                (2, "run gh auth login"),
                (1, "no such issue"),
                (1, "run gh auth login"),
            ] {
                tracing::warn!(name: "take.queued_issue_passed_over", unit, key = "github:o/r#1", why, "look");
            }
            for _ in 0..2 {
                tracing::info!(name: "take.queued_issues_wait_out_github", unit = 1, why = "API rate limit exceeded", "look");
            }
        });
        assert_eq!(
            said,
            [
                "passed over a queued issue: run gh auth login",
                "passed over a queued issue: no such issue",
                "passed over queued issues: GitHub limits calls",
            ]
        );
    }

    #[test]
    fn a_check_says_its_verdict_and_names_its_output_only_when_it_did_not_pass() {
        let said = shown(true, || {
            for (verdict, job) in [("pass", 1), ("fail", 2), ("no_verdict", 3)] {
                tracing::info!(name: "check.ended", check = "tests", verdict, job, run_ms = 61_500, "check");
            }
            tracing::info!(name: "check.ended", check = "may change", verdict = "pass", run_ms = 0, "check");
            tracing::info!(name: "check.ended", check = "may change", verdict = "fail", run_ms = 0, "check");
        });
        assert_eq!(
            said,
            [
                "  check tests: pass, 1m 1s",
                "  check tests: fail, 1m 1s, output /no/such/state/jobs/2.out",
                "  check tests: no verdict, 1m 1s, output /no/such/state/jobs/3.out",
                "  check may change: fail",
            ]
        );
    }

    #[test]
    fn a_landing_is_told_by_the_closing_line_or_else_here_and_never_twice() {
        let lane = |outcome: &'static str| {
            move || {
                tracing::info!(name: "land.ended", landed = true, commit = "083fad1", "land");
                tracing::info!(name: "run.ended", unit = 7, outcome, "run");
            }
        };
        assert_eq!(shown(true, lane("landed")), [""; 0]);
        assert_eq!(shown(true, lane("finished")), ["  landed 083fad1"]);
        assert_eq!(shown(false, lane("landed")), ["unit 7: landed 083fad1"]);
        let lander = || {
            let _landing = tracing::info_span!("landing", unit = 7).entered();
            tracing::info!(name: "land.ended", landed = true, commit = "083fad1", "land");
            tracing::info!(name: "landing.ended", unit = 7, outcome = "landed", note = "landed 083fad1", "landing");
        };
        assert_eq!(shown(true, lander), ["unit 7: landing"]);
        assert_eq!(
            shown(false, lander),
            ["unit 7: landing", "unit 7: landed 083fad1"]
        );
    }

    #[test]
    fn a_landing_refused_inside_a_lane_is_said_since_the_program_may_go_on() {
        let said = shown(true, || {
            tracing::info!(name: "land.ended", landed = false, refusal = "branch_broken", "land");
        });
        assert_eq!(said, ["  landing: refused, branch broken"]);
    }

    #[test]
    fn words_from_outside_cannot_move_the_cursor_or_add_a_line() {
        let said = shown(true, || {
            tracing::info!(name: "lane.claims_held", why = "a\u{1b}[2J\nb", "look");
        });
        assert_eq!(said, ["idle: lanes are kept from taking units: a [2J b"]);
    }

    #[test]
    fn a_time_is_shown_in_its_two_largest_units() {
        for (ms, said) in [
            (-5, "under 1s"),
            (999, "under 1s"),
            (2_100, "2s"),
            (125_000, "2m 5s"),
            (7_500_000, "2h 5m"),
        ] {
            assert_eq!(lasted(ms), said);
        }
    }
}
