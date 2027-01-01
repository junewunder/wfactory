use std::path::Path;

use super::files::free_name_beside;
use super::fix::{Command, OwnCommand};
use super::session::is_found_without_a_shell;
use super::{Finding, Here, Stands, private};
use crate::install::{Found, Install, MCP_JSON, MCP_SERVER, PinnedServer};

const MEND_THE_JSON: &str = "mend the file, which holds one JSON object";

pub(super) struct Server;

impl Finding for Server {
    fn about(&self) -> &'static str {
        "server"
    }

    fn look(&self, here: &Here<'_>) -> Vec<Stands> {
        let Some(top) = &here.top else {
            return vec![Stands::unknown(
                "outside a checkout there is no .mcp.json to look at",
            )];
        };
        if private::is_all_that_was_asked_for(here, top) {
            return Vec::new();
        }
        vec![if here.factory.is_plain_wf() {
            of_plain_wf(here, top)
        } else {
            match here.factory.entries() {
                Ok(install) => of_a_crate(here, &install, top),
                Err(error) => Stands::unknown(format!("{error:#}")),
            }
        }]
    }
}

fn of_a_crate(here: &Here<'_>, install: &Install, top: &Path) -> Stands {
    if !install.may_write_in(top) {
        return Stands::unknown(format!(
            "{} has no {}, so what its {MCP_JSON} should start cannot be told",
            top.display(),
            install.manifest
        ));
    }
    let Some(drift) = install.mcp_json_drift(top) else {
        let started = install.server_is_started_by();
        let is_found =
            || os::find_program(&started, here.path.as_deref()) == os::FoundProgram::Runnable;
        if install.is_on_the_path() && !is_found() {
            return Stands::mended_by_hand(
                format!(
                    "{MCP_JSON} starts {}, which is not on the PATH, so sessions here get no tools and no hook answers",
                    started.display()
                ),
                format!("install {} where the PATH finds it", started.display()),
            );
        }
        let needs_a_path = if install.is_on_the_path() && !is_found_without_a_shell(&started) {
            ". An app that is not started from a shell finds it only if its own PATH has that folder"
        } else {
            ""
        };
        return Stands::working(format!(
            "{MCP_JSON} starts {}, as install writes it{needs_a_path}",
            started.display()
        ));
    };
    let writes_both = here.own(OwnCommand::WriteTheServer);
    let evidence = drift.what();
    if drift.found == Found::NotJson {
        let from = top.join(MCP_JSON);
        return Stands::mended_by(
            format!(
                "{evidence}. The fix keeps the old file beside the new one, to copy other servers from"
            ),
            Command::MoveAside {
                to: free_name_beside(&from),
                from,
                then: writes_both.steps().pop(),
            },
        );
    }
    match install.why_mcp_install_would_refuse(top) {
        None => Stands::mended_by(evidence, writes_both),
        Some(why) => Stands::mended_by_hand(evidence, format!("{why}, with {writes_both}")),
    }
}

fn of_plain_wf(here: &Here<'_>, top: &Path) -> Stands {
    let gets_no_tools = "so sessions started here may not get wf's tools";
    match PinnedServer::in_checkout(top) {
        PinnedServer::Stands => Stands::working(format!("{MCP_JSON} starts wf.sh, which wf wrote")),
        PinnedServer::NoLauncher => Stands::mended_by_hand(
            format!(
                "{MCP_JSON} starts wf.sh, which is missing or not the one wf writes, {gets_no_tools}"
            ),
            format!(
                "download the SHA256SUMS of the wf release to pin, and run {}",
                here.own(OwnCommand::PinWf)
            ),
        ),
        PinnedServer::NotJson => Stands::mended_by_hand(
            format!("{MCP_JSON} is not JSON, {gets_no_tools}"),
            MEND_THE_JSON,
        ),
        PinnedServer::NoEntry if here.factory.private_file.is_some() => {
            Stands::unknown(private::how_to_check_it(here))
        }
        PinnedServer::NoEntry => Stands::unknown(format!(
            "the repo has no {MCP_JSON} with a {MCP_SERVER} server, and an app's own settings, which are not read here, may start one"
        )),
        PinnedServer::AnotherEntry => Stands::unknown(format!(
            "{MCP_JSON} has a {MCP_SERVER} server that does not start wf.sh, so it may use a different version of wf"
        )),
        PinnedServer::Unread(why) => {
            Stands::unknown(format!("{MCP_JSON} could not be read: {why}"))
        }
    }
}
