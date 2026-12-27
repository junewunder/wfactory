use std::path::{Path, PathBuf};

use repo_checks::Named;

use crate::repo_checks_view::View;

#[derive(Debug, clap::Args)]
pub struct RepoChecksAsked {
    #[arg(
        value_name = "DIR",
        default_value = ".",
        help = "A directory in the repository to list, which is listed whole from its top"
    )]
    pub folder: PathBuf,
    #[arg(
        long,
        value_name = "FOLDER",
        help = "Read this folder though it would be left out. Give its path from the top of the repository"
    )]
    pub include: Vec<String>,
    #[arg(
        long,
        value_name = "FOLDER",
        help = "Leave this folder out, by its path from the top of the repository. Inside a folder given to --include it leaves out a part"
    )]
    pub exclude: Vec<String>,
    #[arg(
        long,
        help = "Read only the repository and skip the session transcripts",
        long_help = "Read only the repository and skip the session transcripts. By default, repo-checks reads Claude Code transcripts for this checkout and its worktrees outside the state directory. It ranks commands by the number of distinct sessions that ran every part and shows the latest recorded run in those sessions. A subagent counts with its session. Commands match by program and arguments after changes of directory, timeouts and variable assignments. Package scripts count with or without run where the package manager allows it. When the same command appears in several directories, the working directory tells them apart. Sessions that could belong to several entries appear separately as possible runs. Undocumented commands appear once at least five sessions have run them, with private words hidden. With --json, the top-level sessions field counts the sessions read. When there are any, each entry in checks and not_checks has sessions and last_run. A missing time is null. The optional unplaced_sessions field counts additional possible sessions."
    )]
    pub no_sessions: bool,
}

impl RepoChecksAsked {
    pub fn listing(&self, state_dir: Option<&Path>) -> anyhow::Result<View> {
        let named = Named {
            include: self.include.clone(),
            exclude: self.exclude.clone(),
        };
        let inventory = repo_checks::inventory(&self.folder, &named, repo_checks::System::HERE)?;
        View::of(inventory, state_dir, self.no_sessions)
    }
}
