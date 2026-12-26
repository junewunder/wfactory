#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Seen {
    #[value(help = "It is as it should be")]
    Right,
    #[value(help = "It is not as it should be")]
    Wrong,
}

#[derive(Debug, clap::Args)]
pub struct SawArgs {
    #[arg(value_name = "NAME", help = "The check's name")]
    pub check: String,
    #[arg(value_name = "SEEN", help = "Whether it is as it should be")]
    pub seen: Seen,
    #[arg(
        value_name = "SENTENCE",
        required = true,
        num_args = 1..,
        help = "What you saw, in a sentence the next session reads"
    )]
    pub said: Vec<String>,
}
