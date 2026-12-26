use clap::Subcommand;

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum TreesCommand {
    #[command(
        about = "Show which work trees hold nothing and which idle ones have builds, and with --yes remove the first and delete the builds of the second",
        after_help = "It removes a work tree only while it holds nothing: no uncommitted or untracked file, no commit the default branch lacks, no rebase or merge under way, no submodule, no other work tree in it, and no ignored file but those the factory names. git worktree remove does it without --force. In a tree that holds work and had no session for a week, and was made at least a week ago, it deletes the ignored files the factory names, and nothing else.\n\nThe factory names them with Factory::builds_make_again, such as target. Until it does, no ignored file is deleted, and a tree with any stays.\n\nLeft alone, builds included: the main checkout, wf's own trees, a tree locked in git, one whose folder is gone, one that cannot be read, one in which a session is open, and one that is the working directory of a process, a shell included. A process of another account is not seen. A session of an app that wf knows no process of counts as open until the app says it ended.\n\nWith --yes each tree is looked at again right before anything in it goes, so what was committed, written or opened since the listing keeps it. Every branch stays.\n\nIt exits 1 when something could not be removed, and names it. With --json it prints one object: cleaning (false without --yes), bytes (freed, or that would be), and trees, each with tree (as trees lists it), removed, bytes_freed and failed."
    )]
    Clean {
        #[arg(
            long,
            help = "Remove and delete what the list names; without it nothing changes"
        )]
        yes: bool,
    },
}
