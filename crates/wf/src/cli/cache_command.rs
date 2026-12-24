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
}
