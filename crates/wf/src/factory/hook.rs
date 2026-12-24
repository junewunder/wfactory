use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use jiff::Timestamp;
use tracker::OpenedSessionId;

use super::Factory;
use crate::cli::{Global, HookArgs};
use crate::hook::{Answer, Event, Handler, Moment, Step};
use crate::opened::{Opened, WAITS_FOR_THE_STORE};
use crate::output::{self, Output};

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

    pub(super) fn answer_hook(&self, args: &HookArgs, global: &Global) -> ExitCode {
        let in_a_lane = std::env::var_os(lane::WF_UNIT).is_some();
        if self.hooks.is_empty() && in_a_lane {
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
        let state_dir = crate::logging::state_dir(global.state_dir.as_deref())?;
        let mut opened = Opened::by_a_hook(&event);
        let mark = opened
            .as_ref()
            .filter(|_| !matches!(event.moment, Moment::SessionStarts(_) | Moment::SessionEnds))
            .and_then(|opened| opened.fresh_mark(&state_dir, crate::now()));
        if self.hooks.is_empty() && (opened.is_none() || mark.is_some()) {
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
                let answers = os::busy_for_at_most(WAITS_FOR_THE_STORE, || {
                    let record = match (mark, &mut opened) {
                        (Some(mark), _) => Some(mark.id),
                        (None, Some(opened)) => opened.hook_ran(&event.moment, state_dir, clock()),
                        (None, None) => None,
                    };
                    self.answers(&event, record, state_dir, clock)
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
        self.hooks
            .iter()
            .map(|Hooked { name, handler }| {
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
            })
            .collect()
    }
}
