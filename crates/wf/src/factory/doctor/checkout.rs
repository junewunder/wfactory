use super::files::git_can_restore;
use super::fix::{Command, OwnCommand};
use super::{Finding, Here, Stands};
use crate::factory::Built;
use crate::factory::harness_file::{self, Loaded};

pub(super) struct Checkout;

impl Finding for Checkout {
    fn about(&self) -> &'static str {
        "checkout"
    }

    fn look(&self, here: &Here<'_>) -> Vec<Stands> {
        let name = &here.factory.name;
        let again = here.own(OwnCommand::LookAgain);
        let Some(top) = &here.top else {
            return vec![Stands::mended_by(
                format!(
                    "git finds no checkout around this folder: run {again} inside the one whose harness you mean, or make this folder one"
                ),
                Command::MakeARepository,
            )];
        };
        let restored = |file: &str| {
            let is_gone = top.join(file).symlink_metadata().is_err();
            is_gone.then(|| git_can_restore(top, file)).flatten()
        };
        let at = top.display();
        let mut seen = Vec::new();
        if let Some(Loaded::Refused(why)) = &here.factory.harness_file {
            seen.push(match restored(harness_file::FILE) {
                Some(restore) => Stands::mended_by(why, restore),
                None => Stands::mended_by_hand(
                    why,
                    format!("mend {}", top.join(harness_file::FILE).display()),
                ),
            });
        }
        if let Some(held_back) = here.factory.held_back() {
            seen.push(match held_back.how_it_is_accepted() {
                Some(how) => Stands::mended_by_hand(held_back.what(), how),
                None => Stands::unknown(held_back.what()),
            });
        }
        if let Some(Loaded::Refused(why)) = &here.factory.private_file {
            seen.push(Stands::mended_by_hand(
                why,
                format!(
                    "mend this person's private {}, the file named there",
                    harness_file::FILE
                ),
            ));
        }
        if !seen.is_empty() {
            return seen;
        }
        vec![match &here.factory.built {
            Built::NotHere if here.factory.harness_file.is_none() => Stands::working(format!(
                "{at} has the harness this person's private {} describes",
                harness_file::FILE
            )),
            Built::NotHere => Stands::working(format!(
                "{at} has the harness its {} describes",
                harness_file::FILE
            )),
            Built::OnThePath { program } => Stands::working(format!(
                "{at} is served by {name}, the program {program} on the PATH"
            )),
            Built::NotSaid => Stands::unknown(format!(
                "{name} does not say which crate it is built from, so whether {at} is a checkout of its repository cannot be told"
            )),
            Built::From { manifest, .. } if top.join(manifest).is_file() => Stands::working(
                format!("{at} has the harness {name}, built from {manifest}"),
            ),
            Built::From { manifest, .. } => {
                let evidence =
                    format!("{at} has no {manifest}, which the harness {name} is built from");
                match restored(manifest) {
                    Some(restore) => Stands::mended_by(evidence, restore),
                    None => Stands::mended_by_hand(
                        evidence,
                        format!("run {again} in a checkout of {name}'s own repository"),
                    ),
                }
            }
        }]
    }
}
