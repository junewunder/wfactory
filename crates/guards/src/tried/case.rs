use std::fs::File;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, bail};
use wf::guard::{Example, Guard};
use wf::report::shell::PublicShell;

use super::past_calls::{Asked, Known};

pub fn write(file: &Path, guard: &Guard, stopped: &[&Asked]) -> anyhow::Result<()> {
    if stopped.is_empty() {
        bail!(
            "{} is not written: the guard {} matches no past call",
            file.display(),
            guard.name
        );
    }
    for asked in stopped {
        if let Some(example) = in_public(asked)
            && guard.matches_example(&example)?
        {
            return File::create_new(file)
                .and_then(|mut new| writeln!(new, "{}", in_rust(&example)))
                .with_context(|| format!("cannot write {}", file.display()));
        }
    }
    bail!(
        "{} is not written: with only their public words, the guard {} matches none of these calls any more. Write the example by hand",
        file.display(),
        guard.name
    )
}

fn in_public(asked: &Asked) -> Option<Example> {
    let folder = asked.event.folder.as_path();
    let checkout = asked
        .checkouts
        .iter()
        .filter(|checkout| folder.starts_with(checkout))
        .max_by_key(|checkout| checkout.as_os_str().len());
    match asked.known()? {
        Known::Command(command) => {
            let mut shell = match checkout {
                Some(checkout) if checkout == folder => PublicShell::starting_in(checkout),
                _ => PublicShell::starting_anywhere(checkout.map(|checkout| checkout.as_path())),
            };
            let public = shell.command_with_its_paths(command);
            Some(Example::Runs(public.as_a_command()))
        }
        Known::Edited(file) => PublicShell::starting_in(checkout?)
            .path_inside(&folder.join(file).to_string_lossy())
            .map(|path| Example::edits(&path)),
    }
}

fn in_rust(example: &Example) -> String {
    match example {
        Example::Runs(command) => format!("Example::runs({command:?})"),
        Example::Edits(path) => format!("Example::edits({:?})", path.to_string_lossy()),
    }
}
