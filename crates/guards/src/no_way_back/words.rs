use std::path::Path;

use wf::report::shell::Ran;

use crate::tool_words::{CARGO, NPM, Tool, UV, Words, behind_python};

const UVX: &str = "uvx";

const GH: Tool = Tool {
    program: "gh",
    take_the_next_word: &[
        "-F",
        "-H",
        "-R",
        "-X",
        "-d",
        "-f",
        "-g",
        "-h",
        "-l",
        "-n",
        "-p",
        "-q",
        "-r",
        "-s",
        "-t",
        "--add-topic",
        "--cache",
        "--default-branch",
        "--desc",
        "--description",
        "--discussion-category",
        "--field",
        "--filename",
        "--gitignore",
        "--header",
        "--homepage",
        "--hostname",
        "--input",
        "--jq",
        "--license",
        "--method",
        "--notes",
        "--notes-file",
        "--notes-start-tag",
        "--preview",
        "--raw-field",
        "--remote",
        "--remove-topic",
        "--repo",
        "--source",
        "--target",
        "--team",
        "--template",
        "--title",
        "--visibility",
    ],
    only_show: &["--help"],
};
const TWINE: Tool = Tool {
    program: "twine",
    take_the_next_word: &[
        "-c",
        "-i",
        "-p",
        "-r",
        "-u",
        "--cert",
        "--client-cert",
        "--comment",
        "--config-file",
        "--identity",
        "--password",
        "--repository",
        "--repository-url",
        "--sign-with",
        "--username",
    ],
    only_show: &["--help", "-h"],
};

pub fn makes_something_public(ran: &Ran) -> bool {
    let (program, args) = behind_python(ran);
    let Some(tool) = [GH, NPM, CARGO, UV, TWINE]
        .into_iter()
        .find(|tool| tool.program == program || (program == UVX && tool.program == UV.program))
    else {
        return false;
    };
    let words = Words::of(&tool, args);
    if words.only_shows(&tool) {
        return false;
    }
    let operands = if program == CARGO.program {
        words.operands_after_a_toolchain()
    } else {
        &words.operands
    };
    match (program, operands) {
        ("gh", ["repo", "create" | "new", ..]) => words.is_on("--public"),
        ("gh", ["repo", "edit", ..]) => words.values(&["--visibility"]).next().is_some(),
        ("gh", ["gist" | "release", "create" | "new", ..]) => !words.is_on("-h"),
        ("npm" | "cargo" | "uv", ["publish", ..]) | ("twine", ["upload", ..]) => true,
        ("uv", ["run" | "tool", ..]) | ("uvx", _) => operands
            .windows(2)
            .any(|pair| is_twine_of_any_version(pair[0]) && pair[1] == "upload"),
        ("gh", ["api", endpoint, ..]) => {
            is_a_repository(endpoint)
                && words
                    .values(&["-f", "-F", "--field", "--raw-field"])
                    .any(|field| field.starts_with("visibility=") || field.starts_with("private="))
        }
        _ => false,
    }
}

fn is_twine_of_any_version(package: &str) -> bool {
    package.split('@').next() == Some(TWINE.program)
}

fn is_a_repository(endpoint: &str) -> bool {
    let parts: Vec<&str> = endpoint.trim_matches('/').split('/').collect();
    matches!(parts[..], ["repos", _, _])
}

pub fn is_listed(ran: &Ran, commands: &[&str]) -> bool {
    let (program, args) = match ran.file_given_to_a_shell_and_its_args() {
        Some((file, args)) => (file_name(file), args),
        None => (ran.program.as_str(), ran.args.as_slice()),
    };
    commands.iter().any(|command| {
        let mut words = command.split_whitespace();
        let is_the_program = words
            .next()
            .is_some_and(|wanted| file_name(wanted) == program);
        let mut given = args.iter().flat_map(|word| with_its_value_apart(word));
        is_the_program
            && words
                .flat_map(with_its_value_apart)
                .all(|wanted| given.any(|word| word == wanted))
    })
}

fn with_its_value_apart(word: &str) -> impl Iterator<Item = &str> {
    let (word, value) = match word.split_once('=') {
        Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
        _ => (word, None),
    };
    std::iter::once(word).chain(value)
}

fn file_name(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
}
