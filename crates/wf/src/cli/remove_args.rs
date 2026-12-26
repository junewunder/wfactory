#[derive(Debug, clap::Args)]
pub struct RemoveAsked {
    #[arg(
        long,
        help = "Remove what is listed. Without it nothing is changed, and the answer says what would go"
    )]
    pub yes: bool,
    #[arg(
        long,
        help = "Also remove the harness itself: the factory's crate, its guides and wf.toml"
    )]
    pub with_harness: bool,
    #[arg(
        long,
        value_name = "NAME",
        help = "Remove this branch, work tree or copy under refs/wf/kept/ although it holds work that is nowhere else, under the name the answer gives it; repeat it for each"
    )]
    pub discard: Vec<String>,
}
