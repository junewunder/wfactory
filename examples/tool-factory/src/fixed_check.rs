use wf::{CheckFix, Factory, OperatorCheck};

use super::{SignedDuration, shell_check, shell_run};

pub const NO_TRAILING_SPACES: &str = "no_trailing_spaces";
pub const CUT_TRAILING_SPACES: &str = "cut_trailing_spaces";
const REGISTERS_ENV: &str = "TOOL_FACTORY_FIXES_A_CHECK";

pub fn register(factory: Factory) -> Factory {
    if std::env::var_os(REGISTERS_ENV).is_none() {
        return factory;
    }
    let mut cuts = shell_run(CUT_TRAILING_SPACES, "", SignedDuration::from_mins(1));
    cuts.command = ["perl", "-pi", "-e", "s/ +$//"].map(String::from).to_vec();
    let check = OperatorCheck::from(shell_check(
        NO_TRAILING_SPACES,
        "! grep -n ' $' -r . --include=*.txt",
    ));
    match CheckFix::from(cuts).on_changed_files(["**/*.txt"]) {
        Ok(fix) => factory.operator_check(check.fixed_by(fix)),
        Err(_) => factory,
    }
}
