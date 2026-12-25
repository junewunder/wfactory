use std::path::Path;

use wf::report::shell::Ran;

const ENDS_THE_FLAGS: &str = "--";
const RUNS_A_MODULE: &str = "-m";
const PYTHON: &str = "python";
const UVX: &str = "uvx";
const DRY_RUN: &str = "--dry-run";
const SAYS_NO: &str = "false";

struct Tool {
    program: &'static str,
    take_the_next_word: &'static [&'static str],
    only_show: &'static [&'static str],
}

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
const NPM: Tool = Tool {
    program: "npm",
    take_the_next_word: &[
        "-C",
        "-w",
        "--access",
        "--cache",
        "--loglevel",
        "--otp",
        "--prefix",
        "--provenance-file",
        "--registry",
        "--scope",
        "--tag",
        "--userconfig",
        "--workspace",
    ],
    only_show: &[DRY_RUN, "--help", "-h"],
};
const CARGO: Tool = Tool {
    program: "cargo",
    take_the_next_word: &[
        "-C",
        "-F",
        "-Z",
        "-j",
        "-p",
        "--color",
        "--config",
        "--exclude",
        "--features",
        "--index",
        "--jobs",
        "--manifest-path",
        "--package",
        "--registry",
        "--target",
        "--target-dir",
        "--token",
    ],
    only_show: &[DRY_RUN, "-n", "--help", "-h"],
};
const UV: Tool = Tool {
    program: "uv",
    take_the_next_word: &[
        "-C",
        "-P",
        "-b",
        "-c",
        "-f",
        "-i",
        "-p",
        "-t",
        "-u",
        "-w",
        "--allow-insecure-host",
        "--build-constraints",
        "--cache-dir",
        "--check-url",
        "--color",
        "--config-file",
        "--config-setting",
        "--config-settings-package",
        "--constraints",
        "--default-index",
        "--directory",
        "--env-file",
        "--exclude-newer",
        "--exclude-newer-package",
        "--extra",
        "--extra-index-url",
        "--find-links",
        "--fork-strategy",
        "--from",
        "--group",
        "--index",
        "--index-strategy",
        "--index-url",
        "--keyring-provider",
        "--link-mode",
        "--no-binary-package",
        "--no-build-isolation-package",
        "--no-build-package",
        "--no-editable-package",
        "--no-extra",
        "--no-group",
        "--no-sources-package",
        "--only-group",
        "--overrides",
        "--package",
        "--password",
        "--prerelease",
        "--prerelease-package",
        "--project",
        "--publish-url",
        "--python",
        "--python-platform",
        "--refresh-package",
        "--reinstall-package",
        "--resolution",
        "--token",
        "--torch-backend",
        "--trusted-publishing",
        "--upgrade-group",
        "--upgrade-package",
        "--username",
        "--with",
        "--with-editable",
        "--with-requirements",
    ],
    only_show: &[DRY_RUN, "--help", "-h"],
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

#[derive(Default)]
struct Words<'a> {
    operands: Vec<&'a str>,
    flags: Vec<(&'a str, Option<&'a str>)>,
}

impl<'a> Words<'a> {
    fn of(tool: &Tool, args: &'a [String]) -> Words<'a> {
        let mut words = Words::default();
        let mut rest = args.iter().map(String::as_str);
        while let Some(word) = rest.next() {
            if word == ENDS_THE_FLAGS {
                words.operands.extend(rest.by_ref());
            } else if word.starts_with("--") {
                let (name, mut value) = match word.split_once('=') {
                    Some((name, value)) => (name, Some(value)),
                    None => (word, None),
                };
                if value.is_none() && tool.take_the_next_word.contains(&name) {
                    value = rest.next();
                }
                words.flags.push((name, value));
            } else if word.len() > 1 && word.starts_with('-') {
                words.read_letters(tool, word, &mut rest);
            } else {
                words.operands.push(word);
            }
        }
        words
    }

    fn read_letters(
        &mut self,
        tool: &Tool,
        word: &'a str,
        rest: &mut impl Iterator<Item = &'a str>,
    ) {
        for (at, letter) in word.char_indices().skip(1) {
            let after = &word[at + letter.len_utf8()..];
            let known = |among: &[&'static str]| {
                among.iter().copied().find(|flag| {
                    flag.strip_prefix('-') == Some(&word[at..word.len() - after.len()])
                })
            };
            if let Some(flag) = known(tool.take_the_next_word) {
                let value = if after.is_empty() {
                    rest.next()
                } else {
                    Some(after.trim_start_matches('='))
                };
                self.flags.push((flag, value));
                return;
            }
            if let Some(flag) = known(tool.only_show) {
                self.flags.push((flag, None));
            }
        }
    }

    fn is_on(&self, flag: &str) -> bool {
        self.flags
            .iter()
            .rev()
            .find(|(name, _)| *name == flag)
            .is_some_and(|(_, value)| *value != Some(SAYS_NO))
    }

    fn values(&self, flags: &[&str]) -> impl Iterator<Item = &'a str> {
        self.flags
            .iter()
            .filter(|(name, _)| flags.contains(name))
            .filter_map(|(_, value)| *value)
    }
}

pub fn makes_something_public(ran: &Ran) -> bool {
    let (program, args) = behind_python(ran);
    let Some(tool) = [GH, NPM, CARGO, UV, TWINE]
        .into_iter()
        .find(|tool| tool.program == program || (program == UVX && tool.program == UV.program))
    else {
        return false;
    };
    let words = Words::of(&tool, args);
    if tool.only_show.iter().any(|flag| words.is_on(flag)) {
        return false;
    }
    let operands = match words.operands.as_slice() {
        [toolchain, rest @ ..] if program == CARGO.program && toolchain.starts_with('+') => rest,
        operands => operands,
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

fn behind_python(ran: &Ran) -> (&str, &[String]) {
    match ran.args.as_slice() {
        [flag, module, rest @ ..] if flag == RUNS_A_MODULE && ran.program.starts_with(PYTHON) => {
            (module, rest)
        }
        args => (&ran.program, args),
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
