#[test]
fn a_factory_has_a_lane_and_every_wf_command_and_plain_wf_has_no_lane() {
    use clap::Parser;

    use super::{Cli, Command, FactoryCli, FactoryCommand, TrackerCommand};
    let lane = FactoryCli::try_parse_from(["toy", "lane", "--name", "n", "--until-empty"]).unwrap();
    let FactoryCommand::Lane(args) = lane.command else {
        panic!("{lane:?}");
    };
    assert_eq!(
        (args.name.as_str(), args.once, args.until_empty, args.idle),
        ("n", false, true, None)
    );
    let listed = FactoryCli::try_parse_from(["toy", "tracker", "list"]).unwrap();
    assert!(matches!(
        listed.command,
        FactoryCommand::Wf(Command::Tracker(TrackerCommand::List(_)))
    ));
    assert!(
        FactoryCli::try_parse_from(["toy", "lane", "--name", "n", "--once", "--until-empty"])
            .is_err()
    );
    assert!(Cli::try_parse_from(["wf", "lane", "--name", "n"]).is_err());
    let lander = FactoryCli::try_parse_from(["toy", "lander", "--until-empty"]).unwrap();
    assert!(matches!(
        lander.command,
        FactoryCommand::Lander(super::LanderArgs {
            until_empty: true,
            once: false,
            ..
        })
    ));
    assert!(Cli::try_parse_from(["wf", "lander"]).is_err());
    let scoped = FactoryCli::try_parse_from(["toy", "lander", "--scope", "zelda"]).unwrap();
    assert!(matches!(
        scoped.command,
        FactoryCommand::Lander(super::LanderArgs { scope: Some(ref scope), .. }) if scope == "zelda"
    ));
}

fn sentences_run_together(help: &str) -> Vec<&str> {
    help.split_whitespace()
        .filter(|word| {
            word.as_bytes().windows(3).any(|three| {
                (three[0].is_ascii_lowercase() || three[0] == b')')
                    && three[1] == b'.'
                    && three[2].is_ascii_uppercase()
            })
        })
        .collect()
}

#[test]
fn every_command_help_has_a_space_between_sentences() {
    use clap::CommandFactory;

    assert_eq!(
        sentences_run_together("up to its next session.A mixed factory waits."),
        ["session.A"]
    );
    let mut commands = vec![super::Cli::command(), super::FactoryCli::command()];
    while let Some(mut command) = commands.pop() {
        let help = command.render_long_help().to_string();
        let joined = sentences_run_together(&help);
        assert!(
            joined.is_empty(),
            "Put a space after the full stop in the help of {}: {joined:?}",
            command.get_name()
        );
        commands.extend(command.get_subcommands().cloned());
    }
}

#[test]
fn every_help_that_names_the_hook_handlers_names_the_guards_start_lines_and_issue_news_too() {
    use clap::CommandFactory;

    let what_to_use_instead = include_str!("../../by-hand.txt").trim_end();
    let mut commands = vec![super::FactoryCli::command()];
    let mut naming = Vec::new();
    while let Some(mut command) = commands.pop() {
        let help = command
            .render_long_help()
            .to_string()
            .replace(what_to_use_instead, "");
        if help.contains("on_hook") {
            assert!(
                [
                    "Factory::guard",
                    "Factory::start_line",
                    "Factory::tells_of_named_issues"
                ]
                .iter()
                .all(|carried| help.contains(carried)),
                "Say in the help of {} what guards, start lines and issue news do too: the same hooks carry Factory::on_hook, Factory::guard, Factory::start_line and Factory::tells_of_named_issues",
                command.get_name()
            );
            naming.push(command.get_name().to_owned());
        }
        commands.extend(command.get_subcommands().cloned());
    }
    naming.sort();
    assert_eq!(naming, ["hook", "mcp"]);
}

#[test]
fn the_help_of_up_and_of_doctor_names_the_git_that_lanes_need_and_the_one_checks_need() {
    let shown = |(major, minor): (u32, u32)| format!("{major}.{minor}");
    for command in ["up", "doctor"] {
        let help = help_below(command);
        for needed in [git_places::OLDEST_GIT, git_places::OLDEST_GIT_FOR_LANES] {
            assert!(help.contains(&shown(needed)), "{command}: {needed:?}");
        }
    }
}

fn news_help() -> String {
    help_below("news")
}

fn help_below(command: &str) -> String {
    use clap::CommandFactory;

    super::FactoryCli::command()
        .find_subcommand(command)
        .and_then(clap::Command::get_after_help)
        .unwrap()
        .to_string()
}

#[test]
fn the_news_help_lists_every_kind_by_its_json_name_with_its_tier() {
    let help = news_help();
    let listed: Vec<(&str, &str)> = help
        .lines()
        .filter_map(|line| line.strip_prefix("  ")?.split_once("): "))
        .map(|(named, told_when)| {
            assert!(!told_when.is_empty(), "{named} says nothing");
            named.split_once(" (").unwrap()
        })
        .collect();
    let json = |value: serde_json::Value| value.as_str().unwrap().to_owned();
    let kinds: Vec<(String, String)> = tracker::NewsKind::ALL
        .into_iter()
        .map(|kind| {
            let name = json(serde_json::to_value(kind).unwrap());
            assert_eq!(name, kind.name());
            (name, json(serde_json::to_value(kind.tier()).unwrap()))
        })
        .collect();
    let kinds: Vec<(&str, &str)> = kinds
        .iter()
        .map(|(name, tier)| (name.as_str(), tier.as_str()))
        .collect();
    assert_eq!(listed, kinds);
    assert!(help.contains("refuses the sign-in"), "{help}");
    assert!(
        help.contains("A factory can move a kind to the other tier"),
        "{help}"
    );
}

#[test]
fn the_news_help_names_every_field_of_an_item() {
    use jiff::Timestamp;

    let at = Timestamp::UNIX_EPOCH;
    let text = || Some(String::new());
    let item = tracker::NewsItem {
        kind: tracker::NewsKind::ConflictsAgain,
        at,
        unit: Some(tracker::UnitId(1)),
        title: text(),
        question: text(),
        waiting: Some(1),
        run: Some(tracker::RunId(1)),
        lane: text(),
        commit: text(),
        lanes: Some(Vec::new()),
        until: Some(at),
        incident: Some(1),
        cause: Some(tracker::Cause::Network),
        units: Some(Vec::new()),
        held_before: Some(1),
        requeued: Some(tracker::Requeued {
            actor: String::new(),
            at,
            note: String::new(),
        }),
        test: text(),
        job: Some(jobs::JobId(1)),
        pull_request: Some(1),
        files: Some(Vec::new()),
        check: text(),
        pull_requests: Some(Vec::new()),
        failures: Some(Vec::new()),
        output: Some(std::path::PathBuf::new()),
        planned_command: Some(1),
        keeper: text(),
        says: String::new(),
    };
    let shown = serde_json::to_value(item).unwrap();
    let help = news_help();
    let (_, fields) = help.split_once("each item has").unwrap();
    let named: Vec<&str> = fields
        .split(|letter: char| !letter.is_ascii_alphanumeric() && letter != '_')
        .collect();
    let missing: Vec<&String> = shown
        .as_object()
        .unwrap()
        .keys()
        .filter(|field| !named.contains(&field.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "Name each field of a news item after \"each item has\" in the help of news, where a script learns what the JSON holds: {missing:?} is missing"
    );
}

fn without_help(command: &clap::Command, path: &str) -> Vec<String> {
    let blank = |text: Option<&clap::builder::StyledStr>| {
        text.is_none_or(|text| text.to_string().trim().is_empty())
    };
    let arguments = command
        .get_arguments()
        .filter(|argument| !argument.is_hide_set() && blank(argument.get_help()))
        .map(|argument| format!("{path}: the argument {} has no help", argument.get_id()));
    let subcommands = command
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set())
        .flat_map(|sub| {
            let path = format!("{path} {}", sub.get_name());
            let mut found = without_help(sub, &path);
            if blank(sub.get_about()) {
                found.push(format!("{path} has no about"));
            }
            found
        });
    arguments.chain(subcommands).collect()
}

#[test]
fn every_visible_command_has_an_about_and_every_visible_argument_a_help() {
    use clap::CommandFactory;

    for (name, command) in [
        ("wf", super::Cli::command()),
        ("<factory>", super::FactoryCli::command()),
    ] {
        let found = without_help(&command, name);
        assert!(
            found.is_empty(),
            "Say in about when to use each command, and in help what each argument takes:\n{}",
            found.join("\n")
        );
    }
}

#[test]
fn the_help_walk_names_what_is_visible_at_any_depth_and_skips_what_is_hidden() {
    use clap::{Arg, Command};

    let fixture = |argument: Arg| {
        Command::new("f")
            .subcommand(Command::new("keep").hide(true).arg(Arg::new("unseen")))
            .subcommand(
                Command::new("tally")
                    .about("Use it to count units")
                    .subcommand(
                        Command::new("list")
                            .about("Use it to list the counts")
                            .arg(Arg::new("effect").hide(true))
                            .arg(argument),
                    ),
            )
    };
    let kind = Arg::new("kind").long("kind");
    assert!(without_help(&fixture(kind.clone().help("Only this kind")), "f").is_empty());
    assert_eq!(
        without_help(&fixture(kind), "f"),
        ["f tally list: the argument kind has no help"]
    );
    let undescribed = Command::new("f").subcommand(
        Command::new("tally")
            .about("Use it to count units")
            .subcommand(Command::new("list")),
    );
    assert_eq!(
        without_help(&undescribed, "f"),
        ["f tally list has no about"]
    );
}

fn sharing_a_name_with_a_global_option(command: &clap::Command) -> Vec<String> {
    fn names(arg: &clap::Arg) -> Vec<String> {
        let longs = arg
            .get_long()
            .into_iter()
            .chain(arg.get_all_aliases().unwrap_or_default());
        let shorts = arg
            .get_short()
            .into_iter()
            .chain(arg.get_all_short_aliases().unwrap_or_default());
        std::iter::once(format!("the id {}", arg.get_id()))
            .chain(longs.map(|long| format!("--{long}")))
            .chain(shorts.map(|short| format!("-{short}")))
            .collect()
    }
    fn walk(command: &clap::Command, above: &str, taken: &[String], shared: &mut Vec<String>) {
        for below in command.get_subcommands() {
            let path = format!("{above} {}", below.get_name());
            shared.extend(
                below
                    .get_arguments()
                    .flat_map(names)
                    .filter(|name| taken.contains(name))
                    .map(|name| format!("{path}: {name}")),
            );
            walk(below, &path, taken, shared);
        }
    }
    let taken: Vec<String> = command
        .get_arguments()
        .filter(|arg| arg.is_global_set())
        .flat_map(names)
        .collect();
    let mut shared = Vec::new();
    walk(command, command.get_name(), &taken, &mut shared);
    shared
}

#[test]
fn no_command_has_an_argument_that_shares_a_name_with_a_global_option() {
    use clap::{Arg, Command, CommandFactory};

    let on = Arg::new("on").long("on").short('o').global(true);
    let clashing = Command::new("f").arg(on).subcommand(
        Command::new("tracker")
            .subcommand(Command::new("need").arg(Arg::new("on")))
            .subcommand(Command::new("add").arg(Arg::new("day").long("day").alias("on")))
            .subcommand(Command::new("list").arg(Arg::new("order").short('o'))),
    );
    assert_eq!(
        sharing_a_name_with_a_global_option(&clashing),
        [
            "f tracker need: the id on",
            "f tracker add: --on",
            "f tracker list: -o"
        ]
    );
    let picks_what_is_listed = [
        "wf report decisions: the id by",
        "wf report decisions: --by",
    ];
    let remove_on_this_machine = ["wf remove: the id sent-to-machine", "wf remove: --machine"];
    for (command, expected) in [
        (super::Cli::command(), &[][..]),
        (super::FactoryCli::command(), &remove_on_this_machine[..]),
    ] {
        let mut shared = sharing_a_name_with_a_global_option(&command);
        shared.retain(|name| !picks_what_is_listed.contains(&name.as_str()));
        assert_eq!(
            shared,
            expected,
            "clap reads these as the global option of that name: rename the global option or the argument:\n{}",
            shared.join("\n")
        );
    }
}

#[test]
fn remove_uses_the_factorys_machine_option_only_when_it_has_no_name() {
    use super::{Cli, Command, FactoryCli, FactoryCommand};
    use clap::{CommandFactory, Parser};

    for (words, expected) in [
        (&["wf", "remove"][..], None),
        (&["wf", "remove", "--machine", "--yes"][..], Some("")),
    ] {
        let plain = Cli::try_parse_from(words).unwrap();
        let factory = FactoryCli::try_parse_from(words).unwrap();
        let Command::Remove(one) = plain.command else {
            panic!("expected wf remove");
        };
        let FactoryCommand::Wf(Command::Remove(other)) = factory.command else {
            panic!("expected the factory's remove");
        };
        assert_eq!(one.machine.as_deref(), expected);
        assert_eq!(other.machine.as_deref(), expected);
    }
    assert!(Cli::try_parse_from(["wf", "remove", "--machine", "elsewhere"]).is_err());
    let words = ["wf", "remove", "--machine", &os::machine_name(), "--yes"]
        .into_iter()
        .map(std::ffi::OsString::from)
        .collect();
    let crate::on_machine::Runs::Here(local) =
        crate::on_machine::run("toy", FactoryCli::command, words).unwrap()
    else {
        panic!("a command for this machine must run here");
    };
    assert_eq!(local, ["wf", "remove", "--yes"]);
}
