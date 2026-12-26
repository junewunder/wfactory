pub mod compare;
pub mod draft;
pub mod fix;
pub mod list;
pub mod news;
pub mod offered;
pub mod sample;
pub mod sent_back;
pub mod shared;
pub mod show;
pub mod together;

use crate::command::Subcommand;

pub const SUBCOMMANDS: &[Subcommand] = &[
    list::SUBCOMMAND,
    together::SUBCOMMAND,
    shared::SUBCOMMAND,
    news::SUBCOMMAND,
    offered::SUBCOMMAND,
    sent_back::SUBCOMMAND,
    show::SUBCOMMAND,
    sample::SUBCOMMAND,
    draft::SUBCOMMAND,
    fix::SUBCOMMAND,
    compare::SUBCOMMAND,
];
