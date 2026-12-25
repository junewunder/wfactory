use std::path::PathBuf;

use clap::Args;

#[derive(Debug, Args)]
pub struct McpArgs {
    #[arg(
        long,
        help = "Add or update the wf server in the .mcp.json and wf's hooks in the .claude/settings.json and the .codex/hooks.json at the top of this checkout, instead of serving"
    )]
    pub install: bool,
    #[arg(
        long,
        hide = true,
        value_name = "FILE",
        help = "Go on with a session the launcher answered while the factory was built: the file holds the request it read last"
    )]
    pub handed_over: Option<std::path::PathBuf>,
    #[arg(long, env = "WF_UNIT", hide = true)]
    pub unit: Option<i64>,
    #[arg(long, env = "WF_ATTEMPT", hide = true)]
    pub attempt: Option<u32>,
    #[arg(long, env = "WF_EFFECT", hide = true)]
    pub effect: Option<i64>,
    #[arg(long, value_name = "FILE", hide = true)]
    pub takes_over: Option<PathBuf>,
    #[arg(long, requires = "takes_over", hide = true)]
    pub start_only: bool,
}
