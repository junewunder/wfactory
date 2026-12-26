use std::path::PathBuf;

use repo_checks::{Listing, Named};

#[derive(Debug, clap::Args)]
pub struct RepoChecksAsked {
    #[arg(
        value_name = "DIR",
        default_value = ".",
        help = "A directory in the repository to list, which is listed whole from its top"
    )]
    pub folder: PathBuf,
    #[arg(
        long,
        value_name = "FOLDER",
        help = "Read this folder though it would be left out. Give its path from the top of the repository"
    )]
    pub include: Vec<String>,
    #[arg(
        long,
        value_name = "FOLDER",
        help = "Leave this folder out, by its path from the top of the repository. Inside a folder given to --include it leaves out a part"
    )]
    pub exclude: Vec<String>,
}

impl RepoChecksAsked {
    pub fn listing(&self) -> anyhow::Result<Listing> {
        let named = Named {
            include: self.include.clone(),
            exclude: self.exclude.clone(),
        };
        repo_checks::list_named(&self.folder, &named)
    }
}
