use std::path::Path;

use anyhow::Context;
use lane::{DEFAULT_GIT_LIMIT, Gh, Git};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};

use crate::reading::{OfRepository, asked};
use crate::rules::Known;
use crate::text::one_line;

const TEMPLATE: &str = "pull_request_template";
const TEMPLATE_ENDINGS: [&str; 4] = ["", "md", "markdown", "txt"];
const GUIDE: &str = "contributing";
const GUIDE_ENDINGS: [&str; 7] = ["", "md", "markdown", "rst", "txt", "adoc", "org"];
const NO_SUCH_REPOSITORY: &str = "Could not resolve to a Repository";
const NO_WHOLE_TEXT: &str = "GitHub gives no whole text for it";
const UNDERLINES: &str = "=-~^\"*+#`:.";

const FOLDERS: &str = "query=query FoldersOfTheBase($owner:String!,$name:String!,$root:String!,$github:String!,$docs:String!){\
    repository(owner:$owner,name:$name){\
    github:object(expression:$github){...on Tree{entries{name type}}} \
    root:object(expression:$root){...on Tree{entries{name type}}} \
    docs:object(expression:$docs){...on Tree{entries{name type}}}}}";
const OWNERS_FOLDERS: &str = "query=query FoldersOfTheOwner($owner:String!,$name:String!){\
    repository(owner:$owner,name:$name){owner{repository(name:\".github\"){nameWithOwner url isPrivate defaultBranchRef{target{oid}} \
    github:object(expression:\"HEAD:.github\"){...on Tree{entries{name type}}} \
    root:object(expression:\"HEAD:\"){...on Tree{entries{name type}}} \
    docs:object(expression:\"HEAD:docs\"){...on Tree{entries{name type}}}}}}}";
const OBJECT: &str = "query=query ObjectOfTheBase($owner:String!,$name:String!,$at:String!){\
    repository(owner:$owner,name:$name){object(expression:$at){...on Tree{entries{name type}} ...on Blob{text isTruncated}}}}";
const OWNERS_OBJECT: &str = "query=query ObjectOfTheOwner($owner:String!,$name:String!,$at:String!){\
    repository(owner:$owner,name:$name){owner{repository(name:\".github\"){object(expression:$at){...on Tree{entries{name type}} ...on Blob{text isTruncated}}}}}}";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Template {
    pub repository: String,
    pub commit: String,
    pub path: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Contributing {
    pub repository: String,
    pub commit: String,
    pub path: String,
    pub url: String,
    pub about_pull_requests: Known<Vec<String>>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    #[serde(rename = "type")]
    kind: String,
}

impl Entry {
    fn is_file(&self) -> bool {
        self.kind == "blob"
    }

    fn is_called(&self, stem: &str, endings: &[&str]) -> bool {
        let name = self.name.to_lowercase();
        let (called, ending) = name.split_once('.').unwrap_or((&name, ""));
        called == stem && endings.contains(&ending)
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Object {
    entries: Option<Vec<Entry>>,
    text: Option<String>,
    #[serde(default)]
    is_truncated: bool,
}

#[derive(Deserialize)]
struct Holding {
    object: Option<Object>,
}

#[derive(Deserialize)]
struct Folders {
    github: Option<Object>,
    root: Option<Object>,
    docs: Option<Object>,
}

impl Folders {
    fn entries(&self) -> impl Iterator<Item = (&'static str, &Entry)> {
        [
            (".github/", &self.github),
            ("", &self.root),
            ("docs/", &self.docs),
        ]
        .into_iter()
        .flat_map(|(folder, object)| {
            object
                .iter()
                .filter_map(|object| object.entries.as_ref())
                .flatten()
                .map(move |entry| (folder, entry))
        })
    }
}

#[derive(Deserialize)]
struct Target {
    oid: String,
}

#[derive(Deserialize)]
struct Branch {
    target: Target,
}

#[derive(Deserialize)]
struct Owned<T> {
    owner: Owner<T>,
}

#[derive(Deserialize)]
struct Owner<T> {
    repository: Option<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Defaults {
    name_with_owner: String,
    url: String,
    is_private: bool,
    default_branch_ref: Option<Branch>,
    #[serde(flatten)]
    folders: Folders,
}

#[derive(Clone, Copy)]
enum Source<'g> {
    Github(&'g Gh),
    ThisClone,
}

pub struct Files<'g> {
    from: Source<'g>,
    dir: &'g Path,
    repository: String,
    url: String,
    commit: String,
    of_the_owner: bool,
}

impl<'g> Files<'g> {
    pub fn of_the_base(
        gh: &'g Gh,
        dir: &'g Path,
        repository: &str,
        url: &str,
        commit: &str,
    ) -> Self {
        Files {
            from: Source::Github(gh),
            dir,
            repository: repository.to_owned(),
            url: url.to_owned(),
            commit: commit.to_owned(),
            of_the_owner: false,
        }
    }

    pub fn of_this_clone(dir: &'g Path, commit: &str) -> Self {
        Files {
            from: Source::ThisClone,
            dir,
            repository: String::new(),
            url: String::new(),
            commit: commit.to_owned(),
            of_the_owner: false,
        }
    }

    pub fn url_of(&self, path: &str) -> String {
        match self.from {
            Source::Github(_) => format!("{}/blob/{}/{}", self.url, self.commit, escaped(path)),
            Source::ThisClone => format!("{}:{path}", self.commit),
        }
    }

    fn object_here(&self, path: &str) -> anyhow::Result<Option<Object>> {
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let named = format!("{}:{path}", self.commit);
        let kind = git.ran(self.dir, &["cat-file", "-t", &named])?;
        if kind.code != Some(0) {
            return Ok(None);
        }
        if kind.stdout.trim() != "tree" {
            let text = git.bytes(self.dir, &["cat-file", "blob", &named], None)?;
            return Ok(Some(Object {
                text: Some(String::from_utf8_lossy(&text).into_owned()),
                ..Object::default()
            }));
        }
        let listed = git.bytes(self.dir, &["ls-tree", "-z", &named], None)?;
        let listed = String::from_utf8_lossy(&listed);
        let entries = listed.split('\0').filter_map(|line| {
            let (about, name) = line.split_once('\t')?;
            Some(Entry {
                name: name.to_owned(),
                kind: about.split(' ').nth(1)?.to_owned(),
            })
        });
        Ok(Some(Object {
            entries: Some(entries.collect()),
            ..Object::default()
        }))
    }

    fn object(&self, path: &str) -> anyhow::Result<Option<Object>> {
        let Source::Github(gh) = self.from else {
            return self.object_here(path);
        };
        let at = format!("at={}:{path}", self.commit);
        let variables = ["-f", at.as_str()];
        if self.of_the_owner {
            let answer: OfRepository<Owned<Holding>> =
                asked(gh, self.dir, OWNERS_OBJECT, &variables, &[])?;
            return Ok(answer.repository.owner.repository.and_then(|of| of.object));
        }
        let answer: OfRepository<Holding> = asked(gh, self.dir, OBJECT, &variables, &[])?;
        Ok(answer.repository.object)
    }

    pub fn has(&self, path: &str) -> anyhow::Result<bool> {
        Ok(self.object(path)?.is_some())
    }

    fn folders(&self) -> anyhow::Result<Folders> {
        let Source::Github(gh) = self.from else {
            return Ok(Folders {
                github: self.object_here(".github")?,
                root: self.object_here("")?,
                docs: self.object_here("docs")?,
            });
        };
        let at = |name: &str, path: &str| format!("{name}={}:{path}", self.commit);
        let (root, github, docs) = (at("root", ""), at("github", ".github"), at("docs", "docs"));
        let variables = ["-f", &root, "-f", &github, "-f", &docs];
        let answer: OfRepository<Folders> = asked(gh, self.dir, FOLDERS, &variables, &[])?;
        Ok(answer.repository)
    }

    fn defaults_of_the_owner(&self) -> anyhow::Result<Option<(Files<'g>, Folders)>> {
        let Source::Github(gh) = self.from else {
            return Ok(None);
        };
        let answer: anyhow::Result<OfRepository<Owned<Defaults>>> =
            asked(gh, self.dir, OWNERS_FOLDERS, &[], &[]);
        let defaults = match answer {
            Ok(answer) => answer.repository.owner.repository,
            Err(error) if format!("{error:#}").contains(NO_SUCH_REPOSITORY) => None,
            Err(error) => {
                return Err(error).context("the owner's repository .github was not read");
            }
        };
        Ok(defaults
            .filter(|defaults| !defaults.is_private)
            .and_then(|defaults| {
                let files = Files {
                    from: self.from,
                    dir: self.dir,
                    repository: defaults.name_with_owner,
                    url: defaults.url,
                    commit: defaults.default_branch_ref?.target.oid,
                    of_the_owner: true,
                };
                Some((files, defaults.folders))
            }))
    }

    fn templates(&self, folders: &Folders) -> anyhow::Result<Vec<Template>> {
        let mut paths = Vec::new();
        for (folder, entry) in folders.entries() {
            let path = format!("{folder}{}", entry.name);
            if entry.is_file() {
                if entry.is_called(TEMPLATE, &TEMPLATE_ENDINGS) {
                    paths.push(path);
                }
            } else if entry.name.eq_ignore_ascii_case(TEMPLATE) {
                let entries = self.object(&path)?.and_then(|object| object.entries);
                let templates = entries.into_iter().flatten().filter(|entry| {
                    let ending = entry.name.rsplit_once('.').map_or("", |(_, ending)| ending);
                    entry.is_file() && TEMPLATE_ENDINGS.contains(&ending.to_lowercase().as_str())
                });
                paths.extend(templates.map(|entry| format!("{path}/{}", entry.name)));
            }
        }
        Ok(paths
            .into_iter()
            .map(|path| Template {
                repository: self.repository.clone(),
                commit: self.commit.clone(),
                url: self.url_of(&path),
                path,
            })
            .collect())
    }

    pub fn text_of(&self, template: &Template) -> anyhow::Result<String> {
        self.object(&template.path)
            .and_then(|object| {
                object
                    .filter(|object| !object.is_truncated)
                    .and_then(|object| object.text)
                    .context(NO_WHOLE_TEXT)
            })
            .with_context(|| format!("the template {} was not read", template.path))
    }

    fn contributing(&self, folders: &Folders) -> Option<Contributing> {
        let (folder, entry) = folders
            .entries()
            .find(|(_, entry)| entry.is_file() && entry.is_called(GUIDE, &GUIDE_ENDINGS))?;
        let path = format!("{folder}{}", entry.name);
        let headings = self.object(&path).and_then(|object| {
            let object = object.unwrap_or_default();
            let text = object.text.filter(|_| !object.is_truncated);
            let text = text.context(NO_WHOLE_TEXT)?;
            Ok(about_pull_requests(&path, &text))
        });
        Some(Contributing {
            repository: self.repository.clone(),
            commit: self.commit.clone(),
            url: self.url_of(&path),
            path,
            about_pull_requests: headings.into(),
        })
    }
}

pub fn text_of(
    gh: &Gh,
    dir: &Path,
    template: &Template,
    repository: &str,
) -> anyhow::Result<String> {
    Files {
        from: Source::Github(gh),
        dir,
        repository: template.repository.clone(),
        url: String::new(),
        commit: template.commit.clone(),
        of_the_owner: template.repository != repository,
    }
    .text_of(template)
}

pub fn escaped(path: &str) -> String {
    path.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn markdown_headings(text: &str) -> Vec<String> {
    let mut headings = Vec::new();
    let mut open: Option<String> = None;
    for event in Parser::new(text) {
        match event {
            Event::Start(Tag::Heading { .. }) => open = Some(String::new()),
            Event::End(TagEnd::Heading(_)) => headings.extend(open.take()),
            Event::Text(said) | Event::Code(said) => {
                if let Some(open) = &mut open {
                    open.push_str(&said);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some(open) = &mut open {
                    open.push(' ');
                }
            }
            _ => {}
        }
    }
    headings
}

fn marked_headings(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let is_underline = |line: &str, title: &str| {
        line.chars().count() >= title.chars().count().max(3)
            && line.chars().next().is_some_and(|first| {
                UNDERLINES.contains(first) && line.chars().all(|other| other == first)
            })
    };
    let mut headings = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        let marked = ["= ", "* "].iter().find_map(|mark| {
            let level = line.trim_start_matches(&mark[..1]);
            (level.len() < line.len())
                .then(|| level.strip_prefix(' '))
                .flatten()
        });
        let underlined = lines
            .get(at + 1)
            .is_some_and(|next| is_underline(next, line));
        if let Some(title) = marked {
            headings.push(title.to_owned());
        } else if underlined && line.chars().any(char::is_alphanumeric) {
            headings.push((*line).to_owned());
        }
    }
    headings
}

fn is_about_pull_requests(heading: &str) -> bool {
    let words: Vec<String> = heading
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    let named =
        |word: &String| matches!(word.as_str(), "pr" | "prs" | "pullrequest" | "pullrequests");
    words.iter().any(named)
        || words
            .windows(2)
            .any(|two| two[0] == "pull" && matches!(two[1].as_str(), "request" | "requests"))
}

fn about_pull_requests(path: &str, text: &str) -> Vec<String> {
    let ending = path
        .rsplit_once('.')
        .map(|(_, ending)| ending.to_lowercase());
    let headings = match ending.as_deref() {
        Some("rst" | "adoc" | "org") => marked_headings(text),
        _ => markdown_headings(text),
    };
    headings
        .iter()
        .map(|heading| one_line(heading))
        .filter(|heading| is_about_pull_requests(heading))
        .collect()
}

pub struct Asks {
    pub templates: Known<Vec<Template>>,
    pub contributing: Known<Option<Contributing>>,
}

pub fn asks(files: &Files<'_>) -> Asks {
    let folders = match files.folders() {
        Ok(folders) => folders,
        Err(error) => {
            let why = one_line(&format!("{error:#}"));
            return Asks {
                templates: Known::NotRead(why.clone()),
                contributing: Known::NotRead(why),
            };
        }
    };
    let own_templates = files.templates(&folders);
    let own_guide = files.contributing(&folders);
    let has_templates = !matches!(&own_templates, Ok(templates) if templates.is_empty());
    if has_templates && own_guide.is_some() {
        return Asks {
            templates: own_templates.into(),
            contributing: Known::Read(own_guide),
        };
    }
    let defaults = files.defaults_of_the_owner();
    let templates = match &defaults {
        _ if has_templates => own_templates.into(),
        Ok(Some((files, folders))) => files.templates(folders).into(),
        Ok(None) => own_templates.into(),
        Err(error) => Known::NotRead(one_line(&format!("{error:#}"))),
    };
    let contributing = match &defaults {
        _ if own_guide.is_some() => Known::Read(own_guide),
        Ok(Some((files, folders))) => Known::Read(files.contributing(folders)),
        Ok(None) => Known::Read(None),
        Err(error) => Known::NotRead(one_line(&format!("{error:#}"))),
    };
    Asks {
        templates,
        contributing,
    }
}
