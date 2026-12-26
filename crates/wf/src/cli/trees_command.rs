use clap::{Args, Subcommand};

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum TreesCommand {
    #[command(
        about = "Make a branch and a work tree for it in a folder beside the main checkout, prepared as a lane's is",
        after_help = "The folder has the main checkout's name and the branch's, with - for each / in it: branch fix/login of ~/code/shop goes to ~/code/shop-fix-login. The path is the last line printed.\n\nA new branch starts from the commit checked out where you run this, or from --from, and follows no remote branch. Uncommitted changes stay where they are. A branch that is already there is used as it is. One that a work tree already has is refused with that tree's path.\n\nThe tree is prepared with what the factory names in Factory::prepare, which brings in the files git ignores and the set-up the project needs. If that fails, the work tree is removed again, and so is the branch if this made it, and the error is shown. If this is stopped part-way, the tree stays: run trees prepare in it.\n\nWith --json it prints one object: branch, branch_is_new, commit, work_tree and prepared (now, or factory_names_nothing)."
    )]
    New(NewTreeArgs),
    #[command(
        about = "Prepare the work tree you stand in as a lane's is, for one that git worktree add or an agent app made",
        after_help = "It does what the factory names in Factory::prepare, which brings in the files git ignores and the set-up the project needs. A tree is prepared once: a second run changes nothing and names the file to delete if it should be done again. If it fails, the tree stays as it is then, and the next run tries again. It is refused in the main checkout.\n\nWith --json it prints one object: work_tree, prepared (now, before or factory_names_nothing) and noted_in (with before, the file that says so, else null)."
    )]
    Prepare,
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

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct NewTreeArgs {
    #[arg(
        value_name = "NAME",
        help = "The branch, a new one or one that is there"
    )]
    pub name: String,
    #[arg(
        long,
        value_name = "REV",
        help = "Start the new branch from this commit, tag or branch. Refused if the branch is already there"
    )]
    pub from: Option<String>,
}
