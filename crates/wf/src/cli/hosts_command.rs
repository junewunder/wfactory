use clap::{Args, Subcommand};

use crate::hosts::{parse_checkout, parse_machine, parse_program, parse_ssh_host};

#[derive(Debug, Subcommand)]
pub enum HostsCommand {
    #[command(
        about = "Name a machine and say where this factory is there, or change what was said before"
    )]
    Add(HostsAdd),
    #[command(about = "List the machines, and where this factory is on each")]
    List,
    #[command(
        about = "Forget where this factory is on a machine, and the machine once no factory is left on it"
    )]
    Remove {
        #[arg(help = "The machine's name, as hosts list shows it")]
        name: String,
    },
}

#[derive(Debug, Args)]
pub struct HostsAdd {
    #[arg(value_parser = parse_machine, help = "What to call the machine in --machine NAME")]
    pub name: String,
    #[arg(
        long,
        value_name = "HOST",
        value_parser = parse_ssh_host,
        help = "The host as ssh takes it, such as an alias in ~/.ssh/config or me@host. Left out, it stays as it was, or is NAME for a new machine. All your factories on that machine share it"
    )]
    pub ssh: Option<String>,
    #[arg(
        long,
        value_name = "DIR",
        value_parser = parse_checkout,
        help = "The factory's git checkout there: an absolute path, or one from the home folder there, quoted so that your shell leaves it alone, such as '~/code/project'"
    )]
    pub checkout: String,
    #[arg(
        long,
        value_name = "PROGRAM",
        value_parser = parse_program,
        help = "The factory's program there: a path, absolute, from the checkout or from '~/', or a name on the PATH that ssh gives a command, which often lacks ~/.local/bin"
    )]
    pub program: String,
}
