use serde::Serialize;
use tracker::{Run, RunId, RunSettings, STACK_LANDER_SEAT};

use super::answers::{MINE, NO_STACK_LANDER, describe_settings, lanes_in_words};
use super::sign_ins::local_time;

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AskedOfRun {
    Opens(RunToOpen),
    Changes(RunToChange),
}

#[derive(Debug, Serialize)]
pub struct RunToOpen {
    #[serde(flatten)]
    pub settings: RunSettings,
    pub unit_scopes: Vec<String>,
    pub no_stack_lander: bool,
    pub default_worker: String,
}

#[derive(Debug, Serialize)]
pub struct RunToChange {
    pub run: RunId,
    pub settings: Vec<RunSettingChange>,
    pub tries_again: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunSettingChange {
    pub setting: &'static str,
    pub was: String,
    pub now: String,
}

impl RunToOpen {
    pub(super) fn text(&self, build: &os::Build) -> String {
        let stack_lander = if self.no_stack_lander {
            format!("\n{NO_STACK_LANDER}")
        } else if self.settings.stack_lander {
            String::new()
        } else {
            String::from("\nno stack lander comes with it")
        };
        format!(
            "no run is open, so up opens one on wf build {build}: {}\nthe default worker is {}{stack_lander}",
            describe_settings(&self.settings, None, None, &self.unit_scopes),
            self.default_worker
        )
    }
}

impl RunToChange {
    pub fn between(open: &Run, asked: &RunSettings) -> RunToChange {
        let is_removed = |seat: u32| match seat {
            STACK_LANDER_SEAT => !asked.stack_lander,
            seat => seat > asked.lanes && seat <= open.lanes,
        };
        let finish_called_off = open.finish.as_ref().map(|_| RunSettingChange {
            setting: "once nothing is in flight",
            was: String::from("it ends"),
            now: String::from("it stays up"),
        });
        let was = in_words(&open.settings());
        let changes = was.into_iter().zip(in_words(asked));
        RunToChange {
            run: open.id,
            settings: changes
                .filter(|(was, now)| was != now)
                .map(|((setting, was), (_, now))| RunSettingChange { setting, was, now })
                .chain(finish_called_off)
                .collect(),
            tries_again: open
                .left_down
                .keys()
                .filter(|seat| !is_removed(**seat))
                .count(),
        }
    }

    pub(super) fn text(&self) -> String {
        let mut text = if self.settings.is_empty() {
            format!("run {} keeps its lanes, stop time and the rest", self.run)
        } else {
            format!("up changes run {}:", self.run)
        };
        for RunSettingChange { setting, was, now } in &self.settings {
            text.push_str(&format!(
                "\n  {setting}: {was} in the run, {now} with this up"
            ));
        }
        match self.tries_again {
            0 => {}
            1 => text.push_str("\n1 lane or lander that was left down starts again"),
            n => text.push_str(&format!(
                "\n{n} lanes and landers that were left down start again"
            )),
        }
        text
    }
}

fn in_words(run: &RunSettings) -> [(&'static str, String); 9] {
    let RunSettings {
        lanes: _,
        kinds: _,
        only,
        mine,
        until,
        until_empty,
        hours,
        queue_cap,
        grace,
        stack_lander,
    } = run;
    let or = |value: Option<String>, none: &str| value.unwrap_or_else(|| none.to_owned());
    let kept = |is: bool, yes: &str, no: &str| if is { yes } else { no }.to_owned();
    [
        ("lanes", lanes_in_words(run)),
        ("stop time", or(until.map(local_time), "none")),
        (
            "once out of work",
            kept(*until_empty, "it ends", "it stays up"),
        ),
        ("hours", or(hours.map(|hours| hours.to_string()), "all day")),
        (
            "queue cap",
            or(queue_cap.map(|cap| cap.to_string()), "the factory's"),
        ),
        (
            "labels",
            or((!only.is_empty()).then(|| only.join(", ")), "all"),
        ),
        ("issues", kept(*mine, MINE, "any approved issue")),
        ("grace", format!("{grace:#}")),
        ("stack lander", kept(*stack_lander, "kept", "not kept")),
    ]
}
