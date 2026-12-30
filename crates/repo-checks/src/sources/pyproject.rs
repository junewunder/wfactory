use toml::{Table, Value};

use super::{Contents, Declared, Place, toml_table};

const LOCK_FILES: &[(&str, &str)] = &[
    ("uv.lock", "uv run "),
    ("poetry.lock", "poetry run "),
    ("pdm.lock", "pdm run "),
];

const MYPY: &str = "mypy";
const MYPY_ON_EVERYTHING: &str = "mypy .";
const SAY_WHAT_MYPY_CHECKS: &[&str] = &["files", "modules", "packages"];
const TOOLS: &[(&[&str], &str)] = &[
    (&["ruff"], "ruff check ."),
    (&["ruff", "format"], "ruff format --check ."),
    (&["black"], "black --check ."),
    (&["isort"], "isort --check-only ."),
    (&["yapf"], "yapf --diff --recursive ."),
    (&["pylint"], "pylint --recursive=y ."),
    (&["flake8"], "flake8"),
    (&["codespell"], "codespell"),
    (&["bandit"], "bandit -c pyproject.toml -r ."),
    (&[MYPY], MYPY_ON_EVERYTHING),
    (&["pyright"], "pyright"),
    (&["basedpyright"], "basedpyright"),
    (&["ty"], "ty check"),
    (&["pyrefly"], "pyrefly check"),
    (&["pytest"], "pytest"),
    (&["tox"], "tox"),
];

pub fn read(place: &Place<'_>, text: &str) -> Result<Contents, String> {
    let project = toml_table(text)?;
    let tools = match project.get("tool") {
        None => return Ok(Contents::default()),
        Some(Value::Table(tools)) => tools,
        Some(_) => return Err(String::from("its tool is not a table")),
    };
    let run_by = run_by(place);
    let declared = TOOLS
        .iter()
        .filter(|(section, _)| has_section(tools, section))
        .map(|(_, command)| match *command {
            MYPY_ON_EVERYTHING if names_what_mypy_checks(tools) => MYPY,
            command => command,
        })
        .map(|command| Declared::usual(command.to_owned(), run_by))
        .collect();
    Ok(Contents {
        declared,
        ..Contents::default()
    })
}

pub fn run_by(place: &Place<'_>) -> &'static str {
    LOCK_FILES
        .iter()
        .find(|(lock, _)| place.has_upward(lock))
        .map_or("", |(_, run)| run)
}

fn names_what_mypy_checks(tools: &Table) -> bool {
    SAY_WHAT_MYPY_CHECKS.iter().any(
        |name| match tools.get(MYPY).and_then(|mypy| mypy.get(name)) {
            Some(Value::String(named)) => !named.trim().is_empty(),
            Some(Value::Array(named)) => !named.is_empty(),
            _ => false,
        },
    )
}

fn has_section(tools: &Table, section: &[&str]) -> bool {
    let mut at = tools;
    section.iter().all(|name| match at.get(*name) {
        Some(Value::Table(below)) => {
            at = below;
            true
        }
        _ => false,
    })
}
