mod harness;
mod in_git;
mod machine;
mod private;
mod shown;
mod state;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context;
use jiff::Timestamp;
use lane::Git;
use os::DiskWalk;

use crate::cli::RemoveAsked;
use crate::factories_here::FactoriesHere;
use crate::file_trust::FileTrust;
use crate::install::{BeforeInstall, Edit, Install, TakenOut, What, take_out_of_a_checkout};
use crate::logging::{NoMainCheckout, find_state_dir, git_toplevel, main_checkout};
use crate::output::Output;
use harness::Harness;
use in_git::InGit;
use shown::{Item, Kind, Removal};
use state::State;

const GIT_LIMIT: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub(crate) struct OfTheFactory {
    pub(crate) install: Option<Install>,
    pub(crate) has_guides: bool,
}

impl OfTheFactory {
    fn or_the_one_installed_in(self, tops: &[PathBuf], state_dir: &Path) -> Self {
        let written = tops
            .iter()
            .find_map(|top| Install::that_wrote_the_entry_in(top));
        let name = match &written {
            Some(written) => Some(written.name.clone()),
            None => FactoriesHere::of_this_process().and_then(|here| here.factory_of(state_dir)),
        };
        let is_this_one = |own: &Install| name.as_ref().is_none_or(|name| *name == own.name);
        if self.install.as_ref().is_some_and(is_this_one) {
            return self;
        }
        OfTheFactory {
            install: written,
            has_guides: false,
        }
    }
}

pub(crate) fn while_in_use(state_dir: &Path) -> anyhow::Result<std::fs::File> {
    let dir = std::fs::File::open(state_dir)?;
    dir.lock_shared()?;
    Ok(dir)
}

pub(crate) fn remove(
    asked: &RemoveAsked,
    state_dir: Option<&Path>,
    factory: OfTheFactory,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    if asked.machine.is_some() {
        return machine::remove(asked.yes, out);
    }
    let mut plan = Plan::look(asked, state_dir, factory, now)?;
    if !asked.yes {
        out.show(&plan.shown)?;
        return Ok(ExitCode::SUCCESS);
    }
    if !plan.shown.in_the_way.is_empty() {
        if out.json {
            out.show(&plan.shown)?;
        }
        anyhow::bail!(plan.shown.refusal());
    }
    plan.carry_out()?;
    plan.shown.removed = true;
    out.show(&plan.shown)?;
    Ok(ExitCode::SUCCESS)
}

struct Checkout {
    top: PathBuf,
    taken_out: TakenOut,
    git_hooks: bool,
}

struct Plan {
    shown: Removal,
    install: Option<Install>,
    main: Option<PathBuf>,
    checkouts: Vec<Checkout>,
    private: Vec<Edit>,
    in_git: InGit,
    state: State,
    harness: Vec<Harness>,
    shim: Option<PathBuf>,
    file_trust: Option<PathBuf>,
}

impl Plan {
    fn look(
        asked: &RemoveAsked,
        state_dir: Option<&Path>,
        factory: OfTheFactory,
        now: Timestamp,
    ) -> anyhow::Result<Plan> {
        let main = match main_checkout() {
            Ok(main) => Some(main.canonicalize()?),
            Err(NoMainCheckout::NotInCheckout) => None,
            Err(unrecorded) => {
                return Err(unrecorded).context("removed nothing");
            }
        };
        let mut shown = Removal::default();
        let mut disk = DiskWalk::default();
        let given = find_state_dir(state_dir)?.dir;
        let state = State::look(&given, main.as_deref(), now, &mut shown, &mut disk)?;
        let mut tops: Vec<PathBuf> = main.iter().cloned().collect();
        if let Some(top) = git_toplevel() {
            let top = top.canonicalize()?;
            if !tops.contains(&top) {
                tops.push(top);
            }
        }
        let factory = factory.or_the_one_installed_in(&tops, &state.dir);
        let install = factory.install;
        let before = BeforeInstall::kept_in(&state.dir);
        let mut checkouts = Vec::new();
        for top in &tops {
            checkouts.push(look_at_a_checkout(
                top,
                install.as_ref(),
                &before,
                &mut shown,
                &mut disk,
            )?);
        }
        let private = match &main {
            Some(main) => private::look(main, &state.dir, &mut shown, &mut disk)?,
            None => Vec::new(),
        };
        let git = Git::limited_to(GIT_LIMIT);
        let mut harness = Vec::new();
        for top in &tops {
            harness.extend(Harness::look(
                &git,
                top,
                (install.as_ref(), factory.has_guides),
                asked.with_harness,
                &mut shown,
                &mut disk,
            )?);
        }
        let in_git = match &main {
            Some(main) => InGit::look(
                &git,
                main,
                &state,
                &asked.discard.iter().cloned().collect(),
                &mut shown,
                &mut disk,
            )?,
            None if asked.discard.is_empty() => InGit::default(),
            None => anyhow::bail!("--discard names a branch, and this directory is in no checkout"),
        };
        let shim = install
            .as_ref()
            .map(|install| shim_of(install, &state.dir, &mut shown, &mut disk))
            .transpose()?
            .flatten();
        let file_trust = main.as_deref().map(FileTrust::kept_for).transpose()?;
        let file_trust = file_trust.flatten();
        if let Some(file) = &file_trust {
            shown.items.push(Item {
                kind: Kind::FileTrust,
                what: file.display().to_string(),
                used: Some(disk.measure(file)),
            });
        }
        shown.items.sort_by_key(|item| item.kind);
        Ok(Plan {
            shown,
            install,
            main,
            checkouts,
            private,
            in_git,
            state,
            harness,
            shim,
            file_trust,
        })
    }

    fn carry_out(&mut self) -> anyhow::Result<()> {
        self.state
            .refuse_what_began_since(self.main.as_deref(), crate::now())?;
        self.state.remove_services(&mut self.shown)?;
        for edit in &self.private {
            edit.make()?;
        }
        for checkout in &self.checkouts {
            for change in &checkout.taken_out.changes {
                change.make(&checkout.top)?;
            }
            if let Some(install) = self.install.as_ref().filter(|_| checkout.git_hooks) {
                install.remove_git_hooks(&checkout.top)?;
            }
        }
        for harness in &self.harness {
            harness.remove()?;
        }
        if let Some(main) = &self.main {
            self.in_git.remove(&Git::limited_to(GIT_LIMIT), main)?;
        }
        for file in self.shim.iter().chain(&self.file_trust) {
            std::fs::remove_file(file)
                .with_context(|| format!("cannot remove {}", file.display()))?;
        }
        self.state.remove()
    }
}

fn look_at_a_checkout(
    top: &Path,
    install: Option<&Install>,
    before: &BeforeInstall,
    shown: &mut Removal,
    disk: &mut DiskWalk,
) -> anyhow::Result<Checkout> {
    let mut taken_out = take_out_of_a_checkout(top, install, before)?;
    shown.stays.append(&mut taken_out.stays);
    shown.in_the_way.append(&mut taken_out.refused);
    for change in &taken_out.changes {
        let goes_whole = change.is_the_end_of_the_file();
        let path = change.path.display();
        shown.items.push(Item {
            kind: match change.what {
                What::Entries => Kind::Entries,
                What::Launcher => Kind::Launcher,
            },
            what: if goes_whole {
                path.to_string()
            } else {
                format!("wf's own lines in {path}")
            },
            used: goes_whole.then(|| disk.measure(&change.path)),
        });
    }
    if crate::install::is_being_built(top) {
        shown.in_the_way.push(format!(
            "the harness is being built in {}: wait for the build to end",
            top.display()
        ));
    }
    let mut git_hooks = false;
    if let Some(install) = install {
        let there = install.git_hooks_there(top)?;
        let is_listed = |shown: &Removal, what: &str| {
            shown.stays.iter().any(|stays| stays == what)
                || shown.items.iter().any(|item| item.what == what)
        };
        for hook in there.as_written {
            git_hooks = true;
            let what = hook.display().to_string();
            if !is_listed(shown, &what) {
                shown.items.push(Item {
                    kind: Kind::GitHook,
                    what,
                    used: Some(disk.measure(&hook)),
                });
            }
        }
        for hook in there.changed_since {
            let what = format!(
                "{} was changed after wf wrote it: take wf's lines out of it by hand",
                hook.display()
            );
            if !is_listed(shown, &what) {
                shown.stays.push(what);
            }
        }
    }
    Ok(Checkout {
        top: top.to_owned(),
        taken_out,
        git_hooks,
    })
}

fn shim_of(
    install: &Install,
    state_dir: &Path,
    shown: &mut Removal,
    disk: &mut DiskWalk,
) -> anyhow::Result<Option<PathBuf>> {
    let shim = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .and_then(|home| install.shim_in(&home.join(crate::install::SHIM_DIR)));
    let Some(shim) = shim else {
        return Ok(None);
    };
    let listed = match FactoriesHere::of_this_process() {
        Some(here) => here.all()?,
        None => Vec::new(),
    };
    let others: BTreeSet<String> = listed
        .into_iter()
        .flatten()
        .filter(|other| {
            other.factory.as_ref() == Some(&install.name)
                && other.state_dir != state_dir
                && other.state_dir.exists()
        })
        .map(|other| other.state_dir.display().to_string())
        .collect();
    if others.is_empty() {
        shown.items.push(Item {
            kind: Kind::Program,
            what: shim.display().to_string(),
            used: Some(disk.measure(&shim)),
        });
        return Ok(Some(shim));
    }
    shown.stays.push(format!(
        "{} also runs the factory {} whose state is in {}",
        shim.display(),
        install.name,
        others.into_iter().collect::<Vec<_>>().join(" and in ")
    ));
    Ok(None)
}
