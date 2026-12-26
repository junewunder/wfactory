use lane::HeldSignIn;

use super::fix::Command;
use super::program::Needed;
use super::{Finding, Here, Stands};

pub(super) struct GitHub;

impl Finding for GitHub {
    fn about(&self) -> &'static str {
        "gh"
    }

    fn look(&self, here: &Here<'_>) -> Vec<Stands> {
        if !here.factory.needs_github_sign_in {
            return Vec::new();
        }
        let Some(top) = &here.top else {
            return vec![Stands::unknown(
                "outside a checkout there is no remote whose host gh could be asked about",
            )];
        };
        let gh = here.factory.gh.program.to_string_lossy();
        let program = Needed::on(&gh, here.path.as_deref());
        if let Some(missing) =
            program.why_it_does_not_run(here.os(), here.path.as_deref(), top, "the factory")
        {
            return vec![missing];
        }
        vec![match here.factory.sign_in_of_a_session(top) {
            Ok((host, HeldSignIn::Missing)) => Stands::mended_by(
                format!("gh holds no sign-in for {host}"),
                Command::SignInToGitHub { host },
            ),
            Ok((host, _)) => Stands::working(format!("gh holds a sign-in for {host}")),
            Err(error) => Stands::unknown(format!(
                "whether gh holds a sign-in could not be asked: {error}"
            )),
        }]
    }
}
