use wf::{EachPackage, Factory, OperatorCheck, RunCheck};

use crate::{HAS_NOTES, STACK_GATE, TESTS, has_notes, shell_check};

const PLANS_ENV: &str = "TOOL_FACTORY_PLANS";

pub fn register(factory: Factory) -> Factory {
    match std::env::var_os(PLANS_ENV) {
        Some(_) => judges_plans(plans::register(factory)),
        None => factory,
    }
}

fn judges_plans(factory: Factory) -> Factory {
    let of_a_package = RunCheck {
        command: ["sh", "-c", "test ! -e {directory}/broken", "{package}"]
            .map(String::from)
            .into(),
        ..shell_check(TESTS, "")
    };
    let each = EachPackage::of_cargo().pass_holds_by_its_files();
    let factory = match OperatorCheck::from(of_a_package).for_each_package(each) {
        Ok(check) => factory.operator_check(check),
        Err(_) => factory,
    };
    factory
        .stack_lander(shell_check(HAS_NOTES, STACK_GATE), "tool-factory/gate")
        .stack_lander_takes_passes_of(has_notes())
}
