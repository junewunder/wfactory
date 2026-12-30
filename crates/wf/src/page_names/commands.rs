use clap::{Arg, Command, CommandFactory};

use crate::cli::{FactoryCli, TRUST, trust_command};

pub const FACTORY: &str = "<factory>";

pub fn factory() -> Command {
    let mut command = FactoryCli::command().name(FACTORY);
    command.build();
    command
}

pub fn fault(factory: &Command, phrase: &str) -> Option<String> {
    let words = shell_words(phrase);
    let mut command = factory;
    let mut plain;
    let words = match words.split_first()? {
        (&"wf", ["guides", ..]) => return None,
        (&"wf", rest @ [TRUST, ..]) => {
            plain = FactoryCli::command().subcommand(trust_command());
            plain.build();
            command = &plain;
            rest
        }
        (&FACTORY | &"wf", rest) => rest,
        (first, _) if factory.find_subcommand(first).is_some() => &words,
        _ => return None,
    };
    let mut said = Vec::new();
    let mut words = words.iter().copied().peekable();
    while let Some(word) = words.next() {
        if word == "--" {
            return None;
        }
        if word.len() > 1 && word.starts_with('-') {
            let (flag, value) = word
                .split_once('=')
                .map_or((word, None), |(flag, value)| (flag, Some(value)));
            let Some(arg) = flag_of(command, flag) else {
                return Some(format!("{} has no flag {flag}", name(&said)));
            };
            if arg.get_action().takes_values() && value.is_none() {
                words.next_if(|next| !next.starts_with('-'));
            }
        } else if let Some(subcommand) = command.find_subcommand(word) {
            command = subcommand;
            said.push(word);
        } else if command.get_positionals().next().is_none() {
            let kind = if command.has_subcommands() {
                "subcommand"
            } else {
                "argument"
            };
            return Some(format!("{} has no {kind} {word}", name(&said)));
        }
    }
    None
}

fn name(said: &[&str]) -> String {
    if said.is_empty() {
        String::from(FACTORY)
    } else {
        said.join(" ")
    }
}

fn flag_of<'a>(command: &'a Command, flag: &str) -> Option<&'a Arg> {
    command
        .get_arguments()
        .find(|arg| match flag.strip_prefix("--") {
            Some(long) => {
                arg.get_long() == Some(long)
                    || arg
                        .get_all_aliases()
                        .is_some_and(|aliases| aliases.contains(&long))
            }
            None => arg
                .get_short()
                .is_some_and(|short| flag[1..].starts_with(short)),
        })
}

fn shell_words(phrase: &str) -> Vec<&str> {
    let mut quoted = false;
    phrase
        .split(|c: char| {
            quoted ^= c == '"';
            c.is_whitespace() && !quoted
        })
        .filter(|word| !word.is_empty())
        .collect()
}

#[test]
fn a_phrase_must_name_a_subcommand_and_flags_that_exist() {
    let mut factory = Command::new(FACTORY)
        .arg(clap::arg!(--json).global(true))
        .subcommand(
            Command::new("report")
                .subcommand(Command::new("tools").arg(clap::arg!(--since <WHEN>).alias("from"))),
        )
        .subcommand(Command::new("show").arg(clap::arg!(<ID>)))
        .subcommand(Command::new("down").arg(clap::arg!(-n --note <WHY>)));
    factory.build();
    for passes in [
        "<factory>",
        "<factory> --help",
        "report",
        "report tools --since",
        "report tools --since=7d --json",
        "report tools --from 7d",
        "--json",
        "show",
        "show 4",
        "down --note \"two words\"",
        "down -n why",
        "claude -p",
        "reports tools",
    ] {
        assert_eq!(fault(&factory, passes), None, "{passes}");
    }
    for (refused, why) in [
        ("<factory> reports", "<factory> has no subcommand reports"),
        ("<factory> --jsn", "<factory> has no flag --jsn"),
        ("report tool", "report has no subcommand tool"),
        ("report --since 7d", "report has no flag --since"),
        (
            "report tools --sinse 7d",
            "report tools has no flag --sinse",
        ),
        ("report tools week", "report tools has no argument week"),
        ("down -x", "down has no flag -x"),
    ] {
        assert_eq!(fault(&factory, refused).as_deref(), Some(why));
    }
}
