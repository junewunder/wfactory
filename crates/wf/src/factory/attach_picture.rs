use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;
use lane::{AttachedPicture, PictureToAttach, TakenWhen};
use serde::Serialize;

use super::Factory;
use crate::cli::{AttachPictureArgs, PictureFrom};
use crate::output::{Output, Render};

#[derive(Serialize)]
struct Attached {
    check: String,
    #[serde(flatten)]
    picture: AttachedPicture,
}

impl Render for Attached {
    fn human(&self) -> String {
        format!(
            "Attached to {}, for a person to judge: a picture from {}",
            self.check,
            self.picture.in_words()
        )
    }
}

impl Factory {
    pub(super) fn attach_picture(
        &self,
        args: &AttachPictureArgs,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let (scope, repo, store) = self.checks_of_this_checkout(state_dir, clock)?;
        let attach = PictureToAttach {
            check: args.check.clone(),
            taken: match args.taken {
                PictureFrom::Before => TakenWhen::Before,
                PictureFrom::After => TakenWhen::After,
            },
            file: args.file.clone(),
            shows: args.shows.join(" "),
        };
        let picture = scope.attach_picture(&store, clock(), &repo, &attach)?;
        out.show(&Attached {
            check: attach.check,
            picture,
        })?;
        Ok(ExitCode::SUCCESS)
    }
}
