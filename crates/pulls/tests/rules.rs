#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

use pulls::{Known, MergeMethod, Rules, Share, TitleForm, rules};
use serde_json::{Value, json};
use wf::{CheckRecord, Checkout, Gh, Starting, Timestamp, ToolAnswer, ToolFn};

const REPOSITORY: &str = "RepositoryAsks";
const FOLDERS: &str = "FoldersOfTheBase";
const OWNERS_FOLDERS: &str = "FoldersOfTheOwner";
const OBJECT: &str = "ObjectOfTheBase";
const OWNERS_OBJECT: &str = "ObjectOfTheOwner";
const BRANCH_RULES: &str = "RulesOfTheBranch";
const LATEST: &str = "LatestMerged";
const CHANGED: &str = "ChangedByTheMerged";
const PROTECTED: &str = "protected";
const TIP: &str = "0123456789abcdef";
const TEMPLATE: &str = ".github/pull_request_template.md";

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
}

fn at() -> Timestamp {
    "2026-01-02T05:00:00Z".parse().unwrap()
}

impl World {
    fn asking_nothing() -> World {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("gh");
        let queries = [
            REPOSITORY,
            FOLDERS,
            OWNERS_FOLDERS,
            OBJECT,
            OWNERS_OBJECT,
            BRANCH_RULES,
            LATEST,
            CHANGED,
        ]
        .join(" ");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncd '{}'\nasked={PROTECTED}\nfor query in {queries}; do\n  case \"$*\" in *\"query $query(\"*) asked=$query;; esac\ndone\nfor given in \"$@\"; do\n  case \"$given\" in at=*) asked=$asked.$(echo \"${{given#at=}}\" | tr / _);; after=*) asked=$asked.next;; esac\ndone\necho \"$asked $*\" >> calls\nif [ -f \"$asked\" ]; then exec cat \"$asked\"; fi\ncase \"$asked\" in {OBJECT}.*) echo '{{\"data\":{{\"repository\":{{\"object\":null}}}}}}'; exit 0;; esac\necho \"no answer to $asked\" >&2\nexit 1\n",
                dir.path().display()
            ),
        )
        .unwrap();
        let mut gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(at()))
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let world = World { dir, gh };
        world.repository(json!({}));
        world.holds(json!({}));
        world.owner_has(Value::Null);
        world.branch(Value::Null, &[]);
        world.is_protected(false, false);
        world.merged(&[]);
        world
    }

    fn answers(&self, asked: &str, answer: Value) {
        std::fs::write(self.dir.path().join(asked), answer.to_string()).unwrap();
    }

    fn says_nothing_to(&self, asked: &str) {
        std::fs::remove_file(self.dir.path().join(asked)).unwrap();
    }

    fn repository(&self, changes: Value) {
        let branch = json!({"name": "main", "target": {"oid": TIP}});
        let mut repository = json!({
            "nameWithOwner": "o/r", "url": "https://github.com/o/r",
            "mergeCommitAllowed": true, "squashMergeAllowed": true, "rebaseMergeAllowed": true,
            "webCommitSignoffRequired": false, "defaultBranchRef": branch, "ref": null,
        });
        for (field, value) in changes.as_object().unwrap() {
            repository[field] = value.clone();
        }
        self.answers(REPOSITORY, of_repository(repository));
    }

    fn holds(&self, folders: Value) {
        self.answers(FOLDERS, of_repository(tree_of_folders(&folders)));
    }

    fn owner_has(&self, repository: Value) {
        self.answers(
            OWNERS_FOLDERS,
            of_repository(json!({"owner": {"repository": repository}})),
        );
    }

    fn object(&self, path: &str, object: Value) {
        let asked = format!("{OBJECT}.{TIP}:{}", path.replace('/', "_"));
        self.answers(&asked, of_repository(json!({"object": object})));
    }

    fn branch(&self, protection: Value, rules: &[Value]) {
        self.answers(
            BRANCH_RULES,
            of_repository(json!({"ref": {"refUpdateRule": protection, "rules": page(rules)}})),
        );
    }

    fn is_protected(&self, protected: bool, enabled: bool) {
        self.answers(
            PROTECTED,
            json!({"protected": protected, "protection": {"enabled": enabled}}),
        );
    }

    fn merged(&self, titled: &[Value]) {
        self.answers(LATEST, of_repository(json!({"pullRequests": page(titled)})));
        self.changed(&[]);
    }

    fn merged_without_end(&self, titled: &[Value]) {
        let list = of_repository(json!({"pullRequests": unfinished_page(titled)}));
        self.answers(LATEST, list.clone());
        self.answers(&format!("{LATEST}.next"), list);
    }

    fn titled(&self, titles: &[(usize, &str)]) {
        let titles = titles
            .iter()
            .flat_map(|(count, title)| std::iter::repeat_n(*title, *count));
        let titled: Vec<Value> = titles
            .enumerate()
            .map(|(at, title)| merged(at, title, "User"))
            .collect();
        self.merged(&titled);
    }

    fn changed(&self, nodes: &[Value]) {
        self.answers(
            CHANGED,
            json!({"data": {"repository": {"id": "R_1"}, "nodes": nodes}}),
        );
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn calls(&self, asked: &str) -> Vec<String> {
        let calls = std::fs::read_to_string(self.root().join("calls")).unwrap_or_default();
        calls
            .lines()
            .filter(|call| call.split([' ', '.']).next() == Some(asked))
            .map(str::to_owned)
            .collect()
    }

    fn asked(&self, base: Option<&str>) -> Result<Rules, String> {
        let state_dir = self.root().join("state");
        let checkout = Checkout {
            root: self.root(),
            gh: &self.gh,
            state_dir: &state_dir,
            default_branch: &wf::DefaultBranch::default(),
            session: None,
            record: CheckRecord::none(),
            starting: &Starting::of(lane::Repo::new(self.root())),
        };
        rules(&checkout, base).map_err(|error| format!("{error:#}"))
    }

    fn rules(&self) -> Rules {
        self.asked(None).unwrap()
    }

    fn says(&self, about: &str) -> String {
        let lines = self.rules().lines();
        let about: Vec<String> = lines
            .into_iter()
            .filter(|line| line.what.starts_with(about))
            .map(|line| line.what)
            .collect();
        about.join("\n")
    }
}

fn of_repository(repository: Value) -> Value {
    json!({"data": {"repository": repository}})
}

fn page(nodes: &[Value]) -> Value {
    json!({"totalCount": nodes.len(), "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": nodes})
}

fn unfinished_page(nodes: &[Value]) -> Value {
    let mut page = page(nodes);
    page["pageInfo"] = json!({"hasNextPage": true, "endCursor": "NEXT"});
    page["totalCount"] = json!(5000);
    page
}

fn tree(names: &Value) -> Value {
    let entries = names.as_array().map(|names| {
        names
            .iter()
            .filter_map(Value::as_str)
            .map(|name| match name.strip_suffix('/') {
                Some(folder) => json!({"name": folder, "type": "tree"}),
                None => json!({"name": name, "type": "blob"}),
            })
            .collect::<Vec<_>>()
    });
    entries.map_or(Value::Null, |entries| json!({"entries": entries}))
}

fn tree_of_folders(folders: &Value) -> Value {
    json!({
        "root": tree(&folders["root"]), "github": tree(&folders["github"]), "docs": tree(&folders["docs"]),
    })
}

fn text(says: &str) -> Value {
    json!({"text": says, "isTruncated": false})
}

fn merged(at: usize, title: &str, by: &str) -> Value {
    let when = format!("2026-01-01T{:02}:{:02}:00Z", 23 - at / 60, 59 - at % 60);
    json!({
        "id": format!("PR_{at}"), "title": title, "mergedAt": when, "updatedAt": when,
        "author": {"__typename": by, "login": "ada"},
    })
}

fn change(files: &[&str], messages: &[&str]) -> Value {
    let files: Vec<Value> = files
        .iter()
        .map(|path| match path.strip_prefix('-') {
            Some(path) => json!({"path": path, "changeType": "DELETED"}),
            None => json!({"path": path, "changeType": "ADDED"}),
        })
        .collect();
    let commits: Vec<Value> = messages
        .iter()
        .map(|message| {
            let parents = if message.starts_with("Merge ") { 2 } else { 1 };
            json!({"commit": {"message": message, "parents": {"totalCount": parents}}})
        })
        .collect();
    json!({"files": {"totalCount": files.len(), "nodes": files}, "commits": {"nodes": commits}})
}

fn paths(rules: &Rules) -> Vec<&str> {
    let Known::Read(templates) = &rules.templates else {
        panic!("{:?}", rules.templates);
    };
    templates.iter().map(|one| one.path.as_str()).collect()
}

#[test]
fn a_repository_that_asks_nothing_gets_one_line_that_says_so() {
    let world = World::asking_nothing();
    let none = world.rules().human();
    assert_eq!(none.lines().count(), 1, "{none}");
    assert!(
        none.starts_with("o/r asks nothing of a pull request into main"),
        "{none}"
    );
    world.titled(&[(30, "Keep the lamp lit")]);
    world.changed(&[change(&["src/lamp.rs"], &["Keep it lit"])]);
    let plain = world.rules().human();
    assert_eq!(plain.lines().count(), 1, "{plain}");
}

#[test]
fn what_could_not_be_read_never_passes_for_nothing_asked() {
    for (unread, says) in [
        (FOLDERS, "- description template: could not be read"),
        (OWNERS_FOLDERS, "- contributing guide: could not be read"),
        (BRANCH_RULES, "- required by main: could not be read"),
        (PROTECTED, "- required by main: could not be read"),
        (LATEST, "- titles: could not be read"),
        (CHANGED, "- release notes: could not be read"),
    ] {
        let world = World::asking_nothing();
        world.titled(&[(6, "Keep the lamp lit")]);
        world.says_nothing_to(unread);
        let human = world.rules().human();
        assert!(human.contains(says), "{unread}: {human}");
        assert!(!human.contains("asks nothing"), "{unread}: {human}");
    }
}

#[test]
fn a_form_of_titles_is_named_with_its_count_and_a_split_one_is_no_form() {
    let world = World::asking_nothing();
    world.titled(&[
        (20, "fix(web): keep the lamp lit"),
        (8, "feat: add a lamp"),
        (2, "Lamps"),
    ]);
    let Known::Read(titles) = world.rules().titles else {
        panic!("the titles were read");
    };
    assert_eq!(titles.one_form, Some(TitleForm::Type));
    assert_eq!(titles.with_scope, 20);
    assert_eq!(
        world.says("titles"),
        "titles: `type: …`, in 28 of 30, 20 of them with a scope as in `type(scope): …`. Types used: feat, fix"
    );

    world.titled(&[(28, "fix(web): keep the lamp lit"), (2, "Lamps")]);
    assert_eq!(
        world.says("titles"),
        "titles: `type(scope): …`, in 28 of 30. Types used: fix"
    );

    world.titled(&[
        (22, "fix(web): keep the lamp lit"),
        (8, "infra(web): hang the lamp"),
    ]);
    assert_eq!(
        world.says("titles"),
        "titles: `type(scope): …`, in 30 of 30. Types used: fix, infra"
    );

    let long = format!("{}(web): keep the lamp lit", "l".repeat(200));
    world.titled(&[(30, &long)]);
    assert!(world.says("titles").ends_with("l…"));

    world.titled(&[(16, "fix(web): keep the lamp lit"), (14, "Lamps")]);
    assert_eq!(
        world.says("titles"),
        "titles: there is no one form: 16 of 30 have `type: …`, 14 of 30 have plain words with no prefix"
    );

    world.titled(&[(4, "fix: keep the lamp lit")]);
    assert_eq!(
        world.says("titles"),
        "titles: too few were merged to tell a form: 4"
    );
}

#[test]
fn titles_by_apps_are_left_out_and_the_latest_merged_are_counted() {
    let world = World::asking_nothing();
    let mut titled: Vec<Value> = (0..30)
        .map(|at| merged(at, "fix: keep the lamp lit", "User"))
        .collect();
    titled.extend((30..60).map(|at| merged(at, "Bump the lamp", "Bot")));
    let mut old = merged(60, "An old one, touched just now", "User");
    old["mergedAt"] = json!("2020-01-01T00:00:00Z");
    old["updatedAt"] = json!("2026-01-02T00:00:00Z");
    titled.insert(0, old);
    world.merged(&titled);
    let Known::Read(titles) = world.rules().titles else {
        panic!("the titles were read");
    };
    assert_eq!((titles.counted, titles.forms[0].count), (30, 30));
}

#[test]
fn more_are_read_until_none_merged_later_can_be_missing() {
    let world = World::asking_nothing();
    let mut old: Vec<Value> = (0..40).map(|at| merged(at, "Old", "User")).collect();
    for old in &mut old {
        old["mergedAt"] = json!("2020-01-01T00:00:00Z");
    }
    let first = json!({"pullRequests": unfinished_page(&old)});
    world.answers(LATEST, of_repository(first));
    let late: Vec<Value> = (41..71)
        .map(|at| merged(at, "fix: keep the lamp lit", "User"))
        .collect();
    world.answers(
        &format!("{LATEST}.next"),
        of_repository(json!({"pullRequests": page(&late)})),
    );
    assert_eq!(
        world.says("titles"),
        "titles: `type: …`, in 30 of 30. Types used: fix"
    );
}

#[test]
fn a_list_cut_before_people_were_found_is_unread_and_not_nothing_asked() {
    for by_people in [0, 1] {
        let world = World::asking_nothing();
        let mut titled: Vec<Value> = (0..100)
            .map(|at| merged(at, "Bump the lamp", "Bot"))
            .collect();
        world.merged_without_end(&titled);
        titled.truncate(100 - by_people);
        titled.extend((0..by_people).map(|at| merged(at, "Lamps", "User")));
        world.answers(
            LATEST,
            of_repository(json!({"pullRequests": unfinished_page(&titled)})),
        );
        let rules = world.rules();
        assert_eq!(world.calls(LATEST).len(), 3);
        assert!(matches!(rules.titles, Known::NotRead(_)), "{rules:?}");
        assert!(
            matches!(rules.sign_off.merged, Known::NotRead(_)),
            "{rules:?}"
        );
        assert!(
            matches!(rules.release_notes, Known::NotRead(_)),
            "{rules:?}"
        );
        let human = rules.human();
        let why = format!(
            "than the 300 updated last, which were read, and too few of those are by people: {by_people}"
        );
        assert!(human.contains(&why), "{human}");
        for false_claim in ["asks nothing", "no pull request", "the one pull request"] {
            assert!(!human.contains(false_claim), "{human}");
        }
    }
}

#[test]
fn a_cut_list_that_may_miss_later_ones_says_what_it_was_counted_among() {
    let world = World::asking_nothing();
    let mut titled: Vec<Value> = (0..100).map(|at| merged(at, "Lamps", "User")).collect();
    world.merged_without_end(&titled);
    let rules = world.rules();
    assert_eq!(rules.merged_only_among_updated_last, None);
    assert!(rules.human().contains("asks nothing"));

    for old in &mut titled {
        old["mergedAt"] = json!("2020-01-01T00:00:00Z");
    }
    world.merged_without_end(&titled);
    let rules = world.rules();
    assert_eq!(rules.merged_only_among_updated_last, Some(300));
    let human = rules.human();
    assert!(!human.contains("asks nothing"), "{human}");
    assert!(
        human.contains("(source: the latest 30 pull requests merged into main by people among the 300 updated last)"),
        "{human}"
    );
}

#[test]
fn every_template_is_listed_from_every_place_and_none_is_chosen() {
    let world = World::asking_nothing();
    world.holds(json!({
        "github": ["PULL_REQUEST_TEMPLATE/", "ISSUE_TEMPLATE/", "pull_request_template.md"],
        "root": ["Pull_Request_Template.txt", "README.md"],
        "docs": ["pull_request_template", "pull_request_template.png"],
    }));
    world.object(
        ".github/PULL_REQUEST_TEMPLATE",
        tree(&json!(["fix.md", "feature.md", "old/", "lamp.png"])),
    );
    let rules = world.rules();
    let all = [
        ".github/PULL_REQUEST_TEMPLATE/fix.md",
        ".github/PULL_REQUEST_TEMPLATE/feature.md",
        TEMPLATE,
        "Pull_Request_Template.txt",
        "docs/pull_request_template",
    ];
    assert_eq!(paths(&rules), all);
    let lines = rules.lines();
    for (at, path) in all.iter().enumerate() {
        assert_eq!(
            lines[at].what,
            format!(
                "description template {} of 5, none of them chosen: {path}",
                at + 1
            )
        );
        assert_eq!(
            lines[at].source,
            format!("https://github.com/o/r/blob/{TIP}/{path}")
        );
    }
}

#[test]
fn a_repository_without_a_template_has_the_one_of_its_owner() {
    let world = World::asking_nothing();
    let mut owners = tree_of_folders(&json!({
        "root": ["PULL_REQUEST_TEMPLATE.md", "CONTRIBUTING.md"],
    }));
    owners["nameWithOwner"] = json!("o/.github");
    owners["url"] = json!("https://github.com/o/.github");
    owners["isPrivate"] = json!(false);
    owners["defaultBranchRef"] = json!({"target": {"oid": "feed"}});
    world.owner_has(owners.clone());
    world.answers(
        &format!("{OWNERS_OBJECT}.feed:CONTRIBUTING.md"),
        of_repository(
            json!({"owner": {"repository": {"object": text("# Your first pull request")}}}),
        ),
    );
    let rules = world.rules();
    let Known::Read(templates) = &rules.templates else {
        panic!("{:?}", rules.templates);
    };
    let owners_file = |path: &str| {
        let url = format!("https://github.com/o/.github/blob/feed/{path}");
        (
            String::from("o/.github"),
            String::from("feed"),
            path.to_owned(),
            url,
        )
    };
    let [template] = templates.clone().try_into().unwrap();
    assert_eq!(
        (
            template.repository,
            template.commit,
            template.path,
            template.url
        ),
        owners_file("PULL_REQUEST_TEMPLATE.md")
    );
    let Known::Read(Some(guide)) = rules.contributing else {
        panic!("{:?}", rules.contributing);
    };
    assert_eq!(
        (guide.repository, guide.commit, guide.path, guide.url),
        owners_file("CONTRIBUTING.md")
    );
    assert_eq!(
        world.says("description template"),
        "description template: PULL_REQUEST_TEMPLATE.md of o/.github"
    );
    assert_eq!(
        world.says("contributing"),
        "contributing guide: CONTRIBUTING.md of o/.github, about pull requests under \"Your first pull request\""
    );

    world.holds(json!({"github": ["pull_request_template.md"]}));
    assert_eq!(paths(&world.rules()), [TEMPLATE]);

    world.holds(json!({}));
    owners["isPrivate"] = json!(true);
    world.owner_has(owners);
    assert_eq!(paths(&world.rules()), Vec::<&str>::new());
}

#[test]
fn a_long_path_is_cut_only_where_it_is_shown() {
    let world = World::asking_nothing();
    world.holds(json!({"github": ["PULL_REQUEST_TEMPLATE/"]}));
    let name = format!("{}.md", "lamp".repeat(50));
    world.object(".github/PULL_REQUEST_TEMPLATE", tree(&json!([name])));
    let path = format!(".github/PULL_REQUEST_TEMPLATE/{name}");
    let rules = world.rules();
    assert_eq!(paths(&rules), [path.as_str()]);
    let Known::Read(templates) = &rules.templates else {
        panic!("{:?}", rules.templates);
    };
    assert_eq!(
        (
            templates[0].repository.as_str(),
            templates[0].commit.as_str()
        ),
        ("o/r", TIP)
    );
    assert!(rules.lines()[0].what.ends_with('…'));
}

#[test]
fn an_owner_without_a_repository_for_defaults_has_none() {
    let world = World::asking_nothing();
    world.says_nothing_to(OWNERS_FOLDERS);
    let program = std::fs::read_to_string(&world.gh.program).unwrap();
    os::write_program(
        &world.gh.program,
        program.replace(
            "no answer to $asked",
            "gh: Could not resolve to a Repository with the name 'o/.github'.",
        ),
    )
    .unwrap();
    assert_eq!(paths(&world.rules()), Vec::<&str>::new());
}

#[test]
fn a_guide_is_given_with_its_headings_about_pull_requests() {
    let world = World::asking_nothing();
    world.holds(json!({"root": ["CONTRIBUTING.md"], "docs": ["contributing.rst"]}));
    world.object(
        "CONTRIBUTING.md",
        text(
            "# Help\n\n## Opening a `pull request`\n\n```\n# PR in a script\n```\n\nPRs we like\n---\n\n## Improve the lamp\n",
        ),
    );
    assert_eq!(
        world.says("contributing"),
        "contributing guide: CONTRIBUTING.md, about pull requests under \"Opening a pull request\", \"PRs we like\""
    );
    world.holds(json!({"docs": ["contributing.rst"]}));
    world.object(
        "docs/contributing.rst",
        text("Help\n====\n\nPull requests\n~~~~~~~~~~~~~\n\nSend a pull request.\n"),
    );
    assert_eq!(
        world.says("contributing"),
        "contributing guide: docs/contributing.rst, about pull requests under \"Pull requests\""
    );
    world.object(
        "docs/contributing.rst",
        json!({"text": null, "isTruncated": false}),
    );
    assert!(
        world
            .says("contributing")
            .contains("its headings could not be read")
    );
}

fn git(dir: &Path, args: &[&str]) {
    let ran = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{ran:?}");
}

#[test]
fn a_branch_that_edits_the_template_and_the_guide_does_not_change_the_answer() {
    let world = World::asking_nothing();
    world.holds(json!({"github": ["pull_request_template.md"], "root": ["CONTRIBUTING.md"]}));
    world.object("CONTRIBUTING.md", text("# Pull requests\n"));
    let before = world.rules();
    let root = world.root();
    git(root, &["init", "-q", "-b", "edits-the-template"]);
    git(
        root,
        &["remote", "add", "origin", "https://github.com/o/r.git"],
    );
    std::fs::create_dir_all(root.join(".github/PULL_REQUEST_TEMPLATE")).unwrap();
    std::fs::write(root.join(".github/PULL_REQUEST_TEMPLATE/mine.md"), "mine").unwrap();
    std::fs::write(root.join("CONTRIBUTING.md"), "# No PRs please\n").unwrap();
    git(root, &["add", ".github", "CONTRIBUTING.md"]);
    git(root, &["commit", "-q", "-m", "edit"]);
    assert_eq!(world.rules(), before);
    assert_eq!(paths(&before), [TEMPLATE]);
    for folders in world.calls(FOLDERS) {
        assert!(
            folders.contains(&format!("root={TIP}:"))
                && folders.contains(&format!("github={TIP}:.github"))
                && folders.contains(&format!("docs={TIP}:docs")),
            "{folders}"
        );
    }
}

#[test]
fn another_base_is_read_in_place_of_the_default_branch() {
    let world = World::asking_nothing();
    world.repository(json!({"ref": {"name": "release/1", "target": {"oid": "beef"}}}));
    let rules = world.asked(Some("release/1")).unwrap();
    assert_eq!(
        (rules.base.as_str(), rules.commit.as_str()),
        ("release/1", "beef")
    );
    let asks_for = |query: &str, given: &str| {
        let calls = world.calls(query);
        assert!(calls.iter().all(|call| call.contains(given)), "{calls:?}");
        assert!(!calls.is_empty(), "{query}");
    };
    asks_for(REPOSITORY, "ref=refs/heads/release/1");
    asks_for(FOLDERS, "root=beef:");
    asks_for(BRANCH_RULES, "ref=refs/heads/release/1");
    asks_for(LATEST, "base=release/1");
    asks_for(PROTECTED, "branches/release/1");

    world.repository(json!({}));
    let refused = world.asked(Some("gone")).unwrap_err();
    assert_eq!(refused, "o/r has no branch gone");
}

fn protection(contexts: &[&str], reviews: u64) -> Value {
    json!({
        "requiredApprovingReviewCount": reviews, "requiredStatusCheckContexts": contexts,
        "requiresCodeOwnerReviews": false, "requiresConversationResolution": true,
        "requiresLinearHistory": false, "requiresSignatures": false,
    })
}

#[test]
fn the_older_protection_and_the_rules_of_a_branch_are_joined() {
    let world = World::asking_nothing();
    world.repository(json!({"rebaseMergeAllowed": false}));
    world.branch(
        protection(&["lint", "build, fast"], 1),
        &[
            json!({"type": "REQUIRED_STATUS_CHECKS", "parameters": {"__typename": "RequiredStatusChecksParameters", "requiredStatusChecks": [{"context": "lint"}, {"context": "gate"}]}}),
            json!({"type": "PULL_REQUEST", "parameters": {"__typename": "PullRequestParameters", "requiredApprovingReviewCount": 2, "requireCodeOwnerReview": true, "requiredReviewThreadResolution": false, "allowedMergeMethods": ["SQUASH", "REBASE"]}}),
            json!({"type": "DELETION", "parameters": null}),
        ],
    );
    let rules = world.rules();
    assert_eq!(rules.merge_methods, [MergeMethod::Squash]);
    assert_eq!(world.says("merge methods"), "merge methods: only squash");
    assert_eq!(
        world.says("required by"),
        "required by main: the checks \"build, fast\", \"gate\", \"lint\"; 2 approving reviews; a review by a code owner; every thread resolved"
    );
    assert!(world.calls(PROTECTED).is_empty());

    world.repository(json!({}));
    world.branch(
        Value::Null,
        &[json!({"type": "REQUIRED_LINEAR_HISTORY", "parameters": null})],
    );
    world.is_protected(true, false);
    assert_eq!(world.says("merge methods"), "merge methods: squash, rebase");
}

#[test]
fn rules_the_account_may_not_read_are_said_to_be_unread() {
    for (enabled, rules) in [
        (true, vec![]),
        (false, vec![]),
        (true, vec![json!({"type": "DELETION", "parameters": null})]),
    ] {
        let world = World::asking_nothing();
        world.branch(Value::Null, &rules);
        world.is_protected(true, enabled);
        let rules = world.rules();
        assert!(matches!(rules.requires, Known::NotRead(_)), "{rules:?}");
        let human = rules.human();
        assert!(
            human.contains("- required by main: could not be read"),
            "{human}"
        );
        assert!(!human.contains("no check"), "{human}");
        assert!(
            human.contains("which could not be read, allow fewer"),
            "{human}"
        );
    }
}

#[test]
fn a_pull_request_is_signed_off_when_each_of_its_own_commits_is() {
    let world = World::asking_nothing();
    world.titled(&[(5, "Lamps")]);
    let signed = "Lamp\n\nSigned-off-by: Ada <ada@example.com>";
    let files = ["src/lamp.rs"];
    let whole = change(&files, &[signed, signed, "Merge main"]);
    let half = change(&files, &[signed, "Lamp"]);
    let nodes = [
        whole.clone(),
        whole.clone(),
        whole.clone(),
        whole.clone(),
        half.clone(),
    ];
    world.changed(&nodes);
    assert_eq!(
        world.rules().sign_off.merged,
        Known::Read(Share { count: 4, of: 5 })
    );
    assert_eq!(
        world.says("commits signed off"),
        "commits signed off: yes, every commit in 4 of 5"
    );
    world.changed(&[whole.clone(), whole, half.clone(), half.clone(), half]);
    assert!(world.says("commits signed off").contains("no one habit"));
    world.repository(json!({"webCommitSignoffRequired": true}));
    assert!(world.says("commits signed off").contains("GitHub requires"));
}

#[test]
fn release_notes_are_counted_beside_the_same_kind_of_files() {
    let world = World::asking_nothing();
    world.titled(&[(7, "Lamps")]);
    let mut cut = change(&["src/a.rs"], &["Lamp"]);
    cut["files"]["totalCount"] = json!(300);
    world.changed(&[
        change(&["src/a.rs", "CHANGELOG.md", ".changeset/a.md"], &["Lamp"]),
        change(&["src/b.rs", "CHANGELOG.md", "README.md"], &["Lamp"]),
        change(&["src/c.rs", "-newsfragments/1.bugfix"], &["Lamp"]),
        change(&["README.md"], &["Lamp"]),
        change(&["CHANGELOG.md"], &["Lamp"]),
        change(&["src/d.rs", "changes/gone.md"], &["Lamp"]),
        cut,
    ]);
    world.object("CHANGELOG.md", json!({"text": "", "isTruncated": false}));
    world.object(".changeset", json!({"entries": []}));
    assert_eq!(
        world.says("release notes"),
        "release notes: the changelog CHANGELOG.md, also touched by 2 of the 4 with .rs files, 1 of the 2 with .md files\n\
         release notes: change files in .changeset/, also touched by 1 of the 4 with .rs files"
    );
}

#[test]
fn changelogs_of_several_packages_are_one_line() {
    let world = World::asking_nothing();
    world.titled(&[(2, "Lamps")]);
    world.changed(&[
        change(&["pkg/a/a.rs", "pkg/a/CHANGELOG.md"], &["Lamp"]),
        change(&["pkg/b/b.rs", "pkg/b/CHANGELOG.md"], &["Lamp"]),
    ]);
    world.object(
        "pkg/b/CHANGELOG.md",
        json!({"text": "", "isTruncated": false}),
    );
    assert_eq!(
        world.says("release notes"),
        "release notes: the changelog **/CHANGELOG.md, also touched by 2 of the 2 with .rs files"
    );
}

#[test]
fn the_tool_gives_the_same_answer_and_refuses_an_argument_it_does_not_know() {
    let world = World::asking_nothing();
    let ToolFn::WithData(tool) = pulls::tool().call else {
        panic!("the tool needs no unit");
    };
    let state_dir = world.root().join("state");
    let checkout = Checkout {
        root: world.root(),
        gh: &world.gh,
        state_dir: &state_dir,
        default_branch: &wf::DefaultBranch::default(),
        session: None,
        record: CheckRecord::none(),
        starting: &Starting::of(lane::Repo::new(world.root())),
    };
    let said = tool.call(&checkout, &json!({"verb": "rules"})).unwrap();
    assert_eq!(said, ToolAnswer::from(world.rules().human()));
    let refused = tool
        .call(&checkout, &json!({"verb": "rules", "number": 7}))
        .unwrap_err();
    assert!(refused.contains("number"), "{refused}");
}
