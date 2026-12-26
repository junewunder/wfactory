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

pub struct ProjectsPlaces {
    top: PathBuf,
}

impl ProjectsPlaces {
    pub fn around(folder: &Path) -> ProjectsPlaces {
        let folder = where_it_is_or_would_be(folder);
        ProjectsPlaces {
            top: checkout_around(&folder).unwrap_or(folder),
        }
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
                let really = where_it_is_or_would_be(&place);
                is_temporary(&place)
                    || really.starts_with(&self.top)
                    || checkout.as_ref().is_some_and(|top| really.starts_with(top))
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
    let home = std::env::home_dir().map(|home| home.join(".local"));
    let is_the_machines = (around.is_empty() && typed.starts_with('/'))
        || typed.starts_with("$(")
        || OF_THE_MACHINE_OR_THE_PERSON
            .iter()
            .any(|folder| Path::new(around).starts_with(folder))
        || home.is_some_and(|home| Path::new(around) == home)
        || KEEPS_THE_PERSONS_VERSIONS
            .iter()
            .any(|folder| typed.contains(folder));
    !is_the_machines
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
        let in_conda = variable("CONDA_DEFAULT_ENV")
            .is_some_and(|name| !name.is_empty() && name != CONDAS_OWN);
        Surroundings {
            are_a_persons_machine: !is_a_container && !SET_IN_A_CI_RUN.iter().any(&is_set),
            have_a_python_environment: is_set(&"VIRTUAL_ENV") || in_conda,
        }
    }
}
