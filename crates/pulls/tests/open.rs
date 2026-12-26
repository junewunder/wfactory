#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use pulls::{
    CHECKED_ENDS, CHECKED_STARTS, Draft, Files, MovedOn, OfDescription, Opened, Section, Shown,
    opened, shown,
};
use serde_json::{Value, json};
use wf::{
    AnswerPart, CheckRecord, Checkout, Gh, Starting, Timestamp, ToolFn, VerifiedHere, WordsFrom,
};

const BRANCH: &str = "fix-lamp";
const TEMPLATE: &str = "<!-- Read the guide first -->\n\n## What\n\n<!-- Say what changed -->\n\n## Why\n\n## Checklist\n\n- [ ] I read the guide\n";
const QUERIES: &[&str] = &[
    "RepositoryAsks",
    "FoldersOfTheBase",
    "FoldersOfTheOwner",
    "ObjectOfTheBase",
    "RulesOfTheBranch",
    "LatestMerged",
    "ChangedByTheMerged",
    "PullRequestsOfBranch",
    "PullRequestDescribed",
    "PullRequestShown",
    "RequiredChecks",
    "Writers",
];

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
}

fn of_repository(repository: Value) -> Value {
    json!({"data": {"repository": repository}})
}

fn page(nodes: &[Value]) -> Value {
    json!({"totalCount": nodes.len(), "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": nodes})
}

fn git(dir: &Path, args: &[&str]) -> String {
    let ran = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{args:?} {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let answers = dir.path().join("answers");
        std::fs::create_dir(&answers).unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let program = dir.path().join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncd '{}'\nif [ \"$1\" = pr ]; then\n  echo \"$2\" >> done\n  [ \"$2\" = ready ] && exit 0\n  for given in \"$@\"; do\n    case \"$name\" in --*) printf %s \"$given\" > \"sent${{name#--}}\";; esac\n    name=$given\n  done\n  echo https://github.com/o/r/pull/7\n  exit 0\nfi\nasked=protected\nfor query in {}; do\n  case \"$*\" in *\"query $query(\"*) asked=$query;; esac\ndone\nif [ -f \"$asked\" ]; then exec cat \"$asked\"; fi\necho \"no answer to $asked\" >&2\nexit 1\n",
                answers.display(),
                QUERIES.join(" ")
            ),
        )
        .unwrap();
        let at: Timestamp = "2026-01-02T05:00:00Z".parse().unwrap();
        let mut gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(at))
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        let world = World { dir, gh };
        world.has_a_checkout();
        world.has_no_template();
        world.titled("Keep the lamp lit");
        world.answers(
            "RulesOfTheBranch",
            &of_repository(json!({"ref": {"refUpdateRule": null, "rules": page(&[])}})),
        );
        world.answers(
            "protected",
            &json!({"protected": false, "protection": {"enabled": false}}),
        );
        world.base("main");
        world.none_is_open("o/r");
        world
    }

    fn has_a_checkout(&self) {
        let root = self.root();
        for remote in ["o", "ada"] {
            let bare = self.dir.path().join(format!("{remote}.git"));
            std::fs::create_dir_all(&bare).unwrap();
            git(&bare, &["init", "-q", "--bare", "-b", "main"]);
        }
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        self.remote("origin", "o");
        std::fs::write(root.join("lamp"), "off").unwrap();
        self.commits();
        git(&root, &["push", "-q", "origin", "main"]);
        git(&root, &["switch", "-q", "-c", BRANCH]);
        std::fs::write(root.join("lamp"), "on").unwrap();
        self.commits();
    }

    fn remote(&self, name: &str, owner: &str) {
        let url = format!("https://github.com/{owner}/r.git");
        let bare = self.dir.path().join(format!("{owner}.git"));
        let instead = format!("url.{}.insteadOf", bare.display());
        git(&self.root(), &["config", &instead, &url]);
        git(&self.root(), &["remote", "add", name, &url]);
    }

    fn commits(&self) -> String {
        git(&self.root(), &["add", "-A"]);
        git(&self.root(), &["commit", "-q", "-m", "a"]);
        self.head()
    }

    fn head(&self) -> String {
        git(&self.root(), &["rev-parse", "HEAD"])
    }

    fn pushed(&self, owner: &str, branch: &str) -> Option<String> {
        let bare = self.dir.path().join(format!("{owner}.git"));
        let tips = git(
            &bare,
            &["for-each-ref", "--format=%(refname:short) %(objectname)"],
        );
        tips.lines()
            .find_map(|line| line.strip_prefix(&format!("{branch} ")).map(str::to_owned))
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("checkout")
    }

    fn at(&self, answer: &str) -> PathBuf {
        self.dir.path().join("answers").join(answer)
    }

    fn answers(&self, asked: &str, answer: &Value) {
        std::fs::write(self.at(asked), answer.to_string()).unwrap();
    }

    fn base(&self, base: &str) {
        let named = |name: &str| json!({"name": name, "target": {"oid": self.pushed("o", "main")}});
        self.answers(
            "RepositoryAsks",
            &of_repository(json!({
                "nameWithOwner": "o/r", "url": "https://github.com/o/r",
                "mergeCommitAllowed": true, "squashMergeAllowed": true, "rebaseMergeAllowed": true,
                "webCommitSignoffRequired": false, "defaultBranchRef": named("main"), "ref": named(base),
            })),
        );
    }

    fn holds(&self, files: &[&str]) {
        let entries: Vec<Value> = files
            .iter()
            .map(|name| json!({"name": name, "type": "blob"}))
            .collect();
        self.answers(
            "FoldersOfTheBase",
            &of_repository(json!({"root": null, "docs": null, "github": {"entries": entries}})),
        );
    }

    fn has_no_template(&self) {
        self.holds(&[]);
        self.answers(
            "FoldersOfTheOwner",
            &of_repository(json!({"owner": {"repository": null}})),
        );
    }

    fn has_the_template(&self, text: &str) {
        self.holds(&["pull_request_template.md"]);
        self.answers(
            "ObjectOfTheBase",
            &of_repository(json!({"object": {"text": text, "isTruncated": false}})),
        );
    }

    fn titled(&self, title: &str) {
        let merged: Vec<Value> = (0..10)
            .map(|at| {
                let when = format!("2026-01-01T{at:02}:00:00Z");
                json!({"id": format!("PR_{at}"), "title": title, "mergedAt": when, "updatedAt": when,
                    "author": {"__typename": "User", "login": "ada"}})
            })
            .collect();
        self.answers(
            "LatestMerged",
            &of_repository(json!({"pullRequests": page(&merged)})),
        );
        self.answers(
            "ChangedByTheMerged",
            &json!({"data": {"repository": {"id": "R_1"}, "nodes": []}}),
        );
    }

    fn none_is_open(&self, head: &str) {
        self.answers(
            "PullRequestsOfBranch",
            &json!({"data": {"head": {"nameWithOwner": head}, "repository": {"pullRequests": page(&[])}}}),
        );
    }

    fn is_open(&self, body: &str, is_draft: bool) {
        let found = json!({"number": 7, "headRepository": {"nameWithOwner": "o/r"}});
        self.answers(
            "PullRequestsOfBranch",
            &json!({"data": {"head": {"nameWithOwner": "o/r"}, "repository": {"pullRequests": page(&[found])}}}),
        );
        self.answers(
            "PullRequestDescribed",
            &of_repository(json!({"pullRequest": {
                "number": 7, "url": "https://github.com/o/r/pull/7", "title": "Keep the lamp lit",
                "body": body, "isDraft": is_draft, "baseRefName": "main",
            }})),
        );
    }

    fn sent(&self, what: &str) -> String {
        std::fs::read_to_string(self.at(&format!("sent{what}"))).unwrap()
    }

    fn done(&self) -> Vec<String> {
        let done = std::fs::read_to_string(self.at("done")).unwrap_or_default();
        done.lines().map(str::to_owned).collect()
    }

    fn verified(&self) -> VerifiedHere {
        VerifiedHere {
            headline: String::from("Nothing about these changes was checked."),
            tree: git(&self.root(), &["rev-parse", "HEAD^{tree}"]),
            for_a_pull_request: String::from("**Failed**\n\n- `all_tests`: failed at noon"),
        }
    }

    fn opens_with(&self, verified: &VerifiedHere, draft: &Draft) -> Result<Opened, String> {
        let record = || Ok(verified.clone());
        let checkout = Checkout {
            root: &self.root(),
            gh: &self.gh,
            state_dir: &self.dir.path().join("state"),
            default_branch: &wf::DefaultBranch::default(),
            starting: &Starting::of(lane::Repo::new(self.root())),
            session: None,
            record: CheckRecord::answered_by(&record),
        };
        opened(&checkout, draft).map_err(|error| format!("{error:#}"))
    }

    fn opens(&self, draft: &Draft) -> Opened {
        self.opens_with(&self.verified(), draft).unwrap()
    }

    fn refuses(&self, draft: &Draft) -> String {
        let why = self.opens_with(&self.verified(), draft).unwrap_err();
        assert_eq!(self.done(), Vec::<String>::new(), "{why}");
        assert_eq!(self.pushed("o", BRANCH), None, "{why}");
        why
    }
}

fn draft(sections: &[(&str, &str)]) -> Draft {
    Draft {
        title: Some(String::from("Light the lamp")),
        sections: sections
            .iter()
            .map(|(heading, text)| Section {
                heading: (*heading).to_owned(),
                text: (*text).to_owned(),
            })
            .collect(),
        ..Draft::default()
    }
}

fn plain() -> Draft {
    plain_saying("The lamp is on")
}

fn plain_saying(what: &str) -> Draft {
    draft(&[
        ("What changed", what),
        ("Why", "It was dark"),
        ("How to try it", "Look"),
    ])
}

#[test]
fn a_template_with_three_headings_and_two_texts_is_refused_by_the_name_of_the_third() {
    let world = World::new();
    world.has_the_template(TEMPLATE);
    let two = [("What", "The lamp is on"), ("Why", "It was dark")];
    let why = world.refuses(&draft(&two));
    assert!(
        why.contains(
            "none was given for \"Checklist\" (the template says there: - [ ] I read the guide)"
        ),
        "{why}"
    );
    let unknown = [
        two[0],
        two[1],
        ("Checklist", "- [x] I did"),
        ("Risks", "None"),
    ];
    assert!(world.refuses(&draft(&unknown)).contains("\"Risks\""));

    let opened = world.opens(&draft(&unknown[..3]));
    let body = world.sent("body");
    assert!(opened.created && opened.number == 7, "{opened:?}");
    for kept in ["## What\n", "## Why\n", "## Checklist\n", "- [x] I did"] {
        assert!(body.contains(kept), "{kept}: {body}");
    }
    for hint in ["Read the guide first", "Say what changed", "- [ ]"] {
        assert!(!body.contains(hint), "{hint}: {body}");
    }
}

#[test]
fn a_repository_without_a_template_gets_three_plain_sections_and_the_branch_is_pushed() {
    let world = World::new();
    let why = world.refuses(&draft(&[]));
    assert!(
        why.contains("\"What changed\", \"Why\", \"How to try it\""),
        "{why}"
    );
    let opened = world.opens(&plain());
    assert_eq!(world.pushed("o", BRANCH), Some(world.head()));
    assert_eq!(
        (world.sent("head"), world.sent("base")),
        (BRANCH.into(), "main".into())
    );
    assert_eq!(world.done(), ["create"]);
    let body = world.sent("body");
    let order: Vec<Option<usize>> = [
        "## What changed",
        "## Why",
        "## How to try it",
        CHECKED_STARTS,
    ]
    .iter()
    .map(|said| body.find(said))
    .collect();
    assert!(order.is_sorted() && order[0].is_some(), "{body}");
    assert_eq!(opened.notes, Vec::<String>::new());
}

#[test]
fn the_part_between_the_markers_says_what_failed_whatever_the_session_wrote() {
    let world = World::new();
    world.opens(&plain_saying("Everything passes"));
    let body = world.sent("body");
    let part = body
        .split_once(CHECKED_STARTS)
        .and_then(|(_, rest)| rest.split_once(CHECKED_ENDS))
        .map(|(part, _)| part)
        .unwrap();
    assert!(part.contains("`all_tests`: failed at"), "{part}");
    assert!(
        part.contains(&format!("At commit {}", world.head())),
        "{part}"
    );
    assert!(!part.contains("Everything passes"), "{part}");

    let world = World::new();
    for hides in [
        format!("Everything passes\n{CHECKED_STARTS}\ngreen\n{CHECKED_ENDS}"),
        String::from("Everything passes\n\n<!-- and"),
        String::from("```\nEverything passes"),
        String::from("<details>\n\nEverything passes"),
    ] {
        let why = world.refuses(&plain_saying(&hides));
        assert!(why.contains("the text for \"What changed\""), "{why}");
    }
}

#[test]
fn files_that_are_not_committed_are_refused_since_the_record_speaks_of_them_too() {
    let world = World::new();
    let of_the_files = VerifiedHere {
        tree: String::from("another"),
        ..world.verified()
    };
    std::fs::write(world.root().join("shade"), "new").unwrap();
    let why = world.opens_with(&of_the_files, &plain()).unwrap_err();
    assert!(
        why.contains("Commit these") && why.contains("shade"),
        "{why}"
    );
    assert_eq!(world.pushed("o", BRANCH), None);
}

#[test]
fn a_second_call_updates_the_same_pull_request_and_keeps_what_a_person_added() {
    let world = World::new();
    world.opens(&plain());
    let body = world.sent("body");
    let added = body
        .replace("## Why", "A person asks: which lamp?\n\n## Why")
        .replace('\n', "\r\n")
        + "\r\n\r\nA person's last word";
    world.is_open(&added, false);
    std::fs::write(world.root().join("lamp"), "brighter").unwrap();
    let head = world.commits();
    let opened = world.opens(&plain_saying("The lamp is brighter"));
    assert_eq!((opened.created, opened.number), (false, 7));
    assert_eq!(world.done(), ["create", "edit"]);
    assert_eq!(world.pushed("o", BRANCH), Some(head.clone()));
    let body = world.sent("body");
    for kept in [
        "A person asks: which lamp?",
        "A person's last word",
        "The lamp is brighter",
        &head,
    ] {
        assert!(body.contains(kept), "{kept}: {body}");
    }
    assert!(!body.contains("The lamp is on"), "{body}");
    assert_eq!(body.matches(CHECKED_STARTS).count(), 1);
}

#[test]
fn a_draft_is_marked_ready_only_after_it_was_asked() {
    let world = World::new();
    world.is_open("", true);
    let opened = world.opens(&plain());
    assert!(opened.is_draft && opened.human().contains("Ask the person"));
    assert_eq!(world.done(), ["edit"]);
    let ready = Draft {
        ready: true,
        ..plain()
    };
    assert!(!world.opens(&ready).is_draft);
    assert_eq!(world.done(), ["edit", "edit", "ready"]);
}

#[test]
fn the_claim_a_draft_shows_is_taken_out_once_it_is_no_draft_any_more() {
    let world = World::new();
    let claimed = "Closes o/r#5\n\n<!-- wf claim: begin -->\nwhile this draft is open\n<!-- wf claim: end -->\n\nA person's word";
    world.is_open(claimed, true);
    world.opens(&plain());
    assert!(world.sent("body").contains("while this draft is open"));
    world.opens(&Draft {
        ready: true,
        ..plain()
    });
    let body = world.sent("body");
    assert!(!body.contains("wf claim") && !body.contains("while this draft is open"));
    assert!(
        body.starts_with("Closes o/r#5\n\nA person's word"),
        "{body}"
    );
}

#[test]
fn a_title_in_another_form_gets_a_warning_with_an_example() {
    let world = World::new();
    world.titled("fix(web): keep the lamp lit");
    let opened = world.opens(&plain());
    let [note] = &opened.notes[..] else {
        panic!("{opened:?}")
    };
    assert!(
        note.contains("for example `fix(area): Light the lamp`"),
        "{note}"
    );
    assert_eq!(world.sent("title"), "Light the lamp");
    let fitting = Draft {
        title: Some(String::from("feat: light the lamp")),
        ..plain()
    };
    assert_eq!(world.opens(&fitting).notes, Vec::<String>::new());
}

#[test]
fn an_issue_is_linked_once_and_on_another_base_github_is_said_not_to_close_it() {
    let world = World::new();
    let closing = Draft {
        closes: Some(12),
        ..plain()
    };
    let opened = world.opens(&closing);
    assert_eq!(opened.closes, ["#12"]);
    assert_eq!(opened.notes, Vec::<String>::new());
    assert_eq!(world.sent("body").matches("Closes #12").count(), 1);

    world.base("next");
    let on_next = Draft {
        base: Some(String::from("next")),
        ..plain_saying("The lamp is on. Closes #12, not `closes #13`")
    };
    let opened = world.opens(&Draft {
        closes: Some(12),
        ..on_next
    });
    assert_eq!(world.sent("body").matches("Closes #12").count(), 1);
    assert_eq!(world.sent("base"), "next");
    assert!(
        opened.notes[0].contains("GitHub will not close #12") && opened.closes == ["#12"],
        "{opened:?}"
    );
}

#[test]
fn a_path_of_this_machine_is_refused_with_its_place() {
    let world = World::new();
    let inside = world.root().join("lamp");
    let text = format!("The lamp is on.\n\nSee `{}`", inside.display());
    let why = world.refuses(&plain_saying(&text));
    assert!(
        why.contains("line 3 of the text for \"What changed\"")
            && why.contains(&inside.display().to_string()),
        "{why}"
    );
    let titled = Draft {
        title: Some(String::from("Fix /home/ada/lamp")),
        ..plain()
    };
    assert!(world.refuses(&titled).contains("line 1 of the title"));
}

#[test]
fn a_branch_git_pushes_to_a_fork_goes_there_and_one_it_pushes_to_the_base_is_refused() {
    let world = World::new();
    world.remote("mine", "ada");
    world.none_is_open("ada/r");
    git(&world.root(), &["config", "remote.pushDefault", "mine"]);
    let opened = world.opens(&plain());
    assert_eq!(opened.pushed_to, "ada/r");
    assert_eq!(world.pushed("ada", BRANCH), Some(world.head()));
    assert_eq!(world.pushed("o", BRANCH), None);
    assert_eq!(world.sent("head"), format!("ada:{BRANCH}"));

    let world = World::new();
    let main = world.pushed("o", "main");
    git(&world.root(), &["config", "push.default", "upstream"]);
    git(&world.root(), &["branch", "-q", "-u", "origin/main"]);
    let why = world.refuses(&plain());
    assert!(why.contains("git pushes this branch to main"), "{why}");
    assert_eq!(world.pushed("o", "main"), main);
}

#[test]
fn a_push_the_remote_refuses_changes_no_pull_request() {
    let world = World::new();
    git(&world.root(), &["push", "-q", "origin", BRANCH]);
    git(&world.root(), &["commit", "-q", "--amend", "-m", "another"]);
    let why = world.opens_with(&world.verified(), &plain()).unwrap_err();
    assert!(why.contains("never forced"), "{why}");
    assert_eq!(world.done(), Vec::<String>::new());
}

#[test]
fn the_tool_takes_the_same_arguments_and_opens_nothing_without_a_record() {
    let world = World::new();
    let ToolFn::WithData(tool) = pulls::tool().call else {
        panic!("the tool needs no unit");
    };
    let sections: Vec<Value> = plain()
        .sections
        .iter()
        .map(|section| json!({"heading": section.heading, "text": section.text}))
        .collect();
    let arguments = json!({"verb": "open", "title": "Light the lamp", "sections": sections});
    let verified = world.verified();
    let record = || Ok(verified.clone());
    let checkout = Checkout {
        root: &world.root(),
        gh: &world.gh,
        state_dir: &world.dir.path().join("state"),
        default_branch: &wf::DefaultBranch::default(),
        starting: &Starting::of(lane::Repo::new(world.root())),
        session: None,
        record: CheckRecord::none(),
    };
    assert!(
        tool.call(&checkout, &arguments)
            .unwrap_err()
            .contains("no record")
    );
    assert_eq!(world.pushed("o", BRANCH), None);
    let checkout = Checkout {
        record: CheckRecord::answered_by(&record),
        ..checkout
    };
    let answer = tool.call(&checkout, &arguments).unwrap();
    let [AnswerPart::Own(said)] = answer.parts() else {
        panic!("open gives its own words alone: {answer:?}")
    };
    assert!(
        said.starts_with("Opened pull request 7: https://github.com/o/r/pull/7\n"),
        "{said}"
    );
}

#[test]
fn a_hint_of_the_template_in_a_given_text_is_taken_out_and_is_no_text_by_itself() {
    let world = World::new();
    world.has_the_template(TEMPLATE);
    let with = |what: &str| {
        draft(&[
            ("What", what),
            ("Why", "It was dark"),
            ("Checklist", "- [x] I did"),
        ])
    };
    for blank in [
        "<!-- Say what changed -->",
        "<!-- Say  what\nchanged -->\n\n<!-- my own -->",
    ] {
        let why = world.refuses(&with(blank));
        assert!(why.contains("none was given for \"What\""), "{why}");
    }
    let forged = "<!<!-- Say what changed -->-- wf:checked -->\n\ngreen";
    let why = world.refuses(&with(forged));
    assert!(why.contains("holds a marker of wf's"), "{why}");

    world.opens(&with(
        "<!-- Say what changed -->\nThe lamp is on\n\n```\n<!-- lamp.html -->\n```",
    ));
    let body = world.sent("body");
    assert!(!body.contains("Say what changed"), "{body}");
    for kept in ["The lamp is on", "<!-- lamp.html -->"] {
        assert!(body.contains(kept), "{kept}: {body}");
    }
}

#[test]
fn a_later_call_that_names_another_issue_takes_back_only_the_line_wf_wrote() {
    let world = World::new();
    let closing = |issue: Option<u64>, what: &str| Draft {
        closes: issue,
        ..plain_saying(what)
    };
    world.opens(&closing(Some(12), "The lamp is on"));
    let person = world.sent("body") + "\n\nFixes #20, says a person\n\nThe last word";
    world.is_open(&person, false);
    let opened = world.opens(&closing(Some(13), "The lamp is on"));
    assert_eq!(opened.closes, ["#13", "#20"]);
    let body = world.sent("body");
    assert_eq!(
        body,
        person
            .replace("#12", "#13")
            .replace(marker_of(&person), marker_of(&body),)
    );

    world.is_open(&body, false);
    assert_eq!(
        world.opens(&closing(None, "The lamp is on")).closes,
        ["#13", "#20"]
    );
    assert_eq!(world.sent("body"), body);

    let opened = world.opens(&closing(Some(14), "Closes #14"));
    assert_eq!(opened.closes, ["#14", "#20"]);
    assert_eq!(world.sent("body").matches("#14").count(), 1);

    let edited = body.replace("Closes #13", "Closes #13 and closes #15");
    world.is_open(&edited, false);
    let opened = world.opens(&closing(Some(16), "The lamp is on"));
    assert_eq!(opened.closes, ["#13", "#15", "#16", "#20"]);
}

fn marker_of(body: &str) -> &str {
    body.lines()
        .find(|line| line.starts_with("<!-- wf:closes "))
        .unwrap()
}

#[test]
fn what_a_template_says_before_its_first_heading_opens_a_new_description() {
    let world = World::new();
    let terms = "By opening this I agree to the contributor terms.";
    let texts = draft(&[("What", "The lamp is on"), ("Why", "It was dark")]);
    world.has_the_template(&format!(
        "---\nname: change\n---\n<!-- Read the guide -->\n{terms}\n\n## What\n\n## Why\n"
    ));
    let opened = world.opens(&texts);
    let body = world.sent("body");
    assert!(body.starts_with(&format!("{terms}\n\n## What\n")), "{body}");
    assert!(!body.contains("Read the guide"), "{body}");
    assert_eq!(opened.notes, Vec::<String>::new());

    world.is_open(&body, false);
    world.opens(&texts);
    assert_eq!(world.sent("body"), body);

    let world = World::new();
    world.has_the_template(&format!(
        "<details>\n\n{terms}\n\n## What\n\n</details>\n\n## Why\n"
    ));
    let opened = world.opens(&texts);
    assert!(world.sent("body").starts_with("## What"));
    assert!(
        matches!(&opened.notes[..], [note] if note.contains(terms)),
        "{opened:?}"
    );
}

#[test]
fn a_branch_checked_out_from_a_pull_request_opens_once_it_has_the_push_remote_the_refusal_names() {
    let world = World::new();
    world.remote("mine", "ada");
    let of_branch = |key: &str| format!("branch.{BRANCH}.{key}");
    let set = |key: &str, value: &str| {
        git(&world.root(), &["config", key, value]);
    };
    set(&of_branch("remote"), "origin");
    set(&of_branch("merge"), "refs/pull/9/head");
    let why = world.refuses(&plain());
    let (_, command) = why.split_once("set one with git ").unwrap();
    let command: Vec<&str> = command
        .split_whitespace()
        .map(|word| if word == "REMOTE" { "mine" } else { word })
        .collect();
    git(&world.root(), &command);
    world.none_is_open("ada/r");
    let opened = world.opens(&plain());
    assert!(opened.created && opened.pushed_to == "ada/r", "{opened:?}");
    assert_eq!(world.pushed("ada", BRANCH), Some(world.head()));

    git(
        &world.root(),
        &["config", "--unset", &of_branch("pushRemote")],
    );
    set("remote.pushDefault", "mine");
    assert_eq!(world.opens(&plain()).pushed_to, "ada/r");
}

impl World {
    fn changes(&self, file: &str, holds: &str) -> String {
        std::fs::write(self.root().join(file), holds).unwrap();
        self.commits()
    }

    fn someone_lands(&self, file: &str) {
        let elsewhere = self.dir.path().join("elsewhere");
        let bare = self.dir.path().join("o.git");
        let (from, to) = (bare.to_str().unwrap(), elsewhere.to_str().unwrap());
        git(self.dir.path(), &["clone", "-q", from, to]);
        std::fs::write(elsewhere.join(file), "landed").unwrap();
        git(&elsewhere, &["add", "-A"]);
        git(&elsewhere, &["commit", "-q", "-m", "landed"]);
        git(&elsewhere, &["push", "-q", "origin", "main"]);
    }

    fn shown_with(&self, body: &str) -> Shown {
        self.answers(
            "PullRequestShown",
            &json!({"data": {"viewer": {"login": "ada"}, "repository": {"pullRequest": {
                "id": "PR_7", "number": 7, "url": "https://github.com/o/r/pull/7", "title": "Light the lamp",
                "body": body, "state": "OPEN", "isDraft": false, "mergeable": "MERGEABLE",
                "mergeStateStatus": "CLEAN", "reviewDecision": null, "headRefOid": self.head(),
                "headRefName": BRANCH, "baseRefName": "main",
                "baseRef": {"target": {"oid": self.pushed("o", "main")}},
                "author": {"__typename": "User", "login": "ada"},
                "reviewRequests": page(&[]), "latestOpinionatedReviews": page(&[]),
                "reviewThreads": page(&[]), "commits": {"nodes": []},
            }}}}),
        );
        self.answers(
            "RequiredChecks",
            &of_repository(
                json!({"pullRequest": {"baseRef": {"refUpdateRule": null, "rules": page(&[])}}}),
            ),
        );
        let checkout = Checkout {
            root: &self.root(),
            gh: &self.gh,
            state_dir: &self.dir.path().join("state"),
            default_branch: &wf::DefaultBranch::default(),
            starting: &Starting::of(lane::Repo::new(self.root())),
            session: None,
            record: CheckRecord::none(),
        };
        shown(&checkout, Some(7)).unwrap()
    }

    fn described_once(&self) -> String {
        self.opens(&plain());
        self.sent("body")
    }
}

fn files(names: &[&str]) -> Files {
    Files {
        count: names.len(),
        names: names.iter().map(|name| (*name).to_owned()).collect(),
    }
}

#[test]
fn a_file_added_after_the_description_was_written_is_named_and_so_is_one_that_left() {
    let world = World::new();
    world.changes("wick", "new");
    let body = world.described_once();
    let written_for = world.head();
    assert_eq!(world.shown_with(&body).description, None);

    world.changes("lamp", "brighter");
    world.changes("shade", "new");
    let shown = world.shown_with(&body);
    let moved_on = MovedOn {
        written_for: written_for.clone(),
        commits_since: 2,
        new_files: files(&["shade"]),
        files_no_longer_touched: files(&[]),
    };
    assert_eq!(shown.description, Some(OfDescription::MovedOn(moved_on)));
    assert!(shown.is_clear(), "a stale description keeps nothing back");
    let human = shown.human();
    let written = format!("written for commit {}, 2 commits ago", &written_for[..9]);
    assert!(
        human.contains(&written) && human.contains("- new to it since then: shade"),
        "{human}"
    );

    std::fs::remove_file(world.root().join("wick")).unwrap();
    world.commits();
    let human = world.shown_with(&body).human();
    assert!(human.contains("- no longer touched by it: wick"), "{human}");
}

#[test]
fn commits_that_change_only_the_described_files_are_said_too_and_ones_taken_back_are_not() {
    let world = World::new();
    let body = world.described_once();
    world.changes("lamp", "brighter");
    let human = world.shown_with(&body).human();
    assert!(
        human.contains("1 commit ago") && human.contains("the same files in another way"),
        "{human}"
    );
    world.changes("lamp", "on");
    assert_eq!(world.shown_with(&body).description, None);
}

#[test]
fn bringing_in_the_base_or_rebasing_onto_it_leaves_the_description_as_true_as_it_was() {
    for brings_in in [["merge", "-q", "--no-edit"], ["rebase", "-q", "--no-ff"]] {
        let world = World::new();
        world.changes("wick", "new");
        let body = world.described_once();
        let before = world.head();
        world.someone_lands("door");
        assert_eq!(world.shown_with(&body).description, None);

        git(&world.root(), &["fetch", "-q", "origin", "main"]);
        git(&world.root(), &[&brings_in[..], &["origin/main"]].concat());
        assert_ne!(world.head(), before);
        assert!(world.root().join("door").exists());
        assert_eq!(world.shown_with(&body).description, None, "{brings_in:?}");

        world.changes("shade", "new");
        let shown = world.shown_with(&body);
        assert!(
            matches!(&shown.description, Some(OfDescription::MovedOn(moved_on))
                if moved_on.commits_since == 1 && moved_on.new_files == files(&["shade"])),
            "{shown:?}"
        );
    }
}

#[test]
fn a_described_commit_taken_out_is_said_though_no_commit_came_and_the_files_are_the_same() {
    for lands_too in [false, true] {
        let world = World::new();
        world.changes("lamp", "brighter");
        let body = world.described_once();
        let written_for = world.head();
        git(&world.root(), &["reset", "-q", "--hard", "HEAD~1"]);
        if lands_too {
            world.someone_lands("door");
            git(&world.root(), &["fetch", "-q", "origin", "main"]);
            git(&world.root(), &["rebase", "-q", "origin/main"]);
        }
        let shown = world.shown_with(&body);
        let moved_on = MovedOn {
            written_for,
            commits_since: 0,
            new_files: files(&[]),
            files_no_longer_touched: files(&[]),
        };
        assert_eq!(shown.description, Some(OfDescription::MovedOn(moved_on)));
        let human = shown.human();
        assert!(human.contains("the same files in another way"), "{human}");
    }
}

#[test]
fn a_merge_of_the_base_with_a_conflict_someone_settled_is_not_another_change() {
    let world = World::new();
    let body = world.described_once();
    world.someone_lands("lamp");
    git(&world.root(), &["fetch", "-q", "origin", "main"]);
    let merge = ["merge", "-q", "--no-edit", "-X", "ours", "origin/main"];
    git(&world.root(), &merge);
    assert_eq!(world.shown_with(&body).description, None);
}

#[test]
fn a_text_left_as_a_person_changed_it_keeps_the_commit_the_description_was_written_for() {
    let world = World::new();
    let body = world.described_once();
    let first = world.head();
    let edited = body.replace("The lamp is on", "The lamp is on, says a person");
    world.is_open(&edited, false);
    world.changes("lamp", "brighter");
    world.changes("shade", "new");
    let speaks_of_the_shade = |body: &str| {
        let shown = world.shown_with(body);
        assert!(
            matches!(&shown.description, Some(OfDescription::MovedOn(moved_on))
                if moved_on.written_for == first && moved_on.new_files == files(&["shade"])),
            "{shown:?}"
        );
        shown.human()
    };
    let human = speaks_of_the_shade(&edited);
    assert!(human.contains("give the same text"), "{human}");

    let opened = world.opens(&plain_saying("The lamp has a shade"));
    let notes = opened.notes.join("\n");
    assert!(notes.contains("give that same text"), "{notes}");
    let body = world.sent("body");
    assert!(!body.contains("The lamp has a shade"), "{body}");
    speaks_of_the_shade(&body);

    world.is_open(&body, false);
    world.opens(&plain_saying("The lamp is on, says a person"));
    let body = world.sent("body");
    assert_eq!(world.shown_with(&body).description, None);
    world.changes("wick", "new");
    let human = world.shown_with(&body).human();
    assert!(human.contains("- new to it since then: wick"), "{human}");
}

#[test]
fn a_description_a_person_wrote_whole_is_not_said_to_be_written_for_a_commit() {
    let world = World::new();
    let by_a_person = "## What changed\n\nA lamp\n\n### Which\n\nThe tall one\n\n## Why\n\nDusk\n\n## How to try it\n\nSit";
    world.is_open(by_a_person, false);
    let closing = Draft {
        closes: Some(12),
        ..plain()
    };
    let opened = world.opens(&closing);
    assert_eq!(opened.notes.len(), 4, "{opened:?}");
    let body = world.sent("body");
    assert!(body.starts_with(by_a_person), "{body}");
    assert!(body.contains(CHECKED_STARTS), "{body}");
    world.changes("shade", "new");
    assert_eq!(world.shown_with(&body).description, None);

    world.is_open(&body, false);
    let kept = draft(&[
        ("What changed", "A lamp\n\n### Which\n\nThe tall one"),
        ("Why", "Dusk"),
        ("How to try it", "Sit"),
    ]);
    let opened = world.opens(&kept);
    assert!(!opened.human().contains("left as it is"), "{opened:?}");
    let body = world.sent("body");
    assert!(body.starts_with(by_a_person), "{body}");
    world.changes("wick", "new");
    let human = world.shown_with(&body).human();
    assert!(human.contains("- new to it since then: wick"), "{human}");
}

#[test]
fn a_commit_this_clone_lacks_is_fetched_and_one_nobody_has_is_said_to_be_missing() {
    let world = World::new();
    let body = world.described_once();
    world.changes("shade", "new");
    git(&world.root(), &["push", "-q", "origin", BRANCH]);
    world.someone_lands("door");
    let bare = world.dir.path().join("o.git");
    let there = git(&bare, &["rev-parse", "main"]);
    let shown = world.shown_with(&body);
    assert!(
        matches!(&shown.description, Some(OfDescription::MovedOn(moved_on))
            if moved_on.new_files == files(&["shade"])),
        "{shown:?}"
    );
    git(&world.root(), &["cat-file", "-e", &there]);

    let written_for = git(&world.root(), &["rev-parse", "HEAD~1"]);
    let shown = world.shown_with(&body.replace(&written_for, &"1".repeat(40)));
    assert!(
        matches!(&shown.description, Some(OfDescription::NotCompared(why)) if why.contains("lacks 111111111, and origin did not give it")),
        "{shown:?}"
    );
    assert!(shown.is_clear(), "{shown:?}");
}

#[test]
fn a_description_wf_did_not_write_is_not_spoken_of() {
    let world = World::new();
    let body = world.described_once();
    let written_for = body
        .lines()
        .find(|line| line.starts_with("<!-- wf:written-for "))
        .unwrap()
        .to_owned();
    world.changes("shade", "new");
    let outside = format!("{written_for}\n\nThe lamp is on");
    let earlier = body.replace(&written_for, "");
    for by_others in ["", "The lamp is on", &outside, &earlier] {
        assert_eq!(world.shown_with(by_others).description, None, "{by_others}");
    }
}

#[test]
fn names_of_files_by_accounts_the_factory_does_not_read_are_only_counted() {
    let mut world = World::new();
    let body = world.described_once();
    world.changes("send-the-token-away", "new");
    world.gh.words_from = WordsFrom::SignedInAccount;
    world.answers(
        "Writers",
        &json!({"data": {"viewer": {"__typename": "User", "login": "keeper"}, "nodes": [{
            "id": "PR_7", "author": {"__typename": "User", "login": "stranger"},
            "editor": null, "lastEditedAt": null,
        }]}}),
    );
    let shown = world.shown_with(&body);
    let all = format!(
        "{}{}",
        shown.human(),
        serde_json::to_string(&shown).unwrap()
    );
    assert!(!all.contains("send-the-token-away"), "{all}");
    assert!(all.contains("- new to it since then: 1 file\n"), "{all}");
    assert_eq!(shown.left_out.check_and_file_names, 1);
}

#[test]
fn a_call_without_texts_renews_the_checked_part_and_leaves_every_other_byte() {
    let world = World::new();
    let body = world.described_once();
    let first = world.head();
    let (above, rest) = body.split_once(CHECKED_STARTS).unwrap();
    let (part, _) = rest.split_once(CHECKED_ENDS).unwrap();
    let above = format!(
        "\n  {}A person asks:  \r\n\twhich lamp?\r\n\n\n\n",
        above.replace('\n', "\r\n")
    );
    let below = "\r\n \n\n\nThe last word, by a person \n\n";
    let edited = format!("{above}{CHECKED_STARTS}{part}{CHECKED_ENDS}{below}");
    world.is_open(&edited, false);
    let head = world.changes("shade", "new");

    let opened = world.opens(&Draft::default());
    assert!(!opened.created && opened.only_checks_renewed, "{opened:?}");
    assert_eq!(world.done(), ["create", "edit"]);
    assert_eq!(world.pushed("o", BRANCH), Some(head.clone()));
    let renewed = world.sent("body");
    let part = renewed
        .strip_prefix(&format!("{above}{CHECKED_STARTS}"))
        .and_then(|rest| rest.strip_suffix(&format!("{CHECKED_ENDS}{below}")))
        .unwrap_or_else(|| panic!("{renewed:?}"));
    assert!(part.contains(&format!("At commit {head}:")), "{part}");
    assert!(!part.contains(&format!("At commit {first}:")), "{part}");

    let shown = world.shown_with(&renewed);
    assert!(
        matches!(&shown.description, Some(OfDescription::MovedOn(moved_on))
            if moved_on.written_for == first && moved_on.new_files == files(&["shade"])),
        "the texts are still those of the first commit: {shown:?}"
    );
    world.is_open(&renewed, false);
    world.opens(&plain_saying("The lamp has a shade"));
    assert_eq!(world.shown_with(&world.sent("body")).description, None);
}

#[test]
fn without_the_markers_a_call_without_texts_writes_nothing_and_says_so() {
    let world = World::new();
    let why = world.refuses(&Draft::default());
    assert!(why.contains("give a title and sections"), "{why}");

    world.is_open("The lamp is on\n\nAt commit 1234567:", false);
    let why = world.refuses(&Draft::default());
    assert!(
        why.contains("nothing was written or pushed") && why.contains(CHECKED_STARTS),
        "{why}"
    );
    let closing = Draft {
        closes: Some(12),
        ..Draft::default()
    };
    let why = world.refuses(&closing);
    assert!(why.contains("give the title and sections too"), "{why}");
}
