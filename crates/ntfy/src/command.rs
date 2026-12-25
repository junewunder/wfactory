use std::process::ExitCode;

use anyhow::bail;
use clap::{ArgMatches, Command};
use serde_json::json;
use wf::{Factory, Hand, Handler};

use crate::operator_file::{self, EXAMPLE, QUIET_EXAMPLE};
use crate::sender::Sender;

const NOTHING_WAS_ACCEPTED: u8 = 1;

pub fn register(factory: Factory) -> Factory {
    factory
        .sends_messages_with(|message| Sender::of_the_operator().send(message))
        .holds_messages_in(|| operator_file::quiet_hours(&operator_file::path()))
        .subcommands(
            Command::new("ntfy")
                .about("Messages for the operator, sent to the ntfy server they run"),
            NOTHING_WAS_ACCEPTED,
            [(test_command(), Handler::WithoutStore(test))],
        )
}

fn test_command() -> Command {
    Command::new("test")
        .about("Send one test message and print what the server answered")
        .after_help(format!(
            "The server, the topic and the token's file are read from wf/ntfy.toml in $XDG_CONFIG_HOME, or in ~/.config where that is not set:\n\n{EXAMPLE}\nThe token's file holds the access token and nothing else. A path that is not absolute starts at the folder of ntfy.toml, and ~/ at the home folder. Leave token_file out for a server that asks for none. The file is read again for each message, so a change needs no new up.\n\nTo be left alone at night, add quiet hours, in the machine's local time:\n\n{QUIET_EXAMPLE}\nMessages that can wait are then held and go out as one when the hours end, without what was settled meanwhile. The kinds in ring_anyway, named as news names them, are sent at once. Left out, ring_anyway holds the two above. In either case run_ended means a run that still had work. A run that ends in the quiet hours sends all that is held with its last message, since nothing of wf runs after it. This test message is sent at any hour.\n\nWith no such file a run sends nothing and nothing fails. The run's keeper has the environment of the service manager: an XDG_CONFIG_HOME that only a shell sets does not reach it.\n\nExits 0 once the server accepted the message, and 1 when it did not or there is no file."
        ))
}

fn test(_: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let sender = Sender::of_the_operator();
    let Some(accepted) = sender.publish(
        "wf: a test message",
        "Messages for the operator of this factory arrive here.",
    )?
    else {
        bail!(
            "nothing was sent, since {} does not exist. Write it, with the address of your server and a topic of your own:\n\n{EXAMPLE}",
            sender.file().display()
        );
    };
    hand.show(
        &format!(
            "{} accepted the test message and answered: {}",
            accepted.server, accepted.answer
        ),
        &json!({ "server": accepted.server, "answer": accepted.answer }),
    )?;
    Ok(ExitCode::SUCCESS)
}
