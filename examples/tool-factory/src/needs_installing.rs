use wf::{Factory, OperatorCheck, Readiness, Remedy, SignedDuration};

use crate::{shell_check, shell_run};

pub const NEEDS_INSTALLING_ENV: &str = "TOOL_FACTORY_NEEDS_INSTALLING";
pub const TYPES: &str = "types";
pub const INSTALL: &str = "install";

pub fn register(factory: Factory) -> Factory {
    if std::env::var_os(NEEDS_INSTALLING_ENV).is_none() {
        return factory;
    }
    let types = OperatorCheck::from(shell_check(
        TYPES,
        "echo types are checked; grep -q two notes.txt",
    ));
    let readiness = Readiness::told_by(
        [
            "sh",
            "-c",
            "cmp -s packages.lock installed/packages.lock || { echo packages.lock is not what is installed; exit 1; }",
        ],
        Remedy::job(INSTALL),
    );
    factory
        .operator_check(types.clone().only_when_ready(readiness).unwrap_or(types))
        .operator_job(shell_run(
            INSTALL,
            "mkdir -p installed && cp packages.lock installed/",
            SignedDuration::from_mins(1),
        ))
}
