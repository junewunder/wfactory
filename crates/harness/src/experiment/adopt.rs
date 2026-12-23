use std::convert::Infallible;

use experiments::{Adoptions, DefaultArm, Goal, Id, NewAdoption, Rewording, Scope};
use wf::Hand;
use wf::anyhow::Result;
use wf::clap::{self, ArgGroup, Args};

#[derive(Args)]
#[command(
    about = "Record the decision to adopt what experiments taught: where it was adopted, what it replaces, its evidence and what would reopen it",
    long_about = "Record the decision to adopt what experiments taught, as a file of its own under experiments/adoptions/. Make the change first: each scope must exist, and a text given with it must be in its file. Each experiment cited must be closed as supported or refuted. A change to the wording of the ground rules or AGENTS.md may rest on the issue that asked for it instead, and names the text's fingerprints. The gate holds the file to the same rules from then on.",
    group = ArgGroup::new("grounds").required(true).multiple(true).args(["evidence", "issue"])
)]
pub struct Adopt {
    #[arg(long, help = "What was adopted, on one line")]
    title: String,
    #[arg(
        long,
        required = true,
        value_name = "PATH[=TEXT]",
        value_parser = scope,
        help = "Where it was adopted: a path from the repo's root, and after = the exact text adopted in that file; repeat for each"
    )]
    scope: Vec<Scope>,
    #[arg(
        long,
        value_name = "TEXT",
        help = "What it replaces; when nothing, say so in words"
    )]
    replaces: String,
    #[arg(
        long,
        value_name = "ID",
        help = "An experiment it rests on, such as E-001; repeat for each"
    )]
    evidence: Vec<Id>,
    #[arg(
        long,
        help = "The issue that asked for it, such as #12; evidence enough only when every scope is crates/harness/src/rules.rs or AGENTS.md"
    )]
    issue: Option<Goal>,
    #[arg(
        long,
        value_name = "TEXT",
        help = "What would make it worth deciding again"
    )]
    reopen_when: String,
    #[arg(
        long,
        value_name = "TEXT=BEFORE..AFTER",
        help = "If it changes the wording of the ground rules or AGENTS.md: ground-rules or agents-md with that text's fingerprints, as the gate prints them; repeat for each"
    )]
    rewords: Vec<Rewording>,
    #[arg(
        long,
        value_name = "FINGERPRINT",
        requires = "arm_after",
        help = "If it changes the default arm: that arm's fingerprint before, as arm.given logs it"
    )]
    arm_before: Option<String>,
    #[arg(
        long,
        value_name = "FINGERPRINT",
        requires = "arm_before",
        help = "If it changes the default arm: that arm's fingerprint after"
    )]
    arm_after: Option<String>,
}

impl Adopt {
    pub fn run(self, hand: &Hand<'_>) -> Result<()> {
        let adoptions = Adoptions::of_checkout(hand.root()?);
        let adopted = adoptions.adopt(&NewAdoption {
            title: self.title,
            scope: self.scope,
            replaces: self.replaces,
            evidence: self.evidence,
            issue: self.issue,
            reopen_when: self.reopen_when,
            rewords: self.rewords,
            default_arm: self.arm_before.zip(self.arm_after).map(
                |(fingerprint_before, fingerprint_after)| DefaultArm {
                    fingerprint_before,
                    fingerprint_after,
                },
            ),
        })?;
        hand.show(
            &format!(
                "{}\nwrote {}",
                super::adoptions::lines(&adopted),
                adoptions.path(adopted.adoption.id()).display()
            ),
            &super::adoptions::as_json(&adopted)?,
        )
    }
}

fn scope(given: &str) -> std::result::Result<Scope, Infallible> {
    let (path, text) = match given.split_once('=') {
        Some((path, text)) => (path, Some(text.to_owned())),
        None => (given, None),
    };
    Ok(Scope {
        path: path.to_owned(),
        text,
    })
}
