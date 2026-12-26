use std::path::PathBuf;

use clap::Args;

use crate::install::App;

#[derive(Debug, Args)]
pub struct McpArgs {
    #[arg(
        long,
        help = "Add or update the wf server in the .mcp.json, and in the .codex/config.toml if the .codex folder holds more than wf's hooks, and in the settings of Cursor, OpenCode and Gemini CLI if the checkout has files of theirs, with wf's hooks for Cursor and Gemini CLI, and wf's hooks in the .claude/settings.json and the .codex/hooks.json at the top of this checkout, instead of serving"
    )]
    pub install: bool,
    #[arg(
        long = "app",
        requires = "install",
        value_enum,
        help = "Write the entry of this agent app too, though the repository has no folder or file of it yet"
    )]
    pub apps: Vec<App>,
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
    #[arg(
        long,
        hide = true,
        value_name = "ID",
        help = "Serve the reviewer of this review, which has one tool, submit"
    )]
    pub review: Option<i64>,
    #[arg(long, value_name = "FILE", hide = true)]
    pub takes_over: Option<PathBuf>,
    #[arg(long, requires = "takes_over", hide = true)]
    pub start_only: bool,
}
