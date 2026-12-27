use std::cell::RefCell;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::ending::EndedBy;
use crate::reviewed_before::FixRound;
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop, ToolError};
use tracker::Cause;

pub const GATHERED_DIR: &str = ".wf-gathered";
pub const IGNORES_ITSELF_AND_ALL_IT_HOLDS: &str = "*\n";
pub const GATHER_NAME_RULE: &str = "a gathered input's name is one file name of ASCII letters, digits, '.', '-' and '_' that does not start with '.'";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gathered {
    name: String,
    bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    picture_beside: Option<String>,
}

impl Gathered {
    pub(crate) fn text(name: &str, content: &str) -> Gathered {
        Gathered {
            name: name.to_owned(),
            bytes: content.len(),
            picture_beside: None,
        }
    }

    pub(crate) fn picture(name: &str, bytes: usize, words: &str) -> Gathered {
        Gathered {
            name: name.to_owned(),
            bytes,
            picture_beside: Some(words.to_owned()),
        }
    }

    pub fn is_picture(&self) -> bool {
        self.picture_beside.is_some()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn relative_path(&self) -> PathBuf {
        Path::new(GATHERED_DIR).join(&self.name)
    }
}

#[derive(Serialize)]
pub(crate) struct GatherInput<'a> {
    pub(crate) name: &'a str,
}

pub(crate) const GATHER_STEP: &str = "gather";

type GatherLater = dyn Fn(&Cx<'_>, &Workspace) -> Result<String, String> + Send + Sync;

#[derive(Clone, Copy)]
enum Since {
    FirstSession,
    FixesAsked(usize),
}

#[derive(Clone)]
pub(crate) struct LaterInput {
    name: &'static str,
    since: Since,
    gather: Arc<GatherLater>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "gathered", rename_all = "snake_case")]
enum GatherRecord {
    Content {
        content: String,
    },
    Failed {
        why: String,
        #[serde(default)]
        cause: Cause,
    },
}

pub fn gathered_dir(work_tree: &Path) -> PathBuf {
    work_tree.join(GATHERED_DIR)
}

pub fn read_first_section(read_first: &[Gathered]) -> String {
    if read_first.is_empty() {
        return String::new();
    }
    let mut section = String::from(
        "\n\nRead these first: the harness gathered them for this unit before the session started.",
    );
    for gathered in read_first {
        section.push_str(&format!(
            "\n- `{}` ({} bytes)",
            gathered.relative_path().display(),
            gathered.bytes
        ));
        if let Some(words) = &gathered.picture_beside {
            section.push_str(&format!(
                ", a picture to open and look at, linked in the text at: {words}"
            ));
        }
    }
    section
}

fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

thread_local! {
    static GATHER_FAILURES: RefCell<Option<Vec<ToolError>>> = const { RefCell::new(None) };
}

pub(crate) struct ToolFailures(Option<Vec<ToolError>>);

impl ToolFailures {
    pub(crate) fn during_gather() -> Self {
        Self(GATHER_FAILURES.replace(Some(Vec::new())))
    }

    fn in_error(&self, why: &str) -> Option<ToolError> {
        GATHER_FAILURES
            .take()?
            .into_iter()
            .find(|error| why.contains(&error.to_string()))
    }
}

impl ToolFailures {
    pub(crate) fn cause_unless_it_passes(&self, why: &str) -> Result<Cause, Error> {
        match self.in_error(why) {
            Some(refusal) if refusal.says_nothing_about_the_work() => Err(refusal.into()),
            Some(_) => Ok(Cause::Network),
            None => Ok(EndedBy::GatherFailed.into()),
        }
    }
}

impl Drop for ToolFailures {
    fn drop(&mut self) {
        GATHER_FAILURES.replace(self.0.take());
    }
}

pub(crate) fn tool_failure(error: impl Fn() -> ToolError) -> ToolError {
    GATHER_FAILURES.with_borrow_mut(|failures| {
        if let Some(errors) = failures {
            let failure = error();
            match &failure {
                ToolError::RateLimited { .. } | ToolError::SignIn { .. } => {
                    errors.insert(0, failure)
                }
                failed if failed.unanswered().is_some() => errors.push(failure),
                ToolError::Failed { stderr, .. } if crate::outage::unreached(stderr) => {
                    errors.push(failure)
                }
                _ => {}
            }
        }
    });
    error()
}

impl Cx<'_> {
    pub fn gather_after_first_session(
        &mut self,
        name: &'static str,
        gather: impl Fn(&Cx<'_>, &Workspace) -> Result<String, String> + Send + Sync + 'static,
    ) {
        self.gather_later(LaterInput {
            name,
            since: Since::FirstSession,
            gather: Arc::new(gather),
        });
    }

    pub fn gather_after_fixes(
        &mut self,
        fixes: usize,
        name: &'static str,
        gather: impl Fn(&[FixRound], &Workspace) -> Result<String, String> + Send + Sync + 'static,
    ) {
        self.gather_later(LaterInput {
            name,
            since: Since::FixesAsked(fixes),
            gather: Arc::new(move |cx, tree| {
                let rounds = cx.fix_rounds().map_err(|error| error.to_string())?;
                gather(&rounds, tree)
            }),
        });
    }

    fn gather_later(&mut self, input: LaterInput) {
        match self
            .later_inputs
            .iter_mut()
            .find(|earlier| earlier.name == input.name)
        {
            Some(earlier) => *earlier = input,
            None => self.later_inputs.push(input),
        }
    }

    pub(crate) fn a_later_input_is_next(&self) -> Result<bool, Stop> {
        for input in &self.later_inputs {
            if self.is_next(input)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn is_next(&self, input: &LaterInput) -> Result<bool, Stop> {
        if let Some(recorded) = self.next_step_is(GATHER_STEP, &GatherInput { name: input.name })? {
            return Ok(recorded);
        }
        Ok(match input.since {
            Since::FirstSession => self.had_session()?,
            Since::FixesAsked(fixes) => self.fix_rounds()?.len() >= fixes,
        })
    }

    fn had_session(&self) -> Result<bool, Error> {
        Ok(self.store.sql()?.query_row(
            "SELECT EXISTS (SELECT 1 FROM effect
             WHERE unit = ?1 AND attempt = ?2 AND seq < ?3 AND kind = ?4)",
            rusqlite::params![
                self.unit().0,
                self.attempt(),
                self.next_seq,
                crate::session::SESSION_STEP
            ],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn add_later_input(
        &mut self,
        workspace: &Workspace,
        read_first: &mut Vec<Gathered>,
    ) -> Result<(), Stop> {
        for later in self.later_inputs.clone() {
            if !self.is_next(&later)? {
                continue;
            }
            let input =
                self.gather_with(workspace, later.name, |cx, tree| (later.gather)(cx, tree))?;
            if input.bytes() > 0 {
                read_first.push(input);
            }
        }
        Ok(())
    }

    pub fn gather<E: Display>(
        &mut self,
        workspace: &Workspace,
        name: &str,
        gather: impl FnOnce(&Workspace) -> Result<String, E>,
    ) -> Result<Gathered, Stop> {
        self.gather_with(workspace, name, |_, tree| gather(tree))
    }

    pub(crate) fn gather_with<E: Display>(
        &mut self,
        workspace: &Workspace,
        name: &str,
        gather: impl FnOnce(&Self, &Workspace) -> Result<String, E>,
    ) -> Result<Gathered, Stop> {
        if !is_plain_file_name(name) {
            return Err(Stop::GatherFailed {
                name: name.to_owned(),
                why: String::from(GATHER_NAME_RULE),
                cause: EndedBy::GatherFailed.into(),
            });
        }
        let record: GatherRecord = self.step(GATHER_STEP, &GatherInput { name }, |cx, _| {
            let failures = ToolFailures::during_gather();
            let gathered = gather(cx, workspace)
                .map_err(|why| why.to_string())
                .and_then(|content| {
                    if let Some((at, _)) = &cx.gh().approval_for {
                        crate::Issues::new(cx.gh(), &workspace.path, &at.repo)
                            .require_trusted_text(at.number)
                            .map_err(|error| error.to_string())?;
                    }
                    Ok(content)
                });
            let record = match gathered {
                Ok(content) => GatherRecord::Content { content },
                Err(why) => {
                    let cause = failures.cause_unless_it_passes(&why)?;
                    GatherRecord::Failed { why, cause }
                }
            };
            cx.log_gathered(name, &record);
            Ok(record)
        })?;
        match record {
            GatherRecord::Content { content } => {
                if !self.previewing {
                    write_gathered(&workspace.path, name, &content)?;
                }
                Ok(Gathered::text(name, &content))
            }
            GatherRecord::Failed { why, cause } => Err(Stop::GatherFailed {
                cause,
                name: name.to_owned(),
                why,
            }),
        }
    }

    fn log_gathered(&self, name: &str, record: &GatherRecord) {
        match record {
            GatherRecord::Content { content } => tracing::info!(
                name: "gather.ended",
                unit = self.unit.id.0,
                attempt = self.attempt,
                gathered = name,
                bytes = content.len(),
                "gather.ended"
            ),
            GatherRecord::Failed { why, .. } => tracing::warn!(
                name: "gather.failed",
                unit = self.unit.id.0,
                attempt = self.attempt,
                gathered = name,
                why,
                "gather.failed"
            ),
        }
    }
}

pub(crate) fn write_gathered(
    work_tree: &Path,
    name: &str,
    content: impl AsRef<[u8]>,
) -> Result<(), Error> {
    let dir = gathered_dir(work_tree);
    let io = |what, path: &Path| {
        let path = path.to_path_buf();
        move |source| Error::Io { what, path, source }
    };
    std::fs::create_dir_all(&dir).map_err(io("create", &dir))?;
    let ignore = dir.join(".gitignore");
    std::fs::write(&ignore, IGNORES_ITSELF_AND_ALL_IT_HOLDS).map_err(io("write", &ignore))?;
    let path = dir.join(name);
    std::fs::write(&path, content).map_err(io("write", &path))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Gathered, is_plain_file_name, read_first_section};

    #[test]
    fn a_gather_failure_recorded_before_causes_is_unclassified() {
        let record = serde_json::from_str::<super::GatherRecord>(
            r#"{"gathered":"failed","why":"Could not resolve host"}"#,
        );
        assert!(matches!(
            record,
            Ok(super::GatherRecord::Failed {
                cause: tracker::Cause::Unclassified,
                ..
            })
        ));
    }

    #[test]
    fn a_name_is_one_plain_file_name() {
        for good in ["inputs.md", "test_slugify.py", "a-b"] {
            assert!(is_plain_file_name(good), "{good}");
        }
        for bad in ["", ".gitignore", "../x", "a/b", "a b", ".."] {
            assert!(!is_plain_file_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_gathered_text_is_written_down_as_it_was_before_pictures() {
        let text = Gathered::text("inputs.md", "abc");
        assert_eq!(
            serde_json::to_string(&text).unwrap(),
            r#"{"name":"inputs.md","bytes":3}"#
        );
    }

    #[test]
    fn the_section_names_each_input_by_its_path_in_the_work_tree() {
        assert_eq!(read_first_section(&[]), "");
        let section = read_first_section(&[
            Gathered::text("inputs.md", "twelve bytes"),
            Gathered::picture("picture-1.png", 3, "Too wide: [picture]"),
        ]);
        assert_eq!(
            section,
            "\n\nRead these first: the harness gathered them for this unit before the session started.\n- `.wf-gathered/inputs.md` (12 bytes)\n- `.wf-gathered/picture-1.png` (3 bytes), a picture to open and look at, linked in the text at: Too wide: [picture]"
        );
    }
}
