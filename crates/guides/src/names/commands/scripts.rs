use std::collections::BTreeSet;

use serde_json::Value;

use super::{Judged, Repo, is_a_placeholder, leads_outside};

const FILE: &str = "package.json";
const YARN: &str = "yarn";
const NPM: &str = "npm";
const ALONE: [&str; 6] = ["-s", "--silent", "-r", "--recursive", "-ws", "--workspaces"];
const TAKE_A_WORD: [&str; 8] = [
    "--prefix",
    "-C",
    "--dir",
    "--cwd",
    "-w",
    "--workspace",
    "--filter",
    "-F",
];
const NPM_RUNS_WITHOUT_RUN: [&str; 3] = ["start", "stop", "restart"];
const THEIR_OWN: [&str; 45] = [
    "add",
    "approve-builds",
    "audit",
    "bin",
    "cache",
    "config",
    "constraints",
    "create",
    "dedupe",
    "deploy",
    "dlx",
    "env",
    "exec",
    "explain",
    "fetch",
    "global",
    "help",
    "i",
    "import",
    "info",
    "init",
    "install",
    "licenses",
    "link",
    "list",
    "login",
    "ls",
    "node",
    "npm",
    "outdated",
    "pack",
    "patch",
    "plugin",
    "prune",
    "publish",
    "rebuild",
    "remove",
    "rm",
    "set",
    "store",
    "unlink",
    "up",
    "update",
    "why",
    "workspaces",
];

#[derive(Debug, PartialEq, Eq)]
struct Script<'a> {
    name: &'a str,
    can_only_be_a_script: bool,
}

pub fn judge(manager: &str, args: &[&str], repo: &Repo<'_>) -> anyhow::Result<Option<Judged>> {
    let Some(script) = script_run(manager, args).filter(|it| !is_a_placeholder(it.name)) else {
        return Ok(None);
    };
    let name = script.name;
    let what = format!("the script {name}");
    let files = repo.named(|file| file == FILE);
    if files.is_empty() {
        return repo.nothing_defines(&what, &[FILE]).map(Some);
    }
    let mut unread = None;
    for file in &files {
        match scripts_in(&repo.text(file)?) {
            Some(scripts) if scripts.contains(name) => return Ok(None),
            Some(_) => {}
            None => unread = Some(file),
        }
    }
    if let Some(file) = unread {
        return Ok(Some(Judged::Unsure(format!(
            "{file} cannot be read, and no other {FILE} here has {what}"
        ))));
    }
    let must_be_here = script.can_only_be_a_script && !repo.only_what_it_once_had_is_stale;
    if must_be_here || was_a_script(name, &files, repo)? {
        return Ok(Some(Judged::Stale(format!(
            "no {FILE} here has {what}: name one that is there, or restore it"
        ))));
    }
    Ok(Some(Judged::Unsure(format!(
        "no {FILE} here has {what}, and no commit removed one: it may be a program that a package brings, or be about another repository"
    ))))
}

fn script_run<'a>(manager: &str, args: &[&'a str]) -> Option<Script<'a>> {
    let (first, rest) = after_options(args)?.split_first()?;
    let script = |name, can_only_be_a_script| {
        Some(Script {
            name,
            can_only_be_a_script,
        })
    };
    match *first {
        "run" | "run-script" => {
            let name = after_options(rest)?.first()?;
            (*name != "env").then_some(())?;
            script(name, manager != YARN)
        }
        "test" => script(first, true),
        "workspace" if manager == YARN => script_run(manager, rest.get(1..)?),
        _ if manager == NPM => NPM_RUNS_WITHOUT_RUN
            .contains(first)
            .then(|| script(first, false))?,
        _ if THEIR_OWN.contains(first) => None,
        _ => script(first, false),
    }
}

fn after_options<'s, 'a>(args: &'s [&'a str]) -> Option<&'s [&'a str]> {
    let mut args = args;
    while let Some(option) = args.first().filter(|word| word.starts_with('-')) {
        let taken = if ALONE.contains(option) {
            1
        } else if TAKE_A_WORD.contains(option) {
            (!leads_outside(args.get(1)?)).then_some(2)?
        } else {
            let (name, value) = option.split_once('=')?;
            (TAKE_A_WORD.contains(&name) && !leads_outside(value)).then_some(1)?
        };
        args = args.get(taken..)?;
    }
    Some(args)
}

fn scripts_in(text: &str) -> Option<BTreeSet<String>> {
    let package: Value = serde_json::from_str(text).ok()?;
    let scripts = package["scripts"].as_object();
    Some(scripts.map_or_else(BTreeSet::new, |it| it.keys().cloned().collect()))
}

fn was_a_script(name: &str, files: &[&str], repo: &Repo<'_>) -> anyhow::Result<bool> {
    for file in files {
        let commits =
            repo.history
                .commits_that_changed_how_often(&format!("\"{name}\""), false, file)?;
        let held = commits
            .iter()
            .flat_map(|commit| [commit.clone(), format!("{commit}^")])
            .filter_map(|commit| repo.history.text_at(&commit, file))
            .filter_map(|text| scripts_in(&text))
            .any(|scripts| scripts.contains(name));
        if held {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::script_run;

    #[test]
    fn a_script_is_found_past_options_and_a_managers_own_command_is_none() {
        for (command, found) in [
            ("npm run lint", Some(("lint", true))),
            ("npm run --silent lint -- --fix", Some(("lint", true))),
            ("npm --prefix web run lint", Some(("lint", true))),
            ("npm --prefix ../web run lint", None),
            ("npm test", Some(("test", true))),
            ("npm start", Some(("start", false))),
            ("npm lint", None),
            ("npm run --if-present lint", None),
            ("npm run", None),
            ("pnpm --filter=web lint", Some(("lint", false))),
            ("pnpm -r run lint", Some(("lint", true))),
            ("pnpm install", None),
            ("yarn run lint", Some(("lint", false))),
            ("yarn workspace web lint", Some(("lint", false))),
            ("yarn", None),
        ] {
            let words: Vec<&str> = command.split(' ').collect();
            let script = script_run(words[0], &words[1..]);
            let script = script.map(|it| (it.name, it.can_only_be_a_script));
            assert_eq!(script, found, "{command}");
        }
    }
}
