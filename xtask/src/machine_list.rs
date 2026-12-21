use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, strip_shebang, tokenize};

use crate::files;

const SOURCES: &str = "crates/machines/src";
const LIST_FILE: &str = "lib.rs";
const LIST_OPENS: &str = "machines! {";
const LIST_CLOSES: &str = "}";
const EDITION: &str = "2024";

pub const UNFORMATTED: &str = "the machine files are not formatted, and cargo fmt does not reach modules declared in the machines! list: run cargo xtask machines";

struct Source {
    file: String,
    text: String,
}

fn list_line(machine: &str) -> String {
    format!("pub mod {machine};")
}

fn unlisted_message(file: &str, machine: &str) -> String {
    format!(
        "{SOURCES}/{file} implements Machine and is not in the machines! list: add the line `{}` to the list in {SOURCES}/{LIST_FILE}",
        list_line(machine)
    )
}

fn misplaced_message(file: &str) -> String {
    format!(
        "{SOURCES}/{file} implements Machine in a nested module, which the machines! list cannot name: move it to a file of its own directly in {SOURCES} and add its `pub mod` line to the list in {SOURCES}/{LIST_FILE}"
    )
}

fn one_per_line_message(line: usize, found: &str) -> String {
    format!(
        "{SOURCES}/{LIST_FILE}:{line}: `{found}` is not one machine: write each machine in the machines! list as `pub mod name;` on a line of its own, so branches that add machines touch separate lines"
    )
}

fn machine_on(line: &str) -> Option<&str> {
    let name = line.strip_prefix("pub mod ")?.strip_suffix(';')?;
    let is_name = !name.is_empty()
        && name
            .chars()
            .all(|letter| letter.is_alphanumeric() || letter == '_');
    is_name.then_some(name)
}

fn implements_machine(source: &str) -> bool {
    let mut offset = strip_shebang(source).unwrap_or(0);
    let mut words = Vec::new();
    for token in tokenize(&source[offset..], FrontmatterAllowed::Yes) {
        let end = offset + token.len as usize;
        if !matches!(
            token.kind,
            TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        ) {
            words.push(&source[offset..end]);
        }
        offset = end;
    }
    words.windows(2).any(|pair| pair == ["Machine", "for"])
}

fn module_of(file: &str) -> Option<&str> {
    let module = file
        .strip_suffix("/mod.rs")
        .or_else(|| file.strip_suffix(".rs"))?;
    (!module.contains('/')).then_some(module)
}

fn problems(list: &str, sources: &[Source]) -> anyhow::Result<Vec<String>> {
    let mut lines = list.lines().enumerate();
    lines
        .find(|(_, line)| *line == LIST_OPENS)
        .with_context(|| {
            format!("{SOURCES}/{LIST_FILE} has no line `{LIST_OPENS}`: list every machine there")
        })?;
    let mut listed = Vec::new();
    let mut problems = Vec::new();
    for (at, line) in lines.take_while(|(_, line)| *line != LIST_CLOSES) {
        let line = line.trim();
        match machine_on(line) {
            Some(machine) => listed.push(machine),
            None if line.is_empty() => {}
            None => problems.push(one_per_line_message(at + 1, line)),
        }
    }
    if !problems.is_empty() {
        return Ok(problems);
    }
    for Source { file, text } in sources {
        if file == LIST_FILE || !implements_machine(text) {
            continue;
        }
        match module_of(file) {
            Some(machine) if listed.contains(&machine) => {}
            Some(machine) => problems.push(unlisted_message(file, machine)),
            None => problems.push(misplaced_message(file)),
        }
    }
    Ok(problems)
}

fn source_paths(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let sources = root.join(SOURCES);
    Ok(files::with_extension(root, "rs")?
        .into_iter()
        .filter(|path| path.starts_with(&sources))
        .collect())
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let read = |path: &Path| {
        std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))
    };
    let dir = root.join(SOURCES);
    let mut sources = Vec::new();
    for path in source_paths(root)? {
        sources.push(Source {
            file: path
                .strip_prefix(&dir)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned(),
            text: read(&path)?,
        });
    }
    let found = problems(&read(&dir.join(LIST_FILE))?, &sources)?;
    if !found.is_empty() {
        bail!("{}", found.join("\n"));
    }
    Ok(())
}

fn rustfmt(root: &Path, args: &[&str]) -> anyhow::Result<bool> {
    let status = crate::start(
        Command::new("rustfmt")
            .args(["--edition", EDITION])
            .args(args)
            .args(source_paths(root)?)
            .current_dir(root),
        "run rustup component add rustfmt",
    )?
    .wait()?;
    Ok(status.success())
}

pub fn check_format(root: &Path) -> anyhow::Result<()> {
    if !rustfmt(root, &["--check"])? {
        bail!(UNFORMATTED);
    }
    Ok(())
}

pub fn format(root: &Path) -> anyhow::Result<()> {
    if !rustfmt(root, &[])? {
        bail!("rustfmt could not format {SOURCES}: fix the error it printed above");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        Source, implements_machine, misplaced_message, one_per_line_message, problems,
        unlisted_message,
    };

    const MACHINE: &str = "impl Machine for State {}";

    fn source(file: &str, text: &str) -> Source {
        Source {
            file: String::from(file),
            text: String::from(text),
        }
    }

    #[test]
    fn a_list_that_names_every_machine_file_passes() -> anyhow::Result<()> {
        let list = "use a::B;\n\nmachines! {\n    pub mod door;\n    pub mod lamp;\n}\n";
        let sources = [
            source("door.rs", MACHINE),
            source("lamp/mod.rs", MACHINE),
            source("helper.rs", "pub fn help() {}"),
            source("lib.rs", MACHINE),
        ];
        assert_eq!(problems(list, &sources)?, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn a_machine_file_the_list_lacks_is_told_the_line_to_add() -> anyhow::Result<()> {
        let list = "pub mod lamp;\nmachines! {\n    pub mod door;\n}\n";
        let sources = [source("door.rs", MACHINE), source("lamp.rs", MACHINE)];
        let found = problems(list, &sources)?;
        assert_eq!(found, vec![unlisted_message("lamp.rs", "lamp")]);
        assert!(found[0].contains("add the line `pub mod lamp;`"));
        Ok(())
    }

    #[test]
    fn two_machines_on_one_line_are_refused() -> anyhow::Result<()> {
        let list = "machines! {\n    pub mod door; pub mod lamp;\n}\n";
        let sources = [source("door.rs", MACHINE), source("lamp.rs", MACHINE)];
        assert_eq!(
            problems(list, &sources)?,
            vec![one_per_line_message(2, "pub mod door; pub mod lamp;")]
        );
        Ok(())
    }

    #[test]
    fn a_machine_in_a_nested_module_is_told_to_move() -> anyhow::Result<()> {
        let list = "machines! {\n    pub mod door;\n}\n";
        let sources = [source("door/lock.rs", MACHINE)];
        assert_eq!(
            problems(list, &sources)?,
            vec![misplaced_message("door/lock.rs")]
        );
        Ok(())
    }

    #[test]
    fn a_missing_list_is_an_error() {
        assert!(problems("pub mod door;\n", &[]).is_err());
    }

    #[test]
    fn an_implementation_is_found_however_it_is_spelled() {
        assert!(implements_machine("impl crate::Machine\n    for State {}"));
        assert!(!implements_machine(
            "const TEXT: &str = \"impl Machine for State\";"
        ));
        assert!(!implements_machine("fn run<M: Machine>(machine: M) {}"));
    }
}
