use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context;
use jiff::Timestamp;
use tracker::OpenedSessionId;

use super::{Chosen, Factory};
use crate::cli::{Global, HookArgs};
use crate::hook::{Answer, Event, Handler, Moment, Step};
use crate::opened::{Opened, WAITS_FOR_THE_STORE};
use crate::output::{self, Output};
use crate::start::{self, LINES_WAIT, LeftOut, Start, StartLine, StartText};

const START_TEXT: &str = "start text";

pub(super) struct Hooked {
    pub(super) name: String,
    handler: Handler,
}

impl Factory {
    pub fn on_hook(mut self, name: &str, handler: Handler) -> Factory {
        self.hooks.push(Hooked {
            name: name.to_owned(),
            handler,
        });
        self
    }

    pub fn start_line(mut self, line: StartLine) -> Factory {
        self.start_lines.push(line);
        self
    }

    pub fn start_text_bytes(mut self, most: usize) -> Factory {
        self.start_text_bytes = Chosen::by_factory(most);
        self
    }

    pub(super) fn answer_hook(&self, args: &HookArgs, global: &Global) -> ExitCode {
        let in_a_lane = std::env::var_os(lane::WF_UNIT).is_some();
        if in_a_lane && self.hooks.is_empty() && self.start_lines.is_empty() {
            return ExitCode::SUCCESS;
        }
        self.hear(args, global).unwrap_or_else(|error| {
            output::error(&error);
            ExitCode::SUCCESS
        })
    }

    fn hear(&self, args: &HookArgs, global: &Global) -> anyhow::Result<ExitCode> {
        let mut input = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut input)
            .context("cannot read the hook's input")?;
        let event = Event::read(args.app, &input, Step::of_this_process()).with_context(|| {
            format!("the hook's input is not JSON of a moment {} has", args.app)
        })?;
        let has_an_answer = !self.hooks.is_empty() || self.tells_the_start(&event.moment);
        let mut opened = Opened::by_a_hook(&event);
        if !has_an_answer && opened.is_none() {
            return Ok(ExitCode::SUCCESS);
        }
        let state_dir = crate::logging::state_dir(global.state_dir.as_deref())?;
        let mark = opened
            .as_ref()
            .filter(|_| !matches!(event.moment, Moment::SessionStarts(_) | Moment::SessionEnds))
            .and_then(|opened| opened.fresh_mark(&state_dir, crate::now()));
        if !has_an_answer && mark.is_some() {
            return Ok(ExitCode::SUCCESS);
        }
        if let Err(error) = crate::logging::create_state_dir(&state_dir) {
            output::error(&error);
        }
        let told_in_the_log = Global {
            quiet: true,
            ..global.clone()
        };
        crate::run_in(
            &state_dir,
            &told_in_the_log,
            "hook",
            |state_dir, clock, _| {
                let began = crate::monotonic();
                let answers = os::busy_for_at_most(WAITS_FOR_THE_STORE, || {
                    let record = match (mark, &mut opened) {
                        (Some(mark), _) => Some(mark.id),
                        (None, Some(opened)) => opened.hook_ran(&event.moment, state_dir, clock()),
                        (None, None) => None,
                    };
                    let lines_wait = LINES_WAIT.saturating_sub(began.elapsed());
                    self.answers(&event, record, lines_wait, state_dir, clock)
                });
                if let Some(reply) = event.reply(&answers) {
                    output::hook_reply(&reply);
                }
                Ok(ExitCode::SUCCESS)
            },
        )
    }

    fn answers(
        &self,
        event: &Event,
        record: Option<OpenedSessionId>,
        lines_wait: Duration,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
    ) -> Vec<Answer> {
        let span = tracing::info_span!(
            "hook",
            app = %event.app,
            moment = <&str>::from(&event.moment),
            session = event.session,
            opened_session = record.map(|record| record.0),
            subagent = event.subagent,
            unit = event.step.map(|step| step.unit.0),
            attempt = event.step.map(|step| step.attempt),
            effect = event.step.map(|step| step.effect),
        );
        let _entered = span.enter();
        let told_at_the_start = self.start_text(event, clock(), lines_wait);
        let handled = self.hooks.iter().map(|Hooked { name, handler }| {
            let hand = self.hand(state_dir, clock, Output::ASIDE);
            match handler.call(event, hand) {
                Ok(answer) => {
                    if answer != Answer::Nothing {
                        let answered: &str = (&answer).into();
                        tracing::info!(name: "hook.answered", handler = name, answered, "hook.answered");
                    }
                    answer
                }
                Err(error) => {
                    tracing::warn!(name: "hook.failed", handler = name, error = format!("{error:#}"), "hook.failed");
                    Answer::Nothing
                }
            }
        });
        told_at_the_start.into_iter().chain(handled).collect()
    }

    fn tells_the_start(&self, moment: &Moment) -> bool {
        !self.start_lines.is_empty() && matches!(moment, Moment::SessionStarts(_))
    }

    fn start_text(&self, event: &Event, now: Timestamp, wait: Duration) -> Option<Answer> {
        if !self.tells_the_start(&event.moment) {
            return None;
        }
        let start = Start::new(
            event.folder.clone(),
            (&self.remote, &self.branch),
            now,
            wait,
        );
        let StartText { text, left_out } =
            start::text(&self.start_lines, &start, *self.start_text_bytes, wait);
        for LeftOut { name, why, error } in left_out {
            tracing::warn!(name: "hook.start_line_left_out", line = name, why = %why, error, "hook.start_line_left_out");
        }
        if text.is_empty() {
            return None;
        }
        let bytes = text.len();
        tracing::info!(name: "hook.answered", handler = START_TEXT, answered = "for_agent", bytes, "hook.answered");
        Some(Answer::ForAgent(text))
    }
}
