use std::path::Path;

use super::*;

pub const WRITES: [&str; 32] = [
    "git push",
    "git push origin HEAD",
    "git -C . push",
    "git -C /work push origin HEAD",
    "git -c a.b=c push",
    "git --no-pager push --force",
    "gh pr create",
    "gh pr new",
    "gh pr edit 12 --title new",
    "gh pr merge 12",
    "gh pr close 12",
    "gh pr reopen 12",
    "gh pr comment 12 --body done",
    "gh pr review 12 --approve",
    "gh pr ready 12",
    "gh pr revert 12",
    "gh pr update-branch 12",
    "gh pr lock 12",
    "gh pr unlock 12",
    "gh issue create",
    "gh issue new",
    "gh issue edit 3 --add-label bug",
    "gh issue close 3",
    "gh issue reopen 3",
    "gh issue comment 3 --body done",
    "gh issue delete 3",
    "gh issue develop 3",
    "gh issue transfer 3 owner/other",
    "gh issue pin 3",
    "gh issue unpin 3",
    "gh issue lock 3",
    "gh issue unlock 3",
];

fn first_write(command: &str, folder: &Path) -> Option<Write> {
    read_command(command, folder)
        .ran
        .iter()
        .find_map(|found| write_of(found, command))
}

fn write(command: &str) -> Option<Write> {
    first_write(command, Path::new("/an-example-checkout"))
}

#[test]
fn every_write_the_settings_deny_is_refused_with_wfs_part_in_the_reason() {
    for command in WRITES.into_iter().chain(["git -C . -c a=b push"]) {
        let write = write(command).unwrap_or_else(|| panic!("{command} is let through"));
        let reason = write.advice().reason;
        let about = match command {
            command if command.starts_with("gh pr") => Write::PullRequest,
            command if command.starts_with("gh issue") => Write::Issue,
            _ => Write::Push,
        };
        assert_eq!(write, about, "{command}");
        assert!(reason.contains("itself: "), "{command}: {reason}");
    }
}

#[test]
fn every_kind_of_write_says_what_wf_does_and_what_the_session_does_instead() {
    for write in [
        Write::Push,
        Write::PullRequest,
        Write::Issue,
        Write::Api,
        Write::Mutation,
        Write::Release,
        Write::Repository,
        Write::Workflow,
    ] {
        let Advice { reason, instead } = write.advice();
        assert!(reason.contains("wf "), "{reason}");
        assert!(instead.contains(lane::SUBMIT_TOOL), "{instead}");
        let reads_there = !matches!(write, Write::Push | Write::Release | Write::Repository);
        assert_eq!(
            instead.contains(&lane::served_name(lane::GITHUB_READ_TOOL)),
            reads_there,
            "{instead}"
        );
    }
}

#[test]
fn a_call_to_the_api_is_judged_by_its_method_and_its_fields() {
    for (command, writes) in [
        ("gh api repos/o/r/issues -f title=x", true),
        ("gh api repos/o/r/issues -ftitle=x", true),
        ("gh api repos/o/r/issues -if title=x", true),
        ("gh api repos/o/r/issues --field title=x", true),
        ("gh api repos/o/r/issues --raw-field=title=x", true),
        ("gh api repos/o/r/issues --input body.json", true),
        ("gh api -X POST repos/o/r/issues", true),
        ("gh api -XPATCH repos/o/r/issues/1", true),
        ("gh api -X=PUT repos/o/r/issues/1/lock", true),
        ("gh api --method=delete repos/o/r/issues/1/lock", true),
        ("gh api -X GET -X POST repos/o/r/issues", true),
        ("M=POST; gh api -X $M repos/o/r/issues", true),
        ("A='-X POST'; gh api $A repos/o/r/issues", true),
        (
            "env GH_REPO=o/r gh api repos/o/r/issues -f a=b | jq .",
            true,
        ),
        ("gh api repos/o/r/issues --method GET -f state=open", false),
        ("gh api -X get repos/o/r/issues -f state=open", false),
        ("gh api repos/o/r/issues", false),
        ("gh api repos/o/r/issues --jq '.[] | -f'", false),
        ("gh api repos/o/r/issues -q -f", false),
        ("gh api repos/o/r/issues -H 'Accept: -X POST'", false),
        ("gh api --paginate repos/o/r/issues -i", false),
        ("gh api --help", false),
    ] {
        let wanted = writes.then_some(Write::Api);
        assert_eq!(write(command), wanted, "{command}");
    }
}

#[test]
fn a_graphql_query_passes_and_a_mutation_does_not_wherever_it_is_written() {
    let folder = tempfile::tempdir().unwrap();
    for (name, text) in [
        ("read.graphql", "query { a }"),
        ("write.graphql", "mutation { a }"),
        ("read.json", r#"{"query": "query { a }"}"#),
        ("write.json", r#"{"query": "mutation { a }"}"#),
    ] {
        std::fs::write(folder.path().join(name), text).unwrap();
    }
    for (command, mutates) in [
        ("gh api graphql -f query='query { a }'", false),
        ("gh api graphql -f query='mutation { a }'", true),
        ("gh api -f query='mutation { a }' graphql", true),
        ("gh api /graphql --raw-field query='mutation { a }'", true),
        (
            "gh api graphql -F id=1 -f query='query($id: ID) { a }'",
            false,
        ),
        ("gh api graphql -f note=mutation -f query='{ a }'", false),
        ("Q='mutation { a }'; gh api graphql -f query=\"$Q\"", true),
        ("gh api graphql -F query=@read.graphql", false),
        ("gh api graphql -F query=@write.graphql", true),
        ("gh api graphql --input read.json", false),
        ("gh api graphql --input write.json", true),
        (
            "gh api graphql -F query=@- <<'EOF'\nquery { a }\nEOF",
            false,
        ),
        (
            "gh api graphql -F query=@- <<'EOF'\nmutation { a }\nEOF",
            true,
        ),
        (
            "gh api graphql -f query=\"$(cat <<'EOF'\nquery { a }\nEOF\n)\"",
            false,
        ),
        (
            "gh api graphql -f query=\"$(cat <<'EOF'\nmutation { a }\nEOF\n)\"",
            true,
        ),
    ] {
        let wanted = mutates.then_some(Write::Mutation);
        assert_eq!(first_write(command, folder.path()), wanted, "{command}");
    }
}

#[test]
fn other_commands_of_gh_are_judged_by_what_they_do() {
    for (command, wanted) in [
        ("gh -R o/r pr create", Some(Write::PullRequest)),
        ("gh pr -R o/r create", Some(Write::PullRequest)),
        ("gh --repo=o/r issue close 3", Some(Write::Issue)),
        ("xargs -n1 gh issue close", Some(Write::Issue)),
        ("cd a && sh -c 'gh pr merge 12'", Some(Write::PullRequest)),
        ("gh release delete v1", Some(Write::Release)),
        ("gh repo create o/r", Some(Write::Repository)),
        ("gh repo deploy-key add a.pub", Some(Write::Repository)),
        ("gh workflow run ci.yml", Some(Write::Workflow)),
        ("gh pr view", None),
        ("gh pr create --help", None),
        ("gh pr checkout 12", None),
        ("gh release download v1", None),
        ("gh repo clone o/r", None),
        ("gh repo deploy-key list", None),
        ("gh run view 1 --log-failed", None),
        ("gh", None),
        ("gh pr", None),
        ("git stash push", None),
        ("git log --grep 'git push'", None),
        ("rg 'gh pr create' docs", None),
        ("ssh host git status", None),
    ] {
        assert_eq!(write(command), wanted, "{command}");
    }
}

struct Fixtures(tempfile::TempDir);

impl Fixtures {
    fn new() -> Fixtures {
        let fixtures = Fixtures(tempfile::tempdir().unwrap());
        fixtures.git(".", &["init", "-q", "--bare", "remote"]);
        fixtures.git(".", &["init", "-q", "-b", "main", "clone"]);
        let clone = |args: &[&str]| fixtures.git("clone", args);
        clone(&["remote", "add", "origin", "../remote"]);
        clone(&["remote", "add", "hub", "https://example.invalid/o/r.git"]);
        clone(&["remote", "add", "both", "../remote"]);
        clone(&["remote", "set-url", "--add", "--push", "both", "../remote"]);
        clone(&[
            "remote",
            "set-url",
            "--add",
            "--push",
            "both",
            "git@example.invalid:o/r",
        ]);
        fixtures
    }

    fn git(&self, folder: &str, args: &[&str]) {
        let mut command = std::process::Command::new(GIT);
        for variable in proof::POINTS_GIT_ELSEWHERE {
            command.env_remove(variable);
        }
        let output = command
            .args(args)
            .current_dir(self.0.path().join(folder))
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    fn lets_through(&self, command: &str) -> bool {
        let ran = read_command(command, &self.0.path().join("clone")).ran;
        let at = ran
            .iter()
            .position(|found| write_of(found, command) == Some(Write::Push))
            .unwrap_or_else(|| panic!("no push in {command}"));
        fixture::is_pushed_to(&ran[at], &ran[..at]).unwrap()
    }
}

#[test]
fn a_push_passes_only_when_all_it_goes_to_is_in_a_temporary_folder() {
    let fixtures = Fixtures::new();
    let remote = fixtures.0.path().join("remote").display().to_string();
    for (command, passes) in [
        ("git push origin main", true),
        ("git push -q -u origin HEAD:refs/heads/topic", true),
        ("git -c user.name=Ada push origin main", true),
        (&format!("git push {remote} main"), true),
        (&format!("git push file://{remote} main"), true),
        ("git push hub main", false),
        ("git push both main", false),
        ("git push https://example.invalid/o/r main", false),
        ("git push git@example.invalid:o/r main", false),
        ("git push /srv/elsewhere main", false),
        (
            "git -c remote.origin.url=https://example.invalid/o/r push origin main",
            false,
        ),
    ] {
        assert_eq!(fixtures.lets_through(command), passes, "{command}");
    }
}

#[test]
fn a_push_from_a_repository_the_same_call_makes_passes_unless_the_call_names_another_machine() {
    let fixtures = Fixtures::new();
    let makes = "cd \"$(mktemp -d)\" && git init -q --bare r && git clone -q r c && cd c";
    for (command, passes) in [
        (format!("{makes} && git push origin HEAD:topic/a"), true),
        (
            format!("{makes} && git remote add hub https://example.invalid/o/r && git push hub"),
            false,
        ),
        (
            format!("{makes} && git push git@example.invalid:o/r main"),
            false,
        ),
        (String::from("cd \"$ELSEWHERE\" && git push"), false),
    ] {
        assert_eq!(fixtures.lets_through(&command), passes, "{command}");
    }
}
