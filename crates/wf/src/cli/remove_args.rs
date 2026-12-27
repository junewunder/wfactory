#[derive(Debug, clap::Args)]
pub struct RemoveAsked {
    #[arg(
        id = crate::on_machine::SENT_TO,
        long = crate::on_machine::MACHINE,
        num_args = 0,
        default_missing_value = "",
        conflicts_with_all = ["with_harness", "discard"],
        help = "List what wf installed for this account and the repositories still using it. With --yes remove only what is outside the repositories"
    )]
    pub machine: Option<String>,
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
