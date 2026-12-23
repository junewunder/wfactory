use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum ScheduleCommand {
    #[command(
        about = "List the factory's scheduled functions: each one's interval, when it last started and ended, and its last error",
        after_help = "A lane runs every due function, once each, before it looks for a unit, so what they find counts in its choice, and one between the polls of a wait. A function never run is due at once; after that, once its interval has passed since it last started and since it last ended. A run still going when its interval passes is stopped."
    )]
    List,
    #[command(
        about = "Run one scheduled function now, in this process, whether or not it is due",
        after_help = "Refused while a lane runs it, until that run ends or its interval passes. The run is recorded as a lane's is, so `schedule list` shows it."
    )]
    Run {
        #[arg(help = "The function's name, as `schedule list` shows it")]
        name: String,
        #[arg(long, hide = true)]
        taken: Option<u32>,
        #[arg(long, hide = true, requires = "taken")]
        lane: Option<u32>,
    },
}
