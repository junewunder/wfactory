mod files;

use std::path::Path;

use anyhow::Context;
use cache::{Cache, Entry, Hit, Key, Writer};
use lane::{AnswerPart, ToolAnswer};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(crate) use self::files::Patterns;
use self::files::{Files, Seen};
use crate::mcp::{Checkout, SessionTool, ToolFn};
use crate::script_tools::{Declaration, DeclaredIn, StartedBy};

const ANSWER_FILE: &str = "answer.json";
pub(crate) const ANSWERED_FROM_THE_CACHE: &str =
    "wf answered from its cache: no file this answer depends on has changed since it was made.";

#[doc = "A tool's function whose answers wf keeps until a file they depend on changes, as `SessionTool::reads` makes it."]
#[derive(Debug, Clone)]
pub struct KeptAnswers {
    of: Box<ToolFn>,
    reads: Vec<String>,
    patterns: Result<Patterns, String>,
    made_by: MadeBy,
}

#[derive(Debug, Clone)]
enum MadeBy {
    ThisBuild,
    Script(Box<DeclaredScript>),
}

#[derive(Debug, Clone)]
pub(crate) struct DeclaredScript {
    pub(crate) started_by: StartedBy,
    pub(crate) declared_in: DeclaredIn,
    pub(crate) declared: Declaration,
}

#[derive(Debug, PartialEq, Eq)]
struct AsItStands {
    files: Files,
    script: Option<SeenScript>,
}

#[derive(Debug, PartialEq, Eq)]
struct SeenScript {
    started: Vec<Seen>,
    declaration: Seen,
}

impl DeclaredScript {
    fn as_it_stands(&self, top: &Path) -> anyhow::Result<SeenScript> {
        let files = self.started_by.files(top);
        let seen = SeenScript {
            started: files
                .iter()
                .map(|file| Seen::of(file))
                .collect::<anyhow::Result<_>>()?,
            declaration: Seen::of(self.declared_in.file())?,
        };
        let declared_in = self.declared_in.file().display();
        anyhow::ensure!(
            self.declared_in
                .still_declares(&self.declared, &self.started_by),
            "{declared_in} has changed since this server started, which still runs the tool as it was declared then"
        );
        Ok(seen)
    }
}

#[derive(Debug)]
pub(crate) struct Answered {
    pub(crate) answer: ToolAnswer,
    pub(crate) from_the_cache: bool,
}

#[derive(Serialize, Deserialize)]
enum KeptPart {
    Own(String),
    Outside { source: String, text: String },
}

impl SessionTool {
    #[doc = "Keeps the tool's answers until a file they depend on changes. The patterns name every file an answer depends on, from the top of the checkout, such as `crates/**/*.rs` or `Cargo.lock`, and a pattern that names a folder counts all below it:

```
# use wf::{SessionTool, ToolFn, json};
# let routes = SessionTool {
#     name: String::from(\"routes\"),
#     description: String::from(\"List the routes\"),
#     input_schema: json!({ \"type\": \"object\" }),
#     call: ToolFn::Anywhere(|_, _| Ok(String::new())),
# };
let routes = routes.reads([\"src/routes/**/*.rs\", \"Cargo.lock\"]);
```

A second call with the same input answers from the cache without calling the tool, and its last line says so, as long as the tool, the factory's build, and the names and contents of the matching files are the same. Uncommitted, untracked and ignored files count; the folder `.git` and wf's state folder do not. A refusal is not kept, and neither is an answer for which no file matches, nor one during which a matching file changed or anything was added to or removed from a folder where matching files are looked for.

What is behind a link to a folder counts only where a part of a pattern before its first `**` names the link: `links/*/x.md` and `links/a` look behind the link `links/a`, and `links/**/x.md` does not. Elsewhere such a link counts as where it points, and never as a file that matches. Without patterns nothing is kept.

It is not meant for a tool that reads the network, a database, the clock or anything else no pattern can name: wf cannot see those change, and would go on giving the old answer. A kept answer is given in every checkout of the repository, so let the tool name files from the top of the checkout. A tool called on a unit cannot keep its answers."]
    #[must_use]
    pub fn reads(self, patterns: impl IntoIterator<Item = impl Into<String>>) -> SessionTool {
        self.reading(
            patterns.into_iter().map(Into::into).collect(),
            MadeBy::ThisBuild,
        )
    }

    pub(crate) fn script_reads(self, script: DeclaredScript) -> SessionTool {
        self.reading(
            script.declared.reads.clone(),
            MadeBy::Script(Box::new(script)),
        )
    }

    fn reading(self, mut reads: Vec<String>, made_by: MadeBy) -> SessionTool {
        if reads.is_empty() {
            return self;
        }
        let (of, made_by) = match self.call {
            ToolFn::Kept(kept) => {
                reads.splice(0..0, kept.reads);
                (kept.of, kept.made_by)
            }
            call => (Box::new(call), made_by),
        };
        SessionTool {
            call: ToolFn::Kept(KeptAnswers {
                of,
                patterns: Patterns::new(&reads),
                reads,
                made_by,
            }),
            ..self
        }
    }
}

impl KeptAnswers {
    pub(crate) fn of(&self) -> &ToolFn {
        &self.of
    }

    pub(crate) fn refused(&self) -> Option<String> {
        if self.of.needs_a_unit() {
            return Some(String::from(
                "its answers depend on the unit, which no pattern of files names: make it a ToolFn::Anywhere, or leave out reads",
            ));
        }
        self.patterns.as_ref().err().cloned()
    }

    pub(crate) fn call(
        &self,
        tool: &SessionTool,
        checkout: &Checkout<'_>,
        arguments: &Value,
    ) -> Result<Answered, String> {
        let run = || {
            self.of.call_on(checkout, arguments).map(|answer| Answered {
                answer,
                from_the_cache: false,
            })
        };
        let (mut cache, key, before) = match self.asked(tool, checkout, arguments) {
            Ok(asked) => asked,
            Err(why) => {
                not_kept(&tool.name, &why);
                return run();
            }
        };
        match cache.entry(&key) {
            Ok(Entry::Hit(hit)) => match kept_in(&hit) {
                Ok(answer) => Ok(Answered {
                    answer,
                    from_the_cache: true,
                }),
                Err(why) => {
                    not_kept(&tool.name, &why);
                    run()
                }
            },
            Ok(Entry::Miss(writer)) => {
                let answered = run()?;
                if let Err(why) = self.keep(writer, &answered.answer, &before, checkout) {
                    not_kept(&tool.name, &why);
                }
                Ok(answered)
            }
            Err(error) => {
                not_kept(&tool.name, &error.into());
                run()
            }
        }
    }

    fn asked(
        &self,
        tool: &SessionTool,
        checkout: &Checkout<'_>,
        arguments: &Value,
    ) -> anyhow::Result<(Cache, Key, AsItStands)> {
        let before = self.as_it_stands(checkout)?;
        anyhow::ensure!(
            !before.files.is_empty(),
            "no file matches {}",
            self.reads.join(", ")
        );
        let (declared, code) = match (&self.made_by, &before.script) {
            (MadeBy::Script(script), Some(seen)) => {
                let started: Vec<&str> = seen
                    .started
                    .iter()
                    .map(|seen| seen.digest.as_str())
                    .collect();
                let declared = (&script.declared, script.started_by.command());
                (format!("{declared:?}"), started.join(" "))
            }
            _ => (String::new(), os::Build::running()?.hex().to_owned()),
        };
        let declaration = json!([tool.description, tool.input_schema, self.reads, declared]);
        let mut input = arguments.clone();
        input.sort_all_objects();
        let cache = Cache::open(checkout.state_dir)?;
        let key = cache
            .key(&format!("tool {}", tool.name))?
            .value("declaration", declaration.to_string())
            .value("code", code)
            .value("input", format!("{:x}", Sha256::digest(input.to_string())))
            .value("files", before.files.listed())
            .build()?;
        Ok((cache, key, before))
    }

    fn as_it_stands(&self, checkout: &Checkout<'_>) -> anyhow::Result<AsItStands> {
        let patterns = self
            .patterns
            .as_ref()
            .map_err(|why| anyhow::anyhow!("{why}"))?;
        Ok(AsItStands {
            files: patterns.files_in(checkout.root, checkout.state_dir)?,
            script: match &self.made_by {
                MadeBy::Script(script) => Some(script.as_it_stands(checkout.root)?),
                MadeBy::ThisBuild => None,
            },
        })
    }

    fn keep(
        &self,
        writer: Writer<'_>,
        answer: &ToolAnswer,
        before: &AsItStands,
        checkout: &Checkout<'_>,
    ) -> anyhow::Result<()> {
        let folder = writer.scratch_dir()?;
        let parts: Vec<KeptPart> = answer.parts().iter().map(KeptPart::from).collect();
        write(&folder.join(ANSWER_FILE), &serde_json::to_vec(&parts)?)?;
        anyhow::ensure!(
            self.as_it_stands(checkout)? == *before,
            "a file it depends on, or a folder such files are looked for in, changed while it was made"
        );
        Ok(writer.commit(&folder)?)
    }
}

impl From<&AnswerPart> for KeptPart {
    fn from(part: &AnswerPart) -> KeptPart {
        match part.clone() {
            AnswerPart::Own(words) => KeptPart::Own(words),
            AnswerPart::Outside { source, text } => KeptPart::Outside { source, text },
        }
    }
}

fn write(file: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    std::fs::write(file, bytes).with_context(|| format!("cannot write {}", file.display()))
}

fn kept_in(hit: &Hit<'_>) -> anyhow::Result<ToolAnswer> {
    let copy = tempfile::tempdir().context("cannot make a folder for the kept answer")?;
    hit.copy_to(copy.path())?;
    let bytes = std::fs::read(copy.path().join(ANSWER_FILE)).context("cannot read the answer")?;
    let parts: Vec<KeptPart> = serde_json::from_slice(&bytes)?;
    Ok(parts
        .into_iter()
        .fold(ToolAnswer::new(), |answer, part| match part {
            KeptPart::Own(words) => answer.own(words),
            KeptPart::Outside { source, text } => answer.outside(source, text),
        }))
}

fn not_kept(tool: &str, why: &anyhow::Error) {
    tracing::warn!(
        name: "mcp.answer_not_kept",
        tool,
        why = format!("{why:#}"),
        "mcp.answer_not_kept"
    );
}

#[cfg(test)]
mod tests;
