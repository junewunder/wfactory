use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use clap::FromArgMatches;
use lane::{Clock, DEV_COMMAND, DevServer, DevServerNow, DevServers};
use lane::{HeldPort, StartedDevServer, StoppedDevServer};
use serde::Serialize;

use super::{Factory, SystemClock};
use crate::cli::{DevCommand, Global};
use crate::commands::open_store;
use crate::job::OWNER_ACTOR;
use crate::output::{Output, Render};

impl Render for StartedDevServer {
    fn human(&self) -> String {
        self.in_words()
    }
}

impl Render for StoppedDevServer {
    fn human(&self) -> String {
        self.in_words()
    }
}

#[derive(Serialize)]
#[serde(transparent)]
struct Shown(Vec<DevServerNow>);

impl Render for Shown {
    fn human(&self) -> String {
        let each: Vec<String> = self.0.iter().map(DevServerNow::in_words).collect();
        each.join("\n\n")
    }
}

fn success_if(did: bool) -> ExitCode {
    if did {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

impl Factory {
    pub fn dev_server(mut self, server: DevServer) -> Factory {
        self.dev_servers.push(server);
        self
    }

    pub(super) fn dev_command(&self) -> Option<clap::Command> {
        (!self.dev_servers.is_empty()).then(|| DevCommand::command(DEV_COMMAND))
    }

    pub(super) fn is_dev_command(&self, matches: &clap::ArgMatches) -> bool {
        !self.dev_servers.is_empty() && matches.subcommand_name() == Some(DEV_COMMAND)
    }

    pub(super) fn refused_dev_servers(&self) -> Result<(), String> {
        for (n, server) in self.dev_servers.iter().enumerate() {
            if let Some(why) = server.refused() {
                return Err(why);
            }
            let name = server.name();
            if self.dev_servers[..n]
                .iter()
                .any(|earlier| earlier.name() == name)
            {
                return Err(format!("two dev servers are named {name:?}: rename one"));
            }
        }
        Ok(())
    }

    pub(super) fn answer_dev(&self, matches: &clap::ArgMatches) -> anyhow::Result<ExitCode> {
        let global = Global::from_arg_matches(matches)?;
        let command = DevCommand::from_arg_matches(matches)?;
        global.acting(None)?;
        crate::run(&global, DEV_COMMAND, |state_dir, _, out| {
            self.dev(&command, state_dir, out)
        })
    }

    fn dev(&self, command: &DevCommand, state_dir: &Path, out: Output) -> anyhow::Result<ExitCode> {
        let checkout = crate::logging::git_toplevel()
            .context("no git checkout here: run it inside the one whose dev server you mean")?;
        let clock = SystemClock;
        let mut store = open_store(state_dir, clock.now())?;
        let mut servers = DevServers {
            named: &self.dev_servers,
            checkout: &checkout,
            store: &mut store,
            os: &*jobs::job_runner()?,
            clock: &clock,
            state_dir,
            env: &self.passed_env(),
            stop_timeout: self.settings(DEV_COMMAND, Vec::new()).stop_timeout,
            actor: OWNER_ACTOR,
        };
        Ok(match command {
            DevCommand::Start {
                name,
                replace_held_port,
            } => {
                let held = if *replace_held_port {
                    HeldPort::Replace
                } else {
                    HeldPort::Refuse
                };
                let started = servers.start(name, held)?;
                out.show(&started)?;
                success_if(started.may_be_used())
            }
            DevCommand::Show { name } => {
                let shown = match name {
                    Some(name) => vec![servers.show(name)?],
                    None => servers.show_all()?,
                };
                out.show(&Shown(shown))?;
                ExitCode::SUCCESS
            }
            DevCommand::Stop { name } => {
                let stopped = servers.stop(name)?;
                out.show(&stopped)?;
                success_if(stopped.now.has_ended())
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;
    use lane::{DevServer, ReadyWhen};

    use super::Factory;
    use crate::cli::FactoryCli;

    fn serving(name: &str) -> DevServer {
        DevServer::new(name, ["serve"], 1 << 30)
    }

    fn refusal(factory: Factory) -> Option<String> {
        factory.checked().err()
    }

    #[test]
    fn only_a_factory_that_names_a_dev_server_has_the_dev_command() {
        let asks = |factory: &Factory, words: &[&str]| {
            use clap::CommandFactory;
            let command = || FactoryCli::command().name("f");
            let words: Vec<std::ffi::OsString> = words.iter().map(Into::into).collect();
            factory
                .asked(command(), command, words)
                .map(|matches| factory.is_dev_command(&matches))
        };
        let words = ["f", "dev", "start", "web"];
        let none = Factory::new("f")
            .checked()
            .unwrap_or_else(|why| panic!("{why}"));
        assert!(asks(&none, &words).is_err());
        let names_one = Factory::new("f").dev_server(serving("web"));
        assert!(asks(&names_one, &words).unwrap());
        assert!(!asks(&names_one, &["f", "job", "list"]).unwrap());
    }

    #[test]
    fn a_factorys_own_dev_command_is_refused_only_beside_a_dev_server() {
        let own = || {
            Factory::new("f").command(clap::Command::new("dev").about("Its own."), |_, _| Ok(()))
        };
        assert_eq!(refusal(own()), None);
        let why = refusal(own().dev_server(serving("web"))).unwrap();
        assert!(why.contains("rename the factory's command"), "{why}");
    }

    #[test]
    fn a_dev_server_that_could_not_be_found_or_run_is_refused_when_the_factory_starts() {
        let nothing: [&str; 0] = [];
        for (server, says) in [
            (serving("my web"), "needs a name"),
            (serving(""), "needs a name"),
            (serving("--web"), "needs a name"),
            (DevServer::new("web", nothing, 1), "has no command"),
            (DevServer::new("web", ["serve"], 0), "memory cap of 0"),
            (
                serving("web").ready_when(ReadyWhen::log_has("")),
                "an empty text",
            ),
            (
                serving("web").ready_when(ReadyWhen::accepts("http://localhost:80")),
                "give a loopback address",
            ),
            (
                serving("web").ready_within(SignedDuration::from_secs(5)),
                "no way to tell",
            ),
            (
                serving("web")
                    .ready_when(ReadyWhen::log_has("ready"))
                    .ready_within(SignedDuration::ZERO),
                "above zero",
            ),
            (
                serving("web")
                    .ready_when(ReadyWhen::log_has("ready"))
                    .ready_within(SignedDuration::from_hours(1)),
                "up to 20m",
            ),
            (serving("web").port("", 4000..=4001), "no digit first"),
            (serving("web").port("A=B", 4000..=4001), "no digit first"),
            (serving("web").port("4PORT", 4000..=4001), "no digit first"),
            (serving("web").port("PORT", 0..=4001), "the port 0"),
            (
                serving("web").port("PORT", std::ops::RangeInclusive::new(4001, 4000)),
                "no port to give",
            ),
            (
                serving("web")
                    .port("PORT", 4000..=4001)
                    .port("PORT", 5000..=5001),
                "two ports in PORT",
            ),
        ] {
            let why = refusal(Factory::new("f").dev_server(server)).unwrap();
            assert!(why.contains(says), "{why}");
        }
        let two = Factory::new("f")
            .dev_server(serving("web"))
            .dev_server(serving("web"));
        assert!(refusal(two).unwrap().contains("two dev servers are named"));
        let apart = Factory::new("f")
            .dev_server(serving("web"))
            .dev_server(serving("web_api-2").port("PORT", 4000..=4000));
        assert_eq!(refusal(apart), None);
    }
}
