use super::fix::OwnCommand;
use super::{Finding, Here, Stands, private};
use crate::install::{CLAUDE_SETTINGS, HOOK_LAUNCHER, HooksFound};

const DO_NOT_RUN: &str = "so the factory's guards, its guides and what it tells a session while it works do not run there";

pub(super) struct Hooks;

impl Finding for Hooks {
    fn about(&self) -> &'static str {
        "hooks"
    }

    fn look(&self, here: &Here<'_>) -> Vec<Stands> {
        let (Some(top), Ok(install)) = (&here.top, here.factory.install()) else {
            return Vec::new();
        };
        if private::is_all_that_was_asked_for(here, top) || !top.join(&install.manifest).is_file() {
            return Vec::new();
        }
        let writes_them = here.own(OwnCommand::WriteTheServer);
        let broken = |evidence: String| match install.why_mcp_install_would_refuse(top) {
            None => Stands::mended_by(evidence, here.own(OwnCommand::WriteTheServer)),
            Some(why) => Stands::mended_by_hand(evidence, format!("{why}, with {writes_them}")),
        };
        vec![match install.hooks_in(top) {
            HooksFound::All => Stands::working(format!(
                "{CLAUDE_SETTINGS} asks {HOOK_LAUNCHER}, as install writes both"
            )),
            HooksFound::None => Stands::unknown(format!(
                "{CLAUDE_SETTINGS} asks the factory nothing, {DO_NOT_RUN}. If that is not meant, {writes_them} adds them"
            )),
            HooksFound::NothingAsks => broken(format!(
                "{HOOK_LAUNCHER} is there and {CLAUDE_SETTINGS} does not ask it, {DO_NOT_RUN}"
            )),
            HooksFound::NoLauncher => broken(format!(
                "{CLAUDE_SETTINGS} asks {HOOK_LAUNCHER}, which is missing, {DO_NOT_RUN}"
            )),
            HooksFound::Differ => broken(format!(
                "{CLAUDE_SETTINGS} or {HOOK_LAUNCHER} is not what this build of the factory writes, so some moments of a session may go unheard"
            )),
        }]
    }
}
