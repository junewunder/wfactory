mod cmake;
mod go;
mod python;

use crate::System;
use crate::files::Files;
use crate::followed::Followed;
use crate::sources::{Contents, Found, Place, Runner, Source, names_of, read_each};

pub struct Known<'a> {
    pub already_run: Vec<&'a Followed>,
    pub here: System,
}

type Reads = fn(&Place<'_>, &str, &Known<'_>) -> Result<Contents, String>;

const CONVENTIONS: &[Source<Reads>] = &[
    Source {
        runner: Runner::Convention,
        names_the_first_wins: &[go::MODULE],
        read: go::read,
    },
    Source {
        runner: Runner::Convention,
        names_the_first_wins: &[cmake::PRESETS],
        read: cmake::read_presets,
    },
    Source {
        runner: Runner::Convention,
        names_the_first_wins: &[cmake::PROJECT],
        read: cmake::read_project,
    },
    Source {
        runner: Runner::Convention,
        names_the_first_wins: &["pyproject.toml"],
        read: python::read,
    },
];

pub fn file_names() -> impl Iterator<Item = &'static str> {
    names_of(CONVENTIONS)
}

pub fn read(files: &Files, ran: &[Followed], here: System) -> Found {
    let mut all = Vec::new();
    ran.iter().for_each(|one| one.each(false, &mut all));
    let known = Known {
        already_run: all.into_iter().map(|(ran, _)| ran).collect(),
        here,
    };
    read_each(files, CONVENTIONS, |read, place, text| {
        read(place, text, &known)
    })
}
