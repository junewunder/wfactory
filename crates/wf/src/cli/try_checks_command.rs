use jiff::SignedDuration;
use repo_checks::Kind;

use super::parsers::parse_duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum KindToTry {
    Format,
    Lint,
    Types,
    Tests,
    Build,
}

impl From<KindToTry> for Kind {
    fn from(kind: KindToTry) -> Kind {
        match kind {
            KindToTry::Format => Kind::Format,
            KindToTry::Lint => Kind::Lint,
            KindToTry::Types => Kind::Types,
            KindToTry::Tests => Kind::Tests,
            KindToTry::Build => Kind::Build,
        }
    }
}

#[derive(Debug, clap::Args)]
pub struct TryChecksAsked {
    #[arg(
        value_name = "NAME",
        required_unless_present = "kinds",
        help = "A command as repo-checks lists it, such as \"npm run lint\", or how it ends, such as lint"
    )]
    pub names: Vec<String>,
    #[arg(
        long = "kind",
        value_name = "KIND",
        value_enum,
        help = "Try every check of this kind; give it again for another kind"
    )]
    pub kinds: Vec<KindToTry>,
    #[arg(
        long,
        value_name = "DIRECTORY",
        help = "Look only at the commands repo-checks lists with this directory"
    )]
    pub directory: Option<String>,
    #[arg(
        long,
        value_name = "DURATION",
        value_parser = parse_duration,
        default_value = "1h",
        help = "Stop each command that runs longer than this, such as 30m or 2h"
    )]
    pub time_limit: SignedDuration,
}
