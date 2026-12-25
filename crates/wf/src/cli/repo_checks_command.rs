use std::path::PathBuf;

#[derive(Debug, clap::Args)]
pub struct RepoChecksAsked {
    #[arg(
        value_name = "DIR",
        default_value = ".",
        help = "A directory in the repository to list, which is listed whole from its top"
    )]
    pub folder: PathBuf,
}
