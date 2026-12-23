use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, bail};
use experiments::{Adoptions, Pinned, Retirements, Rewording};

use crate::machine_first::{asked, default_branch_refs};
use crate::test_items;

const PINS: &str = "xtask/pinned_texts.toml";

type Pins = BTreeMap<Pinned, String>;

struct Named {
    by: String,
    rewording: Rewording,
}

fn ground_rules(source: &str) -> Option<String> {
    let words: Vec<&str> = test_items::words(source)
        .iter()
        .map(|word| word.text)
        .collect();
    let start = words
        .windows(2)
        .position(|pair| pair == ["const", "LIST"])?;
    let list = words[start..].split(|word| *word == ";").next()?;
    let rules = list.windows(2).filter(|pair| *pair == ["Rule", "{"]);
    let sentences: Vec<String> = list
        .windows(3)
        .filter(|three| three[..2] == ["sentence", ":"])
        .map(|three| serde_json::from_str(three[2]).ok())
        .collect::<Option<_>>()?;
    (!sentences.is_empty() && sentences.len() == rules.count()).then(|| sentences.join(" "))
}

fn wording(root: &Path, text: Pinned) -> anyhow::Result<String> {
    let path = text.path();
    let held =
        std::fs::read_to_string(root.join(path)).with_context(|| format!("cannot read {path}"))?;
    match text {
        Pinned::AgentsMd => Ok(held),
        Pinned::GroundRules => ground_rules(&held).with_context(|| {
            format!(
                "cannot read the ground rules in {path}: keep them in const LIST, each a Rule whose sentence is one plain string literal, or teach xtask/src/pinned_texts.rs where they are now"
            )
        }),
    }
}

fn pins(root: &Path) -> anyhow::Result<Pins> {
    let text =
        std::fs::read_to_string(root.join(PINS)).with_context(|| format!("cannot read {PINS}"))?;
    toml::from_str(&text)
        .with_context(|| format!("{PINS} does not give one fingerprint for each pinned text"))
}

fn moved_pins(root: &Path, pins: &Pins) -> anyhow::Result<Option<String>> {
    for base in default_branch_refs(root)? {
        let Some(text) = asked(root, &["show", &format!("{base}:{PINS}")])? else {
            continue;
        };
        let before: Pins =
            toml::from_str(&text).with_context(|| format!("cannot read {PINS} on {base}"))?;
        if before
            .iter()
            .any(|(text, pinned)| pins.get(text) != Some(pinned))
        {
            return Ok(Some(format!(
                "{PINS} differs from the one on {base}: it holds where the records start and never moves, so put it back with git restore --source {base} -- {PINS}, and record a change to a pinned text with experiment adopt or experiment retire"
            )));
        }
    }
    Ok(None)
}

fn named(root: &Path) -> anyhow::Result<Vec<Named>> {
    let (Ok(adoptions), Ok(retirements)) = (
        Adoptions::of_checkout(root).all(),
        Retirements::of_checkout(root).all(),
    ) else {
        bail!(
            "which wording of the pinned texts was recorded cannot be told from records with problems: correct what the experiment records step reports, then run this again"
        );
    };
    let adopted = adoptions
        .iter()
        .map(|it| (it.adoption.titled(), &it.adoption.rewords));
    let retired = retirements
        .iter()
        .map(|it| (it.retirement.titled(), &it.retirement.rewords));
    Ok(adopted
        .chain(retired)
        .flat_map(|(by, rewords)| {
            rewords.iter().map(move |rewording| Named {
                by: by.clone(),
                rewording: rewording.clone(),
            })
        })
        .collect())
}

fn refusal(text: Pinned, pinned: &str, current: &str, named: &[Named]) -> Option<String> {
    let named: Vec<&Named> = named
        .iter()
        .filter(|it| it.rewording.text == text)
        .collect();
    let mut reached = BTreeMap::from([(pinned, 1)]);
    for Named { rewording, .. } in &named {
        *reached.entry(&rewording.fingerprint_after).or_insert(0) += 1;
        *reached.entry(&rewording.fingerprint_before).or_insert(0) -= 1;
    }
    reached.retain(|_, times| *times != 0);
    let ends: Vec<(&str, i32)> = reached.into_iter().collect();
    let path = text.path();
    match ends[..] {
        [(last, 1)] if last == current => None,
        [(last, 1)] => Some(format!(
            "the {text} text in {path} changed: its fingerprint is {current}, and the records leave it at {last}. Every session reads it, so a change to it costs a record: run experiment adopt with --scope {path} --rewords {text}={last}..{current} and, as its evidence, --issue with the issue that asked for the change or --evidence with an experiment; or, when the change takes something out, experiment retire with the same --rewords. If this change has its record already, correct fingerprint_after there to {current}, or delete the record if the wording went back. Leave {PINS} as it is"
        )),
        _ => {
            let listed: Vec<String> = named
                .iter()
                .map(|it| {
                    format!(
                        "{} from {} to {}",
                        it.by, it.rewording.fingerprint_before, it.rewording.fingerprint_after
                    )
                })
                .collect();
            Some(format!(
                "the records that reword the {text} text in {path} do not follow one another: {}. The first starts at {pinned}, each later one where the one before it ended, and the last ends at {current}, the text as it is: correct the fingerprints in the record this change adds",
                listed.join(", ")
            ))
        }
    }
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let pins = pins(root)?;
    let named = named(root)?;
    let mut refused: Vec<String> = moved_pins(root, &pins)?.into_iter().collect();
    for text in [Pinned::GroundRules, Pinned::AgentsMd] {
        let current = Pinned::fingerprint(&wording(root, text)?);
        let pinned = pins.get(&text).with_context(|| {
            format!("{PINS} has no fingerprint for {text}: add {text} = \"{current}\"")
        })?;
        refused.extend(refusal(text, pinned, &current, &named));
    }
    if !refused.is_empty() {
        bail!("{}", refused.join("\n"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use experiments::{
        Adoptions, NewAdoption, NewRetirement, Pinned, Retirements, Retires, Rewording, Scope,
    };
    use tempfile::TempDir;

    use super::{PINS, check, ground_rules, wording};
    use crate::files::tests::git;

    const TEXTS: [Pinned; 2] = [Pinned::GroundRules, Pinned::AgentsMd];
    const ADDED: &str = "Ask whose choice it is.";

    fn holding(text: Pinned, lines: &[&str]) -> String {
        match text {
            Pinned::AgentsMd => lines.iter().map(|line| format!("{line}\n")).collect(),
            Pinned::GroundRules => {
                let rules: String = lines
                    .iter()
                    .map(|line| {
                        format!("    Rule {{\n        id: \"a\",\n        sentence: {line:?},\n        held_by: HeldBy::Nothing {{ why: \"b; c\" }},\n    }},\n")
                    })
                    .collect();
                format!(
                    "pub struct Rule {{\n    pub sentence: &'static str,\n}}\n\nconst LIST: &[Rule] = &[\n{rules}];\n\nfn joined() {{}}\n"
                )
            }
        }
    }

    struct Tree(TempDir);

    impl Tree {
        fn pinned() -> Tree {
            let tree = Tree(tempfile::tempdir().unwrap());
            for text in TEXTS {
                tree.write(text.path(), &holding(text, &["Be kind."]));
            }
            let pins: String = TEXTS
                .iter()
                .map(|text| format!("{text} = \"{}\"\n", tree.fingerprint(*text)))
                .collect();
            tree.write(PINS, &pins);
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

        fn fingerprint(&self, text: Pinned) -> String {
            Pinned::fingerprint(&wording(self.root(), text).unwrap())
        }

        fn rewords(&self, text: Pinned, lines: &[&str]) -> Rewording {
            let fingerprint_before = self.fingerprint(text);
            self.write(text.path(), &holding(text, lines));
            Rewording {
                text,
                fingerprint_before,
                fingerprint_after: self.fingerprint(text),
            }
        }

        fn adopts(&self, rewording: &Rewording) {
            Adoptions::of_checkout(self.root())
                .adopt(&NewAdoption {
                    title: String::from("Made-up line"),
                    scope: vec![Scope {
                        path: String::from(rewording.text.path()),
                        text: None,
                    }],
                    replaces: String::from("nothing"),
                    evidence: Vec::new(),
                    issue: Some("#12".parse().unwrap()),
                    reopen_when: String::from("a made-up model asks unprompted"),
                    rewords: vec![rewording.clone()],
                    default_arm: None,
                })
                .unwrap();
        }

        fn retires(&self, line: &str, rewording: &Rewording) {
            Retirements::of_checkout(self.root())
                .retire(&NewRetirement {
                    title: String::from("Made-up removal"),
                    retires: Retires::Scope(Scope {
                        path: String::from(rewording.text.path()),
                        text: Some(String::from(line)),
                    }),
                    evidence: Vec::new(),
                    observed: Some(String::from("a made-up model asks unprompted")),
                    return_when: String::from("a made-up model stops asking"),
                    rewords: vec![rewording.clone()],
                })
                .unwrap();
        }

        #[track_caller]
        fn passes(&self) {
            check(self.root()).unwrap();
        }

        #[track_caller]
        fn refuses(&self, says: &[&str]) {
            let refused = check(self.root()).unwrap_err().to_string();
            assert_eq!(refused.lines().count(), 1, "{refused}");
            for part in says {
                assert!(refused.contains(part), "{part}: {refused}");
            }
        }
    }

    #[test]
    fn a_line_added_to_either_text_is_refused_until_an_adoption_names_the_new_fingerprint() {
        for text in TEXTS {
            let tree = Tree::pinned();
            tree.passes();
            let added = tree.rewords(text, &["Be kind.", ADDED]);
            tree.refuses(&[
                &format!("the {text} text in {} changed", text.path()),
                &format!(
                    "experiment adopt with --scope {} --rewords {added}",
                    text.path()
                ),
                "experiment retire",
            ]);
            tree.adopts(&added);
            tree.passes();
        }
    }

    #[test]
    fn a_record_for_one_text_says_nothing_about_the_other() {
        let tree = Tree::pinned();
        let added = tree.rewords(Pinned::GroundRules, &["Be kind.", ADDED]);
        tree.adopts(&added);
        tree.rewords(Pinned::AgentsMd, &["Be kind.", ADDED]);
        tree.refuses(&["the agents-md text in AGENTS.md changed"]);
    }

    #[test]
    fn a_record_of_an_earlier_wording_passes_no_later_edit_also_not_one_back_to_it() {
        for text in TEXTS {
            let tree = Tree::pinned();
            let first = tree.rewords(text, &["Be kind.", ADDED]);
            tree.adopts(&first);
            let second = tree.rewords(text, &["Be kind.", ADDED, "Be brief."]);
            tree.refuses(&[&second.to_string()]);
            tree.adopts(&second);
            tree.passes();
            for earlier in [&["Be kind.", ADDED][..], &["Be kind."]] {
                let back = tree.rewords(text, earlier);
                tree.refuses(&[&format!(
                    "{text}={}..{}",
                    second.fingerprint_after, back.fingerprint_after
                )]);
            }
        }
    }

    #[test]
    fn a_line_taken_out_passes_once_a_retirement_names_the_wording_without_it() {
        for text in TEXTS {
            let tree = Tree::pinned();
            tree.adopts(&tree.rewords(text, &["Be kind.", ADDED]));
            let removed = tree.rewords(text, &["Be kind."]);
            tree.refuses(&[&removed.to_string()]);
            tree.retires(ADDED, &removed);
            tree.passes();
        }
    }

    #[test]
    fn records_that_both_start_from_one_wording_are_refused_until_one_follows_the_other() {
        let tree = Tree::pinned();
        let theirs = tree.rewords(Pinned::AgentsMd, &["Be kind.", "Be brief."]);
        tree.adopts(&theirs);
        tree.write("AGENTS.md", "Be kind.\n");
        let mut ours = tree.rewords(Pinned::AgentsMd, &["Be kind.", ADDED]);
        tree.adopts(&ours);
        tree.rewords(Pinned::AgentsMd, &["Be kind.", "Be brief.", ADDED]);
        let merged = tree.fingerprint(Pinned::AgentsMd);
        tree.refuses(&[
            "do not follow one another",
            "Made-up line (A-002)",
            &format!("the last ends at {merged}"),
        ]);
        std::fs::remove_file(tree.root().join("experiments/adoptions/A-002.toml")).unwrap();
        ours.fingerprint_before = theirs.fingerprint_after;
        ours.fingerprint_after = merged;
        tree.adopts(&ours);
        tree.passes();
    }

    #[test]
    fn a_pin_moved_by_hand_is_no_record() {
        let tree = Tree::pinned();
        let root = tree.root();
        git(root, &["init", "-q", "-b", "main"]).unwrap();
        git(root, &["add", "-A"]).unwrap();
        git(
            root,
            &[
                "-c",
                "user.name=synthetic",
                "-c",
                "user.email=synthetic@localhost",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
                "commit",
                "-q",
                "-m",
                "start",
            ],
        )
        .unwrap();
        git(root, &["switch", "-q", "-c", "work"]).unwrap();
        tree.passes();
        let added = tree.rewords(Pinned::AgentsMd, &["Be kind.", ADDED]);
        let pins = std::fs::read_to_string(root.join(PINS)).unwrap();
        tree.write(
            PINS,
            &pins.replace(
                &format!("agents-md = \"{}\"", added.fingerprint_before),
                &format!("agents-md = \"{}\"", added.fingerprint_after),
            ),
        );
        tree.refuses(&["differs from the one on refs/heads/main", "never moves"]);
    }

    #[test]
    fn a_change_beside_the_sentences_leaves_the_ground_rules_as_they_were() {
        let tree = Tree::pinned();
        let path = Pinned::GroundRules.path();
        let source = std::fs::read_to_string(tree.root().join(path)).unwrap();
        tree.write(
            path,
            &source
                .replace("b; c", "another reason; there")
                .replace("id: \"a\"", "id: \"d\""),
        );
        tree.passes();
    }

    #[test]
    fn rules_that_cannot_be_read_are_refused_and_never_taken_for_none() {
        let rules = holding(Pinned::GroundRules, &["Be kind.", "Ask \"why\"."]);
        assert_eq!(
            ground_rules(&rules).as_deref(),
            Some("Be kind. Ask \"why\".")
        );
        for unread in [
            rules.replace("\"Be kind.\"", "KIND"),
            rules.replace("sentence: \"Be kind.\",", "..KIND"),
            rules.replace("const LIST", "const RULES"),
            holding(Pinned::GroundRules, &[]),
        ] {
            assert_eq!(ground_rules(&unread), None, "{unread}");
        }
    }

    #[test]
    fn records_with_problems_leave_the_reason_to_their_own_step() {
        let tree = Tree::pinned();
        tree.write("experiments/E-001.toml", "id = ");
        tree.refuses(&["the experiment records step reports"]);
    }

    #[test]
    fn this_repo_passes_and_the_rules_read_here_are_those_sessions_are_given() {
        let root = crate::workspace_root().unwrap();
        check(&root).unwrap();
        let given = root.join("crates/harness/tests/support/ground_rules.txt");
        assert_eq!(
            wording(&root, Pinned::GroundRules).unwrap(),
            std::fs::read_to_string(given).unwrap(),
            "Teach ground_rules in xtask/src/pinned_texts.rs how LIST is written now: a sentence it misses reaches sessions with no record"
        );
    }
}
