use anyhow::{Context, bail, ensure};
use repo_checks::{Advice, Does, Kind, Listing, Script};
use serde::Serialize;

const SEE_THE_LIST: &str = "repo-checks lists what there is";

#[derive(Debug, Clone, Copy)]
struct Listed<'a> {
    script: &'a Script,
    kind: Option<Kind>,
    does: Option<Does>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotTried {
    pub command: String,
    pub directory: String,
    pub why: String,
}

#[derive(Debug, Default)]
pub struct Chosen<'a> {
    pub to_try: Vec<&'a Script>,
    pub not_tried: Vec<NotTried>,
}

pub struct Wanted<'a> {
    pub names: &'a [String],
    pub kinds: &'a [Kind],
    pub directory: Option<&'a str>,
}

pub fn place(script: &Script) -> String {
    match script.directory.as_str() {
        "." => script.command.clone(),
        directory => format!("{} in {directory}", script.command),
    }
}

fn why_it_cannot_run(script: &Script) -> Option<String> {
    (!script.needs.is_empty()).then(|| {
        format!(
            "it takes arguments nobody has given: {}",
            script.needs.join(", ")
        )
    })
}

fn why_its_kind_is_not_enough(script: &Script) -> Option<String> {
    let by_name = "so it is tried only by name";
    if script.advice == Some(Advice::Discouraged) {
        let said = script
            .guides
            .iter()
            .find(|said| said.advice == script.advice)?;
        let sentence = said.sentence.as_deref().unwrap_or_default();
        return Some(format!(
            "{}:{} discourages it, {by_name}: {sentence}",
            said.file, said.line
        ));
    }
    script
        .is_only_in_a_guide()
        .then(|| format!("only the text of {} names it, {by_name}", script.file))
}

impl Wanted<'_> {
    pub fn of<'l>(&self, listing: &'l Listing) -> anyhow::Result<Chosen<'l>> {
        let checks = listing.checks.iter().map(|check| Listed {
            script: &check.script,
            kind: Some(check.kind),
            does: None,
        });
        let not_checks = listing.not_checks.iter().map(|not| Listed {
            script: &not.script,
            kind: None,
            does: Some(not.does),
        });
        let directory = self
            .directory
            .map(|directory| match directory.trim_end_matches('/') {
                "" => ".",
                directory => directory.strip_prefix("./").unwrap_or(directory),
            });
        let listed: Vec<Listed<'l>> = checks
            .chain(not_checks)
            .filter(|listed| directory.is_none_or(|at| listed.script.directory == at))
            .collect();
        let mut named: Vec<&Script> = Vec::new();
        for name in self.names {
            let script = named_by(&listed, name)?;
            if let Some(why) = why_it_cannot_run(script) {
                bail!("{} cannot be tried: {why}", place(script));
            }
            named.push(script);
        }
        for kind in self.kinds {
            ensure!(
                listed.iter().any(|listed| listed.kind == Some(*kind)),
                "no check of the kind {kind} is listed: {SEE_THE_LIST}"
            );
        }
        let mut chosen = Chosen::default();
        for Listed { script, kind, .. } in listed {
            if named.contains(&script) {
                chosen.to_try.push(script);
            } else if kind.is_some_and(|kind| self.kinds.contains(&kind)) {
                match why_it_cannot_run(script).or_else(|| why_its_kind_is_not_enough(script)) {
                    None => chosen.to_try.push(script),
                    Some(why) => chosen.not_tried.push(NotTried {
                        command: script.command.clone(),
                        directory: script.directory.clone(),
                        why,
                    }),
                }
            }
        }
        Ok(chosen)
    }
}

fn named_by<'l>(listed: &[Listed<'l>], name: &str) -> anyhow::Result<&'l Script> {
    let is_whole = |command: &str| command == name;
    let is_its_ending = |command: &str| {
        command
            .strip_suffix(name)
            .is_some_and(|before| before.ends_with(' '))
    };
    let that = |is_only_in_a_guide: bool, fits: &dyn Fn(&str) -> bool| -> Vec<Listed<'l>> {
        listed
            .iter()
            .filter(|listed| listed.script.is_only_in_a_guide() == is_only_in_a_guide)
            .filter(|listed| fits(&listed.script.command))
            .copied()
            .collect()
    };
    let found = [false, true]
        .into_iter()
        .flat_map(|is_only_in_a_guide| {
            [
                that(is_only_in_a_guide, &is_whole),
                that(is_only_in_a_guide, &is_its_ending),
            ]
        })
        .find(|found| !found.is_empty())
        .unwrap_or_default();
    let first = found
        .first()
        .with_context(|| format!("no command {name:?} is listed: {SEE_THE_LIST}"))?;
    if found.len() > 1 {
        let places: Vec<String> = found.iter().map(|found| place(found.script)).collect();
        bail!(
            "{name:?} is more than one command: {}. Give the whole command, and --directory where that is the same",
            places.join(", ")
        );
    }
    if let Some(does) = first.does
        && !is_whole(&first.script.command)
    {
        bail!(
            "{} is listed as not a check, since it {}: look at what it does, and to try it anyway give its whole command, {:?}",
            place(first.script),
            does,
            first.script.command
        );
    }
    Ok(first.script)
}

#[cfg(test)]
mod tests {
    use repo_checks::{
        Advice, Check, Does, Evidence, Kind, Listing, NotACheck, Said, SaidBy, Script,
    };

    use super::{Wanted, place};

    fn script(command: &str, directory: &str, needs: &[&str]) -> Script {
        Script {
            name: String::new(),
            runs: Vec::new(),
            commands: Vec::new(),
            command: command.to_owned(),
            directory: directory.to_owned(),
            file: String::from("made-up"),
            needs: needs.iter().map(ToString::to_string).collect(),
            calls: Vec::new(),
            advice: None,
            guides: Vec::new(),
            in_ci: repo_checks::AsInCi::default(),
        }
    }

    fn listing() -> Listing {
        let check = |command, directory, needs: &[&str], kind| Check {
            script: script(command, directory, needs),
            kind,
            from: None,
        };
        Listing {
            top: String::from("/made-up"),
            checks: vec![
                check("npm run lint", "web", &[], Kind::Lint),
                check("npm run lint", "api", &[], Kind::Lint),
                check("make tests", ".", &[], Kind::Tests),
                check("just try <FILE>", ".", &["FILE"], Kind::Tests),
                check("make other", ".", &[], Kind::CannotTell),
            ],
            not_checks: vec![NotACheck {
                script: script("make ship", ".", &[]),
                does: Does::Deploys,
                from: Evidence {
                    by: SaidBy::Name,
                    words: Vec::new(),
                },
            }],
            no_command: Vec::new(),
            ci: Vec::new(),
            not_read: Vec::new(),
            left_out: Vec::new(),
            not_on_disk: 0,
        }
    }

    fn chosen(
        names: &[&str],
        kinds: &[Kind],
        directory: Option<&str>,
    ) -> Result<Vec<String>, String> {
        let names: Vec<String> = names.iter().map(ToString::to_string).collect();
        let listing = listing();
        let wanted = Wanted {
            names: &names,
            kinds,
            directory,
        };
        wanted
            .of(&listing)
            .map(|chosen| {
                let not = chosen
                    .not_tried
                    .iter()
                    .map(|not| format!("not {}", not.command));
                chosen
                    .to_try
                    .iter()
                    .map(|script| place(script))
                    .chain(not)
                    .collect()
            })
            .map_err(|error| error.to_string())
    }

    type Case<'a> = (&'a [&'a str], &'a [Kind], Option<&'a str>, &'a [&'a str]);

    #[test]
    fn a_command_is_named_whole_or_by_how_it_ends_and_a_kind_takes_each_of_its_checks_once() {
        let table: [Case<'_>; 6] = [
            (&["make tests"], &[], None, &["make tests"]),
            (&["tests"], &[], None, &["make tests"]),
            (&["lint"], &[], Some("web/"), &["npm run lint in web"]),
            (
                &["tests"],
                &[Kind::Tests],
                None,
                &["make tests", "not just try <FILE>"],
            ),
            (
                &[],
                &[Kind::Lint],
                None,
                &["npm run lint in web", "npm run lint in api"],
            ),
            (&["other"], &[], Some("."), &["make other"]),
        ];
        for (names, kinds, directory, expected) in table {
            let expected: Vec<String> = expected.iter().map(ToString::to_string).collect();
            assert_eq!(chosen(names, kinds, directory), Ok(expected), "{names:?}");
        }
    }

    #[test]
    fn what_is_not_a_check_is_tried_only_under_its_whole_command() {
        let refused = chosen(&["ship"], &[], None).unwrap_err();
        assert!(
            refused.contains("not a check, since it deploys"),
            "{refused}"
        );
        assert!(refused.contains("\"make ship\""), "{refused}");
        assert_eq!(
            chosen(&["make ship"], &[], None),
            Ok(vec![String::from("make ship")])
        );
    }

    #[test]
    fn a_command_a_guide_discourages_or_alone_names_is_tried_by_name_and_not_by_its_kind() {
        let mut listing = listing();
        listing.checks.truncate(3);
        for (at, file, advice) in [
            (0, "made-up", Some(Advice::Recommended)),
            (1, "AGENTS.md", Some(Advice::Discouraged)),
        ] {
            listing.checks[at].script.advice = advice;
            listing.checks[at].script.guides = vec![Said {
                file: file.to_owned(),
                line: 3,
                command: String::from("npm run lint"),
                sentence: Some(String::from("Never.")),
                advice,
            }];
        }
        let by = |names: &[String], kinds: &[Kind], directory| {
            let wanted = Wanted {
                names,
                kinds,
                directory,
            };
            let chosen = wanted.of(&listing).unwrap();
            let why = chosen.not_tried.iter().map(|not| not.why.clone());
            (chosen.to_try.len(), why.collect::<Vec<_>>())
        };
        assert_eq!(
            by(&[], &[Kind::Lint], None),
            (
                0,
                vec![
                    String::from("only the text of made-up names it, so it is tried only by name"),
                    String::from("AGENTS.md:3 discourages it, so it is tried only by name: Never."),
                ]
            )
        );
        let names = [String::from("lint")];
        assert_eq!(by(&names, &[], Some("api")), (1, Vec::new()));
        assert_eq!(by(&names, &[], Some("web")), (1, Vec::new()));
    }

    #[test]
    fn a_name_picks_a_declared_command_before_one_only_a_guide_names() {
        let mut listing = listing();
        for (command, directory) in [
            ("tests", "."),
            ("cargo tests", "."),
            ("pnpm tests", "."),
            ("x only", "."),
            ("make tests", "web"),
        ] {
            let mut script = script(command, directory, &[]);
            script.file = String::from("README.md");
            script.guides = vec![Said {
                file: script.file.clone(),
                line: 1,
                command: command.to_owned(),
                sentence: None,
                advice: None,
            }];
            listing.checks.push(Check {
                script,
                kind: Kind::Tests,
                from: None,
            });
        }
        let picked = |listing: &Listing, name: &str, directory| {
            let wanted = Wanted {
                names: &[name.to_owned()],
                kinds: &[],
                directory,
            };
            let chosen = wanted.of(listing).map_err(|error| error.to_string())?;
            Ok::<_, String>(place(chosen.to_try[0]))
        };
        for (name, directory, expected) in [
            ("tests", None, "make tests"),
            ("tests", Some("."), "make tests"),
            ("make tests", None, "make tests"),
            ("make tests", Some("web"), "make tests in web"),
            ("cargo tests", None, "cargo tests"),
            ("only", None, "x only"),
        ] {
            let picked = picked(&listing, name, directory);
            assert_eq!(picked.as_deref(), Ok(expected), "{name}");
        }
        listing.checks.retain(|check| {
            check.script.file == "README.md" && check.script.command != "make tests"
        });
        assert_eq!(
            picked(&listing, "tests", None).as_deref(),
            Ok("tests"),
            "where no declared command fits"
        );
        listing
            .checks
            .retain(|check| check.script.command != "tests");
        let refused = picked(&listing, "tests", Some(".")).unwrap_err();
        assert!(refused.contains("cargo tests, pnpm tests"), "{refused}");
    }

    #[test]
    fn a_name_that_says_no_one_command_that_can_run_is_refused() {
        for (name, why) in [
            ("npm run lint", "npm run lint in web, npm run lint in api"),
            ("ests", "no command \"ests\" is listed"),
            ("just try <FILE>", "arguments nobody has given: FILE"),
        ] {
            let refused = chosen(&[name], &[], None).unwrap_err();
            assert!(refused.contains(why), "{name}: {refused}");
        }
        let refused = chosen(&[], &[Kind::Format], None).unwrap_err();
        assert!(refused.contains("the kind format"), "{refused}");
    }
}
