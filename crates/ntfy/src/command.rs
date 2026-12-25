use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::{ArgMatches, Command};
use serde_json::json;
use wf::{Factory, Hand, Handler};

use crate::operator_file::{self, EXAMPLE, QUIET_EXAMPLE, REPLY_EXAMPLE};
use crate::sender::{NOTHING_KEPT, Sender};

const NOTHING_WAS_ACCEPTED: u8 = 1;

pub fn register(factory: Factory) -> Factory {
    factory
        .sends_messages_with(|message| Sender::of_the_operator().send(message))
        .holds_messages_in(|| operator_file::quiet_hours(&operator_file::path()))
        .reads_replies_with(|after| Sender::of_the_operator().replies(after))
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
            "The server, the topic and the token's file are read from wf/ntfy.toml in $XDG_CONFIG_HOME, or in ~/.config where that is not set:\n\n{EXAMPLE}\nThe token's file holds the access token and nothing else. A path that is not absolute starts at the folder of ntfy.toml, and ~/ at the home folder. Leave token_file out for a server that asks for none. The file is read again for each message, so a change needs no new up.\n\nTo answer a question from your phone, name a second topic for the replies:\n\n{REPLY_EXAMPLE}\nThe first three options of a question are then buttons. Pressing one sends the question, the option and a code made for that message to reply_topic. A run reads that topic every few seconds and answers the question as you would at a terminal. A code counts for its own question only, and only until that is settled. Whoever can read topic can press the buttons, so let nobody else read it, and let only you and this factory use reply_topic. The token in token_file must be allowed to read reply_topic. A button does not use the sign-in of the app: it carries the token in reply_token_file, so that one should be allowed to write to reply_topic and nothing else. Leave reply_token_file out where anyone may write to reply_topic. A reply sent while no run is up is read by the next one, if the server still keeps it: ntfy keeps a message for 12 hours unless its cache-duration says otherwise. What was held in quiet hours arrives as one message without buttons.\n\nTo be left alone at night, add quiet hours, in the machine's local time:\n\n{QUIET_EXAMPLE}\nMessages that can wait are then held and go out as one when the hours end, without what was settled meanwhile. The kinds in ring_anyway, named as news names them, are sent at once. Left out, ring_anyway holds the two above. In either case run_ended means a run that still had work. A run that ends in the quiet hours sends all that is held with its last message, since nothing of wf runs after it. This test message is sent at any hour, and the test then reads reply_topic, if there is one, to see that it can.\n\nWith no such file a run sends nothing and nothing fails. The run's keeper has the environment of the service manager: an XDG_CONFIG_HOME that only a shell sets does not reach it.\n\nExits 0 once the server accepted the message and let reply_topic be read, and 1 when it did not or there is no file."
        ))
}

fn test(_: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let sender = Sender::of_the_operator();
    let Some(to) = sender.destination()? else {
        bail!(
            "nothing was sent, since {} does not exist. Write it, with the address of your server and a topic of your own:\n\n{EXAMPLE}",
            sender.file().display()
        );
    };
    let answer = sender.publish(
        &to,
        "wf: a test message",
        "Messages for the operator of this factory arrive here.",
        &[],
    )?;
    sender.read_replies(&to, NOTHING_KEPT).context(
        "the test message was accepted, but no question can be answered with a button yet",
    )?;
    let server = &to.server;
    let reply_topic = to.replies.as_ref().map(|replies| &replies.topic);
    let reads = reply_topic.map_or_else(String::new, |topic| {
        format!("\nReplies can be read from {topic}.")
    });
    hand.show(
        &format!("{server} accepted the test message and answered: {answer}{reads}"),
        &json!({ "server": server, "answer": answer, "reply_topic": reply_topic }),
    )?;
    Ok(ExitCode::SUCCESS)
}
