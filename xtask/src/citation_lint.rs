use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use experiments::{Adopted, Adoptions, Id, Records};

use crate::{comment_lint, docs_lint, files, program_lint, test_items};

const HARNESS: &str = "crates/harness/src";

const DOC_FREE_TO_CITE: &str = "README.md";

const PREFIX: &str = "E-";

const FEWEST_DIGITS: usize = 3;

const SHOWS_THE_FORM: &str = "such as ";

const SAMPLE_RECORD: Sample = Sample {
    path: "crates/harness/src/experiment/trial.rs",
    line: "\"experiment\": \"E-001\",",
};

struct Sample {
    path: &'static str,
    line: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
struct Citation {
    path: PathBuf,
    line: usize,
    id: String,
}

fn ids_in(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    text.match_indices(PREFIX).filter_map(|(start, _)| {
        let digits = text[start + PREFIX.len()..]
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        let end = start + PREFIX.len() + digits;
        let mut before = text[..start].chars().rev();
        let follows_a_word = before.next().is_some_and(char::is_alphanumeric)
            && before.next().is_none_or(|c| c != '\\');
        let runs_on = text[end..]
            .chars()
            .next()
            .is_some_and(char::is_alphanumeric);
        (digits >= FEWEST_DIGITS && !follows_a_word && !runs_on).then_some(start..end)
    })
}

fn line_text(text: &str, at: usize) -> &str {
    let start = text[..at].rfind('\n').map_or(0, |newline| newline + 1);
    text[start..].lines().next().unwrap_or_default().trim()
}

fn cited_in_code(path: &Path, source: &str) -> Vec<Range<usize>> {
    let regions = test_items::regions(source);
    let inside = |regions: &[Range<usize>], id: &Range<usize>| {
        regions.iter().any(|region| region.contains(&id.start))
    };
    ids_in(source)
        .filter(|id| !inside(&regions.tests, id))
        .filter(|id| {
            !(inside(&regions.attributes, id) && source[..id.start].ends_with(SHOWS_THE_FORM))
        })
        .filter(|id| {
            !(path == Path::new(SAMPLE_RECORD.path)
                && line_text(source, id.start) == SAMPLE_RECORD.line)
        })
        .collect()
}

fn is_guidance_doc(relative: &Path) -> bool {
    let is_guide =
        relative.extension().is_some_and(|it| it == "md") && docs_lint::is_guide(relative);
    is_guide
        || docs_lint::ALLOWED
            .iter()
            .filter(|doc| **doc != DOC_FREE_TO_CITE)
            .any(|doc| relative == Path::new(doc))
}

fn is_guidance_code(relative: &Path) -> bool {
    relative.starts_with(HARNESS) && !program_lint::is_test_file(relative)
}

fn citations(root: &Path) -> anyhow::Result<Vec<Citation>> {
    let mut found = Vec::new();
    let mut files = files::with_extension(root, "md")?;
    files.extend(files::with_extension(root, "rs")?);
    for file in files {
        let path = file.strip_prefix(root).unwrap_or(&file);
        let is_code = is_guidance_code(path);
        if !is_code && !is_guidance_doc(path) {
            continue;
        }
        let text = std::fs::read_to_string(&file)
            .with_context(|| format!("cannot read {}", file.display()))?;
        let cited = if is_code {
            cited_in_code(path, &text)
        } else {
            ids_in(&text).collect()
        };
        found.extend(cited.into_iter().map(|id| Citation {
            path: path.to_path_buf(),
            line: comment_lint::line_of(&text, id.start),
            id: text[id].to_owned(),
        }));
    }
    Ok(found)
}

fn covers(adopted: &Adopted, id: Id, path: &Path) -> bool {
    let adoption = &adopted.adoption;
    adopted.retired_by.is_none()
        && adoption.evidence.contains(&id)
        && adoption
            .scope
            .iter()
            .any(|scope| path.starts_with(&scope.path))
}

fn refusal(
    citation: &Citation,
    titles: &BTreeMap<Id, String>,
    adoptions: &[Adopted],
) -> Option<String> {
    let Citation { path, line, id } = citation;
    let at = format!("{}:{line}", path.display());
    let known = id
        .parse::<Id>()
        .ok()
        .and_then(|id| Some((id, titles.get(&id)?)));
    let Some((id, title)) = known else {
        return Some(format!(
            "{at} cites the unknown experiment {id}, which has no record in {}: correct the id to one experiment list shows, or take the citation out",
            experiments::DIRECTORY
        ));
    };
    (!adoptions.iter().any(|adopted| covers(adopted, id, path))).then(|| {
        format!(
            "{at} cites {title}, and no adoption that still stands has it as evidence and {} in its scope. Guidance reaches every session, so it rests on decisions: record an adoption with experiment adopt, giving it --evidence {id} and --scope {}, or take the citation out",
            path.display(),
            path.display()
        )
    })
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let citations = citations(root)?;
    if citations.is_empty() {
        return Ok(());
    }
    let (Ok(records), Ok(adoptions)) = (
        Records::of_checkout(root).all(),
        Adoptions::of_checkout(root).all(),
    ) else {
        bail!(
            "guidance cites experiments, and which of them were adopted cannot be told from records with problems: correct what the experiment records step reports, then run this again"
        );
    };
    let titles = records
        .iter()
        .map(|record| (record.id(), record.title()))
        .collect();
    let refused: Vec<String> = citations
        .iter()
        .filter_map(|citation| refusal(citation, &titles, &adoptions))
        .collect();
    if !refused.is_empty() {
        bail!("{}", refused.join("\n"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use experiments::{
        AdoptionId, Adoptions, Closing, NewAdoption, NewRetirement, Records, Retirements, Retires,
        Scope,
    };
    use tempfile::TempDir;

    use super::{SAMPLE_RECORD, check, ids_in};
    use crate::files::tests::git;

    const RULES: &str = "crates/harness/src/rules.rs";
    const CITING: &str =
        "mod a;\n\nconst RULES: &str = \"Ask whose choice it is, because E-002 showed it.\";\n";

    struct Tree(TempDir);

    impl Tree {
        fn with_two_experiments() -> Tree {
            let tree = Tree(tempfile::tempdir().unwrap());
            git(tree.root(), &["init", "-q"]).unwrap();
            let records = Records::of_checkout(tree.root());
            for name in ["Made-up greeting", "Made-up reminder"] {
                let id = records
                    .create(&experiments::New {
                        name: String::from(name),
                        question: String::from("Does it help?"),
                        goal: "#12".parse().unwrap(),
                        parent: None,
                        targets: None,
                    })
                    .unwrap()
                    .id();
                let closing = Closing {
                    outcome: String::from("supported"),
                    learned: vec![String::from("it helped")],
                    uncertain: String::from("nothing"),
                    next: String::from("nothing"),
                };
                records.close(id, &closing, &[]).unwrap();
            }
            tree
        }

        fn root(&self) -> &Path {
            self.0.path()
        }

        fn write(&self, relative: &str, text: &str) {
            let path = self.root().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn adopt(&self, evidence: &str, scope: &str) -> AdoptionId {
            Adoptions::of_checkout(self.root())
                .adopt(&NewAdoption {
                    title: String::from("Made-up adoption"),
                    scope: vec![Scope {
                        path: String::from(scope),
                        text: None,
                    }],
                    replaces: String::from("nothing"),
                    evidence: vec![evidence.parse().unwrap()],
                    reopen_when: String::from("a made-up model needs no reminder"),
                    issue: None,
                    rewords: Vec::new(),
                    default_arm: None,
                })
                .unwrap()
                .adoption
                .id()
        }

        fn retire(&self, adoption: AdoptionId) {
            Retirements::of_checkout(self.root())
                .retire(&NewRetirement {
                    title: String::from("Made-up retirement"),
                    retires: Retires::Adoption(adoption),
                    evidence: Vec::new(),
                    observed: Some(String::from("a made-up model asks unprompted")),
                    return_when: String::from("a made-up model stops asking"),
                    rewords: Vec::new(),
                })
                .unwrap();
        }

        fn refused(&self) -> Vec<String> {
            match check(self.root()) {
                Ok(()) => Vec::new(),
                Err(error) => error.to_string().lines().map(String::from).collect(),
            }
        }
    }

    #[test]
    fn a_rule_that_cites_an_experiment_is_refused_until_an_adoption_covers_its_file() {
        let tree = Tree::with_two_experiments();
        tree.write(RULES, CITING);
        tree.write("AGENTS.md", "Be kind.\n");
        let refused = tree.refused();
        assert_eq!(refused.len(), 1, "{refused:?}");
        for part in [
            "crates/harness/src/rules.rs:3 cites Made-up reminder (E-002)",
            "record an adoption with experiment adopt",
            "or take the citation out",
        ] {
            assert!(refused[0].contains(part), "{part}: {refused:?}");
        }

        tree.adopt("E-002", "AGENTS.md");
        assert_eq!(tree.refused(), refused, "another file's adoption");
        tree.adopt("E-001", RULES);
        assert_eq!(tree.refused(), refused, "another experiment's adoption");
        tree.adopt("E-002", RULES);
        assert!(tree.refused().is_empty(), "{:?}", tree.refused());
    }

    #[test]
    fn a_retired_adoption_covers_nothing_until_the_experiment_is_adopted_again() {
        let tree = Tree::with_two_experiments();
        tree.write(RULES, CITING);
        let refused = tree.refused();
        let adoption = tree.adopt("E-002", RULES);
        assert!(tree.refused().is_empty(), "{:?}", tree.refused());
        tree.retire(adoption);
        assert_eq!(tree.refused(), refused);
        tree.adopt("E-002", RULES);
        assert!(tree.refused().is_empty(), "{:?}", tree.refused());
    }

    #[test]
    fn an_adoption_scoped_to_a_directory_covers_the_files_in_it_only() {
        let tree = Tree::with_two_experiments();
        tree.write("crates/harness/src/ask/first.rs", CITING);
        tree.write("crates/harness/src/ask.rs", CITING);
        tree.adopt("E-002", "crates/harness/src/ask");
        let refused = tree.refused();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].starts_with("crates/harness/src/ask.rs:3 "));
    }

    #[test]
    fn every_guidance_doc_is_read_and_every_citation_is_reported() {
        let tree = Tree::with_two_experiments();
        let guidance = [
            "AGENTS.md",
            "CLAUDE.md",
            "docs/harness.md",
            "docs/overseer.md",
        ];
        for doc in guidance {
            tree.write(doc, "Ask first.\nSee E-001 and [the pilot](E-002.toml).\n");
        }
        let refused = tree.refused();
        assert_eq!(refused.len(), guidance.len() * 2, "{refused:?}");
        for (said, doc) in refused.chunks(2).zip(guidance) {
            assert!(said[0].starts_with(&format!("{doc}:2 cites Made-up greeting (E-001)")));
            assert!(said[1].starts_with(&format!("{doc}:2 cites Made-up reminder (E-002)")));
        }
    }

    #[test]
    fn the_readme_and_tests_cite_freely_and_so_does_code_that_guides_no_session() {
        let tree = Tree::with_two_experiments();
        for free in [
            "README.md",
            "crates/harness/src/rules/tests.rs",
            "crates/harness/src/rules/tests/words.rs",
            "crates/harness/tests/rules.rs",
            "crates/lane/src/run.rs",
        ] {
            tree.write(free, CITING);
        }
        tree.write(
            RULES,
            &format!("const RULES: &str = \"Ask.\";\n\n#[cfg(test)]\nmod tests {{\n{CITING}}}\n"),
        );
        assert!(tree.refused().is_empty(), "{:?}", tree.refused());
    }

    #[test]
    fn a_rule_below_a_test_module_is_still_read() {
        let tree = Tree::with_two_experiments();
        tree.write(RULES, &format!("#[cfg(test)]\nmod tests;\n{CITING}"));
        let refused = tree.refused();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].starts_with("crates/harness/src/rules.rs:5 "));
    }

    #[test]
    fn shipped_help_beside_a_test_only_command_is_still_read() {
        let tree = Tree::with_two_experiments();
        tree.write(
            RULES,
            "enum Command {\n    #[cfg(test)]\n    Probe,\n    #[command(about = \"Ask first, because E-002 showed it\")]\n    Ask(Ask),\n}\n",
        );
        let refused = tree.refused();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].starts_with("crates/harness/src/rules.rs:4 "));
    }

    #[test]
    fn an_id_without_a_record_is_unknown() {
        let tree = Tree::with_two_experiments();
        tree.write("AGENTS.md", "E-007 showed it.\nE-0002 did too.\n");
        let refused = tree.refused();
        assert_eq!(refused.len(), 2, "{refused:?}");
        assert!(refused[0].starts_with("AGENTS.md:1 cites the unknown experiment E-007"));
        assert!(refused[1].starts_with("AGENTS.md:2 cites the unknown experiment E-0002"));
    }

    #[test]
    fn help_may_show_an_ids_form_but_not_cite_one() {
        let tree = Tree::with_two_experiments();
        let help = |text: &str| {
            format!(
                "#[derive(Args)]\nstruct A {{\n    #[arg(help = \"{text}\")]\n    id: Id,\n}}\n"
            )
        };
        tree.write(RULES, &help("The experiment's id, such as E-002"));
        assert!(tree.refused().is_empty(), "{:?}", tree.refused());
        tree.write(RULES, &help("Ask first, because E-002 showed it"));
        assert_eq!(tree.refused().len(), 1);
        tree.write(
            RULES,
            "const RULES: &str = \"Ask first: a pilot such as E-002 showed it\";\n",
        );
        assert_eq!(tree.refused().len(), 1);
    }

    #[test]
    fn records_with_problems_leave_the_reason_to_their_own_step() {
        let tree = Tree::with_two_experiments();
        tree.write("experiments/E-003.toml", "id = ");
        assert!(tree.refused().is_empty());
        tree.write(RULES, CITING);
        let refused = tree.refused();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].contains("the experiment records step reports"));
    }

    #[test]
    fn an_id_is_a_word_of_its_own_also_after_an_escape() {
        let found = |text: &'static str| ids_in(text).map(|at| &text[at]).collect::<Vec<_>>();
        assert_eq!(
            found("(E-001), experiments/E-002.toml\\nE-003 and E-1000."),
            ["E-001", "E-002", "E-003", "E-1000"]
        );
        assert_eq!(
            found("_E-001_ __E-002__ *E-003* `E-004`"),
            ["E-001", "E-002", "E-003", "E-004"]
        );
        assert!(found("CASE-001 1E-005 E-1 E-NNN E-001st A-001 nE-001").is_empty());
    }

    #[test]
    fn this_repo_passes_and_still_has_the_sample_record() {
        let root = crate::workspace_root().unwrap();
        check(&root).unwrap();
        let source = std::fs::read_to_string(root.join(SAMPLE_RECORD.path)).unwrap();
        assert!(
            source.lines().any(|line| line.trim() == SAMPLE_RECORD.line),
            "SAMPLE_RECORD in xtask/src/citation_lint.rs names a line {} no longer has: correct it or remove it",
            SAMPLE_RECORD.path
        );
    }
}
