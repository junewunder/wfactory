use std::ffi::OsString;
use std::path::{Path, PathBuf};

use wf::guard::where_it_is_or_would_be;
use wf::report::shell::{RanIn, in_the_checkout_around};

use super::words::names_a_checkouts_tools;
use crate::patterns::without_dots;
use crate::switch_off::{checkout_around, named_by};

const HERE: [&str; 4] = ["$PWD", "${PWD}", "$(pwd)", "`pwd`"];
const TEMPORARY: [&str; 4] = ["/tmp", "/var/tmp", "/private/tmp", "/private/var/folders"];
const MADE_TO_BE_THROWN_AWAY: [&str; 3] = ["mktemp", "$TMPDIR", "${TMPDIR"];
const PROGRAMS_ARE_IN: [&str; 2] = ["/bin/", "/Scripts/"];
const OF_THE_MACHINE_OR_THE_PERSON: [&str; 7] = [
    "/usr",
    "/opt/homebrew",
    "/opt/local",
    "/home/linuxbrew/.linuxbrew",
    "~/.local",
    "$HOME/.local",
    "${HOME}/.local",
];
const KEEPS_THE_PERSONS_VERSIONS: [&str; 5] = [
    "/.pyenv/",
    "/.asdf/",
    "/mise/",
    "/Python.framework/",
    "/uv/python/",
];
const TOOLS_FILES: [&str; 5] = [
    "mise.toml",
    ".mise.toml",
    "mise/config.toml",
    ".config/mise.toml",
    ".config/mise/config.toml",
];
const LEFT_BY_A_CONTAINER: [&str; 2] = ["/.dockerenv", "/run/.containerenv"];
const SET_IN_A_CONTAINER: [&str; 3] = ["container", "REMOTE_CONTAINERS", "CODESPACES"];
const SET_IN_A_CI_RUN: [&str; 3] = ["CI", "GITHUB_ACTIONS", "BUILDKITE"];
const SAYS_NO: [&str; 3] = ["", "0", "false"];
const CONDAS_OWN: &str = "base";
const CONDA_IS_INSTALLED_AS: [&str; 6] = [
    "conda",
    "miniconda",
    "anaconda",
    "miniforge",
    "mambaforge",
    "micromamba",
];
const HOLDS_NAMED_ENVIRONMENTS: &str = "envs";
const VIRTUAL_ENV: &str = "VIRTUAL_ENV";
const CONDA_DEFAULT_ENV: &str = "CONDA_DEFAULT_ENV";
pub const NAME_THE_ACTIVE_ENVIRONMENT: [&str; 2] = [VIRTUAL_ENV, CONDA_DEFAULT_ENV];
const PROGRAMS_OF_THE_PERSON: [&str; 9] = [
    ".local",
    ".cargo",
    ".npm-global",
    ".nvm",
    ".volta",
    ".bun",
    ".deno",
    ".pyenv",
    ".asdf",
];

pub struct ProjectsPlaces {
    top: PathBuf,
    home: Option<PathBuf>,
}

impl ProjectsPlaces {
    pub fn around(folder: &Path) -> ProjectsPlaces {
        let folder = where_it_is_or_would_be(folder);
        ProjectsPlaces {
            top: checkout_around(&folder).unwrap_or(folder),
            home: std::env::home_dir(),
        }
    }

    fn is_below(&self, top: &Path, place: &Path) -> bool {
        let really = where_it_is_or_would_be(place);
        let Some(home) = &self.home else {
            return really.starts_with(top);
        };
        let is_the_persons = PROGRAMS_OF_THE_PERSON.iter().any(|folder| {
            let own = home.join(folder);
            let own_really = where_it_is_or_would_be(&own);
            let is_a_project_kept_there = top != own_really && top.starts_with(&own_really);
            (place.starts_with(&own) || really.starts_with(&own_really)) && !is_a_project_kept_there
        });
        let holds_the_home = where_it_is_or_would_be(home).starts_with(top);
        really.starts_with(top) && !holds_the_home && !is_the_persons
    }

    pub fn holds(&self, word: &str, found: &RanIn) -> bool {
        if MADE_TO_BE_THROWN_AWAY
            .iter()
            .any(|mark| word.contains(mark))
        {
            return true;
        }
        let folder = found.folder.as_deref();
        let below_here = HERE
            .iter()
            .filter_map(|here| word.strip_prefix(here))
            .find(|rest| rest.is_empty() || rest.starts_with('/'));
        let word = below_here.map_or_else(|| word.to_owned(), |rest| format!(".{rest}"));
        let Some(folder) = folder else {
            let is_below = !word.starts_with(['/', '~', '$', '`']) && !word.contains("..");
            return is_below || is_temporary(Path::new(&word));
        };
        let named = match in_the_checkout_around(folder, &word) {
            Some(there) => vec![there],
            None if word.contains(['$', '`']) && !word.starts_with("$HOME") => return false,
            None => named_by(&word, Some(folder)),
        };
        let checkout = checkout_around(&where_it_is_or_would_be(folder));
        !named.is_empty()
            && named.iter().all(|place| {
                let place = without_dots(place);
                is_temporary(&place)
                    || self.is_below(&self.top, &place)
                    || checkout
                        .as_ref()
                        .is_some_and(|top| self.is_below(top, &place))
            })
    }

    pub fn puts_an_environment_first(&self, path: Option<&str>, found: &RanIn) -> bool {
        path.and_then(|path| path.split(':').next())
            .is_some_and(|first| {
                is_an_environments_program(&format!("{first}/pip")) && self.holds(first, found)
            })
    }

    pub fn tools_file(&self) -> Option<&'static Path> {
        TOOLS_FILES.into_iter().map(Path::new).find(|file| {
            std::fs::read_to_string(self.top.join(file))
                .is_ok_and(|text| names_a_checkouts_tools(&text))
        })
    }
}

fn is_temporary(place: &Path) -> bool {
    let is_the_persons = std::env::home_dir().is_some_and(|home| place.starts_with(home));
    !is_the_persons
        && (TEMPORARY.iter().any(|folder| place.starts_with(folder))
            || place.starts_with(std::env::temp_dir()))
}

pub fn is_an_environments_program(typed: &str) -> bool {
    let Some(at) = PROGRAMS_ARE_IN.iter().find_map(|folder| {
        typed
            .rfind(folder)
            .or_else(|| typed.starts_with(&folder[1..]).then_some(0))
    }) else {
        return false;
    };
    let around = &typed[..at];
    if is_named_below_envs(Path::new(around)) {
        return true;
    }
    let home = std::env::home_dir().map(|home| home.join(".local"));
    let is_the_machines = (around.is_empty() && typed.starts_with('/'))
        || typed.starts_with("$(")
        || is_condas_own(Path::new(around))
        || OF_THE_MACHINE_OR_THE_PERSON
            .iter()
            .any(|folder| Path::new(around).starts_with(folder))
        || home.is_some_and(|home| Path::new(around) == home)
        || KEEPS_THE_PERSONS_VERSIONS
            .iter()
            .any(|folder| typed.contains(folder));
    !is_the_machines
}

pub fn is_an_environment_pip_is_given(python: &str) -> bool {
    let is_a_program = Path::new(python)
        .file_name()
        .and_then(|name| name.to_str()?.strip_prefix("python"))
        .is_some_and(|version| version.chars().all(|c| c.is_ascii_digit() || c == '.'));
    if is_a_program {
        return is_an_environments_program(python);
    }
    is_an_environments_program(&format!("{}/bin/python", python.trim_end_matches('/')))
}

fn is_named_below_envs(folder: &Path) -> bool {
    folder
        .parent()
        .is_some_and(|around| around.ends_with(HOLDS_NAMED_ENVIRONMENTS))
}

fn is_condas_own(folder: &Path) -> bool {
    let name = folder.file_name().and_then(|name| name.to_str());
    let is_a_version = |c: char| c.is_ascii_digit() || c == '.' || c == '-';
    !is_named_below_envs(folder)
        && name.is_some_and(|name| {
            CONDA_IS_INSTALLED_AS.contains(&name.trim_end_matches(is_a_version))
        })
}

pub fn tells_of_an_environment(name: &str, value: &str) -> bool {
    let is_condas_name = name == CONDA_DEFAULT_ENV;
    let is_a_path = !is_condas_name || value.contains('/');
    !SAYS_NO.contains(&value)
        && !(is_condas_name && value == CONDAS_OWN)
        && !(is_a_path && is_condas_own(Path::new(value)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surroundings {
    pub are_a_persons_machine: bool,
    pub have_a_python_environment: bool,
}

impl Surroundings {
    pub fn here() -> Surroundings {
        Surroundings::told_by(|name| std::env::var_os(name), Path::exists)
    }

    pub fn told_by(
        variable: impl Fn(&str) -> Option<OsString>,
        is_there: impl Fn(&Path) -> bool,
    ) -> Surroundings {
        let is_set = |name: &&str| {
            variable(name).is_some_and(|value| !SAYS_NO.iter().any(|no| value == *no))
        };
        let is_a_container = LEFT_BY_A_CONTAINER
            .iter()
            .any(|file| is_there(Path::new(file)))
            || SET_IN_A_CONTAINER.iter().any(&is_set);
        Surroundings {
            are_a_persons_machine: !is_a_container && !SET_IN_A_CI_RUN.iter().any(&is_set),
            have_a_python_environment: NAME_THE_ACTIVE_ENVIRONMENT.into_iter().any(|name| {
                variable(name)
                    .is_some_and(|value| tells_of_an_environment(name, &value.to_string_lossy()))
            }),
        }
    }
}
