use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use jiff::SignedDuration;

use super::{Chosen, Factory};
use crate::cli::{Global, HookArgs};
use crate::hook::hearing::{self, Failure, Hearing, Hooked, Said, Surroundings};
use crate::hook::standing::Standings;
use crate::hook::{Answer, Event, Handler, Limits, Step};
use crate::output;

const TOGETHER_WORTH_LOGGING: Duration = Duration::from_millis(100);
const AROUND_THE_HANDLERS: Duration = Duration::from_secs(2);
const ENDING_DESCENDANTS: Duration = Duration::from_millis(250);

impl Factory {
    pub fn on_hook(mut self, name: &str, handler: Handler) -> Factory {
        assert!(
            !self.hooks.iter().any(|hooked| hooked.name == name),
            "hook handler {name:?} is already registered, give each handler a different name"
        );
        self.hooks.push(Hooked {
            name: name.to_owned(),
            handler,
        });
        self
    }

    pub fn hook_limits(mut self, limits: Limits) -> Factory {
        for (moment, limit) in limits.each() {
            assert!(
                limit > SignedDuration::ZERO,
                "hook_limits gives the handlers {limit:#} at {moment}, so none could answer: give it a positive time"
            );
        }
        self.hook_limits = Chosen::by_factory(limits);
        self
    }

    pub(super) fn answer_hook(&self, args: &HookArgs, global: &Global) -> ExitCode {
        if self.hooks.is_empty() {
            return ExitCode::SUCCESS;
        }
        match self.hear(args, global) {
            Ok(LeftBehind::Nobody) => {}
            Ok(LeftBehind::Someone) => end_with_all_it_started(),
            Err(error) => output::error(&error),
        }
        ExitCode::SUCCESS
    }

    fn hear(&self, args: &HookArgs, global: &Global) -> anyhow::Result<LeftBehind> {
        let mut input = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut input)
            .context("cannot read the hook's input")?;
        let event = Event::read(args.app, &input, Step::of_this_process()).with_context(|| {
            format!("the hook's input is not JSON of a moment {} has", args.app)
        })?;
        let limit = self.hook_limits.at(&event.moment).unsigned_abs();
        end_after(limit.saturating_add(AROUND_THE_HANDLERS))?;
        let state_dir = crate::logging::state_dir(global.state_dir.as_deref())?;
        if let Err(error) = crate::logging::create_state_dir(&state_dir) {
            output::error(&error);
        }
        let mut left_behind = LeftBehind::Nobody;
        crate::run_in(&state_dir, global, "hook", |state_dir, clock, _| {
            let _entered = span_of(&event).entered();
            if let Err(error) = os::adopt_orphans() {
                tracing::warn!(name: "hook.orphans_not_adopted", %error, "hook.orphans_not_adopted");
            }
            hearing::note_where_a_handler_panics();
            let event = Arc::new(event);
            let standings = Standings::of(state_dir, &event);
            let left_out = standings.left_out();
            let asked: Vec<&Hooked> = self
                .hooks
                .iter()
                .filter(|hooked| !left_out.contains(&hooked.name))
                .collect();
            let surroundings = Surroundings {
                state_dir: state_dir.to_path_buf(),
                root: crate::logging::git_toplevel(),
                gh: self.gh.clone(),
                scopes: self.scoped.clone(),
            };
            let hearing = hearing::hear(&asked, &event, &surroundings, limit);
            if let Some(reply) = event.reply(&hearing.answers()) {
                output::hook_reply(&reply);
            }
            if hearing.left_one_behind() {
                left_behind = LeftBehind::Someone;
            }
            log(&hearing, limit);
            standings.note(&hearing.said, clock());
            Ok(ExitCode::SUCCESS)
        })
        .map(|_: ExitCode| left_behind)
    }
}

enum LeftBehind {
    Nobody,
    Someone,
}

fn end_after(limit: Duration) -> anyhow::Result<()> {
    std::thread::Builder::new()
        .name(String::from("hook limit"))
        .spawn(move || {
            std::thread::sleep(limit);
            end_with_all_it_started()
        })
        .context("cannot start the thread that ends the hook at its limit")?;
    Ok(())
}

fn end_with_all_it_started() -> ! {
    os::start_nothing_more_and_end_descendants(ENDING_DESCENDANTS);
    std::process::exit(0)
}

fn span_of(event: &Event) -> tracing::Span {
    tracing::info_span!(
        "hook",
        app = %event.app,
        moment = <&str>::from(&event.moment),
        session = event.session,
        subagent = event.subagent,
        unit = event.step.map(|step| step.unit.0),
        attempt = event.step.map(|step| step.attempt),
        effect = event.step.map(|step| step.effect),
    )
}

fn log(hearing: &Hearing, limit: Duration) {
    let slow = hearing.together > TOGETHER_WORTH_LOGGING;
    for Said {
        handler,
        answer,
        took,
    } in &hearing.said
    {
        match answer {
            Ok(Answer::Nothing) => {}
            Ok(answer) => {
                let answered: &str = answer.into();
                tracing::info!(name: "hook.answered", handler, answered, "hook.answered");
            }
            Err(Failure::Error(error)) => {
                tracing::warn!(name: "hook.failed", handler, error, "hook.failed");
            }
            Err(Failure::Panicked { at }) => {
                tracing::warn!(name: "hook.panicked", handler, at, "hook.panicked");
            }
            Err(Failure::OverTime) => {
                tracing::warn!(name: "hook.over_time", handler, given_ms = millis(limit), "hook.over_time");
            }
        }
        if slow && *answer != Err(Failure::OverTime) {
            tracing::info!(name: "hook.took", handler, took_ms = millis(*took), "hook.took");
        }
    }
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}
