use std::path::Path;

use wf::report::shell::{Ran, RanIn};

use super::places::{
    NAME_THE_ACTIVE_ENVIRONMENT, ProjectsPlaces, is_an_environment_pip_is_given,
    is_an_environments_program, tells_of_an_environment,
};
use crate::tool_words::{CARGO, NPM, Tool, UV, Words, behind_python};

const FETCHES: [&str; 2] = ["curl", "wget"];
const HELP: [&str; 4] = ["--help", "-h", "--version", "--dry-run"];
const FOLDERS_PIP_IS_GIVEN: [&str; 4] = ["--target", "-t", "--prefix", "--root"];
const PACMAN: [&str; 3] = ["pacman", "paru", "yay"];
const PACMAN_ONLY_LOOKS: [char; 8] = ['g', 'h', 'i', 'l', 'p', 's', 'w', 'c'];

const PNPM: Tool = Tool {
    program: "pnpm",
    take_the_next_word: &["-C", "-F", "--dir", "--filter", "--global-dir"],
    only_show: &HELP,
};
const YARN: Tool = Tool {
    program: "yarn",
    take_the_next_word: &["--cwd", "--prefix", "--global-folder"],
    only_show: &HELP,
};
const BUN: Tool = Tool {
    program: "bun",
    take_the_next_word: &["-c", "--config", "--cwd", "--registry"],
    only_show: &HELP,
};
const PIP: Tool = Tool {
    program: "pip",
    take_the_next_word: &[
        "-c",
        "-e",
        "-f",
        "-i",
        "-r",
        "-t",
        "--cache-dir",
        "--constraint",
        "--editable",
        "--extra-index-url",
        "--find-links",
        "--index-url",
        "--log",
        "--prefix",
        "--proxy",
        "--python",
        "--requirement",
        "--root",
        "--target",
        "--timeout",
        "--trusted-host",
    ],
    only_show: &HELP,
};
const PIPX: Tool = Tool {
    program: "pipx",
    take_the_next_word: &["--index-url", "--pip-args", "--python", "--suffix"],
    only_show: &HELP,
};

struct System {
    tool: Tool,
    installs: &'static [&'static str],
}

const fn system(
    program: &'static str,
    take_the_next_word: &'static [&'static str],
    only_show: &'static [&'static str],
    installs: &'static [&'static str],
) -> System {
    System {
        tool: Tool {
            program,
            take_the_next_word,
            only_show,
        },
        installs,
    }
}

const APT_TAKES: &[&str] = &[
    "-a",
    "-c",
    "-o",
    "-t",
    "--config-file",
    "--option",
    "--target-release",
];
const APT_SHOWS: &[&str] = &[
    "-h",
    "-s",
    "--help",
    "--version",
    "--dry-run",
    "--just-print",
    "--no-act",
    "--print-uris",
    "--recon",
    "--simulate",
];
const APT_INSTALLS: &[&str] = &[
    "install",
    "reinstall",
    "upgrade",
    "full-upgrade",
    "dist-upgrade",
    "build-dep",
];
const DNF_TAKES: &[&str] = &[
    "-c",
    "-x",
    "--config",
    "--exclude",
    "--repo",
    "--enablerepo",
];
const DNF_SHOWS: &[&str] = &["-h", "--help", "--version", "--assumeno", "--downloadonly"];
const DNF_INSTALLS: &[&str] = &[
    "install",
    "reinstall",
    "localinstall",
    "groupinstall",
    "upgrade",
    "update",
    "distro-sync",
];
const SYSTEMS: [System; 9] = [
    system(
        "brew",
        &["--appdir", "--file"],
        &["-h", "-n", "--help", "--dry-run"],
        &["install", "reinstall", "upgrade"],
    ),
    system("apt", APT_TAKES, APT_SHOWS, APT_INSTALLS),
    system("apt-get", APT_TAKES, APT_SHOWS, APT_INSTALLS),
    system("aptitude", APT_TAKES, APT_SHOWS, APT_INSTALLS),
    system("dnf", DNF_TAKES, DNF_SHOWS, DNF_INSTALLS),
    system("dnf5", DNF_TAKES, DNF_SHOWS, DNF_INSTALLS),
    system("yum", DNF_TAKES, DNF_SHOWS, DNF_INSTALLS),
    system(
        "zypper",
        &["-R", "-c", "--config", "--root"],
        &["-D", "-h", "--dry-run", "--help"],
        &["install", "in", "update", "up", "dist-upgrade", "dup"],
    ),
    system(
        "apk",
        &["-p", "-t", "--root", "--virtual"],
        &["-h", "-s", "--help", "--simulate"],
        &["add", "upgrade"],
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Node,
    Python,
    Cargo,
    System,
    WebScript,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    pub named: String,
    pub kind: Kind,
    pub goes_into_an_active_environment: bool,
}

pub fn for_the_machine(found: &RanIn, project: &ProjectsPlaces) -> Option<Install> {
    if found
        .runs_output_of
        .iter()
        .any(|ran| FETCHES.contains(&ran.program.as_str()))
    {
        return Some(Install {
            named: String::from("a script from the web given straight to an interpreter"),
            kind: Kind::WebScript,
            goes_into_an_active_environment: false,
        });
    }
    let (program, args) = behind_python(&found.ran);
    let install = |named: &str, kind| {
        Some(Install {
            named: named.to_owned(),
            kind,
            goes_into_an_active_environment: false,
        })
    };
    let holds = |folders: &[&str]| folders.iter().any(|at| project.holds(at, found));
    let set = |name: &str| found.variables.get(name).map(String::as_str);
    match program {
        "npm" => {
            let words = read(&NPM, args)?;
            let is_global = is_global(&words) || words.values(&["--location"]).eq(["global"]);
            let prefix: Vec<&str> = words
                .values(&["--prefix"])
                .chain(set("npm_config_prefix"))
                .chain(set("NPM_CONFIG_PREFIX"))
                .collect();
            let installs = ["install", "i", "in", "add", "update", "up", "upgrade"];
            if is_global && begins_with_one_of(&words, &installs) && !holds(&prefix) {
                return install("npm install -g", Kind::Node);
            }
            None
        }
        "pnpm" | "bun" => {
            let words = read(if program == "bun" { &BUN } else { &PNPM }, args)?;
            let installs = ["add", "install", "i", "update", "up", "upgrade"];
            if is_global(&words) && begins_with_one_of(&words, &installs) {
                return install(&format!("{program} add -g"), Kind::Node);
            }
            None
        }
        "yarn" => match read(&YARN, args)?.operands.as_slice() {
            ["global", "add" | "upgrade", ..] => install("yarn global add", Kind::Node),
            _ => None,
        },
        "uv" => {
            let words = read(&UV, args)?;
            match words.operands.as_slice() {
                ["tool", "install" | "upgrade", ..] => install("uv tool install", Kind::Python),
                ["pip", "install" | "sync", ..]
                    if words.is_on("--system")
                        && !holds(&words.values(&FOLDERS_PIP_IS_GIVEN).collect::<Vec<_>>()) =>
                {
                    install("uv pip install --system", Kind::Python)
                }
                _ => None,
            }
        }
        "pipx" => {
            let installs = [
                "install",
                "install-all",
                "inject",
                "upgrade",
                "upgrade-all",
                "reinstall",
            ];
            begins_with_one_of(&read(&PIPX, args)?, &installs)
                .then(|| install("pipx install", Kind::Python))?
        }
        "cargo" => {
            let words = read(&CARGO, args)?;
            let is_an_install = matches!(
                words.operands_after_a_toolchain(),
                ["install" | "binstall", ..]
            );
            let last_root = words.values(&["--root"]).last();
            let root = last_root
                .or_else(|| set("CARGO_INSTALL_ROOT"))
                .or_else(|| set("CARGO_HOME"));
            let stays = root.is_some_and(|root| project.holds(root, found));
            if is_an_install && !words.is_on("--list") && !stays {
                return install("cargo install", Kind::Cargo);
            }
            None
        }
        _ if is_pip(program) => {
            let words = read(&PIP, args)?;
            let typed = found.program_as_typed.as_str();
            let is_found_on_the_path = !typed.contains('/');
            let entered: Vec<bool> = NAME_THE_ACTIVE_ENVIRONMENT
                .into_iter()
                .filter_map(|name| Some(tells_of_an_environment(name, set(name)?)))
                .collect();
            let is_active =
                project.puts_an_environment_first(set("PATH"), found) || entered.contains(&true);
            let python = words.values(&["--python"]).last();
            let is_in_an_environment = match python {
                Some(python) => is_an_environment_pip_is_given(python),
                None => is_an_environments_program(typed) || (is_found_on_the_path && is_active),
            };
            let folders: Vec<&str> = words.values(&FOLDERS_PIP_IS_GIVEN).collect();
            if begins_with_one_of(&words, &["install"]) && !is_in_an_environment && !holds(&folders)
            {
                return Some(Install {
                    named: String::from("pip install outside an environment"),
                    kind: Kind::Python,
                    goes_into_an_active_environment: is_found_on_the_path
                        && !found.is_run_by_sudo
                        && python.is_none()
                        && entered.is_empty(),
                });
            }
            None
        }
        _ if PACMAN.contains(&program) => {
            pacman_installs(&found.ran).then(|| install(&format!("{program} -S"), Kind::System))?
        }
        _ => {
            let system = SYSTEMS.iter().find(|one| one.tool.program == program)?;
            let words = read(&system.tool, args)?;
            let installs = begins_with_one_of(&words, system.installs)
                || matches!(
                    (program, words.operands.as_slice()),
                    ("brew", ["bundle"] | ["bundle", "install", ..])
                        | ("dnf" | "dnf5" | "yum", ["group", "install", ..])
                );
            installs.then(|| install(&format!("{program} install"), Kind::System))?
        }
    }
}

fn read<'a>(tool: &Tool, args: &'a [String]) -> Option<Words<'a>> {
    let words = Words::of(tool, args);
    (!words.only_shows(tool)).then_some(words)
}

fn is_global(words: &Words<'_>) -> bool {
    words.is_on("-g") || words.is_on("--global")
}

fn begins_with_one_of(words: &Words<'_>, commands: &[&str]) -> bool {
    words
        .operands
        .first()
        .is_some_and(|command| commands.contains(command))
}

fn is_pip(program: &str) -> bool {
    program
        .strip_prefix(PIP.program)
        .is_some_and(|version| version.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

fn pacman_installs(ran: &Ran) -> bool {
    let has = |flag: &str| ran.args.iter().any(|arg| arg == flag);
    let names_something = ran.args.iter().any(|arg| !arg.starts_with('-'));
    let mut letters = ran
        .args
        .iter()
        .filter(|arg| !arg.starts_with("--"))
        .filter_map(|arg| arg.strip_prefix('-'));
    if has("--help") || has("--print") {
        return false;
    }
    has("--upgrade")
        || (has("--sync") && names_something && !has("--search") && !has("--info"))
        || letters.any(|letters| {
            let only_looks = letters.contains(PACMAN_ONLY_LOOKS);
            (letters.starts_with('U') && names_something)
                || (letters.starts_with('S')
                    && !only_looks
                    && (names_something || letters.contains('u')))
        })
}

pub fn names_a_checkouts_tools(text: &str) -> bool {
    text.lines()
        .map(str::trim)
        .any(|line| line.starts_with("[tools]") || line.starts_with("[tools."))
}

pub fn projects_way(kind: Kind, tools_file: Option<&Path>) -> String {
    let listed = tools_file.map(|file| {
        format!(
            "Add the tool to [tools] in {}, which shows in the diff and gives it to the next contributor too, and run mise install.",
            file.display()
        )
    });
    let of_the_language = match kind {
        Kind::Node => Some(
            "Use npm install --save-dev NAME, or the same with this project's own package manager, or npx NAME to run it once.",
        ),
        Kind::Python => Some(
            "Use uv add --dev NAME, or uvx NAME to run it once. Without uv, run python3 -m venv .venv && . .venv/bin/activate in the same call, before pip install.",
        ),
        Kind::Cargo => Some(
            "Use cargo add NAME for a library, cargo run for a program of this repository, or cargo install --root ./tools NAME for a program that stays in the project.",
        ),
        Kind::System => None,
        Kind::WebScript => Some(
            "Save the script and read it before anything runs it: curl -fsSL URL -o FILE, then read FILE and tell the person what it changes.",
        ),
    };
    let ways: Vec<String> = of_the_language
        .map(str::to_owned)
        .into_iter()
        .chain(listed)
        .collect();
    if ways.is_empty() {
        return String::from(
            "Look first for a form that stays in the project, such as npm install --save-dev, npx, uv add or uvx.",
        );
    }
    ways.join(" ")
}
