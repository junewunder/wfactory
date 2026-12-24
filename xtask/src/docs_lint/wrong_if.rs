use std::collections::BTreeSet;
use std::path::Path;

use anyhow::Context;
use experiments::{Id, Records};

use super::{Entry, entries};
use crate::machine_first::{asked, default_branch_refs};

pub const LIST: &str = "xtask/decisions_without_wrong_if.txt";

const DECISIONS: &str = "docs/decisions.md";
const OPENS: &str = "Wrong if:";
const FEWEST_TELLING_WORDS: usize = 2;
const TELLS_NOTHING: &[&str] = &[
    "a",
    "all",
    "an",
    "and",
    "any",
    "anything",
    "are",
    "be",
    "becomes",
    "behaviour",
    "bet",
    "change",
    "changed",
    "changes",
    "choice",
    "code",
    "decision",
    "different",
    "does",
    "else",
    "entry",
    "ever",
    "fails",
    "false",
    "goes",
    "has",
    "hold",
    "holds",
    "how",
    "if",
    "in",
    "incorrect",
    "is",
    "it",
    "its",
    "later",
    "longer",
    "mind",
    "needed",
    "never",
    "no",
    "not",
    "of",
    "or",
    "our",
    "out",
    "owner",
    "proved",
    "proves",
    "reason",
    "rule",
    "some",
    "something",
    "stops",
    "tbd",
    "that",
    "the",
    "their",
    "there",
    "these",
    "they",
    "thing",
    "things",
    "this",
    "to",
    "todo",
    "true",
    "turns",
    "valid",
    "was",
    "we",
    "when",
    "wrong",
    "your",
];

const WAYS_OUT: &str = "An entry is a bet on something outside the code: write a line that starts with \"Wrong if: \" and names something a person or a program could observe, or take the entry out and put the reason in the commit message";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WrongIf<'doc> {
    NotNeededByATopic,
    Missing,
    NamesNothing(&'doc str),
    Observable,
}

fn wrong_if<'doc>(entry: &Entry<'doc>) -> WrongIf<'doc> {
    if entry.is_a_topic() {
        return WrongIf::NotNeededByATopic;
    }
    let lines: Vec<&str> = entry
        .body
        .iter()
        .filter_map(|line| line.strip_prefix(OPENS))
        .collect();
    match lines.iter().find(|said| !names_something(said)) {
        Some(said) => WrongIf::NamesNothing(said.trim()),
        None if lines.is_empty() => WrongIf::Missing,
        None => WrongIf::Observable,
    }
}

fn names_something(said: &str) -> bool {
    let said = said.to_lowercase();
    let telling: BTreeSet<&str> = said
        .split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| !word.is_empty() && !TELLS_NOTHING.contains(word))
        .collect();
    said.starts_with(' ') && telling.len() >= FEWEST_TELLING_WORDS
}

fn experiment_named(heading: &str) -> Option<Id> {
    let (_, id) = heading.strip_suffix(')')?.rsplit_once('(')?;
    id.parse().ok()
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn only_repeats(body: &[&str], findings: &[String]) -> bool {
    let body = one_line(&body.join("\n"));
    let mut findings: Vec<String> = findings
        .iter()
        .map(|finding| one_line(finding))
        .filter(|finding| !finding.is_empty())
        .collect();
    findings.sort_by_key(|finding| std::cmp::Reverse(finding.len()));
    let mut rest = body.as_str();
    while let Some(after) = findings
        .iter()
        .find_map(|finding| rest.strip_prefix(finding.as_str()))
    {
        rest = after.trim_start();
    }
    !body.is_empty() && rest.is_empty()
}

fn is_finding(root: &Path, entry: &Entry<'_>) -> anyhow::Result<bool> {
    let Some(id) = experiment_named(entry.heading) else {
        return Ok(false);
    };
    let records = Records::of_checkout(root).all().with_context(|| {
        format!(
            "whether \"{}\" in docs/decisions.md is a finding cannot be told from records with problems",
            entry.heading
        )
    })?;
    Ok(records
        .iter()
        .filter(|record| record.id() == id)
        .any(|record| {
            let learned: Vec<String> = record
                .earlier_closings
                .iter()
                .flat_map(|closing| &closing.learned)
                .chain(&record.learned)
                .cloned()
                .collect();
            only_repeats(&entry.body, &learned)
        }))
}

fn headings(list: &str) -> Vec<&str> {
    list.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect()
}

#[derive(Default)]
struct DefaultBranch {
    lists: Vec<BTreeSet<String>>,
    already_lacks_unlisted: BTreeSet<String>,
}

impl DefaultBranch {
    fn where_this_branch_left(root: &Path) -> anyhow::Result<DefaultBranch> {
        let mut left = DefaultBranch::default();
        for base in newest_bases(root)? {
            let list = asked(root, &["show", &format!("{base}:{LIST}")])?;
            let listed: BTreeSet<String> = headings(list.as_deref().unwrap_or_default())
                .into_iter()
                .map(String::from)
                .collect();
            let decisions =
                asked(root, &["show", &format!("{base}:{DECISIONS}")])?.unwrap_or_default();
            left.already_lacks_unlisted.extend(
                entries(&decisions)
                    .iter()
                    .filter(|entry| wrong_if(entry) == WrongIf::Missing)
                    .map(|entry| entry.heading)
                    .filter(|heading| experiment_named(heading).is_none())
                    .filter(|heading| !listed.contains(*heading))
                    .map(String::from),
            );
            if list.is_some() {
                left.lists.push(listed);
            }
        }
        Ok(left)
    }

    fn did_not_list(&self, heading: &str) -> bool {
        self.lists.iter().any(|listed| !listed.contains(heading))
    }
}

fn newest_bases(root: &Path) -> anyhow::Result<Vec<String>> {
    let mut bases = Vec::new();
    for default in default_branch_refs(root)? {
        bases.extend(asked(root, &["merge-base", "HEAD", &default])?);
    }
    if bases.is_empty() {
        return Ok(bases);
    }
    let mut args = vec!["merge-base", "--independent"];
    args.extend(bases.iter().map(String::as_str));
    let newest = asked(root, &args)?.with_context(|| {
        format!(
            "git cannot tell which is the newest of {}",
            bases.join(", ")
        )
    })?;
    Ok(newest.lines().map(String::from).collect())
}

pub fn faults(root: &Path, decisions: &str) -> anyhow::Result<Vec<String>> {
    let list =
        std::fs::read_to_string(root.join(LIST)).with_context(|| format!("cannot read {LIST}"))?;
    let listed = headings(&list);
    let default_branch = DefaultBranch::where_this_branch_left(root)?;
    let entries = entries(decisions);
    let mut faults = Vec::new();
    let mut lacking = BTreeSet::new();
    for entry in &entries {
        let heading = entry.heading;
        match wrong_if(entry) {
            WrongIf::NotNeededByATopic | WrongIf::Observable => {}
            WrongIf::NamesNothing(said) => {
                lacking.insert(heading);
                faults.push(format!(
                    "docs/decisions.md: the \"Wrong if: \" line of \"{heading}\" says \"{said}\", which names nothing to observe. {WAYS_OUT}."
                ));
            }
            WrongIf::Missing if is_finding(root, entry)? => {}
            WrongIf::Missing => {
                let first_of_its_heading = lacking.insert(heading);
                let from_before = listed.contains(&heading)
                    || default_branch.already_lacks_unlisted.contains(heading);
                if first_of_its_heading && from_before {
                    continue;
                }
                let finding = experiment_named(heading).map_or_else(String::new, |id| {
                    format!(" A finding needs no such line when its text is only what the record of {id} learned, word for word.")
                });
                faults.push(format!(
                    "docs/decisions.md: \"{heading}\" has no \"Wrong if: \" line. {WAYS_OUT}.{finding}"
                ));
            }
        }
    }
    let mut seen = BTreeSet::new();
    for heading in listed {
        let why = if !seen.insert(heading) {
            "twice"
        } else if default_branch.did_not_list(heading) {
            "and did not when this branch left the default branch. An entry with a new heading is a new entry, which needs its \"Wrong if: \" line or goes in the commit message"
        } else if lacking.contains(heading) {
            continue;
        } else if entries.iter().any(|entry| entry.heading == heading) {
            "though that entry needs no place there any more"
        } else {
            "though docs/decisions.md has no such entry"
        };
        faults.push(format!(
            "{LIST} lists \"{heading}\" {why}: take that line out of the list, which only gets shorter."
        ));
    }
    Ok(faults)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use experiments::{Closing, New, Records};
    use tempfile::TempDir;

    use super::{DECISIONS, LIST, faults};
    use crate::files::tests::git;

    const OLD: &str =
        "# Decisions\n\n## Jobs\n\n### Old\n\nIt was so.\n\n### Older\n\nIt was so before.\n";
    const BOTH: &str = "Old\nOlder\n";

    struct Repo(TempDir);

    impl Repo {
        fn on_a_branch() -> Repo {
            let repo = Repo(tempfile::tempdir().unwrap());
            repo.git(&["init", "-q", "-b", "main"]);
            for (key, value) in [
                ("user.name", "synthetic"),
                ("user.email", "synthetic@localhost"),
                ("commit.gpgsign", "false"),
                ("core.hooksPath", "/dev/null"),
            ] {
                repo.git(&["config", key, value]);
            }
            repo.lists(BOTH);
            repo.commits();
            repo.git(&["switch", "-q", "-c", "work"]);
            repo
        }

        fn root(&self) -> &Path {
            self.0.path()
        }

        fn git(&self, args: &[&str]) {
            git(self.root(), args).unwrap();
        }

        fn commits(&self) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", "made up"]);
        }

        fn lists(&self, headings: &str) {
            self.writes(LIST, headings);
        }

        fn writes(&self, file: &str, text: &str) {
            let path = self.root().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        #[track_caller]
        fn passes(&self, decisions: &str) {
            assert_eq!(
                faults(self.root(), decisions).unwrap(),
                Vec::<String>::new()
            );
        }

        #[track_caller]
        fn refuses(&self, decisions: &str, says: &[&str]) {
            let refused = faults(self.root(), decisions).unwrap();
            assert_eq!(refused.len(), 1, "{refused:?}");
            for part in says {
                assert!(refused[0].contains(part), "{part}: {refused:?}");
            }
        }
    }

    fn with_new(body: &str) -> String {
        format!("{OLD}\n### New\n\nWe bet on it.\n{body}\n")
    }

    #[test]
    fn a_new_entry_without_the_line_is_told_both_ways_out() {
        let repo = Repo::on_a_branch();
        repo.passes(OLD);
        repo.refuses(
            &with_new(""),
            &[
                "\"New\" has no \"Wrong if: \" line",
                "write a line that starts with \"Wrong if: \"",
                "put the reason in the commit message",
            ],
        );
        repo.passes(&with_new(
            "Wrong if: memory runs out while three jobs grow at once.",
        ));
    }

    #[test]
    fn a_line_that_names_nothing_to_observe_is_refused_also_on_a_listed_entry() {
        let repo = Repo::on_a_branch();
        for said in [
            "",
            "this changes",
            "This changes.",
            "the code changes",
            "the model changes",
            "it turns out to be wrong",
            "the choice no longer holds",
            "TBD",
        ] {
            let line = format!("Wrong if: {said}");
            for line in [line.as_str(), line.trim_end()] {
                repo.refuses(
                    &with_new(line),
                    &[
                        &format!("of \"New\" says \"{said}\""),
                        "put the reason in the commit message",
                    ],
                );
            }
            repo.refuses(
                &OLD.replace("It was so.", &line),
                &["of \"Old\"", "names nothing to observe"],
            );
        }
        for said in [
            "a person runs three machines",
            "models ask unprompted",
            "`free` shows less than 3 GB available",
        ] {
            repo.passes(&with_new(&format!("Wrong if: {said}")));
        }
    }

    #[test]
    fn a_heading_added_to_the_list_is_refused_also_in_place_of_another_and_once_committed() {
        let repo = Repo::on_a_branch();
        repo.lists("Old\nOlder\nNew\n");
        repo.refuses(&with_new(""), &["lists \"New\"", "only gets shorter"]);
        repo.commits();
        repo.refuses(&with_new(""), &["lists \"New\"", "only gets shorter"]);

        let swapped = OLD.replace("### Older", "### New");
        repo.lists("Old\nNew\n");
        repo.refuses(&swapped, &["lists \"New\"", "only gets shorter"]);
    }

    #[test]
    fn a_heading_left_on_the_list_is_refused_once_its_entry_went_or_got_its_line() {
        let repo = Repo::on_a_branch();
        let gone = OLD.replace("\n### Older\n\nIt was so before.\n", "");
        repo.refuses(&gone, &["lists \"Older\"", "has no such entry"]);
        let answered = OLD.replace(
            "so before.",
            "so before.\nWrong if: sessions stall for hours.",
        );
        repo.refuses(&answered, &["lists \"Older\"", "needs no place there"]);
        repo.lists("Old\n");
        repo.passes(&gone);
        repo.passes(&answered);
    }

    #[test]
    fn a_listed_heading_stands_for_one_entry_and_one_line_of_the_list() {
        let repo = Repo::on_a_branch();
        repo.refuses(
            &format!("{OLD}\n### Old\n\nAnother reason.\n"),
            &["\"Old\" has no \"Wrong if: \" line"],
        );
        repo.lists("Old\nOlder\nOld\n");
        repo.refuses(OLD, &["lists \"Old\" twice"]);
    }

    #[test]
    fn a_list_that_got_shorter_on_the_default_branch_refuses_no_branch_from_before() {
        let repo = Repo::on_a_branch();
        repo.git(&["switch", "-q", "main"]);
        repo.lists("Old\n");
        repo.commits();
        repo.git(&["switch", "-q", "work"]);
        repo.passes(OLD);
        repo.git(&["merge", "-q", "main"]);
        repo.lists(BOTH);
        repo.refuses(OLD, &["lists \"Older\"", "only gets shorter"]);
    }

    #[test]
    fn an_entry_the_default_branch_gained_while_the_rule_was_landing_fails_no_branch() {
        let repo = Repo::on_a_branch();
        let gained = with_new("");
        repo.refuses(&gained, &["\"New\" has no \"Wrong if: \" line"]);
        repo.git(&["switch", "-q", "main"]);
        repo.writes(DECISIONS, &gained);
        repo.commits();
        repo.git(&["switch", "-q", "work"]);
        repo.refuses(&gained, &["\"New\" has no \"Wrong if: \" line"]);
        repo.git(&["merge", "-q", "main"]);
        repo.passes(&gained);

        repo.refuses(
            &format!("{gained}\n### Newer\n\nWe bet again.\n"),
            &["\"Newer\" has no \"Wrong if: \" line"],
        );
        repo.refuses(
            &format!("{gained}\n### New\n\nWe bet again.\n"),
            &["\"New\" has no \"Wrong if: \" line"],
        );
        repo.lists("Old\nOlder\nNew\n");
        repo.refuses(&gained, &["lists \"New\"", "only gets shorter"]);
        repo.lists("Old\n");
        repo.refuses(&gained, &["\"Older\" has no \"Wrong if: \" line"]);
    }

    #[test]
    fn a_default_branch_left_behind_excuses_no_entry_its_newer_copy_lists() {
        let repo = Repo::on_a_branch();
        repo.git(&["switch", "-q", "main"]);
        repo.git(&["rm", "-q", LIST]);
        repo.writes(DECISIONS, OLD);
        repo.commits();
        repo.git(&["switch", "-q", "-c", "newer"]);
        repo.lists(BOTH);
        repo.commits();
        repo.git(&["update-ref", "refs/remotes/origin/main", "newer"]);
        repo.passes(OLD);
        repo.lists("Old\n");
        repo.refuses(OLD, &["\"Older\" has no \"Wrong if: \" line"]);
    }

    #[test]
    fn a_topic_needs_no_line_until_it_has_words_of_its_own() {
        let repo = Repo::on_a_branch();
        let topic = format!("{OLD}\n## Cache\n\n### Kept\n\nWrong if: disks fill in a day.\n");
        repo.passes(&topic);
        repo.refuses(
            &topic.replace("## Cache\n", "## Cache\n\nA reason.\n"),
            &["\"Cache\" has no"],
        );
    }

    #[test]
    fn a_topic_of_the_default_branch_excuses_no_words_added_under_it_and_no_entry_of_its_name() {
        let repo = Repo::on_a_branch();
        let topic = format!("{OLD}\n## Cache\n");
        repo.git(&["switch", "-q", "main"]);
        repo.writes(DECISIONS, &topic);
        repo.commits();
        repo.git(&["switch", "-q", "work"]);
        repo.git(&["merge", "-q", "main"]);
        repo.passes(&topic);
        for added in ["\nA reason.\n", "\n### Cache\n\nA reason.\n"] {
            repo.refuses(
                &format!("{topic}{added}"),
                &["\"Cache\" has no \"Wrong if: \" line"],
            );
        }
    }

    #[test]
    fn an_experiments_finding_passes_with_the_words_of_its_record_and_no_others() {
        let repo = Repo::on_a_branch();
        let records = Records::of_checkout(repo.root());
        let id = records
            .create(&New {
                name: String::from("made-up greeting"),
                question: String::from("Does it help?"),
                goal: "#12".parse().unwrap(),
                parent: None,
                targets: None,
            })
            .unwrap()
            .id();
        let entry = |id: &str, body: &str| format!("{OLD}\n### Greetings help ({id})\n\n{body}\n");
        let learned = "Nine of ten waved.\nNobody left.";
        repo.refuses(&entry("E-001", learned), &["the record of E-001 learned"]);
        let closing = Closing {
            outcome: String::from("supported"),
            learned: vec![
                String::from("Nine of ten waved. Nobody left."),
                String::from("Nine of ten waved. Nobody left. Two sang."),
            ],
            uncertain: String::from("nothing"),
            next: String::from("nothing"),
        };
        records.close(id, &closing, &[]).unwrap();
        repo.passes(&entry("E-001", learned));
        repo.passes(&entry("E-001", &format!("{learned}\nTwo sang.\n{learned}")));
        repo.refuses(
            &entry("E-001", &format!("{learned}\nSo everyone waves now.")),
            &["word for word", "put the reason in the commit message"],
        );
        repo.refuses(&entry("E-001", ""), &["word for word"]);
        repo.refuses(&entry("E-002", learned), &["the record of E-002 learned"]);
    }
}
