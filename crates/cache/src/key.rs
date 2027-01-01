use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use kept_results::Unread;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::Error;
use crate::files::{Entries, Lock, same_as_stored};
use crate::row::{Input, InputKind, Recorded};

pub const CACHE_KEY_ENCODING: &str = "wf cache key 1";
pub const COPIED_KEY_FILE: &str = ".wf-cache-entry";
pub(crate) const PAGE_INPUT: &str = "wf page";
const SHOWN_VALUE_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    hex: String,
    recorded: Recorded,
    files: Vec<(usize, PathBuf)>,
    copies: Vec<(usize, PathBuf)>,
}

impl Key {
    pub fn hex(&self) -> &str {
        &self.hex
    }

    pub fn name(&self) -> &str {
        &self.recorded.name
    }

    pub fn inputs(&self) -> &[Input] {
        &self.recorded.inputs
    }

    pub fn trust(&self) -> crate::row::Trust {
        self.recorded.trust()
    }

    pub(crate) fn page(&self, number: u32) -> Result<Key, Error> {
        let number = number.to_string();
        let mut inputs = self.recorded.inputs.clone();
        inputs.push(Input {
            kind: InputKind::Value,
            name: PAGE_INPUT.to_owned(),
            digest: sha256_hex(number.as_bytes()),
            shown: Some(number),
        });
        finished(
            self.recorded.name.clone(),
            inputs,
            self.files.clone(),
            self.copies.clone(),
        )
    }

    pub(crate) fn recorded(&self) -> &Recorded {
        &self.recorded
    }

    pub(crate) fn changed_file(
        &self,
        entries: &Entries,
        conn: &rusqlite::Connection,
    ) -> Result<Option<PathBuf>, Error> {
        let digest_at = |at: usize| self.recorded.inputs.get(at).map(|input| &input.digest);
        for (at, path) in &self.files {
            if digest_at(*at) != Some(&content_of(path)?) {
                return Ok(Some(path.clone()));
            }
        }
        for (at, path) in &self.copies {
            let (_, hex) = copied_entry(entries, conn, path)?;
            if digest_at(*at) != Some(&hex) {
                return Ok(Some(path.clone()));
            }
        }
        Ok(None)
    }
}

enum Declared {
    File {
        path: PathBuf,
        digest: Option<String>,
    },
    Value {
        name: String,
        bytes: Vec<u8>,
    },
    Entry {
        name: String,
        hex: String,
    },
    Copy(PathBuf),
    Sees(PathBuf),
}

pub struct KeyBuilder<'c> {
    entries: &'c Entries,
    conn: &'c rusqlite::Connection,
    name: String,
    declared: Vec<Declared>,
}

#[derive(Serialize)]
struct Hashed<'a> {
    name: &'a str,
    inputs: Vec<HashedInput<'a>>,
}

#[derive(Serialize)]
struct HashedInput<'a> {
    kind: InputKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    digest: &'a str,
}

impl<'c> KeyBuilder<'c> {
    pub(crate) fn new(
        entries: &'c Entries,
        conn: &'c rusqlite::Connection,
        name: &str,
    ) -> KeyBuilder<'c> {
        KeyBuilder {
            entries,
            conn,
            name: name.to_owned(),
            declared: Vec::new(),
        }
    }

    pub fn file(mut self, path: impl AsRef<Path>) -> KeyBuilder<'c> {
        self.declared.push(Declared::File {
            path: path.as_ref().to_path_buf(),
            digest: None,
        });
        self
    }

    pub(crate) fn file_as_it_was(mut self, path: PathBuf, digest: String) -> KeyBuilder<'c> {
        let digest = Some(digest);
        self.declared.push(Declared::File { path, digest });
        self
    }

    pub fn value(mut self, name: &str, value: impl AsRef<[u8]>) -> KeyBuilder<'c> {
        self.declared.push(Declared::Value {
            name: name.to_owned(),
            bytes: value.as_ref().to_vec(),
        });
        self
    }

    pub fn depends_on(mut self, key: &Key) -> KeyBuilder<'c> {
        self.declared.push(Declared::Entry {
            name: key.name().to_owned(),
            hex: key.hex.clone(),
        });
        self
    }

    pub fn depends_on_copy(mut self, path: impl AsRef<Path>) -> KeyBuilder<'c> {
        self.declared
            .push(Declared::Copy(path.as_ref().to_path_buf()));
        self
    }

    pub fn sees(mut self, path: impl AsRef<Path>) -> KeyBuilder<'c> {
        self.declared
            .push(Declared::Sees(path.as_ref().to_path_buf()));
        self
    }

    pub fn build(self) -> Result<Key, Error> {
        if self.name.is_empty() {
            return Err(Error::UnnamedKey);
        }
        let mut inputs = Vec::new();
        let mut files = Vec::new();
        let mut copies = Vec::new();
        for declared in self.declared {
            let input = match declared {
                Declared::File { path, digest } => {
                    let digest = digest.map_or_else(|| content_of(&path), Ok)?;
                    files.push((inputs.len(), path.clone()));
                    Input {
                        kind: InputKind::Content,
                        name: path.display().to_string(),
                        digest,
                        shown: None,
                    }
                }
                Declared::Value { name, bytes } => Input {
                    kind: InputKind::Value,
                    name,
                    digest: sha256_hex(&bytes),
                    shown: std::str::from_utf8(&bytes)
                        .ok()
                        .map(|text| text.chars().take(SHOWN_VALUE_CHARS).collect()),
                },
                Declared::Entry { name, hex } => Input {
                    kind: InputKind::Entry,
                    name,
                    digest: hex,
                    shown: None,
                },
                Declared::Copy(path) => {
                    let (name, hex) = copied_entry(self.entries, self.conn, &path)?;
                    copies.push((inputs.len(), path.clone()));
                    Input {
                        kind: InputKind::Entry,
                        name,
                        digest: hex,
                        shown: Some(path.display().to_string()),
                    }
                }
                Declared::Sees(path) => {
                    let name = path.display().to_string();
                    Input {
                        kind: InputKind::Path,
                        digest: sha256_hex(path.as_os_str().as_bytes()),
                        name,
                        shown: None,
                    }
                }
            };
            inputs.push(input);
        }
        finished(self.name, inputs, files, copies)
    }
}

fn finished(
    name: String,
    inputs: Vec<Input>,
    files: Vec<(usize, PathBuf)>,
    copies: Vec<(usize, PathBuf)>,
) -> Result<Key, Error> {
    let hashed = Hashed {
        name: &name,
        inputs: inputs
            .iter()
            .map(|input| HashedInput {
                kind: input.kind,
                name: match input.kind {
                    InputKind::Value => Some(input.name.as_str()),
                    _ => None,
                },
                digest: &input.digest,
            })
            .collect(),
    };
    let mut hasher = Sha256::new();
    hasher.update(CACHE_KEY_ENCODING.as_bytes());
    hasher.update(b"\n");
    hasher.update(serde_json::to_vec(&hashed)?);
    Ok(Key {
        hex: hex_of(&hasher.finalize()),
        recorded: Recorded {
            name,
            fenced: false,
            inputs,
        },
        files,
        copies,
    })
}

fn copied_entry(
    entries: &Entries,
    conn: &rusqlite::Connection,
    path: &Path,
) -> Result<(String, String), Error> {
    let marker = path.join(COPIED_KEY_FILE);
    let hex = std::fs::read_to_string(&marker)
        .map_err(|_| Error::NotACopy {
            path: path.to_path_buf(),
        })?
        .trim()
        .to_owned();
    if !is_key(&hex) {
        return Err(Error::NotAKey { text: hex });
    }
    let _reading = entries.lock(&hex, Lock::Shared)?;
    let row = crate::row::entry_of(conn, &hex)?;
    let published = row
        .as_ref()
        .is_some_and(|row| row.state == machines::entry::State::Published);
    if !published {
        return Err(Error::CopyOfNoEntry {
            path: path.to_path_buf(),
            key: hex,
        });
    }
    let manifest = entries.manifest(&hex)?;
    let stored = entries.entry(&hex).join(crate::files::FILES_DIR);
    for kept in &manifest.kept {
        if !same_as_stored(&stored.join(&kept.path), kept, &path.join(&kept.path)) {
            return Err(Error::CopyChanged {
                path: path.to_path_buf(),
                file: kept.path.clone(),
            });
        }
    }
    let name = row
        .and_then(|row| row.recorded)
        .map_or_else(|| hex.clone(), |recorded| recorded.name);
    Ok((name, hex))
}

pub(crate) fn is_key(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex_of(&Sha256::digest(bytes))
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn content_of(path: &Path) -> Result<String, Error> {
    kept_results::content_of(path).map_err(|unread| match unread {
        Unread::Io { what, path, source } => Error::Io { what, path, source },
        Unread::NotAFileOrFolder { path } => Error::NotAFileOrFolder { path },
    })
}
