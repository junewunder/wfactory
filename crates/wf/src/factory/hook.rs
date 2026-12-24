use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use jiff::Timestamp;

use super::Factory;
use crate::cli::{Global, HookArgs};
use crate::guard::{Guard, Judged, judge};
use crate::hook::{Answer, Event, Handler, Step};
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

    pub fn guard(mut self, guard: Guard) -> Factory {
        self.guards.push(guard);
        self
    }

    pub fn guards(&self) -> &[Guard] {
        &self.guards
    }

    pub(super) fn answer_hook(&self, args: &HookArgs, global: &Global) -> ExitCode {
        if self.hooks.is_empty() && self.guards.is_empty() {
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
        let judged = self.judge(&event, global);
        if self.hooks.is_empty() && judged.has_nothing_to_log() {
            return Ok(ExitCode::SUCCESS);
        }
        let state_dir = crate::logging::state_dir(global.state_dir.as_deref())?;
        if let Err(error) = crate::logging::create_state_dir(&state_dir) {
            output::error(&error);
        }
        crate::run_in(&state_dir, global, "hook", |state_dir, clock, _| {
            let answers = self.answers(&event, &judged, state_dir, clock);
            if let Some(reply) = event.reply(&answers) {
                output::hook_reply(&reply);
            }
            Ok(ExitCode::SUCCESS)
        })
    }

    fn judge(&self, event: &Event, global: &Global) -> Judged<'_> {
        judge(&self.guards, event, |looks, asked| {
            let state_dir = crate::logging::state_dir(global.state_dir.as_deref())?;
            let clock = crate::clock_after(crate::now());
            looks(asked, &self.hand(&state_dir, &clock, Output::ASIDE))
        })
    }

    fn answers(
        &self,
        event: &Event,
        judged: &Judged<'_>,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
    ) -> Vec<Answer> {
        let span = tracing::info_span!(
            "hook",
            app = %event.app,
            moment = <&str>::from(&event.moment),
            session = event.session,
            subagent = event.subagent,
            unit = event.step.map(|step| step.unit.0),
            attempt = event.step.map(|step| step.attempt),
            effect = event.step.map(|step| step.effect),
        );
        let _entered = span.enter();
        judged.log(event);
        let of_handlers = self
            .hooks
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
            });
        std::iter::once(judged.answer())
            .chain(of_handlers)
            .collect()
    }
}
