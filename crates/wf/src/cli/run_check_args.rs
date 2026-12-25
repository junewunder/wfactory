#[derive(Debug, clap::Args)]
pub struct RunCheckArgs {
    #[arg(value_name = "CHECK", help = "The check's name")]
    pub check: String,
    #[arg(
        long,
        help = "Run it even if it already passed on these files, such as after a change git ignores"
    )]
    pub restart: bool,
}
