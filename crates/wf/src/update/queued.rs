use std::path::{Path, PathBuf};

use serde::Serialize;
use tracker::{Ensured, NewUnit, Tracker, Unit, UnitId};

use super::moving::{Failure, Move, Moving, Notes, Outcome, Step, WorkTree};
use crate::checks::short;
use crate::commands::{Start, open_store, pin_start};
use crate::install::without_a_sign_in;
use crate::output::Render;

const KEYS: &str = "wf-update/";
const FOLDER_SHOWN_AS: &str = "/update";
const HOME_SHOWN_AS: &str = "/home";
const TREE_SHOWN_AS: &str = "/update/tree";

pub struct Queue<'a> {
    pub kind: &'a str,
}

pub(super) struct Broken {
    pub(super) moved: Move,
    pub(super) failure: Failure,
    pub(super) commit: String,
    pub(super) checked_with: [Vec<String>; 2],
}

#[derive(Debug, Serialize)]
pub struct Queued {
    #[serde(flatten)]
    moved: Move,
    unit: UnitId,
    kind: String,
    title: String,
    commit: String,
    #[serde(rename = "ref")]
    git_ref: String,
    step: Step,
    why: String,
    errors: String,
}

#[derive(Debug, Serialize)]
pub struct AlreadyOpen {
    unit: UnitId,
    title: String,
    state: String,
    moves_to: String,
    asked: String,
    asked_is_the_newest: bool,
    drop: String,
}

impl AlreadyOpen {
    fn of(unit: Unit, asked: &str, asked_is_the_newest: bool, factory: &str) -> AlreadyOpen {
        let key = unit.key.as_deref().unwrap_or_default();
        AlreadyOpen {
            moves_to: key.strip_prefix(KEYS).unwrap_or(key).to_owned(),
            drop: format!("{factory} tracker drop {} --note WHY", unit.id),
            unit: unit.id,
            title: unit.title,
            state: unit.state.to_string(),
            asked: asked.to_owned(),
            asked_is_the_newest,
        }
    }
}

impl Render for AlreadyOpen {
    fn human(&self) -> String {
        let AlreadyOpen {
            unit,
            title,
            state,
            drop,
            ..
        } = self;
        let moves_to = short(&self.moves_to);
        let asked = short(&self.asked);
        if self.moves_to == self.asked {
            return format!(
                "not added: unit {unit} {title:?} ({state}) already moves the harness to wf {asked}"
            );
        }
        let other = if self.asked_is_the_newest {
            format!("the newest wf is now {asked}")
        } else {
            format!("you asked for wf {asked}")
        };
        format!(
            "not added: {other}, and unit {unit} {title:?} ({state}) still moves the harness to wf {moves_to}. Two updates would change the same lines, so nothing was added beside it. Run update --queue again once it has landed, or drop it first:\n  {drop}"
        )
    }
}

impl Render for Queued {
    fn human(&self) -> String {
        format!(
            "{}\nThe update to {} failed at {}: {}\n{}\nadded unit {} of kind {}: {}\nIt starts from {}, the moved pin, kept at {}, and its body holds the notes and the errors. Nothing was pushed and no run was started.",
            self.moved.notes.in_words(&self.moved.from, &self.moved.to),
            self.moved.aim(),
            self.step,
            self.why,
            self.errors.trim_end(),
            self.unit,
            self.kind,
            self.title,
            short(&self.commit),
            self.git_ref,
        )
    }
}

impl Queue<'_> {
    pub(super) fn open(
        &self,
        moving: &Moving<'_>,
        to: &str,
        to_the_newest: bool,
    ) -> anyhow::Result<Option<AlreadyOpen>> {
        let mut store = open_store(moving.state_dir, (moving.clock)())?;
        let open = Tracker::new(&mut store).open_under_prefix(KEYS)?;
        Ok(open.map(|unit| AlreadyOpen::of(unit, to, to_the_newest, &moving.install.name)))
    }

    pub(super) fn message(&self, moving: &Moving<'_>, moved: &Move, failure: &Failure) -> String {
        moved.message(&format!(
            "Made by {} update --queue. With this change alone {} fails, so a unit starts here to make the edits it needs.",
            moving.install.name, failure.step
        ))
    }

    pub(super) fn add(
        &self,
        moving: &Moving<'_>,
        work: &WorkTree,
        broken: Broken,
        to_the_newest: bool,
    ) -> anyhow::Result<Outcome> {
        let shown = Shown::on_this_machine(work, &broken.moved.repository)?;
        let body = body(&broken, &shown)?;
        let Broken {
            moved,
            failure,
            commit,
            ..
        } = broken;
        let title = moved.title();
        let new = NewUnit {
            title: &title,
            body: &body,
            kind: self.kind,
            starts_from: Some(&commit),
            ..NewUnit::default()
        };
        let now = (moving.clock)();
        let mut store = open_store(moving.state_dir, now)?;
        let ensured = Tracker::new(&mut store).ensure_only_one(KEYS, &moved.to, &new, now)?;
        let unit = match ensured {
            Ensured::Exists(unit) => {
                return Ok(Outcome::AlreadyOpen(AlreadyOpen::of(
                    *unit,
                    &moved.to,
                    to_the_newest,
                    &moving.install.name,
                )));
            }
            Ensured::Added(unit) => unit,
        };
        let start = Start {
            checkout: moving.root.to_owned(),
            commit,
        };
        pin_start(&start, unit)?;
        Ok(Outcome::Queued(Queued {
            unit,
            kind: self.kind.to_owned(),
            title,
            commit: start.commit,
            git_ref: lane::start_ref(unit),
            step: failure.step,
            why: failure.why,
            errors: failure.errors,
            moved,
        }))
    }
}

fn body(broken: &Broken, shown: &Shown) -> anyhow::Result<String> {
    let Broken {
        moved,
        failure,
        commit,
        checked_with,
    } = broken;
    let notes = moved.notes.in_words(&moved.from, &moved.to);
    let notes = match &moved.notes {
        Notes::Between { .. } => notes,
        Notes::CannotTell { .. } => shown.without_paths(&notes),
    };
    let commands: Vec<String> = checked_with
        .iter()
        .map(|command| format!("- `{}`", command.join(" ")))
        .collect();
    let errors = match &failure.output {
        Some(output) => shown.errors_in(output)?,
        None => shown.without_paths(&failure.errors),
    };
    let errors = errors.trim_end();
    let fence = lane::fence_around(errors);
    Ok([
        format!(
            "Make the edits this factory's harness needs to build with a newer wf.\n\nIt moves from wf {} to wf {}, of {}.",
            moved.from,
            moved.to,
            shown.without_paths(&moved.repository)
        ),
        format!(
            "## Where it stands\n\nEvery dependency on wf and the lock file are moved and committed as {commit}, where this work starts. Leave them at that revision. With that change alone, {} failed: {}. Change the harness until both of these pass:\n{}",
            failure.step,
            shown.without_paths(&failure.why),
            commands.join("\n")
        ),
        format!("## Change notes\n\n{}", notes.trim_end()),
        format!("## The first errors\n\n{fence}text\n{errors}\n{fence}"),
    ]
    .join("\n\n"))
}

struct Shown {
    places: lane::Places,
    replaced: Vec<(String, String)>,
}

impl Shown {
    fn on_this_machine(work: &WorkTree, repository: &str) -> anyhow::Result<Shown> {
        let homes: Vec<_> = super::moving::CARGOS_OWN_FOLDERS
            .into_iter()
            .filter_map(std::env::var_os)
            .map(Into::into)
            .chain(std::env::home_dir())
            .collect();
        Shown::hiding(&work.folder, &homes, repository)
    }

    fn hiding(folder: &Path, homes: &[PathBuf], repository: &str) -> anyhow::Result<Shown> {
        let homes_the_reader_of_paths_would_split = homes
            .iter()
            .map(|home| home.to_string_lossy())
            .filter(|home| home.contains(char::is_whitespace))
            .map(|home| (home.into_owned(), HOME_SHOWN_AS.to_owned()));
        Ok(Shown {
            places: lane::Places::of(Path::new(""), Some(Path::new(TREE_SHOWN_AS)))?,
            replaced: [
                (repository.to_owned(), without_a_sign_in(repository)),
                (
                    folder.to_string_lossy().into_owned(),
                    FOLDER_SHOWN_AS.to_owned(),
                ),
            ]
            .into_iter()
            .chain(homes_the_reader_of_paths_would_split)
            .collect(),
        })
    }

    fn errors_in(&self, output: &Path) -> anyhow::Result<String> {
        Ok(lane::output_of_a_failure_with_each_line(output, |line| {
            self.without_paths(line)
        })?)
    }

    fn without_paths(&self, text: &str) -> String {
        let plain = self.places.without_terminal_styles(text).into_owned();
        let text = self
            .replaced
            .iter()
            .fold(plain, |text, (path, shown)| text.replace(path, shown));
        text.split('\n')
            .map(|line| self.places.without_paths(line))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::Shown;

    const FOLDER: &str = "/srv/my factory/.wf/update/0123456789ab";
    const REPOSITORY: &str = "https://ann:secret@git.example/wf";

    fn shown() -> Shown {
        let homes = [PathBuf::from("/people/ann lee/.cargo")];
        Shown::hiding(Path::new(FOLDER), &homes, REPOSITORY).unwrap()
    }

    #[test]
    fn errors_longer_than_their_tail_keep_no_part_of_a_path_or_a_sign_in_wherever_they_are_cut() {
        let shown = shown();
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output");
        let names_a_place = [
            format!("{REPOSITORY}?rev=abc"),
            format!("{FOLDER}/target/debug/toy"),
            String::from("/people/ann lee/.cargo/git/checkouts/wf-1/src/lib.rs:7:1"),
            String::from("\u{1b}[0m/people/bob/.cargo/git/checkouts/wf-1/src/lib.rs:7:1"),
        ];
        let gone = [
            "nn:",
            "cret",
            "et@",
            "srv",
            "factory",
            "eople",
            "nn lee",
            "lee/",
            "bob",
            "ob/",
            "checkouts",
            "\u{1b}",
            "[0m",
        ];
        let failed = "error[E0425]: no `lamp`\n  --> harness/src/main.rs:3:5\n";
        for place in &names_a_place {
            let repeated = (0..120)
                .map(|line| format!("  {line} --> {place}\n"))
                .collect::<String>();
            let every_place_in_a_line = 0..format!("  119 --> {place}\n").len();
            for start in ["", failed] {
                for after in every_place_in_a_line.clone() {
                    let long_line = format!("error: {} {place}\n", "x".repeat(300 + after));
                    let end = "y".repeat(after);
                    std::fs::write(&output, format!("{start}{long_line}{repeated}{end}")).unwrap();
                    let said = shown.errors_in(&output).unwrap();
                    assert!(
                        said.len() > 3000 && said.trim_end().ends_with(&end),
                        "{said}"
                    );
                    for gone in gone {
                        assert!(!said.contains(gone), "{gone}: {said}");
                    }
                }
            }
        }
    }

    #[test]
    fn errors_keep_the_files_of_the_checkout_and_lose_every_path_of_this_machine_and_the_sign_in() {
        let said = shown().without_paths(&format!(
            "   Compiling toy v0.1.0 ({FOLDER}/tree/harness)\n  --> harness/src/main.rs:3:5\n  --> /people/ann lee/.cargo/git/checkouts/wf-1/abc/src/lib.rs:7:1\n   Compiling wf ({REPOSITORY}?rev=abc)\nwrote '{FOLDER}/target/debug/toy' for /people/bob/x\nthread panicked at {FOLDER}/tree/harness/src/main.rs:9\n\u{1b}[1m\u{1b}[94m--> \u{1b}[0m/people/eve/.cargo/lib.rs:8:2\nprinted \"\\u{{1b}}[0m/people/eve/y\""
        ));
        for gone in [
            "/srv", "factory", "people", "ann", "lee", "secret", "bob", "eve", "1b", "[0m",
        ] {
            assert!(!said.contains(gone), "{gone}: {said}");
        }
        for kept in [
            "(harness)",
            "--> harness/src/main.rs:3:5",
            "https://git.example/wf?rev=abc",
            "panicked at harness/src/main.rs:9",
            "--> [path outside the checkout]:8:2",
        ] {
            assert!(said.contains(kept), "{kept}: {said}");
        }
    }
}
