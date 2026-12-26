use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use globset::{GlobBuilder, GlobMatcher};

use super::package_scripts::with_the_script_run_in_full;
use super::past::{Ran, Session, Touched};
use crate::report::shell::{self, Variables};

const PROGRAMS: [&str; 71] = [
    "ansible",
    "ansible-playbook",
    "apt",
    "aws",
    "az",
    "bash",
    "bazel",
    "brew",
    "bun",
    "bunx",
    "bundle",
    "cargo",
    "cmake",
    "composer",
    "curl",
    "deno",
    "dnf",
    "docker",
    "docker-compose",
    "dotnet",
    "eslint",
    "fly",
    "flyctl",
    "gcloud",
    "gh",
    "git",
    "glab",
    "go",
    "gradle",
    "gradlew",
    "helm",
    "jest",
    "journalctl",
    "just",
    "kubectl",
    "make",
    "mix",
    "mvn",
    "ninja",
    "nix",
    "node",
    "npm",
    "npx",
    "nx",
    "pip",
    "pip3",
    "pipenv",
    "playwright",
    "pnpm",
    "podman",
    "poetry",
    "prettier",
    "psql",
    "pytest",
    "python",
    "python3",
    "rake",
    "rsync",
    "ruff",
    "rustup",
    "scp",
    "sqlite3",
    "ssh",
    "systemctl",
    "terraform",
    "tofu",
    "tsc",
    "turbo",
    "uv",
    "vitest",
    "yarn",
];
const ONLY_SETS_THE_SCENE: [&str; 5] = ["cd", "export", "pushd", "popd", "source"];
const FILLED_IN: &str = "PLACEHOLDER";

#[derive(Debug, Clone)]
pub enum NamedPath {
    AtOrBelow(String),
    AnywhereAs(String),
    Matching(Box<GlobMatcher>),
    Outside(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedCommand {
    program: String,
    begins: Vec<String>,
    also_given: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Named {
    pub paths: Vec<NamedPath>,
    pub commands: Vec<NamedCommand>,
    pub not_recognised: BTreeSet<String>,
}

impl Named {
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.commands.is_empty()
    }

    pub fn is_used_in(&self, session: &Session) -> bool {
        self.paths
            .iter()
            .any(|path| session.touched.iter().any(|touched| path.holds(touched)))
            || self
                .commands
                .iter()
                .any(|command| session.ran.iter().any(|ran| command.is_run_by(ran)))
    }
}

impl NamedPath {
    pub fn holds(&self, touched: &Touched) -> bool {
        match (self, touched) {
            (NamedPath::AtOrBelow(path), Touched::Inside(touched)) => is_at_or_below(touched, path),
            (NamedPath::AnywhereAs(tail), Touched::Inside(touched)) => {
                format!("/{touched}/").contains(&format!("/{tail}/"))
            }
            (NamedPath::Matching(glob), Touched::Inside(touched)) => glob.is_match(touched),
            (NamedPath::Outside(path), Touched::Outside(touched)) => touched.starts_with(path),
            _ => false,
        }
    }
}

fn is_at_or_below(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

impl NamedCommand {
    fn of(ran: shell::Ran) -> NamedCommand {
        let mut args = with_the_script_run_in_full(&ran.program, ran.args);
        args.retain(|arg| !is_filled_in(arg));
        let flags_begin = args
            .iter()
            .position(|arg| arg.starts_with('-'))
            .unwrap_or(args.len());
        NamedCommand {
            program: ran.program,
            also_given: args[flags_begin..]
                .iter()
                .flat_map(|arg| flag_and_value(arg))
                .filter(|arg| !is_filled_in(arg))
                .collect(),
            begins: args[..flags_begin].to_vec(),
        }
    }

    pub fn begins(&self) -> &[String] {
        &self.begins
    }

    pub fn is_run_by(&self, ran: &Ran) -> bool {
        if self.program != ran.program {
            return false;
        }
        let Some(rest) = after_the_words(&ran.args, &self.begins) else {
            return false;
        };
        let given: BTreeSet<String> = rest.iter().flat_map(|arg| flag_and_value(arg)).collect();
        self.also_given.iter().all(|arg| given.contains(arg))
    }

    pub fn runs(&self, check: &NamedCommand) -> bool {
        let args = self.begins.iter().chain(&self.also_given).cloned();
        check.is_run_by(&Ran {
            program: self.program.clone(),
            args: args.collect(),
        })
    }
}

fn is_filled_in(word: &str) -> bool {
    let is_in_capitals = word.starts_with(|first: char| first.is_ascii_uppercase())
        && word
            .chars()
            .all(|letter| !letter.is_ascii_lowercase() && !letter.is_whitespace());
    is_in_capitals
        || word.contains(FILLED_IN)
        || word.contains("...")
        || word.contains(['…', '$', '[', ']'])
}

fn flag_and_value(arg: &str) -> Vec<String> {
    match arg.split_once('=') {
        Some((flag, value)) if arg.starts_with("--") => vec![flag.to_owned(), value.to_owned()],
        _ => vec![arg.to_owned()],
    }
}

fn after_the_words<'a>(args: &'a [String], words: &[String]) -> Option<&'a [String]> {
    let mut at = 0;
    for word in words {
        let mut follows_a_flag = false;
        loop {
            let arg = args.get(at)?;
            at += 1;
            if arg == word {
                break;
            }
            let is_a_flag = arg.starts_with(['-', '+']);
            if !is_a_flag && !follows_a_flag {
                return None;
            }
            follows_a_flag = is_a_flag;
        }
    }
    Some(&args[at..])
}

pub struct Repository<'a> {
    pub top: &'a Path,
    pub files: &'a BTreeSet<String>,
    pub home: Option<&'a Path>,
    pub programs_seen: BTreeSet<&'a str>,
}

impl Repository<'_> {
    pub fn named_in(&self, code_spans: &[String], beside: &str) -> Named {
        let mut named = Named::default();
        for span in code_spans {
            let path = self.path(span, beside);
            let commands = self.commands(span);
            if path.is_none() && commands.is_empty() && !span.is_empty() {
                named.not_recognised.insert(span.clone());
            }
            named.paths.extend(path);
            named.commands.extend(commands);
        }
        named
    }

    pub fn commands(&self, span: &str) -> Vec<NamedCommand> {
        let filled_in = with_placeholders(span, FILLED_IN);
        let typed = filled_in.split_whitespace().count();
        let runs_a_file = filled_in
            .split_whitespace()
            .next()
            .filter(|first| first.contains('/'))
            .is_some_and(|first| {
                shell::normal(&self.top.join(first)).starts_with(self.top)
                    && self.top.join(first).is_file()
            });
        shell::everything_ran(&shell::pipelines(&filled_in), Variables::new())
            .into_iter()
            .filter(|ran| !ONLY_SETS_THE_SCENE.contains(&ran.program.as_str()))
            .filter(|ran| {
                let program = ran.program.as_str();
                PROGRAMS.contains(&program)
                    || (typed > 1 && self.programs_seen.contains(program))
                    || runs_a_file
            })
            .map(NamedCommand::of)
            .collect()
    }

    pub fn path(&self, span: &str, beside: &str) -> Option<NamedPath> {
        let span = without_a_line_number(span.split('#').next()?);
        let is_no_path = span.is_empty()
            || span.contains(char::is_whitespace)
            || span.contains(['(', ')', '=', '|', '"', '\'', '$', ';', '`', '\\'])
            || span.contains("::")
            || span.contains("://")
            || span.starts_with(['-', '@', '!']);
        if is_no_path {
            return None;
        }
        if span.starts_with(['/', '~']) {
            return self.absolute(span);
        }
        let folders = [Path::new(""), Path::new(beside)];
        let there = folders.iter().find_map(|folder| {
            let path = inside(self.top, &self.top.join(folder).join(span))?;
            self.top.join(&path).exists().then_some(path)
        });
        if let Some(path) = there {
            return (!path.is_empty()).then_some(NamedPath::AtOrBelow(path));
        }
        let spelled = with_placeholders(span, "*");
        let spelled: Vec<&str> = spelled
            .split('/')
            .filter(|part| *part != "." && !part.is_empty())
            .collect();
        if spelled.contains(&"..") {
            return None;
        }
        let looks_like_a_path = span.contains('/')
            && (span.ends_with('/') || span.starts_with("./") || is_a_file(span));
        let with_capitals_open: Vec<String> = spelled
            .iter()
            .map(|part| {
                if self.has_one_called(part) {
                    (*part).to_owned()
                } else {
                    with_capitals_open(part)
                }
            })
            .collect();
        let pattern = with_capitals_open.join("/");
        if pattern.contains(['*', '?', '{']) {
            return self.pattern(&with_capitals_open, looks_like_a_path);
        }
        let plain = spelled.join("/");
        let is_somewhere = self.files.iter().any(|file| {
            if span.contains('/') {
                format!("/{file}/").contains(&format!("/{plain}/"))
            } else {
                file.rsplit('/').next() == Some(plain.as_str())
            }
        });
        if is_somewhere {
            Some(NamedPath::AnywhereAs(plain))
        } else {
            looks_like_a_path.then_some(NamedPath::AtOrBelow(plain))
        }
    }

    fn has_one_called(&self, name: &str) -> bool {
        self.files
            .iter()
            .any(|file| file.split('/').any(|part| part == name))
    }

    fn absolute(&self, span: &str) -> Option<NamedPath> {
        let path = match (span.strip_prefix("~/"), self.home) {
            (Some(rest), Some(home)) => home.join(rest),
            (Some(_), None) => return None,
            (None, _) => PathBuf::from(span),
        };
        let path = shell::normal(&path);
        if let Some(inside) = inside(self.top, &path) {
            return (!inside.is_empty()).then_some(NamedPath::AtOrBelow(inside));
        }
        let is_one = path.is_absolute()
            && path.parent().is_some()
            && (span.starts_with("~/") || is_a_file(span) || path.exists());
        is_one.then_some(NamedPath::Outside(path))
    }

    fn pattern(&self, parts: &[String], looks_like_a_path: bool) -> Option<NamedPath> {
        let is_open = |part: &str| part.contains(['*', '?', '{']);
        let says_nothing = parts
            .iter()
            .all(|part| part.chars().all(|letter| "*?.".contains(letter)));
        let begins_there = parts
            .first()
            .is_some_and(|first| !is_open(first) && self.top.join(first).exists());
        let is_one =
            looks_like_a_path || begins_there || parts.last().is_some_and(|it| is_a_file(it));
        if says_nothing || !is_one {
            return None;
        }
        let mut pattern = parts.join("/").replace('[', "\\[").replace(']', "\\]");
        if parts.len() == 1 {
            pattern.insert_str(0, "**/");
        }
        let below = format!("{{{pattern},{pattern}/**}}");
        let glob = GlobBuilder::new(&below)
            .literal_separator(true)
            .build()
            .ok()?;
        Some(NamedPath::Matching(Box::new(glob.compile_matcher())))
    }
}

pub fn inside(top: &Path, path: &Path) -> Option<String> {
    let path = shell::normal(path);
    Some(path.strip_prefix(top).ok()?.to_str()?.to_owned())
}

fn is_a_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty()
            && (1..=6).contains(&extension.len())
            && extension.starts_with(|first: char| first.is_ascii_alphabetic())
            && extension
                .chars()
                .all(|letter| letter.is_ascii_alphanumeric())
    })
}

fn without_a_line_number(span: &str) -> &str {
    let mut span = span;
    while let Some((path, line)) = span.rsplit_once(':') {
        let is_a_line = line
            .chars()
            .all(|letter| letter.is_ascii_digit() || letter == '-');
        if !is_a_line {
            break;
        }
        span = path;
    }
    span
}

fn with_placeholders(span: &str, instead: &str) -> String {
    let mut written = String::new();
    let mut rest = span;
    while let Some(opens) = rest.find(['<', '{']) {
        let closes = if rest[opens..].starts_with('<') {
            '>'
        } else {
            '}'
        };
        let held = rest[opens + 1..].split(closes).next().unwrap_or_default();
        let end = opens + 1 + held.len();
        let is_one = rest[end..].starts_with(closes)
            && held.starts_with(|first: char| first.is_alphabetic())
            && !held.contains(',')
            && !rest[..opens].ends_with('$');
        written.push_str(&rest[..opens]);
        if is_one {
            written.push_str(instead);
            rest = &rest[end + 1..];
        } else {
            written.push_str(&rest[opens..=opens]);
            rest = &rest[opens + 1..];
        }
    }
    written.push_str(rest);
    written
}

fn with_capitals_open(part: &str) -> String {
    let stem = part.split('.').next().unwrap_or(part);
    let is_filled_in = stem.len() > 1
        && stem
            .chars()
            .all(|letter| letter.is_ascii_uppercase() || "_-".contains(letter));
    if is_filled_in {
        format!("*{}", &part[stem.len()..])
    } else {
        part.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use super::{Named, Repository, Touched};
    use crate::instructions_needed::past::{Ran, Session};

    fn named(span: &str) -> Named {
        let top = tempfile::tempdir().unwrap();
        let top = top.path().canonicalize().unwrap();
        let files = [
            "infra/main.tf",
            "api/src/rules.rs",
            "scripts/ship",
            ".claude/skills/x/SKILL.md",
        ];
        for file in files {
            std::fs::create_dir_all(top.join(file).parent().unwrap()).unwrap();
            std::fs::write(top.join(file), "x").unwrap();
        }
        let files: BTreeSet<String> = files.map(String::from).into();
        Repository {
            top: &top,
            files: &files,
            home: Some(Path::new("/home/someone")),
            programs_seen: BTreeSet::from(["ourtool"]),
        }
        .named_in(&[span.to_owned()], "")
    }

    fn touched(path: &str) -> Session {
        let touched = match path.strip_prefix('/') {
            Some(_) => Touched::Outside(path.into()),
            None => Touched::Inside(path.to_owned()),
        };
        Session {
            touched: BTreeSet::from([touched]),
            ..Session::default()
        }
    }

    fn ran(command: &str) -> Session {
        let mut words = command.split(' ').map(String::from);
        let program = words.next().unwrap();
        let args = words.collect();
        Session {
            ran: BTreeSet::from([Ran::of(program, args)]),
            ..Session::default()
        }
    }

    #[test]
    fn a_code_span_that_is_no_path_and_no_command_names_nothing() {
        for span in [
            "Machine",
            "clap",
            "--help",
            ".rs",
            "origin/main",
            "read/write",
            "fn main()",
            "let x = 1",
            "std::env::var",
            "https://example.com/a.html",
            "/review",
            "@scope/name",
            "infrastructure",
            ".",
            "**",
            "",
        ] {
            assert!(named(span).is_empty(), "{span}: {:?}", named(span));
        }
    }

    #[test]
    fn a_path_is_used_at_or_below_it_and_nowhere_else() {
        for (span, uses, others) in [
            ("infra/", "infra/main.tf", "infrastructure/main.tf"),
            ("infra", "infra", "api/infra"),
            ("./infra/main.tf:12", "infra/main.tf", "infra"),
            ("rules.rs", "api/src/rules.rs", "api/src/my_rules.rs"),
            ("src/rules.rs", "api/src/rules.rs", "src/other.rs"),
            ("gone/", "gone/a", "going/a"),
            ("api/**/*.rs", "api/src/new.rs", "infra/new.rs"),
            ("*.tf", "deep/down/a.tf", "deep/down/a.rs"),
            ("guides/NAME.md", "guides/one.md", "docs/one.md"),
            ("api/<name>/", "api/any/a.rs", "infra/any/a.rs"),
            ("SKILL.md", ".claude/skills/x/SKILL.md", "docs/one.md"),
            (
                "skills/NAME/SKILL.md",
                "skills/y/SKILL.md",
                "skills/y/one.md",
            ),
            (
                "~/.tool/settings.toml",
                "/home/someone/.tool/settings.toml",
                "/home/someone/.tool",
            ),
        ] {
            let named = named(span);
            assert!(
                named.is_used_in(&touched(uses)),
                "{span} by {uses}: {named:?}"
            );
            assert!(
                !named.is_used_in(&touched(others)),
                "{span} by {others}: {named:?}"
            );
        }
    }

    #[test]
    fn a_command_is_run_with_further_arguments_but_not_with_other_ones() {
        for (span, runs, others) in [
            ("cargo test", "cargo --locked test -p a", "cargo build test"),
            ("cargo test", "cargo +nightly test", "npm test"),
            ("git push", "git -C there push origin", "git commit -m push"),
            (
                "cargo test -p PACKAGE --test NAME",
                "cargo test --test=b -p a",
                "cargo test -p a",
            ),
            (
                "git push --force",
                "git push origin main --force",
                "git push origin",
            ),
            ("just deploy <place>", "just deploy home", "just check"),
            ("ourtool sync", "ourtool sync now", "ourtool"),
            ("scripts/ship now", "ship now", "ship later"),
            ("cd infra && terraform plan", "terraform plan", "cd infra"),
            ("npm test", "npm run test -- --watch", "npm run lint"),
            ("npm run test", "npm --prefix web test", "npm install"),
            ("pnpm lint", "pnpm --filter web run lint", "pnpm add lint"),
            ("pnpm lint", "pnpm -w run lint", "pnpm -w add lint"),
            ("pnpm lint", "pnpm -w lint", "pnpm -w run test"),
            ("pnpm run lint", "pnpm -w lint", "pnpm -w test"),
            ("pnpm -w lint", "pnpm -w run lint", "pnpm run lint"),
            (
                "pnpm --filter <package> lint",
                "pnpm --filter web run lint",
                "pnpm --filter web test",
            ),
            ("npm test", "npm -w web test", "npm -w test install"),
            ("npm run lint", "npm -w web run lint", "npm -w lint test"),
            ("yarn run lint", "yarn lint --fix", "yarn add lint"),
            ("npm run ci", "npm run-script ci", "npm ci"),
            ("bun run test", "bun run test", "bun test"),
        ] {
            let named = named(span);
            assert!(named.is_used_in(&ran(runs)), "{span} by {runs}: {named:?}");
            assert!(
                !named.is_used_in(&ran(others)),
                "{span} by {others}: {named:?}"
            );
        }
    }
}
