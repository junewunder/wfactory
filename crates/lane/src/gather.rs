use std::fmt::Display;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

pub const GATHERED_DIR: &str = ".wf-gathered";
pub const IGNORES_ITSELF_AND_ALL_IT_HOLDS: &str = "*\n";
pub const GATHER_NAME_RULE: &str = "a gathered input's name is one file name of ASCII letters, digits, '.', '-' and '_' that does not start with '.'";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gathered {
    name: String,
    bytes: usize,
}

impl Gathered {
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
struct GatherInput<'a> {
    name: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "gathered", rename_all = "snake_case")]
enum GatherRecord {
    Content { content: String },
    Failed { why: String },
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

impl Cx<'_> {
    pub fn gather<E: Display>(
        &mut self,
        workspace: &Workspace,
        name: &str,
        gather: impl FnOnce(&Workspace) -> Result<String, E>,
    ) -> Result<Gathered, Stop> {
        if !is_plain_file_name(name) {
            return Err(Stop::GatherFailed {
                name: name.to_owned(),
                why: String::from(GATHER_NAME_RULE),
            });
        }
        let record: GatherRecord = self.step("gather", &GatherInput { name }, |cx, _| {
            let refusals = crate::github::Refusals::during_gather();
            let record = match gather(workspace) {
                Ok(content) => GatherRecord::Content { content },
                Err(why) => {
                    let why = why.to_string();
                    if let Some(refusal) = refusals.in_error(&why) {
                        return Err(Error::from(refusal).into());
                    }
                    GatherRecord::Failed { why }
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
                Ok(Gathered {
                    name: name.to_owned(),
                    bytes: content.len(),
                })
            }
            GatherRecord::Failed { why } => Err(Stop::GatherFailed {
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
            GatherRecord::Failed { why } => tracing::warn!(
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

pub(crate) fn write_gathered(work_tree: &Path, name: &str, content: &str) -> Result<(), Error> {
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
    fn a_name_is_one_plain_file_name() {
        for good in ["inputs.md", "test_slugify.py", "a-b"] {
            assert!(is_plain_file_name(good), "{good}");
        }
        for bad in ["", ".gitignore", "../x", "a/b", "a b", ".."] {
            assert!(!is_plain_file_name(bad), "{bad}");
        }
    }

    #[test]
    fn the_section_names_each_input_by_its_path_in_the_work_tree() {
        assert_eq!(read_first_section(&[]), "");
        let section = read_first_section(&[
            Gathered {
                name: String::from("inputs.md"),
                bytes: 12,
            },
            Gathered {
                name: String::from("rules.md"),
                bytes: 3,
            },
        ]);
        assert_eq!(
            section,
            "\n\nRead these first: the harness gathered them for this unit before the session started.\n- `.wf-gathered/inputs.md` (12 bytes)\n- `.wf-gathered/rules.md` (3 bytes)"
        );
    }
}
