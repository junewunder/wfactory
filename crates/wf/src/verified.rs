use std::fmt;
use std::path::Path;

use lane::{Places, VERIFIED_PARTS, VERIFIED_TOOL, Verified};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::checked_tree::{TreeChecked, TreeToCheck};
use crate::mcp::{Beside, HarnessTool, Place, Served, Server};
use crate::output::Render;
use crate::tool_answer::Answer;

pub(crate) const TOOL: HarnessTool = HarnessTool {
    name: VERIFIED_TOOL,
    says: "Say what was and was not verified about this checkout's change, from the harness's record.",
    lanes_sessions: false,
    owners_sessions: |owners| owners.has_checks || owners.has_checks_by_eye,
    waits: false,
    beside: Beside::AnyCall,
    place: |_| Place::AfterTheFactorys,
    offer: |server| match &server.session {
        Served::Lane(_) => None,
        Served::Owner(owner) => owner.scope.names_a_check().then(tool),
    },
    call: |server, arguments| server.verified(arguments),
};

pub(crate) const OF_A_UNIT: &str = "this session works a unit, whose pull request wf opens and describes itself: submit done when the work is done";
const NO_RECORD: &str = "no record of checks is at hand here";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedHere {
    pub headline: String,
    pub tree: String,
    pub for_a_pull_request: String,
}

impl VerifiedHere {
    pub(crate) fn of(
        verified: Verified,
        state_dir: &Path,
        checkout: &Path,
    ) -> anyhow::Result<VerifiedHere> {
        let places = Places::of(state_dir, Some(checkout))?;
        Ok(VerifiedHere {
            for_a_pull_request: verified.for_a_pull_request(&places),
            headline: verified.headline,
            tree: verified.tree,
        })
    }
}

type Verifies<'a> = &'a dyn Fn() -> Result<VerifiedHere, String>;
type ChecksATree<'a> = &'a dyn Fn(&TreeToCheck<'_>) -> Result<TreeChecked, String>;

#[derive(Clone, Copy)]
pub struct CheckRecord<'a> {
    verifies: Verifies<'a>,
    pub(crate) holds_unit: Option<&'a dyn Fn() -> Result<bool, String>>,
    checks_a_tree: Option<ChecksATree<'a>>,
}

impl fmt::Debug for CheckRecord<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CheckRecord")
    }
}

impl<'a> CheckRecord<'a> {
    pub fn answered_by(asks: &'a dyn Fn() -> Result<VerifiedHere, String>) -> CheckRecord<'a> {
        CheckRecord {
            verifies: asks,
            holds_unit: None,
            checks_a_tree: None,
        }
    }

    pub fn added_to_by(
        self,
        checks_a_tree: &'a dyn Fn(&TreeToCheck<'_>) -> Result<TreeChecked, String>,
    ) -> CheckRecord<'a> {
        CheckRecord {
            checks_a_tree: Some(checks_a_tree),
            ..self
        }
    }

    pub fn verified(self) -> Result<VerifiedHere, String> {
        (self.verifies)()
    }

    pub fn check(self, tree: &TreeToCheck<'_>) -> Result<TreeChecked, String> {
        let checks = self.checks_a_tree.ok_or(NO_RECORD)?;
        checks(tree)
    }
}

impl CheckRecord<'static> {
    pub fn none() -> CheckRecord<'static> {
        CheckRecord::answered_by(&|| Err(NO_RECORD.to_owned()))
    }
}

impl Render for Verified {
    fn human(&self) -> String {
        self.in_words()
    }
}

#[derive(Serialize)]
pub struct ForAPullRequest {
    pub markdown: String,
}

impl Render for ForAPullRequest {
    fn human(&self) -> String {
        self.markdown.clone()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifiedArgs {
    #[serde(default)]
    pull_request: bool,
}

fn tool() -> Value {
    json!({
        "name": VERIFIED_TOOL,
        "description": "Say what was and was not verified about this checkout's change, from the harness's record. Call it before you tell anyone that the work is checked. It lists the checks that passed, on exactly these files or, where the line says so, only on those of their package, of the packages it depends on and outside every package, those that failed, and what was not checked: checks that never ran, ran on earlier files or gave no verdict, those that wait for a person, and changed files no check covers. It then lists what the change itself loosened: tests removed or newly skipped, lints newly allowed, and changes to files that decide what the checks do. It runs nothing.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "pull_request": {"type": "boolean", "default": false, "description": "Answer in Markdown for a pull request's description, with no path outside the repository"}
            },
            "additionalProperties": false
        }
    })
}

impl Server<'_> {
    pub(crate) fn verified(&mut self, arguments: Value) -> Answer {
        let args: VerifiedArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => {
                return Answer::refused(format!(
                    "{VERIFIED_TOOL} takes pull_request, true or false: {error}"
                ));
            }
        };
        if let Err(refused) = self.holds_no_unit(VERIFIED_TOOL) {
            return refused;
        }
        let Served::Owner(owner) = &self.session else {
            return Answer::refused(format!("{VERIFIED_TOOL} is for a session with no unit"));
        };
        let verified = match owner.scope.verified(
            &mut self.store,
            self.os,
            self.clock.now(),
            &owner.repo,
            &owner.checks,
            VERIFIED_PARTS,
        ) {
            Ok(verified) => verified,
            Err(error) => return Answer::refused(error.to_string()),
        };
        if !args.pull_request {
            return Answer::ok(verified.human());
        }
        match Places::of(&self.state_dir, Some(&owner.scope.checkout)) {
            Ok(places) => Answer::ok(verified.for_a_pull_request(&places)),
            Err(error) => Answer::refused(error.to_string()),
        }
    }
}
