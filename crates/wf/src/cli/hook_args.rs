use clap::Args;

use crate::hook::App;

#[derive(Debug, Args)]
pub struct HookArgs {
    #[arg(
        value_enum,
        help = "The agent app whose hook this answers, which says how its JSON is read and answered"
    )]
    pub app: App,
}
