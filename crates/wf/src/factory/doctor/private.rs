use std::path::{Path, PathBuf};

use super::fix::{Command, Fix};
use super::session::{self, Remedy};
use super::{Finding, Here, Stands};
use crate::install::{
    Install, MCP_JSON, MCP_SERVER, OwnApp, OwnSettings, PINNED_LAUNCHER, PinnedServer,
    PrivateLauncher, PrivateServer,
};
use crate::logging::{main_checkout, main_checkout_of};
use crate::own_harness::folder_of;

pub(super) const ABOUT_THE_SESSION: &str = "private session";

pub(super) struct Entry;
pub(super) struct Session;

struct Kept {
    top: PathBuf,
    folder: PathBuf,
    entry: serde_json::Value,
    evidence: String,
}

pub(super) fn is_all_that_was_asked_for(here: &Here<'_>, top: &Path) -> bool {
    !here.apps.is_empty()
        && here.factory.is_plain_wf()
        && here.factory.harness_file.is_none()
        && PinnedServer::in_checkout(top) == PinnedServer::NoEntry
}

pub(super) fn how_to_check_it(here: &Here<'_>) -> String {
    let doctor = |app: OwnApp| {
        lane::shell_join(&[
            this_program(here),
            String::from("doctor"),
            String::from("--app"),
            app.word().to_owned(),
        ])
    };
    format!(
        "{MCP_JSON} names no {MCP_SERVER} server, which a private harness does without, and your own settings were not read: `{}` or `{}` checks the server setup --private put there",
        doctor(OwnApp::ClaudeCode),
        doctor(OwnApp::Codex)
    )
}

fn this_program(here: &Here<'_>) -> String {
    crate::person_command::this_program_as_one_word().unwrap_or_else(|| here.factory.name.clone())
}

fn set_up_again(here: &Here<'_>, app: OwnApp) -> Command {
    let words = ["setup", "--private", "--app", app.word()];
    let words = words.into_iter().map(str::to_owned);
    Command::Own(std::iter::once(this_program(here)).chain(words).collect())
}

fn write_the_launcher_again(here: &Here<'_>, app: OwnApp, folder: &Path) -> Fix {
    let again = set_up_again(here, app);
    let kept = PrivateLauncher::kept_in(folder).ok().flatten();
    if kept.is_some_and(|kept| kept.pins_a_release()) {
        let launcher = folder.join(PINNED_LAUNCHER);
        Fix::ByHand(format!(
            "move {} away and run {again}, with --checksums SHA256SUMS to pin a release again",
            launcher.display()
        ))
    } else {
        Fix::Run(again)
    }
}

fn factory_of(here: &Here<'_>, top: &Path, main: &Path) -> Option<String> {
    if !here.factory.is_plain_wf() {
        return Some(here.factory.name.clone());
    }
    [top, main]
        .into_iter()
        .find_map(Install::that_wrote_the_entry_in)
        .map(|install| install.name)
}

fn server_of(here: &Here<'_>, app: OwnApp) -> Result<Kept, Stands> {
    let Some(top) = &here.top else {
        return Err(Stands::unknown(
            "there is no checkout to look for a private harness of",
        ));
    };
    let main = match app {
        OwnApp::ClaudeCode => main_checkout_of(&here.folder),
        OwnApp::Codex => main_checkout(),
    };
    let main = main
        .map_err(anyhow::Error::from)
        .and_then(|main| Ok(main.canonicalize()?))
        .map_err(|error| Stands::unknown(format!("{error:#}")))?;
    if let Some(name) = factory_of(here, top, &main) {
        return Err(Stands::unknown(format!(
            "this repository's own factory {name} serves its sessions and reads your private file itself, so setup --private puts no server in your settings: doctor without --app checks it"
        )));
    }
    let folder = folder_of(&main);
    let again = set_up_again(here, app);
    let needed_tools: &[&str] = if here.factory.owner_checks.is_empty() {
        &[]
    } else {
        &[lane::RUN_CHECK_TOOL]
    };
    match OwnSettings::of_this_person().private_server(app, &main, &folder, needed_tools) {
        Ok(PrivateServer::Stands { entry, evidence }) => Ok(Kept {
            top: top.clone(),
            folder,
            entry,
            evidence,
        }),
        Ok(PrivateServer::SetUpAgainWritesIt { evidence }) => {
            Err(Stands::mended_by(evidence, again))
        }
        Ok(PrivateServer::ChangedByHand { evidence, first }) => Err(Stands::mended_by_hand(
            evidence,
            format!("{first}, then run {again}"),
        )),
        Err(error) => Err(Stands::mended_by_hand(
            format!("{error:#}"),
            format!("mend that file, then run {again}"),
        )),
    }
}

impl Finding for Entry {
    fn about(&self) -> &'static str {
        "private server"
    }

    fn look(&self, here: &Here<'_>) -> Vec<Stands> {
        let of = |app: &OwnApp| {
            server_of(here, *app)
                .map_or_else(|stands| stands, |kept| Stands::working(kept.evidence))
                .told_of(app.name())
        };
        here.apps.iter().map(of).collect()
    }
}

impl Finding for Session {
    fn about(&self) -> &'static str {
        ABOUT_THE_SESSION
    }

    fn look(&self, here: &Here<'_>) -> Vec<Stands> {
        let of = |app: &OwnApp| started(here, *app).told_of(app.name());
        here.apps.iter().map(of).collect()
    }
}

fn started(here: &Here<'_>, app: OwnApp) -> Stands {
    if here.factory.refused_file().is_err() {
        return Stands::unknown("the harness file cannot be used, so its server was not started");
    }
    let Ok(kept) = server_of(here, app) else {
        return Stands::unknown("nothing was started, for what the private server says above");
    };
    let entry = match serde_json::from_value(kept.entry) {
        Ok(entry) => entry,
        Err(error) => {
            return Stands::mended_by_hand(
                format!("the entry cannot be read: {error}"),
                format!(
                    "remove the server from your settings of {}, then run {}",
                    app.name(),
                    set_up_again(here, app)
                ),
            );
        }
    };
    let remedy = Remedy::Private(write_the_launcher_again(here, app, &kept.folder));
    session::probe(here, &kept.top, entry, &remedy)
}
