mod share;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail, ensure};
use serde::Serialize;

use crate::checkout_files::SurelyFound;
use crate::cli::{Global, SetupAsked};
use crate::install::{Edit, Install, OwnApp, OwnSettings, PINNED_LAUNCHER, PrivateLauncher};
use crate::logging::{
    STATE_DIR_NAME, find_state_dir, git_toplevel, main_checkout, main_checkout_of,
};
use crate::output::{Output, Render};
use crate::setup::{Choice, Wrote};
pub(crate) use share::{in_the_file, is_the_same_name, named_in_both, tools_in_both};

pub(crate) const HELP: &str = "--private makes .wf/private in the main checkout, which git ignores with the rest of the state directory: wf.toml for your checks, jobs, tools and guards, a guides folder, and wf.sh, which starts the wf you chose. No file of the repository changes, .gitignore included. Run again, it keeps what is there. With --accept it also writes the chosen proposals of setup into them, and keeps the others shown as declined.\n\nThe server starts from your own settings, for this checkout and every worktree of it, made before or later. Claude Code has a place for one repository in ~/.claude.json, or .claude.json in $CLAUDE_CONFIG_DIR. Codex has none outside the checkout, so ~/.codex/config.toml, or the one in $CODEX_HOME, gets one server for all repositories: wf-private.sh beside it holds the list of those with a private harness, and offers nothing in any other. Neither gets hooks from it. doctor --app claude-code or doctor --app codex says whether that server still starts and serves this checkout, as after an update or a move.\n\nWhere the repository has a harness, yours adds to it: another check, another job, another tool. A name in both is a mistake, and the answer names both files. A factory in a Rust crate reads your file by itself, so your settings stay as they are there. Guides in .wf/private/guides reach the sessions you open where the factory gives guides; plain wf does with guides = true in either wf.toml. status says which entries are private.\n\n--share moves wf.toml and the guides to the top of the checkout it runs in, or adds them to the wf.toml there, and the private copies are gone. A wf.sh that pins a release is copied there if it has none. Your own settings go on starting the server. Where plain wf reads that wf.toml, its checks, jobs, tools and guards are held back until you accept it with wf trust. It commits nothing.\n\nremove takes all of it out again, a private file you did not share included.";
const FOLDER: &str = "private";
const GUIDES: &str = "guides";
const GUIDE: &str = "md";
const FIRST_FILE: &str = "format = 1

# [check.lint]
# command = \"make lint\"
# time = \"5m\"

# [job.build]
# command = \"make\"
# time = \"20m\"
";

pub(crate) fn folder_of(main: &Path) -> PathBuf {
    main.join(STATE_DIR_NAME).join(FOLDER)
}

pub(crate) fn state_is_kept_elsewhere(state: &Path, main: &Path) -> Option<String> {
    let its_own = main.join(STATE_DIR_NAME);
    let is_there = os::where_it_is_or_would_be(state) == os::where_it_is_or_would_be(&its_own);
    (!is_there).then(|| {
        format!(
            "a private harness is kept in {}, where every worktree finds it, and the state directory given is {}: leave out --state-dir and unset WF_STATE_DIR",
            its_own.display(),
            state.display()
        )
    })
}

fn is_its_own_place(main: &Path, folder: &Path, place: &Path) -> anyhow::Result<()> {
    let own = os::where_it_is_or_would_be(main).join(place.strip_prefix(main)?);
    let real = os::where_it_is_or_would_be(place);
    let checkout = real.ancestors().find(|above| os::has_checkout(above));
    if let Some(checkout) = checkout.filter(|_| real != own) {
        bail!(
            "nothing was set up: {} is reached through a symbolic link and is really {}, in the checkout {}, where a private setup changes no file. Replace the link with a file or folder of its own, so that {} holds your private harness itself",
            place.display(),
            real.display(),
            checkout.display(),
            folder.display()
        );
    }
    Ok(())
}

fn folder_for(
    found: Option<SurelyFound>,
    main: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    let state = found.and_then(|found| found.state_dir());
    let folder = match state {
        Some(state) => state.join(FOLDER),
        None => folder_of(&main()?),
    };
    folder.is_dir().then_some(folder)
}

pub(crate) fn file_here() -> Option<PathBuf> {
    private_file(folder_for(SurelyFound::here(), || main_checkout().ok())?)
}

pub(crate) fn file_in(checkout: &Path) -> Option<PathBuf> {
    private_file(folder_in(checkout)?)
}

pub(crate) fn private_file_of(found: &SurelyFound) -> Option<PathBuf> {
    private_file(found.state_dir()?.join(FOLDER))
}

fn private_file(folder: PathBuf) -> Option<PathBuf> {
    Some(folder.join(harness_file::FILE)).filter(|file| file.symlink_metadata().is_ok())
}

fn folder_in(checkout: &Path) -> Option<PathBuf> {
    let found = SurelyFound::around(checkout);
    folder_for(found, || main_checkout_of(checkout).ok())
}

pub fn private_guides(checkout: &Path) -> Option<PathBuf> {
    let folder = folder_in(checkout)?;
    Some(folder.join(GUIDES)).filter(|guides| guides.is_dir())
}

fn guides_in(folder: &Path) -> Vec<PathBuf> {
    let mut guides: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|kind| kind == GUIDE) && path.is_file())
        .collect();
    guides.sort();
    guides
}

pub(crate) fn guides_of(folder: &Path) -> Vec<PathBuf> {
    guides_in(&folder.join(GUIDES))
}

pub(crate) fn files_in(folder: &Path) -> Vec<PathBuf> {
    let file = folder.join(harness_file::FILE);
    let file = file.symlink_metadata().is_ok().then_some(file);
    file.into_iter().chain(guides_of(folder)).collect()
}

pub(crate) enum ServedBy {
    PlainWf,
    AFactory { name: String, reads_the_file: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrivateEntries {
    pub file: PathBuf,
    pub checks: Vec<String>,
    pub jobs: Vec<String>,
    pub tools: Vec<String>,
    pub guards: Vec<String>,
    pub guides: Vec<String>,
}

impl PrivateEntries {
    pub(crate) fn of(
        file: &Path,
        checks: &[String],
        jobs: &[String],
        tools: &[String],
        guards: &[String],
    ) -> PrivateEntries {
        let guides = file
            .parent()
            .map(|folder| guides_in(&folder.join(GUIDES)))
            .unwrap_or_default();
        PrivateEntries {
            file: file.to_owned(),
            checks: checks.to_vec(),
            jobs: jobs.to_vec(),
            tools: tools.to_vec(),
            guards: guards.to_vec(),
            guides: guides
                .iter()
                .filter_map(|guide| Some(guide.file_stem()?.to_string_lossy().into_owned()))
                .collect(),
        }
    }

    pub(crate) fn line(&self) -> String {
        let of = |kind: &str, names: &[String]| {
            (!names.is_empty()).then(|| format!("{kind} {}", names.join(", ")))
        };
        let named: Vec<String> = [
            of("checks", &self.checks),
            of("jobs", &self.jobs),
            of("tools", &self.tools),
            of("guards", &self.guards),
            of("guides", &self.guides),
        ]
        .into_iter()
        .flatten()
        .collect();
        let named = if named.is_empty() {
            String::from("nothing yet")
        } else {
            named.join("; ")
        };
        format!("private, from {}: {named}\n", self.file.display())
    }
}

pub(crate) fn setup(
    asked: &SetupAsked,
    global: &Global,
    served_by: &ServedBy,
) -> anyhow::Result<ExitCode> {
    if !(asked.private || asked.share) {
        crate::setup::execute(asked, Output::of(global.json))?;
        return Ok(ExitCode::SUCCESS);
    }
    ensure!(
        !asked.all || asked.accept.is_some(),
        "--private shows no proposals, so --all does nothing here: run setup --all to see them, then setup --private --all --accept with the numbers to keep"
    );
    let main = main_checkout()
        .context("setup works in a git checkout")?
        .canonicalize()?;
    let folder = folder_of(&main);
    let state = std::path::absolute(find_state_dir(global.state_dir.as_deref())?.dir)?;
    if let Some(why) = state_is_kept_elsewhere(&state, &main) {
        bail!(why);
    }
    let top = git_toplevel()
        .context("setup works in a git checkout")?
        .canonicalize()?;
    if asked.share {
        let shares = share::Share::look(&top, &folder, served_by)?;
        return crate::run(global, "setup", |_, _, out| shares.carry_out(out));
    }
    let plan = Plan::look(asked, &main, &top, folder, served_by)?;
    crate::run(global, "setup", |state_dir, clock, out| {
        crate::commands::open_store(state_dir, clock())?;
        plan.carry_out(out)
    })
}

struct Plan {
    folder: PathBuf,
    file_is_new: bool,
    choice: Option<Choice>,
    serves: Serves,
}

enum Serves {
    ByTheRepositorysFactory {
        name: String,
        written_before: Vec<Edit>,
    },
    FromSettings {
        launcher: PrivateLauncher,
        edits: Vec<Edit>,
    },
}

impl Plan {
    fn look(
        asked: &SetupAsked,
        main: &Path,
        top: &Path,
        folder: PathBuf,
        served_by: &ServedBy,
    ) -> anyhow::Result<Plan> {
        let file = folder.join(harness_file::FILE);
        is_its_own_place(main, &folder, &folder)?;
        is_its_own_place(main, &folder, &folder.join(GUIDES))?;
        if asked.accept.is_some() {
            is_its_own_place(main, &folder, &file)?;
        }
        let factory = match served_by {
            ServedBy::AFactory { name, .. } => Some(name.clone()),
            ServedBy::PlainWf => [top, main]
                .into_iter()
                .find_map(Install::that_wrote_the_entry_in)
                .map(|install| install.name),
        };
        let serves = match factory {
            Some(name) => {
                ensure!(
                    asked.checksums.is_none() && asked.apps.is_empty(),
                    "nothing was set up: this repository's own factory {name} serves its sessions and reads your private file itself, so leave out --app and --checksums"
                );
                Serves::ByTheRepositorysFactory {
                    name,
                    written_before: OwnSettings::of_this_person()
                        .without_private_servers(Some(main))?,
                }
            }
            None => Serves::FromSettings {
                launcher: chosen_launcher(asked, &folder)?,
                edits: OwnSettings::of_this_person().with_the_server(main, &folder, &asked.apps)?,
            },
        };
        let file_is_new = file.symlink_metadata().is_err();
        let choice = asked
            .accept
            .as_ref()
            .map(|accepted| Choice::for_the_private_folder(accepted, asked.all, &folder))
            .transpose()?;
        Ok(Plan {
            folder,
            file_is_new,
            choice,
            serves,
        })
    }

    fn carry_out(self, out: Output) -> anyhow::Result<ExitCode> {
        let file = self.folder.join(harness_file::FILE);
        let guides = self.folder.join(GUIDES);
        std::fs::create_dir_all(&guides)
            .with_context(|| format!("cannot make {}", guides.display()))?;
        let wrote = self.choice.map(Choice::save).transpose()?;
        let has_its_text = wrote.as_ref().is_some_and(Wrote::changes_the_file);
        if self.file_is_new && !has_its_text {
            std::fs::write(&file, FIRST_FILE)
                .with_context(|| format!("cannot write {}", file.display()))?;
        }
        let mut shown = PrivateSetup {
            file,
            file_is_new: self.file_is_new,
            wrote,
            guides,
            launcher: None,
            factory: None,
            fetch_first: false,
            settings: Vec::new(),
            taken_out: Vec::new(),
        };
        match self.serves {
            Serves::ByTheRepositorysFactory {
                name,
                written_before,
            } => {
                shown.factory = Some(name);
                for edit in written_before {
                    edit.make()?;
                    shown.taken_out.push(TakenOutOfSettings {
                        app: edit.app,
                        path: edit.path,
                    });
                }
            }
            Serves::FromSettings { launcher, edits } => {
                launcher.write_in(&self.folder)?;
                shown.launcher = Some(self.folder.join(PINNED_LAUNCHER));
                shown.fetch_first = launcher.pins_a_release();
                for edit in edits {
                    edit.make()?;
                    shown.settings.push(SettingsWritten {
                        app: edit.app,
                        changed: edit.changes(),
                        path: edit.path,
                    });
                }
            }
        }
        tracing::info!(
            name: "setup.private",
            file_is_new = shown.file_is_new,
            accepted = shown.wrote.as_ref().map_or(0, Wrote::accepted),
            declined = shown.wrote.as_ref().map_or(0, Wrote::declined),
            settings = shown.settings.len(),
            taken_out = shown.taken_out.len(),
            "setup.private"
        );
        out.show(&shown)?;
        Ok(ExitCode::SUCCESS)
    }
}

fn chosen_launcher(asked: &SetupAsked, folder: &Path) -> anyhow::Result<PrivateLauncher> {
    if let Some(checksums) = &asked.checksums {
        return PrivateLauncher::for_checksums(checksums);
    }
    let kept = PrivateLauncher::kept_in(folder)?;
    match kept.filter(PrivateLauncher::pins_a_release) {
        Some(kept) => Ok(kept),
        None => PrivateLauncher::of_the_program(&os::executable()?),
    }
}

#[derive(Debug, Serialize)]
struct SettingsWritten {
    app: OwnApp,
    path: PathBuf,
    changed: bool,
}

#[derive(Debug, Serialize)]
struct TakenOutOfSettings {
    app: OwnApp,
    path: PathBuf,
}

#[derive(Debug, Serialize)]
struct PrivateSetup {
    file: PathBuf,
    file_is_new: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    wrote: Option<Wrote>,
    guides: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    launcher: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    factory: Option<String>,
    fetch_first: bool,
    settings: Vec<SettingsWritten>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    taken_out: Vec<TakenOutOfSettings>,
}

impl Render for PrivateSetup {
    fn human(&self) -> String {
        let file = self.file.display();
        let mut text = self
            .wrote
            .as_ref()
            .map(|wrote| format!("{}\n\n", wrote.human()))
            .unwrap_or_default();
        if !self.wrote.as_ref().is_some_and(Wrote::changes_the_file) {
            text.push_str(&if self.file_is_new {
                format!("wrote {file}: put your checks, jobs, tools and guards there\n")
            } else {
                format!("{file} stays as it is\n")
            });
        }
        if let Some(name) = &self.factory {
            let settings = if self.taken_out.is_empty() {
                "no settings of yours changed"
            } else {
                "the server an earlier setup --private put in your settings for this repository was taken out"
            };
            text.push_str(&format!(
                "this repository's own factory {name} adds that file to what it offers, so {settings}. It needs a build with this command in it\n"
            ));
        }
        for taken in &self.taken_out {
            text.push_str(&format!(
                "took it out of {}, for {}\n",
                taken.path.display(),
                taken.app.name()
            ));
        }
        for written in &self.settings {
            let did = if written.changed {
                "wrote"
            } else {
                "nothing to change in"
            };
            text.push_str(&format!(
                "{did} {}, for {}\n",
                written.path.display(),
                written.app.name()
            ));
        }
        if self
            .settings
            .iter()
            .any(|written| written.app == OwnApp::Codex)
        {
            text.push_str("Codex starts this server in every repository, and it offers nothing where no private harness was set up\n");
        }
        if let Some(written) = self.settings.first() {
            text.push_str(&format!(
                "if a session does not get the tools, `{} doctor --app {}` says why\n",
                crate::person_command::this_program_from_any_folder()
                    .unwrap_or_else(|| String::from("wf")),
                written.app.word()
            ));
        }
        if self.fetch_first {
            let launcher = lane::shell_join(&[self
                .launcher
                .as_deref()
                .unwrap_or(&self.file)
                .display()
                .to_string()]);
            text.push_str(&format!("fetch the wf it pins once: `sh {launcher} get`\n"));
        }
        text + "a session opened from now on in this checkout or a worktree of it gets the tools. No file of the repository changed\n"
    }
}

#[cfg(test)]
mod tests {
    use harness_file::HarnessFile;

    #[test]
    fn the_first_private_file_is_one_the_reader_takes_with_its_examples_too() {
        let empty = HarnessFile::parse(super::FIRST_FILE).unwrap();
        assert!(empty.checks.is_empty() && empty.jobs.is_empty() && empty.tools.is_empty());
        let uncommented = super::FIRST_FILE.replace("# ", "");
        let read = HarnessFile::parse(&uncommented).unwrap();
        assert_eq!((read.checks.len(), read.jobs.len()), (1, 1));
    }
}
