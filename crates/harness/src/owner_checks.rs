use wf::{EachPackage, Factory, MustRunTests, OperatorCheck, RunCheck};

use crate::{check, test_target};

const LINT: &str = "xtask_lint";
const TESTS: &str = "tests";
const PACKAGES: [&str; 3] = ["crates/**", "examples/**", "xtask/**"];
const ALL_BUT_PROSE: &[&str] = &[
    ".*",
    ".*/**",
    "*.lock",
    "{*.toml,rust-toolchain}",
    "README.md",
    "docs/harness.md",
    "docs/overseer.md",
    "{cases,experiments,soak}/**",
    "guides/**",
    "machines/**",
    "tools/**",
    "{crates,examples,xtask}/**",
];

pub fn register(factory: Factory) -> Result<Factory, String> {
    Ok(offered()?
        .into_iter()
        .fold(factory, Factory::operator_check))
}

fn offered() -> Result<[OperatorCheck; 3], String> {
    let tests = OperatorCheck::from(tests_of_a_package())
        .for_each_package(EachPackage::of_cargo())
        .and_then(|tests| tests.covers(PACKAGES))
        .map_err(|why| why.to_string())?;
    let full = OperatorCheck::from(check())
        .on_a_target(test_target::check_target())
        .covers(ALL_BUT_PROSE.iter().copied())
        .map_err(|why| why.to_string())?;
    Ok([OperatorCheck::from(lint()), tests, full])
}

pub fn lint() -> RunCheck {
    RunCheck {
        name: String::from(LINT),
        command: ["cargo", "xtask", "lint"].map(String::from).into(),
        slots: Vec::new(),
        must_run_tests: MustRunTests::Never,
        ..check()
    }
}

pub fn tests_of_a_package() -> RunCheck {
    RunCheck {
        name: String::from(TESTS),
        command: [
            "cargo",
            "test",
            "--locked",
            "--no-fail-fast",
            "--package",
            "{package}",
        ]
        .map(String::from)
        .into(),
        slots: Vec::new(),
        ..check()
    }
}
