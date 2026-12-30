use git_places::{OLDEST_GIT, OLDEST_GIT_FOR_LANES};

use super::{Finding, Here, Stands};
use crate::logging::GitTooOld;
use crate::up::{GitTooOldForLanes, git_the_jobs_get};

pub(super) const ABOUT: &str = "git";

pub(super) struct Git;

impl Finding for Git {
    fn about(&self) -> &'static str {
        ABOUT
    }

    fn look(&self, here: &Here<'_>) -> Vec<Stands> {
        let factory = here.factory;
        let env = match here.os() {
            Some(os) => factory.env_of_its_jobs(os),
            None => factory.passed_env(),
        };
        let Some(found) = git_the_jobs_get(&env) else {
            return vec![Stands::unknown(
                "git --version gave no version on the PATH that jobs and lanes get",
            )];
        };
        let install = |(major, minor): (u32, u32)| format!("install git {major}.{minor} or newer");
        if let Some(old) = GitTooOld::of(found.clone()) {
            return vec![Stands::mended_by_hand(old.to_string(), install(OLDEST_GIT))];
        }
        vec![match GitTooOldForLanes::of(found.clone()) {
            None => Stands::working(found.to_string()),
            Some(old) if factory.is_plain_wf() => {
                Stands::working(format!("{old}. This harness has no lanes"))
            }
            Some(old) => Stands::mended_by_hand(old.to_string(), install(OLDEST_GIT_FOR_LANES)),
        }]
    }
}
