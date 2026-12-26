#[derive(Debug, clap::Args)]
pub struct WriteCrateAsked {
    #[arg(help = "The factory's name, which is also the command its install puts in ~/.local/bin")]
    pub name: String,
}
