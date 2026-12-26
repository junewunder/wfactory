use crate::arguments::{self, Options, Takes};
use crate::paths;

type Wrapper = (&'static [&'static str], &'static [&'static str]);

const WRAPPERS: &[Wrapper] = &[
    (
        &["sudo"],
        &[
            "-u",
            "--user",
            "-g",
            "--group",
            "-h",
            "--host",
            "-p",
            "--prompt",
            "-C",
            "--close-from",
            "-D",
            "--chdir",
            "-R",
            "--chroot",
            "-r",
            "--role",
            "-t",
            "--type",
            "-T",
            "--command-timeout",
            "-U",
            "--other-user",
        ],
    ),
    (
        &["env"],
        &["-u", "--unset", "-C", "--chdir", "-S", "--split-string"],
    ),
    (&["time"], &["-f", "--format", "-o", "--output"]),
    (&["exec"], &["-a"]),
    (&["command"], &[]),
    (&["nohup"], &[]),
    (&["nice"], &["-n", "--adjustment"]),
    (&["timeout"], &["-k", "--kill-after", "-s", "--signal"]),
    (
        &["xargs"],
        &[
            "-a",
            "--arg-file",
            "-d",
            "--delimiter",
            "-E",
            "-I",
            "-L",
            "--max-lines",
            "-n",
            "--max-args",
            "-P",
            "--max-procs",
            "-s",
            "--max-chars",
        ],
    ),
    (&["then"], &[]),
    (&["do"], &[]),
    (&["else"], &[]),
    (&["elif"], &[]),
    (&["if"], &[]),
    (&["while"], &[]),
    (&["until"], &[]),
    (&["!"], &[]),
    (&["{"], &[]),
    (&["npx"], NPX),
    (&["bunx"], &["-p", "--package"]),
    (&["cross-env"], &[]),
    (&["cross-env-shell"], &[]),
    (&["dotenv"], &["-e", "-v", "-c", "-p", "-f", "--file"]),
    (&["uvx"], UV),
    (
        &["pipx", "run"],
        &["--spec", "--python", "--pip-args", "-i", "--index-url"],
    ),
    (&["uv", "run"], UV),
    (&["uv", "tool", "run"], UV),
    (
        &["poetry", "run"],
        &["-C", "--directory", "-P", "--project"],
    ),
    (&["pdm", "run"], &["-p", "--project"]),
    (&["pipenv", "run"], &["--python"]),
    (&["rye", "run"], &["--pyproject"]),
    (
        &["coverage", "run"],
        &[
            "--concurrency",
            "--context",
            "--data-file",
            "--include",
            "--omit",
            "--rcfile",
            "--source",
        ],
    ),
    (&["bundle", "exec"], &["--gemfile"]),
    (&["go", "tool"], &["-C"]),
];
const NPX: &[&str] = &[
    "-p",
    "--package",
    "-w",
    "--workspace",
    "-c",
    "--call",
    "--prefix",
    "--cwd",
    "-C",
    "--dir",
];
const UV: &[&str] = &[
    "--cache-dir",
    "--config-file",
    "--default-index",
    "--directory",
    "--env-file",
    "--extra",
    "--from",
    "--group",
    "--index",
    "--index-url",
    "--no-extra",
    "--no-group",
    "--only-group",
    "-p",
    "--package",
    "--project",
    "--python",
    "--with",
    "--with-editable",
    "--with-requirements",
];
const PYTHONS: &[&str] = &["python", "python3", "python2"];

pub enum Wrapped<'a> {
    Command(&'a [String]),
    Text(String),
}

pub fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn text_in(options: &Options<'_>, flags: &[&str], rest: &[String]) -> Option<String> {
    let text = options.value(flags)?;
    Some(format!("{text} {}", rest.join(" ")))
}

pub fn run_by_a_package_manager(words: &[String]) -> (Wrapped<'_>, Option<&str>) {
    let (options, rest) = arguments::leading(words, Takes::a_value(NPX));
    let wrapped = match text_in(&options, &["-c", "--call"], rest) {
        Some(text) => Wrapped::Text(text),
        None => Wrapped::Command(rest),
    };
    (
        wrapped,
        options.value(&["--prefix", "--cwd", "-C", "--dir"]),
    )
}

fn inside<'a>(
    words: &'a [String],
    (names, take_a_value): &Wrapper,
) -> Option<(Wrapped<'a>, Option<&'a str>)> {
    let (first, mut given) = words.split_first()?;
    let (program, below) = names.split_first()?;
    if paths::file_name(first) != *program {
        return None;
    }
    if *program == "npx" {
        let (wrapped, _) = run_by_a_package_manager(given);
        return Some((wrapped, None));
    }
    let changes_directory: &[&str] = match *program {
        "env" => &["-C", "--chdir"],
        "sudo" => &["-D", "--chdir"],
        "uv" | "uvx" => &["--directory"],
        "poetry" => &["-C", "--directory"],
        "go" => &["-C"],
        _ => &[],
    };
    let mut directory = None;
    for name in below {
        let (options, rest) = arguments::leading(given, Takes::a_value(take_a_value));
        directory = options.value(changes_directory).or(directory);
        let (next, after) = rest.split_first()?;
        if next != name {
            return None;
        }
        given = after;
    }
    let (options, rest) = arguments::leading(given, Takes::a_value(take_a_value));
    let directory = options.value(changes_directory).or(directory);
    let wrapped = match *program {
        "command" if options.has(&["-v", "-V"]) => Wrapped::Command(&[]),
        "cross-env-shell" => Wrapped::Text(rest.join(" ")),
        "env" => match text_in(&options, &["-S", "--split-string"], rest) {
            Some(text) => Wrapped::Text(text),
            None => Wrapped::Command(rest),
        },
        "timeout" => Wrapped::Command(rest.get(1..).unwrap_or(&[])),
        "dotenv" => match given.iter().position(|word| word == "--") {
            Some(ends) => Wrapped::Command(&given[ends + 1..]),
            None => Wrapped::Command(rest),
        },
        _ => Wrapped::Command(rest),
    };
    Some((wrapped, directory))
}

fn python_module(words: &[String]) -> Option<&[String]> {
    let (first, given) = words.split_first()?;
    let program = paths::file_name(first);
    if !PYTHONS.contains(&program) {
        return None;
    }
    let at = given.iter().position(|word| word == "-m")?;
    let (_, before) = arguments::leading(&given[..at], Takes::by(program));
    before.is_empty().then(|| &given[at + 1..])
}

pub fn unwrapped(mut words: &[String]) -> (Wrapped<'_>, Vec<&str>) {
    let mut directories = Vec::new();
    while let Some(first) = words.first() {
        if is_assignment(first) {
            words = &words[1..];
        } else if let Some(module) = python_module(words) {
            words = module;
        } else if let Some((wrapped, directory)) =
            WRAPPERS.iter().find_map(|wrapper| inside(words, wrapper))
        {
            directories.extend(directory);
            match wrapped {
                Wrapped::Command(within) => words = within,
                text => return (text, directories),
            }
        } else {
            break;
        }
    }
    (Wrapped::Command(words), directories)
}
