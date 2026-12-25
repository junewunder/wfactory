#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

use instructions::{App, Copies, File, Listing, Part, When, list};

const SKILL: &str = "---\nname: greet\ndescription: Greets a person.\n---\none two three four\n";

struct Repo(tempfile::TempDir);

impl Repo {
    fn of(files: &[(&str, &str)]) -> Repo {
        let repo = Repo(tempfile::tempdir().unwrap());
        let made = Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.0.path())
            .status()
            .unwrap();
        assert!(made.success());
        for (name, text) in files {
            repo.write(name, text);
        }
        repo
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.0.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn link(&self, name: &str, to: &str) {
        let path = self.0.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(to, path).unwrap();
    }

    fn list(&self) -> Listing {
        list(self.0.path()).unwrap()
    }
}

fn carried(listing: &Listing, app: App) -> usize {
    let of_app = listing.every_session.iter().find(|it| it.app == app);
    of_app.unwrap().words
}

fn file<'a>(listing: &'a Listing, path: &str) -> &'a File {
    listing
        .files
        .iter()
        .find(|file| file.path == path)
        .unwrap_or_else(|| panic!("{path} is not listed: {listing:#?}"))
}

fn read(listing: &Listing, path: &str, app: App) -> Vec<(When, Part, usize)> {
    file(listing, path)
        .readings
        .iter()
        .filter(|reading| reading.app == app)
        .map(|reading| (reading.when.clone(), reading.part, reading.words))
        .collect()
}

fn whole(when: When, words: usize) -> Vec<(When, Part, usize)> {
    vec![(when, Part::Text, words)]
}

fn working_in(folder: &str) -> When {
    When::WorkingInFolder {
        folder: folder.to_owned(),
    }
}

fn started_in(folder: &str) -> When {
    When::StartedInFolder {
        folder: folder.to_owned(),
    }
}

fn for_paths(paths: &[&str]) -> When {
    When::ForPaths {
        paths: paths.iter().map(|path| String::from(*path)).collect(),
    }
}

fn why_not(listing: &Listing, path: &str, app: App) -> Option<String> {
    match &read(listing, path, app)[..] {
        [(When::NotRead { why }, _, 0)] => why.clone(),
        other => panic!("{app} reads {path}: {other:?}"),
    }
}

#[test]
fn an_agents_md_counts_once_for_claude_code_when_imported_and_when_linked_to() {
    let imported = Repo::of(&[
        ("AGENTS.md", "one two three"),
        (
            "CLAUDE.md",
            "@AGENTS.md\n@AGENTS.md\n@docs/more.md\n`@docs/no.md`\n",
        ),
        ("docs/more.md", "four five @../AGENTS.md"),
        ("docs/no.md", "unread"),
    ])
    .list();
    assert_eq!(carried(&imported, App::ClaudeCode), 3 + 4 + 3);
    let agents = file(&imported, "AGENTS.md");
    assert_eq!(
        agents.readings[0].imported_by.as_deref(),
        Some("CLAUDE.md"),
        "{agents:?}"
    );
    assert_eq!(carried(&imported, App::Codex), 3);
    assert_eq!(
        read(&imported, "docs/more.md", App::ClaudeCode),
        whole(When::EverySession, 3)
    );
    assert!(imported.files.iter().all(|it| it.path != "docs/no.md"));

    let linked = Repo::of(&[("AGENTS.md", "one two three")]);
    linked.link("CLAUDE.md", "AGENTS.md");
    let linked = linked.list();
    assert_eq!(linked.files.len(), 1);
    assert_eq!(linked.files[0].readings[0].read_as, "CLAUDE.md");
    assert_eq!(linked.copies, []);
    assert_eq!(carried(&linked, App::ClaudeCode), 3);
    assert_eq!(carried(&linked, App::Codex), 3);
    assert_eq!(carried(&linked, App::Cursor), 6);
}

#[test]
fn a_rule_with_paths_is_listed_for_them_and_is_in_no_total() {
    let listing = Repo::of(&[
        (
            ".claude/rules/web/ts.md",
            "---\npaths:\n  - \"src/**/*.{ts,tsx}\"\n  - a.md\n---\none two",
        ),
        (".claude/rules/all.md", "one two three"),
        ("api/.claude/rules/here.md", "one"),
        (
            "api/.claude/rules/some.md",
            "---\npaths: src/**\n---\none @more.md",
        ),
        ("api/.claude/rules/more.md", "---\npaths: x\n---\nmore"),
        (
            ".cursor/rules/ts.mdc",
            "---\nglobs: *.ts, *.tsx\nalwaysApply: false\n---\none two",
        ),
        (
            ".cursor/rules/a/all.mdc",
            "---\nalwaysApply: true\n---\none two three four",
        ),
        (
            ".cursor/rules/picked.mdc",
            "---\ndescription: For greeting people\n---\none",
        ),
        (".cursor/rules/asked.mdc", "one"),
        (".cursor/rules/plain.md", "one"),
    ])
    .list();
    let claude = |path| read(&listing, path, App::ClaudeCode);
    assert_eq!(
        claude(".claude/rules/web/ts.md"),
        whole(for_paths(&["src/**/*.{ts,tsx}", "a.md"]), 2)
    );
    assert_eq!(
        claude("api/.claude/rules/here.md"),
        whole(working_in("api"), 1)
    );
    assert_eq!(
        claude("api/.claude/rules/some.md"),
        whole(for_paths(&["api/src/**"]), 2)
    );
    assert_eq!(carried(&listing, App::ClaudeCode), 3);

    let cursor = |path| read(&listing, path, App::Cursor);
    assert_eq!(
        cursor(".cursor/rules/ts.mdc"),
        whole(for_paths(&["*.ts", "*.tsx"]), 2)
    );
    assert_eq!(
        cursor(".cursor/rules/picked.mdc"),
        [
            (When::EverySession, Part::Description, 3),
            (When::ModelPicksIt, Part::Text, 1)
        ]
    );
    assert_eq!(
        cursor(".cursor/rules/asked.mdc"),
        whole(When::AskedForByName, 1)
    );
    assert!(why_not(&listing, ".cursor/rules/plain.md", App::Cursor).is_some());
    assert_eq!(why_not(&listing, ".claude/rules/all.md", App::Cursor), None);
    assert_eq!(carried(&listing, App::Cursor), 4 + 3);
    assert_eq!(carried(&listing, App::Codex), 0);
}

#[test]
fn an_agents_md_in_a_subfolder_is_not_read_by_claude_code_beside_a_claude_md_at_the_top() {
    let files = [
        ("AGENTS.md", "one two"),
        ("api/AGENTS.md", "one two three"),
        ("web/AGENTS.md", "one"),
        ("web/CLAUDE.md", "@AGENTS.md"),
    ];
    let repo = Repo::of(&files);
    let without = repo.list();
    assert_eq!(
        read(&without, "api/AGENTS.md", App::ClaudeCode),
        whole(working_in("api"), 3)
    );
    assert_eq!(
        read(&without, "AGENTS.md", App::ClaudeCode),
        whole(When::EverySession, 2)
    );

    repo.write("CLAUDE.md", "one");
    let with = repo.list();
    for path in ["AGENTS.md", "api/AGENTS.md"] {
        let why = why_not(&with, path, App::ClaudeCode).unwrap();
        assert!(why.contains("CLAUDE.md"), "{why}");
    }
    assert_eq!(
        read(&with, "web/AGENTS.md", App::ClaudeCode),
        whole(working_in("web"), 1)
    );
    assert_eq!(carried(&with, App::ClaudeCode), 1);
    assert_eq!(
        read(&with, "api/AGENTS.md", App::Codex),
        whole(started_in("api"), 3)
    );
    assert_eq!(
        read(&with, "api/AGENTS.md", App::Cursor),
        whole(working_in("api"), 3)
    );
    assert_eq!(why_not(&with, "web/CLAUDE.md", App::Cursor), None);
}

#[test]
fn a_local_claude_md_that_git_ignores_is_listed_and_keeps_agents_md_out() {
    let listing = Repo::of(&[
        (".gitignore", "CLAUDE.local.md\n"),
        ("AGENTS.md", "one"),
        ("CLAUDE.local.md", "one two"),
    ])
    .list();
    assert_eq!(carried(&listing, App::ClaudeCode), 2);
    assert!(why_not(&listing, "AGENTS.md", App::ClaudeCode).is_some());
}

#[test]
fn a_claude_md_that_git_ignores_is_listed_with_the_agents_md_it_imports() {
    for (ignored, import) in [
        ("CLAUDE.md", "@AGENTS.md\nfour"),
        (".claude/CLAUDE.md", "@../AGENTS.md\nfour"),
    ] {
        let listing = Repo::of(&[
            (".gitignore", "CLAUDE.md\n"),
            ("AGENTS.md", "one two three"),
            (ignored, import),
            ("api/AGENTS.md", "one"),
            ("api/CLAUDE.md", "one two"),
        ])
        .list();
        assert_eq!(
            read(&listing, ignored, App::ClaudeCode),
            whole(When::EverySession, 2)
        );
        assert_eq!(
            read(&listing, "AGENTS.md", App::ClaudeCode),
            whole(When::EverySession, 3)
        );
        assert_eq!(
            read(&listing, "api/CLAUDE.md", App::ClaudeCode),
            whole(working_in("api"), 2)
        );
        assert_eq!(carried(&listing, App::ClaudeCode), 2 + 3);
        assert_eq!(listing.not_counted, []);
    }
}

#[test]
fn an_override_that_git_ignores_is_listed_and_counted_for_codex() {
    let listing = Repo::of(&[
        (".gitignore", "AGENTS.override.md\n"),
        ("AGENTS.md", "one two three"),
        ("AGENTS.override.md", "one two"),
        ("api/AGENTS.md", "one"),
        ("api/AGENTS.override.md", "one two three four"),
    ])
    .list();
    assert_eq!(carried(&listing, App::Codex), 2);
    assert_eq!(
        read(&listing, "AGENTS.override.md", App::Codex),
        whole(When::EverySession, 2)
    );
    assert_eq!(
        read(&listing, "api/AGENTS.override.md", App::Codex),
        whole(started_in("api"), 4)
    );
    for path in ["AGENTS.md", "api/AGENTS.md"] {
        assert!(why_not(&listing, path, App::Codex).is_some());
    }
}

#[test]
fn a_claude_md_that_git_ignores_is_listed_in_a_repository_with_no_other_file() {
    let repo = Repo::of(&[("CLAUDE.md", "one two")]);
    repo.write(".git/info/exclude", "CLAUDE.md\n");
    assert_eq!(carried(&repo.list(), App::ClaudeCode), 2);
}

#[test]
fn codex_reads_an_override_instead_and_stops_at_its_limit() {
    let long = "word ".repeat(8 * 1024);
    let repo = Repo::of(&[
        ("AGENTS.override.md", "one two"),
        ("AGENTS.md", &long),
        ("api/AGENTS.md", "one"),
    ]);
    let listing = repo.list();
    assert_eq!(carried(&listing, App::Codex), 2);
    assert!(why_not(&listing, "AGENTS.md", App::Codex).is_some());
    assert_eq!(
        read(&listing, "api/AGENTS.md", App::Codex),
        whole(started_in("api"), 1)
    );

    std::fs::remove_file(repo.0.path().join("AGENTS.override.md")).unwrap();
    let listing = repo.list();
    assert_eq!(file(&listing, "AGENTS.md").words, 8 * 1024);
    assert_eq!(carried(&listing, App::Codex), (32 * 1024_usize).div_ceil(5));
    let why = why_not(&listing, "api/AGENTS.md", App::Codex).unwrap();
    assert!(why.contains("32768 bytes"), "{why}");
}

#[test]
fn a_session_carries_a_skills_description_and_its_text_only_once_it_is_picked() {
    let listing = Repo::of(&[
        (".claude/skills/greet/SKILL.md", SKILL),
        (".claude/skills/greet/references/more.md", "one two"),
        (".agents/skills/greet/SKILL.md", SKILL),
        (
            ".claude/skills/asked/SKILL.md",
            "---\ndescription: a\ndisable-model-invocation: true\n---\none",
        ),
        (".claude/commands/ship.md", "Ship it now.\n\nmore"),
        ("api/.claude/skills/part/SKILL.md", SKILL),
        (".agents/skills/hidden/SKILL.md", SKILL),
        (
            ".agents/skills/hidden/agents/openai.yaml",
            "policy:\n  allow_implicit_invocation: false\n",
        ),
    ])
    .list();
    let greet = |path, app| read(&listing, path, app);
    assert_eq!(
        greet(".claude/skills/greet/SKILL.md", App::ClaudeCode),
        [
            (When::EverySession, Part::Description, 4),
            (When::ModelPicksIt, Part::Text, 4)
        ]
    );
    assert_eq!(
        greet(".claude/skills/greet/references/more.md", App::ClaudeCode),
        whole(When::ModelPicksIt, 2)
    );
    assert_eq!(
        greet(".claude/skills/asked/SKILL.md", App::ClaudeCode),
        whole(When::AskedForByName, 1)
    );
    assert_eq!(
        greet("api/.claude/skills/part/SKILL.md", App::ClaudeCode)[0].0,
        working_in("api")
    );
    assert_eq!(carried(&listing, App::ClaudeCode), 4 + 4);
    assert_eq!(
        greet(".agents/skills/greet/SKILL.md", App::Codex)[0],
        (When::EverySession, Part::NameAndPath, 2)
    );
    assert_eq!(
        greet(".agents/skills/hidden/SKILL.md", App::Codex),
        whole(When::AskedForByName, 4)
    );
    assert_eq!(carried(&listing, App::Codex), 2);
}

#[test]
fn files_with_the_same_text_at_two_paths_are_copies_and_links_are_not() {
    let repo = Repo::of(&[
        (".agents/skills/greet/SKILL.md", SKILL),
        (".cursor/skills/greet/SKILL.md", SKILL),
        ("AGENTS.md", "one"),
        ("api/AGENTS.md", "one two"),
        ("web/AGENTS.md", "one two"),
        ("db/AGENTS.md", ""),
        ("ui/AGENTS.md", ""),
    ]);
    repo.link(".claude/skills", "../.agents/skills");
    let listing = repo.list();
    let copies = |words, paths: [&str; 2]| Copies {
        words,
        paths: paths.map(String::from).to_vec(),
    };
    assert_eq!(
        listing.copies,
        [
            copies(
                12,
                [
                    ".agents/skills/greet/SKILL.md",
                    ".cursor/skills/greet/SKILL.md"
                ]
            ),
            copies(2, ["api/AGENTS.md", "web/AGENTS.md"]),
        ]
    );
    let through_the_link = &file(&listing, ".agents/skills/greet/SKILL.md").readings[0];
    assert_eq!(through_the_link.app, App::ClaudeCode);
    assert_eq!(through_the_link.read_as, ".claude/skills/greet/SKILL.md");
}

#[test]
fn what_leads_out_of_the_repository_is_named_and_not_counted() {
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::write(elsewhere.path().join("a.md"), "one two").unwrap();
    let outside = elsewhere.path().join("a.md");
    let outside = outside.to_str().unwrap();
    let repo = Repo::of(&[("CLAUDE.md", &format!("@{outside} @someone @scope/package"))]);
    repo.link("AGENTS.md", outside);
    repo.link(".claude/rules/gone.md", "nowhere.md");
    let listing = repo.list();
    let named: Vec<&str> = listing.not_counted.iter().map(|it| &*it.path).collect();
    assert_eq!(named, [".claude/rules/gone.md", "AGENTS.md", "CLAUDE.md"]);
    assert_eq!(carried(&listing, App::ClaudeCode), 3);
    assert!(list(Path::new("/")).is_err());
}

#[test]
fn json_holds_the_whole_listing() {
    let listing = Repo::of(&[("AGENTS.md", "one"), ("api/CLAUDE.md", "one two")]).list();
    let json = serde_json::to_value(&listing).unwrap();
    assert_eq!(
        json["files"][1]["readings"][0],
        serde_json::json!({
            "app": "claude_code",
            "when": {"moment": "working_in_folder", "folder": "api"},
            "part": "text",
            "words": 2,
            "read_as": "api/CLAUDE.md",
            "imported_by": null,
        })
    );
    assert_eq!(json["every_session"][1]["app"], "codex");
    assert_eq!(json["every_session"][1]["words"], 1);
}
