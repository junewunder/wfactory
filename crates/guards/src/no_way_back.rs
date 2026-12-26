mod words;

use wf::guard::{Advice, AfterTheCall, Answer, Asked, Example, Examples, Guard, Pattern, WhatRan};

use self::words::{is_listed, makes_something_public};

pub const NAME: &str = "no-way-back";

pub trait NoWayBack {
    const COMMANDS: &'static [&'static str];
}

pub struct OnlyPublishing;

impl NoWayBack for OnlyPublishing {
    const COMMANDS: &'static [&'static str] = &[];
}

pub fn guard() -> Guard {
    guard_for::<OnlyPublishing>()
}

pub fn guard_for<N: NoWayBack>() -> Guard {
    let listed = N::COMMANDS.iter().copied().map(Example::runs);
    Guard {
        name: String::from(NAME),
        stops: Pattern::Where(cannot_be_taken_back::<N>),
        answer: Answer::Ask,
        advice: Advice {
            reason: String::from(
                "This publishes something or changes a real system, which cannot be taken back, so it waits for a person's yes.",
            ),
            instead: String::from(
                "Without one, stop before this step: show what it would do, such as with --dry-run, npm pack or a private repository, and tell the person which command is left for them.",
            ),
        },
        examples: Examples {
            stopped: [
                "gh repo create o/r --public --source=. --push",
                "gh repo edit o/r --visibility public --accept-visibility-change-consequences",
                "gh repo edit --visibility=private",
                "gh api -X PATCH repos/o/r -f visibility=public",
                "gh api --method PATCH /repos/o/r -F private=false",
                "gh gist create notes.md",
                "gh release create v1 --notes 'Try it with --help'",
                "gh -R o/r release create v1",
                "npm publish",
                "npm --prefix pkg publish --access public",
                "npm publish --dry-run=false",
                "cargo publish -p a",
                "cargo +nightly publish",
                "cd a && uv publish --token t",
                "twine upload dist/*",
                "python3 -m twine upload dist/*",
                "uv run twine upload dist/*",
                "uvx twine upload dist/*",
                "uvx twine@6.1.0 upload dist/*",
                "uvx --with keyring twine upload dist/*",
                "uvx --from twine==6.1.0 twine upload dist/*",
                "uvx --with-requirements ci.txt --with-editable . twine upload dist/*",
                "uv tool run --from twine==6.1.0 twine upload dist/*",
                "uv run --with twine twine upload dist/*",
                "bash -c 'npm publish'",
            ]
            .map(Example::runs)
            .into_iter()
            .chain(listed)
            .collect(),
            let_through: [
                "gh repo create o/r --private",
                "gh repo create o/r --public=false --private",
                "gh repo create --public --help",
                "gh repo view o/r --json visibility",
                "gh repo edit o/r --description public",
                "gh api repos/o/r",
                "gh api repos/o/r/issues -f title=visibility=public",
                "gh gist list",
                "gh gist create -h",
                "gh release view v1",
                "gh release list",
                "npm pack",
                "npm publish --dry-run",
                "npm install publish",
                "npm help publish",
                "cargo publish --dry-run",
                "cargo publish -n",
                "cargo publish -vn -p a",
                "cargo package --list",
                "uv publish --dry-run",
                "uv build",
                "twine check dist/*",
                "uvx --from twine==6.1.0 twine check dist/*",
                "uvx --with twine upload dist/*",
                "echo npm publish",
                "git commit -m 'cargo publish'",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: None,
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Tells(WhatRan {
            happened: String::from(
                "This may have published something or changed a real system, which cannot be taken back.",
            ),
            undo: String::from(
                "Tell the person at once what went out and where. Withdraw nothing by yourself, since others may have it already.",
            ),
            next_time: String::from(
                "Show the person what the call would do, and wait for their yes before it.",
            ),
        })),
        at_git: None,
    }
}

fn cannot_be_taken_back<N: NoWayBack>(asked: &Asked<'_>) -> bool {
    asked
        .ran()
        .iter()
        .any(|ran| makes_something_public(ran) || is_listed(ran, N::COMMANDS))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Deploys;

    impl NoWayBack for Deploys {
        const COMMANDS: &'static [&'static str] = &[
            "./deploy.sh prod",
            "bin/migrate --database live",
            "bin/seed --database=live",
        ];
    }

    #[test]
    fn a_factorys_own_command_asks_with_the_words_it_lists_and_not_with_others() {
        let guard = guard_for::<Deploys>();
        assert_eq!(wf::guard::faults(std::slice::from_ref(&guard)), [""; 0]);
        for (command, asks) in [
            ("./deploy.sh prod", true),
            ("cd ops && ./deploy.sh --verbose prod", true),
            ("bash deploy.sh prod", true),
            ("bash -x ./deploy.sh prod", true),
            ("bash -euo pipefail ./deploy.sh prod", true),
            ("bash -o errexit deploy.sh prod", true),
            ("bash -O extglob --rcfile ci.rc deploy.sh prod", true),
            ("bash deploy.sh prod -c", true),
            ("bin/migrate --yes --database live", true),
            ("bin/migrate --database=live", true),
            ("bash -eo pipefail bin/migrate --database=live", true),
            ("bin/seed --database=live", true),
            ("bin/seed --database live", true),
            ("./deploy.sh staging", false),
            ("./deploy.sh prod-copy", false),
            ("bash deploy.sh staging", false),
            ("bash -euo pipefail ./deploy.sh staging", false),
            ("bash -n deploy.sh prod", false),
            ("bin/migrate --database test", false),
            ("bin/migrate --database=test", false),
            ("bin/seed --database test", false),
            ("bin/seed --database=test", false),
            ("cat deploy.sh prod", false),
            ("echo ./deploy.sh prod", false),
        ] {
            let found = guard.matches_example(&Example::runs(command)).unwrap();
            assert_eq!(found, asks, "{command}");
        }
    }
}
