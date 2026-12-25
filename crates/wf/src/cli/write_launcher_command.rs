use std::path::PathBuf;

#[derive(Debug, clap::Args)]
pub struct WriteLauncherAsked {
    #[arg(
        value_name = "SHA256SUMS",
        help = "The file of that name from the release to pin, downloaded from its page"
    )]
    pub checksums: PathBuf,
}
