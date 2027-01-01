use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum CacheCommand {
    #[command(
        about = "List every entry with its name, its state, when it was last used, and how much of its key wf hashed itself"
    )]
    List,
    #[command(
        about = "Compare the newest key of a name with the last entry of that name, and name each input that changed"
    )]
    Why {
        #[arg(help = "The name the key was made with, as wf cache list shows it")]
        name: String,
    },
    #[command(
        about = "Keep the results of a crate beside the harness, which asks through its stdin and stdout",
        after_help = "Not run by hand: kept_results::Results starts it, from a crate of the repository that does not depend on wf. It answers until its stdin closes. A page of results that was claimed and not written by then is free for the next to ask."
    )]
    Serve,
}
