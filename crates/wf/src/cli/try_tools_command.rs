#[derive(Debug, clap::Args)]
pub struct TryToolsArgs {
    #[arg(
        value_name = "NAME",
        help = "Run only the examples of this script tool; without one, those of all"
    )]
    pub names: Vec<String>,
    #[arg(long, help = "Fail when a tool has no example")]
    pub require_examples: bool,
}
