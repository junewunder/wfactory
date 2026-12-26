use std::path::{Path, PathBuf};

use os::{LetterCase, where_it_is_even_if_a_link, where_it_is_or_would_be};

use super::Kind;
use crate::patterns::without_dots;
use crate::switch_off::checkout_around;

const LINKS_FOLLOWED: usize = 40;
const SHELL_START_FILES: [&str; 16] = [
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".zlogin",
    ".zlogout",
    ".bashrc",
    ".bash_profile",
    ".bash_login",
    ".bash_logout",
    ".bash_aliases",
    ".profile",
    ".kshrc",
    ".mkshrc",
    ".cshrc",
    ".tcshrc",
    ".login",
];
const BELOW_THE_HOME: [(&str, Kind); 4] = [
    (".ssh", Kind::Ssh),
    (".gitconfig", Kind::Git),
    (".local/share/systemd/user", Kind::Service),
    ("Library/LaunchAgents", Kind::Service),
];
const BELOW_THE_CONFIG_FOLDER: [(&str, Kind); 7] = [
    ("fish/config.fish", Kind::ShellStart),
    ("fish/conf.d", Kind::ShellStart),
    ("nushell/config.nu", Kind::ShellStart),
    ("nushell/env.nu", Kind::ShellStart),
    ("git", Kind::Git),
    ("systemd/user", Kind::Service),
    ("autostart", Kind::Service),
];
const OF_THE_MACHINE: [(&str, Kind); 5] = [
    ("/etc", Kind::Machine),
    ("/var/spool/cron", Kind::Service),
    ("/usr/lib/cron/tabs", Kind::Service),
    ("/Library/LaunchAgents", Kind::Service),
    ("/Library/LaunchDaemons", Kind::Service),
];

pub struct PersonsPlaces {
    places: Vec<(PathBuf, Kind)>,
    own_checkout: Option<PathBuf>,
}

impl PersonsPlaces {
    pub fn seen_from(folder: &Path) -> PersonsPlaces {
        PersonsPlaces::named_by(folder, |name| match name {
            "HOME" => std::env::home_dir(),
            name => std::env::var_os(name).map(PathBuf::from),
        })
    }

    pub fn named_by(folder: &Path, variable: impl Fn(&str) -> Option<PathBuf>) -> PersonsPlaces {
        let named = |name: &str| variable(name).filter(|path| path.is_absolute());
        let home = named("HOME");
        let usual_config = home.as_ref().map(|home| home.join(".config"));
        let below = |folder: PathBuf, held: &[(&str, Kind)]| -> Vec<(PathBuf, Kind)> {
            held.iter()
                .map(|(place, kind)| (folder.join(place), *kind))
                .collect()
        };
        let mut places = below(PathBuf::from("/"), &OF_THE_MACHINE);
        for shells in home.iter().cloned().chain(named("ZDOTDIR")) {
            places.extend(below(
                shells,
                &SHELL_START_FILES.map(|file| (file, Kind::ShellStart)),
            ));
        }
        if let Some(home) = home {
            places.extend(below(home, &BELOW_THE_HOME));
        }
        for config in usual_config.into_iter().chain(named("XDG_CONFIG_HOME")) {
            places.extend(below(config, &BELOW_THE_CONFIG_FOLDER));
        }
        places.extend(named("GIT_CONFIG_GLOBAL").map(|file| (file, Kind::Git)));
        let through_links: Vec<(PathBuf, Kind)> = places
            .iter()
            .map(|(place, kind)| (where_it_is_even_if_a_link(place), *kind))
            .collect();
        places.extend(through_links);
        PersonsPlaces {
            places,
            own_checkout: checkout_around(&where_it_is_or_would_be(folder)),
        }
    }

    pub fn holds(&self, file: &Path) -> Option<(PathBuf, Kind)> {
        let case = LetterCase::around(file);
        along_its_links(file).into_iter().find_map(|spelled| {
            let (_, kind) = self
                .places
                .iter()
                .find(|(place, _)| case.below(place, &spelled).is_some())?;
            (!self.is_in_the_own_checkout(&spelled)).then_some((spelled, *kind))
        })
    }

    pub fn holds_it_or_what_is_below(&self, folder: &Path) -> Option<(PathBuf, Kind)> {
        let spelled = [without_dots(folder), where_it_is_even_if_a_link(folder)];
        let below = || {
            self.places
                .iter()
                .find(|(place, _)| {
                    spelled.iter().any(|folder| place.starts_with(folder))
                        && !self.is_in_the_own_checkout(place)
                })
                .cloned()
        };
        self.holds(folder).or_else(below)
    }

    fn is_in_the_own_checkout(&self, file: &Path) -> bool {
        self.own_checkout
            .as_ref()
            .is_some_and(|top| where_it_is_even_if_a_link(file).starts_with(top))
    }
}

fn along_its_links(file: &Path) -> Vec<PathBuf> {
    let mut spelled = vec![without_dots(file)];
    while let Some(next) = spelled.last().and_then(|last| past_its_first_link(last)) {
        if spelled.len() > LINKS_FOLLOWED {
            break;
        }
        spelled.push(next);
    }
    spelled
}

fn past_its_first_link(file: &Path) -> Option<PathBuf> {
    let mut above: Vec<&Path> = file.ancestors().collect();
    above.reverse();
    above.into_iter().find_map(|link| {
        let target = link.read_link().ok()?;
        let below = file.strip_prefix(link).ok()?;
        Some(without_dots(&link.parent()?.join(target).join(below)))
    })
}
