use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum PictureFrom {
    #[value(help = "It shows how it was before the change")]
    Before,
    #[value(help = "It shows the change")]
    After,
}

#[derive(Debug, clap::Args)]
pub struct AttachPictureArgs {
    #[arg(value_name = "NAME", help = "The check's name")]
    pub check: String,
    #[arg(
        value_name = "WHEN",
        help = "Whether it was taken before or after the change"
    )]
    pub taken: PictureFrom,
    #[arg(
        value_name = "FILE",
        help = "A PNG, JPEG, GIF or WebP picture, or an MP4, QuickTime or WebM recording, of at most 10 MiB"
    )]
    pub file: PathBuf,
    #[arg(
        value_name = "LINE",
        required = true,
        num_args = 1..,
        help = "What it shows, in one line the person reads beside it"
    )]
    pub shows: Vec<String>,
}

#[derive(Debug, clap::Args)]
pub struct NeededChecksArgs {
    #[arg(
        long,
        value_name = "FILE",
        help = "Also write FILE as one HTML page for the person: each check only a person can do, with what should be seen and its pictures from before beside those from after. The page holds the pictures and loads nothing, and FILE is replaced whole. Name one outside the checkout, where it would count as a changed file"
    )]
    pub page: Option<PathBuf>,
}
