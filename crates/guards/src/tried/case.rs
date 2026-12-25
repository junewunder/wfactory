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
        for example in in_public(event, checkouts) {
            if guard.matches_example(&example)? {
                return File::create_new(file)
                    .and_then(|mut new| writeln!(new, "{}", in_rust(&example)))
                    .with_context(|| format!("cannot write {}", file.display()));
            }
        }
    }
    bail!(
        "{} is not written: with only their public words, the guard {} matches none of these calls any more. Write the example by hand",
        file.display(),
        guard.name
    )
}

fn in_public(event: &Event, checkouts: &CheckoutsThen) -> Vec<Example> {
    let folder = event.folder.as_path();
    match known(event) {
        None => Vec::new(),
        Some(Known::Command(command)) => {
            let checkout = checkouts.around(folder);
            let mut shell = match checkout {
                Some(checkout) if checkout == folder => PublicShell::starting_in(checkout),
                _ => PublicShell::starting_anywhere(checkout),
            };
            let public = shell.command_with_its_paths(command);
            vec![Example::Runs(public.as_a_command())]
        }
        Some(Known::Edited(files)) => files
            .into_iter()
            .filter_map(|file| {
                let file = folder.join(file);
                PublicShell::starting_in(checkouts.around(file.parent()?).unwrap_or(folder))
                    .path_inside(&file.to_string_lossy())
                    .map(|path| Example::edits(&path))
            })
            .collect(),
    }
}

fn in_rust(example: &Example) -> String {
    match example {
        Example::Runs(command) => format!("Example::runs({command:?})"),
        Example::Edits(path) => format!("Example::edits({:?})", path.to_string_lossy()),
    }
}
