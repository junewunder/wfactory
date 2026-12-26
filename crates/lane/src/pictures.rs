use std::collections::BTreeMap;
use std::fmt::Display;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use store::Store;
use tracker::Cause;

use crate::ending::EndedBy;
use crate::gather::{Gathered, ToolFailures, write_gathered};
use crate::git::{Tool, ran_bytes};
use crate::issues::IssueRef;
use crate::picture_links::{
    KEPT_SCHEME, Linked, addresses_in_html, is_served_by_github, pictures_linked_in, upload_id,
};
use crate::workspace::Workspace;
use crate::{Cx, Error, Gh, Stop};

pub const PICTURES_DIR: &str = "pictures";
pub const PICTURES_STEP: &str = "gather_pictures";
pub const PICTURES_LEFT_OUT: &str = "pictures-left-out.txt";
pub const PICTURES_AT_MOST: usize = 10;
pub const PICTURE_BYTES_AT_MOST: usize = 10 * 1024 * 1024;
const PICTURES: &str = "pictures";
const DOWNLOAD_TRIES: u32 = 2;
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(30);
const ENDS_ITSELF_WITHIN: Duration = Duration::from_secs(5);
const UNNEEDED_FOR: SignedDuration = SignedDuration::from_hours(24);
const WITH_ITS_RENDERED_TEXT: &str = "Accept: application/vnd.github.full+json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Download {
    pub program: PathBuf,
    pub limit: Duration,
}

impl Default for Download {
    fn default() -> Download {
        Download {
            program: PathBuf::from("curl"),
            limit: DOWNLOAD_LIMIT,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum NotKept {
    #[error("its first bytes are not those of a PNG, JPEG, GIF or WebP picture")]
    NotAPicture,
    #[error("it holds more than {PICTURE_BYTES_AT_MOST} bytes, the most a picture may")]
    TooLarge,
    #[error(transparent)]
    Io(#[from] Error),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    Kept(String),
    Uploaded(String),
}

impl Source {
    fn named(&self) -> &str {
        match self {
            Source::Kept(name) | Source::Uploaded(name) => name,
        }
    }
}

struct Wanted {
    source: Source,
    linked: Linked,
}

#[derive(Serialize)]
struct PicturesInput<'a> {
    pictures: Vec<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Picture {
    name: String,
    kept: String,
    bytes: usize,
    words: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct LeftOut {
    words: String,
    why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "gathered", rename_all = "snake_case")]
enum PicturesRecord {
    Pictures {
        pictures: Vec<Picture>,
        left_out: Vec<LeftOut>,
    },
    Failed {
        why: String,
        cause: Cause,
    },
}

#[derive(Deserialize)]
struct Rendered {
    node_id: String,
    #[serde(default)]
    body_html: Option<String>,
    #[serde(default)]
    comments: u64,
}

pub(crate) fn extension_of(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some("png"),
        [0xff, 0xd8, 0xff, ..] => Some("jpg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("webp"),
        _ => None,
    }
}

pub(crate) fn digest_of(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn is_kept_name(name: &str) -> bool {
    name.split_once('.').is_some_and(|(digest, extension)| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
            && ["png", "jpg", "gif", "webp"].contains(&extension)
    })
}

fn io(what: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> Error {
    let path = path.to_path_buf();
    move |source| Error::Io { what, path, source }
}

pub(crate) fn keep_in(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), Error> {
    std::fs::create_dir_all(dir).map_err(io("create", dir))?;
    let path = dir.join(name);
    let partial = dir.join(format!("{name}.{}.partial", std::process::id()));
    std::fs::write(&partial, bytes).map_err(io("write", &partial))?;
    std::fs::rename(&partial, &path).map_err(io("move into place", &path))
}

pub fn keep_picture(state_dir: &Path, bytes: &[u8]) -> Result<String, NotKept> {
    if bytes.len() > PICTURE_BYTES_AT_MOST {
        return Err(NotKept::TooLarge);
    }
    let extension = extension_of(bytes).ok_or(NotKept::NotAPicture)?;
    let name = format!("{}.{extension}", digest_of(bytes));
    keep_in(&state_dir.join(PICTURES_DIR), &name, bytes)?;
    Ok(name)
}

pub fn picture_link(kept: &str, words: &str) -> String {
    let words: String = words
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '.' | ',') {
                c
            } else {
                ' '
            }
        })
        .collect();
    format!("![{}]({KEPT_SCHEME}{kept})", words.trim())
}

fn read_kept(state_dir: &Path, name: &str) -> Result<Vec<u8>, String> {
    let path = state_dir.join(PICTURES_DIR).join(name);
    let bytes = std::fs::read(&path).map_err(|error| {
        format!(
            "wf kept it as {} and cannot read it: {error}",
            path.display()
        )
    })?;
    if name.split('.').next() == Some(&digest_of(&bytes)) {
        Ok(bytes)
    } else {
        Err(format!(
            "{} no longer holds the bytes wf kept there",
            path.display()
        ))
    }
}

pub(crate) fn remove_unneeded(
    store: &Store,
    state_dir: &Path,
    now: Timestamp,
) -> Result<(), Error> {
    let dir = state_dir.join(PICTURES_DIR);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io("read", &dir)(error)),
    };
    let mut old = Vec::new();
    for entry in entries {
        let path = entry.map_err(io("read", &dir))?.path();
        let written = match path.metadata().and_then(|file| file.modified()) {
            Ok(written) => written,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(io("read", &path)(error)),
        };
        let age = Timestamp::try_from(written).map(|written| now.duration_since(written));
        if age.is_ok_and(|age| age > UNNEEDED_FOR) {
            old.push(path);
        }
    }
    if old.is_empty() {
        return Ok(());
    }
    let mut asked = store.sql()?.prepare(
        "SELECT EXISTS (SELECT 1 FROM unit WHERE instr(body, ?1) > 0)
             OR EXISTS (SELECT 1 FROM effect JOIN unit ON unit.id = effect.unit
                        WHERE effect.kind = ?2 AND unit.state NOT IN ('done', 'dropped')
                          AND instr(effect.result, ?1) > 0)",
    )?;
    for path in old {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if asked.query_row(rusqlite::params![name, PICTURES_STEP], |row| row.get(0))? {
            continue;
        }
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                return Err(io("remove", &path)(error));
            }
            _ => tracing::info!(
                name: "tidy.removed_picture",
                path = %path.display(),
                "tidy.removed_picture"
            ),
        }
    }
    Ok(())
}

fn wanted_from(unit_body: &str, texts: &[&str]) -> Vec<Wanted> {
    let kept = pictures_linked_in(unit_body)
        .into_iter()
        .filter_map(|linked| {
            let name = linked.address.strip_prefix(KEPT_SCHEME)?;
            let source = Source::Kept(name.to_owned());
            is_kept_name(name).then_some(Wanted { source, linked })
        });
    let uploaded = texts
        .iter()
        .flat_map(|text| pictures_linked_in(text))
        .filter_map(|linked| {
            let source = Source::Uploaded(upload_id(&linked.address)?);
            Some(Wanted { source, linked })
        });
    let mut wanted: Vec<Wanted> = Vec::new();
    for one in kept.chain(uploaded) {
        if wanted.iter().all(|earlier| earlier.source != one.source) {
            wanted.push(one);
        }
    }
    wanted
}

impl Download {
    fn fetch(&self, dir: &Path, address: &str) -> Result<Vec<u8>, String> {
        let mut tries = 1;
        loop {
            let fetched = self.fetch_once(dir, address);
            if fetched.is_ok() || tries == DOWNLOAD_TRIES {
                return fetched;
            }
            tries += 1;
        }
    }

    fn fetch_once(&self, dir: &Path, address: &str) -> Result<Vec<u8>, String> {
        if !is_served_by_github(address) {
            return Err(String::from(
                "its address is not on a host GitHub serves pictures from",
            ));
        }
        let most_seconds = self.limit.as_secs().max(1).to_string();
        let most_bytes = PICTURE_BYTES_AT_MOST.to_string();
        let args = [
            "-q",
            "--silent",
            "--show-error",
            "--fail",
            "--globoff",
            "--proto",
            "=https",
            "--max-redirs",
            "0",
            "--max-time",
            &most_seconds,
            "--max-filesize",
            &most_bytes,
            "--config",
            "-",
        ];
        let asked = format!("url = \"{address}\"\n");
        let limit = self.limit.saturating_add(ENDS_ITSELF_WITHIN);
        let ran = ran_bytes(
            Tool::given_no_words(&self.program),
            dir,
            &args,
            limit,
            &[],
            Some(asked.as_bytes()),
        )
        .map_err(|error| error.to_string())?;
        if ran.code == Some(0) {
            return Ok(ran.stdout);
        }
        let said = String::from_utf8_lossy(&ran.stderr)
            .replace(address, "its address")
            .trim()
            .to_owned();
        Err(format!("downloading it failed: {said}"))
    }
}

impl Gh {
    pub fn rendered_issue(&self, dir: &Path, at: &IssueRef) -> Result<String, Error> {
        let path = format!("repos/{}/issues/{}", at.repo, at.number);
        let answer = self.run(dir, &["api", "-H", WITH_ITS_RENDERED_TEXT, &path])?;
        let issue: Rendered = self.read_rendered(&path, &answer)?;
        let mut comments = Vec::new();
        if issue.comments > 0 {
            let path = format!("{path}/comments?per_page=100");
            let args = ["api", "-H", WITH_ITS_RENDERED_TEXT, "--paginate", &path];
            let answer = self.run(dir, &args)?;
            for page in serde_json::Deserializer::from_str(&answer).into_iter::<Vec<Rendered>>() {
                comments.extend(page.map_err(|error| self.unread(&path, &answer, &error))?);
            }
        }
        let ids: Vec<&str> = std::iter::once(&issue)
            .chain(&comments)
            .map(|text| text.node_id.as_str())
            .collect();
        let asking = self.asking_about("issue", [at.number]);
        let trusted = asking.trusted(dir, &ids)?;
        let body = trusted.text(&issue.node_id).then_some(&issue);
        let heard = comments
            .iter()
            .filter(|comment| trusted.comment(&comment.node_id));
        Ok(body
            .into_iter()
            .chain(heard)
            .filter_map(|text| text.body_html.as_deref())
            .collect::<Vec<_>>()
            .join("\n"))
    }

    fn read_rendered(&self, path: &str, answer: &str) -> Result<Rendered, Error> {
        serde_json::from_str(answer).map_err(|error| self.unread(path, answer, &error))
    }

    fn unread(&self, path: &str, answer: &str, error: &serde_json::Error) -> Error {
        Error::GhAnswer {
            asked: format!("api {path}"),
            answer: self.answer_in_an_error(answer),
            why: error.to_string(),
        }
    }
}

impl Cx<'_> {
    pub fn gather_pictures<E: Display>(
        &mut self,
        workspace: &Workspace,
        texts: &[&str],
        rendered: impl FnOnce(&Workspace) -> Result<String, E>,
    ) -> Result<Vec<Gathered>, Stop> {
        let wanted = wanted_from(&self.unit.body, texts);
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let input = PicturesInput {
            pictures: wanted.iter().map(|one| one.source.named()).collect(),
        };
        let record: PicturesRecord = self.step(PICTURES_STEP, &input, |cx, _| {
            let failures = ToolFailures::during_gather();
            let any_uploaded = wanted
                .iter()
                .any(|one| matches!(one.source, Source::Uploaded(_)));
            let html = if any_uploaded {
                rendered(workspace).map_err(|why| why.to_string())
            } else {
                Ok(String::new())
            };
            let record = match html {
                Ok(html) => cx.take_pictures(workspace, &wanted, &html)?,
                Err(why) => PicturesRecord::Failed {
                    cause: failures.cause_unless_it_passes(&why)?,
                    why,
                },
            };
            cx.log_pictures(&record);
            Ok(record)
        })?;
        let failed = |why, cause| Stop::GatherFailed {
            name: String::from(PICTURES),
            why,
            cause,
        };
        let (pictures, left_out) = match record {
            PicturesRecord::Pictures { pictures, left_out } => (pictures, left_out),
            PicturesRecord::Failed { why, cause } => return Err(failed(why, cause)),
        };
        let mut gathered = Vec::new();
        for picture in pictures {
            if !self.previewing {
                let bytes = read_kept(self.state_dir, &picture.kept)
                    .map_err(|why| failed(why, EndedBy::GatherFailed.into()))?;
                write_gathered(&workspace.path, &picture.name, bytes)?;
            }
            gathered.push(Gathered::picture(
                &picture.name,
                picture.bytes,
                &picture.words,
            ));
        }
        if !left_out.is_empty() {
            let told: String = left_out
                .iter()
                .map(|one| format!("{}\n  not here: {}\n", one.words, one.why))
                .collect();
            if !self.previewing {
                write_gathered(&workspace.path, PICTURES_LEFT_OUT, &told)?;
            }
            gathered.push(Gathered::text(PICTURES_LEFT_OUT, &told));
        }
        Ok(gathered)
    }

    fn take_pictures(
        &self,
        workspace: &Workspace,
        wanted: &[Wanted],
        html: &str,
    ) -> Result<PicturesRecord, Error> {
        let addresses: BTreeMap<String, String> = addresses_in_html(html)
            .into_iter()
            .filter(|address| is_served_by_github(address))
            .filter_map(|address| Some((upload_id(&address)?, address)))
            .collect();
        let mut pictures = Vec::new();
        let mut left_out = Vec::new();
        for (nth, Wanted { source, linked }) in wanted.iter().enumerate() {
            let taken = if nth >= PICTURES_AT_MOST {
                Err(format!("wf gathers the first {PICTURES_AT_MOST} pictures"))
            } else {
                match source {
                    Source::Kept(name) => read_kept(self.state_dir, name),
                    Source::Uploaded(id) => match addresses.get(id) {
                        Some(address) => self.settings.download.fetch(&workspace.path, address),
                        None => Err(String::from(
                            "GitHub's rendered text gives no address for it that works without a sign-in",
                        )),
                    },
                }
            };
            let kept = match taken {
                Ok(bytes) => match keep_picture(self.state_dir, &bytes) {
                    Ok(kept) => Ok((kept, bytes.len())),
                    Err(NotKept::Io(error)) => return Err(error),
                    Err(refused) => Err(refused.to_string()),
                },
                Err(why) => Err(why),
            };
            let words = linked.words.clone();
            match kept {
                Ok((kept, bytes)) => {
                    let extension = kept.split_once('.').map_or("", |(_, extension)| extension);
                    let number = nth + 1;
                    let name = match linked.slug.as_str() {
                        "" => format!("picture-{number}.{extension}"),
                        slug => format!("picture-{number}-{slug}.{extension}"),
                    };
                    pictures.push(Picture {
                        name,
                        kept,
                        bytes,
                        words,
                    });
                }
                Err(why) => left_out.push(LeftOut { words, why }),
            }
        }
        Ok(PicturesRecord::Pictures { pictures, left_out })
    }

    fn log_pictures(&self, record: &PicturesRecord) {
        let (unit, attempt) = (self.unit.id.0, self.attempt);
        match record {
            PicturesRecord::Pictures { pictures, left_out } => {
                for picture in pictures {
                    tracing::info!(
                        name: "gather.ended",
                        unit,
                        attempt,
                        gathered = picture.name,
                        bytes = picture.bytes,
                        kept = picture.kept,
                        "gather.ended"
                    );
                }
                for LeftOut { words, why } in left_out {
                    tracing::warn!(
                        name: "gather.picture_left_out",
                        unit,
                        attempt,
                        words,
                        why,
                        "gather.picture_left_out"
                    );
                }
            }
            PicturesRecord::Failed { why, .. } => tracing::warn!(
                name: "gather.failed",
                unit,
                attempt,
                gathered = PICTURES,
                why,
                "gather.failed"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{NotKept, PICTURE_BYTES_AT_MOST, extension_of, is_kept_name, keep_picture};
    use super::{picture_link, wanted_from};

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    #[test]
    fn a_picture_is_told_by_its_first_bytes() {
        for (bytes, extension) in [
            (PNG, Some("png")),
            (b"\xff\xd8\xff\xe0rest", Some("jpg")),
            (b"GIF89arest", Some("gif")),
            (b"RIFF\x01\x02\x03\x04WEBPrest", Some("webp")),
            (b"RIFF\x01\x02\x03\x04WAVErest", None),
            (b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>", None),
            (b"\x89PNG", None),
            (b"", None),
        ] {
            assert_eq!(extension_of(bytes), extension, "{bytes:?}");
        }
    }

    #[test]
    fn a_kept_picture_is_named_by_its_digest_and_one_over_the_limit_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let kept = keep_picture(dir.path(), PNG).unwrap();
        assert!(is_kept_name(&kept), "{kept}");
        let mut large = PNG.to_vec();
        large.resize(PICTURE_BYTES_AT_MOST + 1, 0);
        assert!(matches!(
            keep_picture(dir.path(), &large),
            Err(NotKept::TooLarge)
        ));
        for name in ["../../secret.png", "a.png", &kept.to_uppercase()] {
            assert!(!is_kept_name(name), "{name}");
        }
    }

    #[test]
    fn a_kept_picture_counts_only_where_the_units_own_body_links_it() {
        let kept = format!("{}.png", "a".repeat(64));
        let link = picture_link(&kept, "menu](x) [open");
        assert!(wanted_from("", &[&link]).is_empty());
        let wanted = wanted_from(&link, &[&link]);
        assert_eq!(wanted.len(), 1);
        assert_eq!(wanted[0].linked.words, "[menu x open]");
    }
}
