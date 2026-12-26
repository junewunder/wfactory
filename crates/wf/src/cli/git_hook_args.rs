use clap::{Args, ValueEnum};

pub const GIT_HOOK: &str = "git-hook";

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, serde::Serialize, strum::Display)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum GitHook {
    PreCommit,
    PrePush,
}

impl GitHook {
    pub fn what_it_is_about(self) -> &'static str {
        match self {
            GitHook::PreCommit => "commit",
            GitHook::PrePush => "push",
        }
    }
}

#[derive(Debug, Args)]
pub struct GitHookArgs {
    #[arg(value_enum, help = "The hook of git that asks")]
    pub hook: GitHook,
    #[arg(
        trailing_var_arg = true,
        allow_hyphen_values = true,
        help = "What git gave the hook: for a push the remote's name and its address"
    )]
    pub given: Vec<String>,
}
