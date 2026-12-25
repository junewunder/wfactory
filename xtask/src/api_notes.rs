use std::path::Path;

use anyhow::{Context, bail};
use change_notes::calls::{self, CallNote, GIVES, MOST_WORDS, SHORTEST_CALL, WORTH_IT_FOR};
use change_notes::{CHANGED, DIRECTORY, File, Note, TO_DO};
use public_api::{Api, Break, Listing, UNSEEN};

use crate::machine_first::{asked, default_branch_refs};

const LISTING: &str = "crates/wf/api.txt";
const EXPORTER: &str = "wf";
const FACTORY: &str = "Factory";
const TELLS_WHO_MAKES_A_CALL: &str = "crates/wf/src/factory/unused.rs";

struct Before {
    commit: String,
    listing: Listing,
    latest_note: u32,
}

pub fn write(root: &Path) -> anyhow::Result<()> {
    write_listing(root)?;
    check(root)
}

pub fn write_listing(root: &Path) -> anyhow::Result<()> {
    let path = root.join(LISTING);
    std::fs::write(&path, read_source(root)?.text())
        .with_context(|| format!("cannot write {}", path.display()))?;
    println!("wrote {LISTING}");
    Ok(())
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let files = change_notes::files_in(&root.join(DIRECTORY))?;
    let notes = change_notes::read(&files)?;
    let call_files = call_files(root)?;
    let call_notes = calls::read(&call_files)?;
    let listing = read_source(root)?;
    let mut problems = Vec::new();
    problems.extend(on_no_call(&listing, &call_notes));
    match before(root)? {
        Some(before) => {
            println!("wf API notes: compared with {}", before.commit);
            problems.extend(without_a_note(&listing, &before, &files, &notes));
            problems.extend(calls_without_a_note(&listing, &before, &call_notes));
        }
        None => println!(
            "wf API notes: compared nothing, since {LISTING} is not in the commit this work started from"
        ),
    }
    let committed = std::fs::read_to_string(root.join(LISTING)).unwrap_or_default();
    if committed != listing.text() {
        problems.push(format!(
            "{LISTING} is not the public API of the source: run cargo xtask api. The new listing needs no note of its own"
        ));
    }
    if problems.is_empty() {
        return Ok(());
    }
    bail!("{}", problems.join("\n"))
}

fn read_source(root: &Path) -> anyhow::Result<Listing> {
    Listing::of(&Api::of(&root.join("crates"), EXPORTER)?)
}

fn before(root: &Path) -> anyhow::Result<Option<Before>> {
    let mut commits = Vec::new();
    for branch in default_branch_refs(root)? {
        commits.extend(asked(root, &["merge-base", "HEAD", &branch])?);
    }
    if commits.is_empty() {
        commits.extend(asked(root, &["rev-parse", "--verify", "--quiet", "HEAD"])?);
    }
    for commit in commits {
        let Some(listing) = asked(root, &["show", &format!("{commit}:{LISTING}")])? else {
            continue;
        };
        let names = asked(
            root,
            &["ls-tree", "--name-only", &format!("{commit}:{DIRECTORY}")],
        )?;
        return Ok(Some(Before {
            listing: Listing::parse(&listing)
                .with_context(|| format!("cannot read {LISTING} at {commit}"))?,
            latest_note: names
                .unwrap_or_default()
                .lines()
                .filter_map(change_notes::number_in)
                .max()
                .unwrap_or(0),
            commit,
        }));
    }
    Ok(None)
}

fn call_files(root: &Path) -> anyhow::Result<Vec<File>> {
    let directory = root.join(calls::DIRECTORY);
    if !directory.exists() {
        return Ok(Vec::new());
    }
    change_notes::files_in(&directory)
}

fn on_no_call(listing: &Listing, notes: &[CallNote<'_>]) -> Option<String> {
    let there = listing.functions_of(FACTORY);
    let gone: Vec<String> = notes
        .iter()
        .filter(|note| !there.contains(note.method))
        .map(|note| {
            let name = change_notes::file_name(note.number, note.method);
            format!("  {}/{name}", calls::DIRECTORY)
        })
        .collect();
    (!gone.is_empty()).then(|| {
        format!(
            "{FACTORY} has no public method by the name these notes are on:\n{}\nRemove each, or rename it to the method's new name",
            gone.join("\n")
        )
    })
}

fn calls_without_a_note(
    listing: &Listing,
    before: &Before,
    notes: &[CallNote<'_>],
) -> Option<String> {
    let had = before.listing.functions_of(FACTORY);
    let latest = notes.last().map_or(0, |note| note.number);
    let to_write: Vec<String> = listing
        .functions_of(FACTORY)
        .into_iter()
        .filter(|method| !had.contains(method) && !notes.iter().any(|note| note.method == *method))
        .zip(latest + 1..)
        .map(|(method, number)| {
            let name = change_notes::file_name(number, method);
            format!("  {FACTORY}::{method}: write {}/{name}", calls::DIRECTORY)
        })
        .collect();
    (!to_write.is_empty()).then(|| {
        format!(
            "no note tells a factory what it could gain from a new public method:\n{}\nGive each note three parts, each on a line of its own: \"{GIVES}\" with one or two sentences, \"{WORTH_IT_FOR}\" with which factories, and \"{SHORTEST_CALL}\" with the code, in at most {MOST_WORDS} words. Then say in {TELLS_WHO_MAKES_A_CALL} how to tell that a factory makes the call, or that it cannot be told",
            to_write.join("\n")
        )
    })
}

fn without_a_note(
    listing: &Listing,
    before: &Before,
    files: &[File],
    notes: &[Note<'_>],
) -> Option<String> {
    let latest = notes.last().map_or(0, |note| note.number);
    if latest < before.latest_note {
        return Some(format!(
            "{DIRECTORY} ends at note {latest}, and {} has note {}: restore the notes that were removed, since factories ask for the notes after a number",
            before.commit, before.latest_note
        ));
    }
    let new: Vec<&File> = files
        .iter()
        .filter(|file| {
            change_notes::number_in(&file.name).is_some_and(|number| number > before.latest_note)
        })
        .collect();
    let unnamed: Vec<Break> = listing
        .breaks_since(&before.listing)
        .into_iter()
        .filter(|broken| !new.iter().any(|note| broken.is_named_in(&note.text)))
        .collect();
    let first = unnamed.first()?;
    let listed: Vec<String> = unnamed
        .iter()
        .map(|broken| format!("  {} {}", broken.path, broken.what))
        .collect();
    let to_write = change_notes::file_name(latest + 1, &in_a_file_name(&first.path));
    let or_extend = match new.last() {
        Some(note) => format!(
            ", or name each in {DIRECTORY}/{}, which this change adds",
            note.name
        ),
        None => String::new(),
    };
    Some(format!(
        "a factory built on wf may have to change, and no new note says how:\n{}\nWrite {DIRECTORY}/{to_write}{or_extend}. Start it with \"{CHANGED}\" and name each item above with its owner, then add a line that starts with \"{TO_DO}\".\nThis step does not see {UNSEEN}: write a note for those unasked",
        listed.join("\n")
    ))
}

fn in_a_file_name(path: &str) -> String {
    let mut name = String::new();
    let mut after_lowercase = false;
    for c in path.chars() {
        let starts_a_word = c.is_uppercase() && after_lowercase;
        after_lowercase = c.is_lowercase();
        if (starts_a_word || !c.is_alphanumeric()) && !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
        name.extend(c.to_lowercase().filter(|c| c.is_alphanumeric()));
    }
    name
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{DIRECTORY, LISTING, calls, check, in_a_file_name, write, write_listing};
    use crate::files::tests::git;

    const SOURCE: &str = "crates/wf/src/lib.rs";
    const LIBRARY: &str = "pub struct PullRequest { pub title: String }\npub struct Factory { name: String }\nimpl Factory { pub fn new() -> Factory { todo!() } }\n";
    const WITH_A_DRAFT: &str = "pub title: String, pub draft: bool }\npub struct Factory";
    const WITHOUT_A_DRAFT: &str = "pub title: String }\npub struct Factory";

    struct Checkout(tempfile::TempDir);

    impl Checkout {
        fn on_a_branch() -> Checkout {
            let checkout = Checkout(tempfile::tempdir().unwrap());
            checkout.git(&["init", "-q", "-b", "main"]);
            checkout.git(&["config", "user.name", "Test"]);
            checkout.git(&["config", "user.email", "test@example.com"]);
            checkout.put(SOURCE, LIBRARY);
            checkout.note("0001-first.txt", "`PullRequest` has a `title`.");
            write(checkout.root()).unwrap();
            checkout.commit();
            checkout.git(&["switch", "-q", "-c", "work"]);
            checkout
        }

        fn root(&self) -> &Path {
            self.0.path()
        }

        fn git(&self, args: &[&str]) {
            git(self.root(), args).unwrap();
        }

        fn put(&self, relative: &str, text: &str) {
            let path = self.root().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn note(&self, name: &str, changed: &str) {
            let text = format!("What changed: {changed}\n\nWhat to do: look.\n");
            self.put(&format!("{DIRECTORY}/{name}"), &text);
        }

        fn change(&self, from: &str, to: &str) {
            assert!(LIBRARY.contains(from), "{from}");
            self.put(SOURCE, &LIBRARY.replace(from, to));
        }

        fn commit(&self) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", "work"]);
        }

        fn refusal(&self) -> String {
            check(self.root()).unwrap_err().to_string()
        }
    }

    #[test]
    fn a_new_required_field_is_refused_until_a_note_names_it() {
        let checkout = Checkout::on_a_branch();
        checkout.change(WITHOUT_A_DRAFT, WITH_A_DRAFT);
        let said = checkout.refusal();
        assert!(
            said.contains("PullRequest::draft is a new field")
                && said.contains("Write crates/wf/changes/0002-pull-request-draft.txt."),
            "{said}"
        );
        assert!(
            said.contains("does not see a new rule behind the same signature"),
            "{said}"
        );
        let after_writing = write(checkout.root()).unwrap_err().to_string();
        assert!(after_writing.contains("0002-pull-request-draft.txt"));
        checkout.commit();
        assert!(
            checkout.refusal().contains("0002-pull-request-draft.txt"),
            "a listing committed with the change must not hide it"
        );

        checkout.note("0002-title.txt", "`PullRequest` has a better `title`.");
        let said = checkout.refusal();
        assert!(
            said.contains(
                "0003-pull-request-draft.txt, or name each in crates/wf/changes/0002-title.txt"
            ),
            "{said}"
        );
        checkout.note("0002-title.txt", "`PullRequest` has a new field, `draft`.");
        check(checkout.root()).unwrap();
    }

    #[test]
    fn a_listing_a_merge_writes_needs_no_note_to_be_written_and_is_still_refused_without_one() {
        let checkout = Checkout::on_a_branch();
        checkout.change("pub fn new() -> Factory { todo!() }", "");
        checkout.git(&["commit", "-q", "-a", "-m", "work"]);
        checkout.git(&["switch", "-q", "main"]);
        checkout.git(&["merge", "-q", "--no-ff", "-m", "merge", "work"]);
        checkout.git(&["update-ref", "refs/remotes/origin/main", "main^1"]);
        write_listing(checkout.root()).unwrap();
        checkout.git(&["commit", "-q", "-a", "--amend", "--no-edit"]);
        let said = checkout.refusal();
        assert!(said.contains("Factory::new is gone"), "{said}");
        assert!(!said.contains("run cargo xtask api"), "{said}");
        checkout.note("0002-new.txt", "`Factory` has no `new`.");
        check(checkout.root()).unwrap();
    }

    #[test]
    fn a_note_the_branch_started_with_covers_no_later_change() {
        let checkout = Checkout::on_a_branch();
        checkout.change("pub title: String", "pub title: u8");
        let said = checkout.refusal();
        assert!(
            said.contains("PullRequest::title was `PullRequest::title: String`"),
            "{said}"
        );
        assert!(said.contains("0002-pull-request-title.txt"), "{said}");
    }

    fn lamp_note(checkout: &Checkout) {
        checkout.put(
            &format!("{}/0001-lamp.txt", calls::DIRECTORY),
            "What it gives: a lamp.\nWorth it for: dark rooms.\nShortest call: .lamp()\n",
        );
    }

    #[test]
    fn a_new_public_method_of_the_factory_is_refused_until_a_note_is_on_it() {
        let checkout = Checkout::on_a_branch();
        for lamp in [
            "lamp(self) -> Factory",
            "lamp(self) -> Self",
            "lamp(self) -> Result<Factory, String>",
            "lamp(self) -> Result<PullRequest, String>",
            "lamp(self) -> u8",
            "lamp(self)",
            "lamp(&mut self)",
            "lamp(&self) -> &Factory",
            "lamp<T: Clone>(&self, by: T) -> u8",
            "lamp() -> Factory",
        ] {
            checkout.git(&["reset", "-q", "--hard", "main"]);
            checkout.git(&["clean", "-qfd"]);
            let lamp = format!("pub fn {lamp} {{ todo!() }} pub fn new()");
            checkout.change("pub fn new()", &lamp);
            let said = write(checkout.root()).unwrap_err().to_string();
            assert!(
                said.contains("Factory::lamp: write crates/wf/calls/0001-lamp.txt"),
                "{lamp}: {said}"
            );
            checkout.commit();
            assert!(checkout.refusal().contains("0001-lamp.txt"), "{lamp}");
            lamp_note(&checkout);
            check(checkout.root()).unwrap();
        }
    }

    #[test]
    fn a_method_nobody_outside_can_call_and_one_of_another_type_need_no_note() {
        let checkout = Checkout::on_a_branch();
        checkout.change(
            "impl Factory {",
            "impl PullRequest { pub fn lamp(self) {} } impl Factory { fn desk(self) {} pub(crate) fn lane(self) {}",
        );
        write(checkout.root()).unwrap();
    }

    #[test]
    fn a_note_on_a_method_the_factory_does_not_have_is_refused() {
        let checkout = Checkout::on_a_branch();
        lamp_note(&checkout);
        let said = checkout.refusal();
        assert!(
            said.contains("crates/wf/calls/0001-lamp.txt\nRemove each"),
            "{said}"
        );
    }

    #[test]
    fn a_new_method_needs_its_line_in_the_listing_and_a_note_on_the_call_but_none_of_a_change() {
        let checkout = Checkout::on_a_branch();
        checkout.change("pub fn new()", "pub fn lamp(self) {} pub fn new()");
        let said = checkout.refusal();
        assert!(said.contains("run cargo xtask api"), "{said}");
        assert!(
            said.contains("write crates/wf/calls/0001-lamp.txt"),
            "{said}"
        );
        assert!(!said.contains(DIRECTORY), "{said}");
        lamp_note(&checkout);
        write(checkout.root()).unwrap();
        assert!(
            std::fs::read_to_string(checkout.root().join(LISTING))
                .unwrap()
                .contains("fn Factory::lamp(self), in impl Factory\n")
        );
    }

    #[test]
    fn a_change_to_what_nobody_outside_can_name_passes_as_it_is() {
        let checkout = Checkout::on_a_branch();
        checkout.change("{ name: String }", "{ name: String, lanes: u8 }");
        check(checkout.root()).unwrap();
    }

    #[test]
    fn a_removed_note_a_repeated_number_and_a_missing_one_are_refused() {
        let checkout = Checkout::on_a_branch();
        checkout.note("0001-again.txt", "a lamp.");
        assert!(checkout.refusal().contains("are both note 1"));
        let again = checkout.root().join(DIRECTORY).join("0001-again.txt");
        std::fs::rename(&again, again.with_file_name("0003-again.txt")).unwrap();
        assert!(checkout.refusal().contains("has no note 2"));
        for name in ["0003-again.txt", "0001-first.txt"] {
            std::fs::remove_file(again.with_file_name(name)).unwrap();
        }
        assert!(checkout.refusal().contains("restore the notes"));
    }

    #[test]
    fn a_listing_the_branch_itself_brings_is_not_what_its_later_changes_are_compared_with() {
        let checkout = Checkout::on_a_branch();
        checkout.git(&["switch", "-q", "main"]);
        checkout.git(&["rm", "-q", LISTING]);
        checkout.commit();
        checkout.git(&["switch", "-q", "-c", "brings-it"]);
        write(checkout.root()).unwrap();
        checkout.commit();
        checkout.change("pub fn new()", "pub fn made()");
        write(checkout.root()).unwrap();
    }

    #[test]
    fn a_change_on_the_branch_everyone_shares_is_compared_with_its_last_commit() {
        let checkout = Checkout::on_a_branch();
        checkout.git(&["switch", "-q", "main"]);
        checkout.change("pub fn new()", "pub fn made()");
        assert!(checkout.refusal().contains("Factory::new is gone"));
    }

    #[test]
    fn a_note_is_named_after_the_first_item_it_must_name() {
        for (path, name) in [
            (
                "PullRequest::conflict_rounds",
                "pull-request-conflict-rounds",
            ),
            ("Clone for Ask", "clone-for-ask"),
            ("CONFLICT_ROUNDS", "conflict-rounds"),
            ("CandidateId::0", "candidate-id-0"),
        ] {
            assert_eq!(in_a_file_name(path), name);
        }
    }
}
