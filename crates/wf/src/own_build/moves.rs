use std::path::{Path, PathBuf};

use super::{Placed, read};
use crate::install::Install;

pub struct Moves {
    install: Install,
    checkout: PathBuf,
    main: PathBuf,
    running: String,
    passed_over: Option<String>,
}

impl Moves {
    pub fn of_a_server(
        install: Install,
        checkout: PathBuf,
        main: PathBuf,
        running: &os::Build,
    ) -> Moves {
        Moves {
            install,
            checkout,
            main,
            running: running.hex().to_owned(),
            passed_over: None,
        }
    }

    pub fn pass_over(&mut self, placed: &Placed) {
        self.passed_over = Some(placed.build.clone());
    }

    pub fn newer(&mut self, state_dir: &Path) -> Option<Placed> {
        let placed = read(state_dir).ok()?.placed?;
        if placed.build == self.running
            || self.passed_over.as_ref() == Some(&placed.build)
            || !placed.still_lies_there()
        {
            return None;
        }
        let order = self.install.builds_in_the_launchers_order(
            Some(&self.checkout),
            Some(&self.main),
            state_dir,
        );
        if order.first() == Some(&placed.path) {
            return Some(placed);
        }
        self.pass_over(&placed);
        None
    }
}
