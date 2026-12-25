use std::fs::File;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, bail};
use wf::guard::{CheckoutsThen, Example, Guard};
use wf::hook::Event;
use wf::report::shell::PublicShell;

use super::past_calls::{Known, known};

pub fn write(
    file: &Path,
    guard: &Guard,
    checkouts: &CheckoutsThen,
    stopped: &[&Event],
) -> anyhow::Result<()> {
    if stopped.is_empty() {
        bail!(
            "{} is not written: the guard {} matches no past call",
            file.display(),
            guard.name
        );
    }
    for event in stopped {
        if let Some(example) = in_public(event, checkouts)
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

fn in_public(event: &Event, checkouts: &CheckoutsThen) -> Option<Example> {
    let folder = event.folder.as_path();
    match known(event)? {
        Known::Command(command) => {
            let checkout = checkouts.around(folder);
            let mut shell = match checkout {
                Some(checkout) if checkout == folder => PublicShell::starting_in(checkout),
                _ => PublicShell::starting_anywhere(checkout),
            };
            let public = shell.command_with_its_paths(command);
            Some(Example::Runs(public.as_a_command()))
        }
        Known::Edited(file) => {
            let file = folder.join(file);
            PublicShell::starting_in(checkouts.around(file.parent()?).unwrap_or(folder))
                .path_inside(&file.to_string_lossy())
                .map(|path| Example::edits(&path))
        }
    }
}

fn in_rust(example: &Example) -> String {
    match example {
        Example::Runs(command) => format!("Example::runs({command:?})"),
        Example::Edits(path) => format!("Example::edits({:?})", path.to_string_lossy()),
    }
}
