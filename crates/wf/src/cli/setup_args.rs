use std::collections::BTreeSet;
use std::str::FromStr;

const NONE: &str = "none";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Accepted(pub BTreeSet<usize>);

impl FromStr for Accepted {
    type Err = String;

    fn from_str(text: &str) -> Result<Accepted, String> {
        if text == NONE {
            return Ok(Accepted::default());
        }
        let numbers = text.split(',').map(|number| number.trim().parse());
        numbers.collect::<Result<_, _>>().map(Accepted).map_err(|_| {
            format!("{text:?} names no proposals: give their numbers, such as 1,3,4, or {NONE} to decline them all")
        })
    }
}

#[derive(Debug, clap::Args)]
pub struct SetupAsked {
    #[arg(
        long,
        value_name = "NUMBERS",
        help = "Write the proposals of these numbers into wf.toml, such as 1,3,4, and remember there that the others shown were declined; none declines them all"
    )]
    pub accept: Option<Accepted>,
    #[arg(
        long,
        help = "Show every proposal, also those that are only counted without it"
    )]
    pub all: bool,
}
