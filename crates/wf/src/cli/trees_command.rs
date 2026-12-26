use clap::{Args, Subcommand};

#[derive(Debug, Subcommand)]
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
}

#[derive(Debug, Args)]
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
