use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use store::Store;

use crate::check_by_eye::{CheckByEye, FilesListed, in_one_line};
use crate::files_here::git_tree_of;
use crate::git::Git;
use crate::needed_checks::ChangeHere;
use crate::owner::OwnerScope;
use crate::pictures::{PICTURE_BYTES_AT_MOST, digest_of, extension_of, keep_in};
use crate::{DEFAULT_GIT_LIMIT, Error, Repo};

pub const ATTACH_PICTURE_COMMAND: &str = "attach-picture";
pub const ATTACHED_PICTURES_DIR: &str = "attached-pictures";
pub const ATTACHED_PICTURES_KEPT_FOR: SignedDuration = SignedDuration::from_hours(30 * 24);
const RECORD: &str = "json";
const ITS_RECORD_IS_WRITTEN_WITHIN: SignedDuration = SignedDuration::from_hours(1);
const BRANDS_AT: std::ops::Range<usize> = 8..12;
const DOCTYPE_WITHIN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakenWhen {
    Before,
    After,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PictureToAttach {
    pub check: String,
    pub taken: TakenWhen,
    pub file: PathBuf,
    pub shows: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AttachedPicture {
    pub taken: TakenWhen,
    pub shows: String,
    pub file: PathBuf,
    pub tree: String,
    pub attached_at: Timestamp,
    pub older_than_the_files: bool,
}

impl AttachedPicture {
    pub fn is_a_recording(&self) -> bool {
        self.media_type().starts_with("video/")
    }

    pub fn media_type(&self) -> &'static str {
        match self
            .file
            .extension()
            .and_then(|extension| extension.to_str())
        {
            Some("jpg") => "image/jpeg",
            Some("gif") => "image/gif",
            Some("webp") => "image/webp",
            Some("mp4") => "video/mp4",
            Some("mov") => "video/quicktime",
            Some("webm") => "video/webm",
            _ => "image/png",
        }
    }

    pub fn in_words(&self) -> String {
        let taken = match self.taken {
            TakenWhen::Before => "before the change",
            TakenWhen::After => "after the change",
        };
        let older = if self.older_than_the_files {
            ", but older than the files, since one under the check's paths changed after it was attached"
        } else {
            ""
        };
        format!("{taken}{older}: {:?} {}", self.shows, self.file.display())
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    check: String,
    taken: TakenWhen,
    shows: String,
    kept: String,
    branch: Option<String>,
    checkout: PathBuf,
    since: String,
    files: String,
    files_under: String,
    at: Timestamp,
}

impl Record {
    fn file_name(&self) -> Result<String, Error> {
        let place = match &self.branch {
            Some(branch) => (Some(branch), None),
            None => (None, Some((&self.checkout, &self.since))),
        };
        let names = serde_json::to_vec(&(&self.check, self.taken, &self.kept, place))?;
        Ok(format!("{}.{RECORD}", digest_of(&names)))
    }

    fn shown(self, dir: &Path, files_under_now: &str) -> AttachedPicture {
        AttachedPicture {
            taken: self.taken,
            shows: self.shows,
            file: dir.join(self.kept),
            tree: git_tree_of(&self.files).to_owned(),
            attached_at: self.at,
            older_than_the_files: self.taken == TakenWhen::After
                && self.files_under != files_under_now,
        }
    }
}

fn recording_extension_of(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        let start = &bytes[..bytes.len().min(DOCTYPE_WITHIN)];
        return start
            .windows(4)
            .any(|word| word == b"webm")
            .then_some("webm");
    }
    if bytes.get(4..8)? != b"ftyp" {
        return None;
    }
    match bytes.get(BRANDS_AT)? {
        b"qt  " => Some("mov"),
        b"mp41" | b"mp42" | b"avc1" | b"M4V " | b"MSNV" | b"dash" => Some("mp4"),
        [b'i', b's', b'o', b'm' | b'2'..=b'9'] => Some("mp4"),
        _ => None,
    }
}

fn io(what: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> Error {
    let path = path.to_path_buf();
    move |source| Error::Io { what, path, source }
}

fn read_picture(file: &Path) -> Result<(Vec<u8>, &'static str), Error> {
    let refused = |why| Error::NotAPictureToAttach {
        file: file.to_path_buf(),
        why,
    };
    if !file.metadata().map_err(io("read", file))?.is_file() {
        return Err(refused(String::from("it is not a regular file")));
    }
    let most = u64::try_from(PICTURE_BYTES_AT_MOST).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .and_then(|open| open.take(most.saturating_add(1)).read_to_end(&mut bytes))
        .map_err(io("read", file))?;
    let extension = extension_of(&bytes)
        .or_else(|| recording_extension_of(&bytes))
        .ok_or_else(|| {
            refused(String::from(
                "its first bytes are not those of a PNG, JPEG, GIF or WebP picture, or of an MP4, QuickTime or WebM recording",
            ))
        })?;
    if bytes.len() > PICTURE_BYTES_AT_MOST {
        return Err(refused(format!(
            "it holds more than {PICTURE_BYTES_AT_MOST} bytes, the most a picture or recording may"
        )));
    }
    Ok((bytes, extension))
}

fn files_in(dir: &Path) -> Result<Vec<PathBuf>, Error> {
    match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .map(|entry| Ok(entry.map_err(io("read", dir))?.path()))
            .collect(),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(io("read", dir)(error)),
    }
}

fn is_a_record(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == RECORD)
}

fn read_record(path: &Path) -> Result<Option<Record>, Error> {
    let text = match std::fs::read(path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io("read", path)(error)),
    };
    serde_json::from_slice(&text)
        .map(Some)
        .map_err(|error| io("read", path)(error.into()))
}

fn remove(path: &Path) -> Result<(), Error> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(io("remove", path)(error)),
        _ => Ok(()),
    }
}

fn remove_old(dir: &Path, now: Timestamp) -> Result<(), Error> {
    let (records, copies): (Vec<PathBuf>, Vec<PathBuf>) = files_in(dir)?
        .into_iter()
        .partition(|path| is_a_record(path));
    let mut shown = Vec::new();
    for path in records {
        let Some(record) = read_record(&path)? else {
            continue;
        };
        if now.duration_since(record.at) > ATTACHED_PICTURES_KEPT_FOR {
            remove(&path)?;
        } else {
            shown.push(dir.join(record.kept));
        }
    }
    for path in copies {
        let settled = path
            .metadata()
            .and_then(|file| file.modified())
            .ok()
            .and_then(|written| Timestamp::try_from(written).ok())
            .is_some_and(|written| now.duration_since(written) > ITS_RECORD_IS_WRITTEN_WITHIN);
        if settled && !shown.contains(&path) {
            remove(&path)?;
        }
    }
    Ok(())
}

pub(crate) struct AttachedHere {
    dir: PathBuf,
    records: Vec<Record>,
}

impl AttachedHere {
    pub(crate) fn to(&self, check: &CheckByEye, files: &FilesListed) -> Vec<AttachedPicture> {
        let files_under = check.files_under(files);
        let mut pictures: Vec<AttachedPicture> = self
            .records
            .iter()
            .filter(|record| record.check == check.name())
            .map(|record| record.clone().shown(&self.dir, &files_under))
            .collect();
        pictures.sort_by_key(|picture| {
            (
                picture.taken == TakenWhen::After,
                picture.older_than_the_files,
                picture.attached_at,
            )
        });
        pictures
    }
}

impl OwnerScope {
    fn branch_of_its_own(&self, repo: &Repo) -> Result<Option<String>, Error> {
        let head = Git::limited_to(DEFAULT_GIT_LIMIT).ran(
            &self.checkout,
            &["symbolic-ref", "--quiet", "--short", "HEAD"],
        )?;
        let branch = head.stdout.trim();
        Ok((head.code == Some(0) && branch != repo.branch).then(|| branch.to_owned()))
    }

    pub(crate) fn attached_here(
        &self,
        store: &Store,
        repo: &Repo,
        change: &ChangeHere,
    ) -> Result<AttachedHere, Error> {
        let dir = store.state_dir().join(ATTACHED_PICTURES_DIR);
        let paths: Vec<PathBuf> = files_in(&dir)?
            .into_iter()
            .filter(|path| is_a_record(path))
            .collect();
        let mut records = Vec::new();
        if !paths.is_empty() {
            let branch = self.branch_of_its_own(repo)?;
            for path in paths {
                records.extend(read_record(&path)?.filter(|record| match &record.branch {
                    Some(_) => record.branch == branch,
                    None => record.checkout == self.checkout && record.since == change.since,
                }));
            }
        }
        Ok(AttachedHere { dir, records })
    }

    pub fn attach_picture(
        &self,
        store: &Store,
        now: Timestamp,
        repo: &Repo,
        picture: &PictureToAttach,
    ) -> Result<AttachedPicture, Error> {
        let check = self.check_by_eye_named(&picture.check)?;
        let shows = in_one_line(&picture.shows);
        if shows.is_empty() {
            return Err(Error::NothingSaidOfWhatItShows);
        }
        let (bytes, extension) = read_picture(&picture.file)?;
        let change = self.change_here(repo)?;
        if picture.taken == TakenWhen::After
            && change
                .calling_for(|path| check.is_called_for_by(path))
                .is_empty()
        {
            return Err(Error::NoChangeToShowAfter {
                check: check.name().to_owned(),
                covers: check.covered_patterns().join(", "),
                checkout: self.checkout.clone(),
            });
        }
        let files_under = check.files_under(&FilesListed::of(self, &change.files)?);
        let record = Record {
            check: check.name().to_owned(),
            taken: picture.taken,
            shows,
            kept: format!("{}.{extension}", digest_of(&bytes)),
            branch: self.branch_of_its_own(repo)?,
            checkout: self.checkout.clone(),
            since: change.since,
            files: change.files,
            files_under,
            at: now,
        };
        let dir = store.state_dir().join(ATTACHED_PICTURES_DIR);
        keep_in(&dir, &record.kept, &bytes)?;
        keep_in(&dir, &record.file_name()?, &serde_json::to_vec(&record)?)?;
        tracing::info!(
            name: "by_eye.picture_attached",
            check = record.check,
            kept = record.kept,
            bytes = bytes.len(),
            files = record.files,
            "by_eye.picture_attached"
        );
        remove_old(&dir, now)?;
        let files_under = record.files_under.clone();
        Ok(record.shown(&dir, &files_under))
    }
}

#[cfg(test)]
mod tests {
    use super::recording_extension_of;

    #[test]
    fn a_recording_is_told_by_its_first_bytes_and_a_sound_or_another_container_is_none() {
        for (bytes, extension) in [
            (&b"\0\0\0\x20ftypisom\0\0\x02\0"[..], Some("mp4")),
            (b"\0\0\0\x20ftypmp42\0\0\0\0", Some("mp4")),
            (b"\0\0\0\x14ftypqt  \0\0\0\0", Some("mov")),
            (
                b"\x1a\x45\xdf\xa3\x9f\x42\x82\x84webm\x42\x87",
                Some("webm"),
            ),
            (b"\x1a\x45\xdf\xa3\x9f\x42\x82\x88matroska", None),
            (b"\0\0\0\x20ftypM4A \0\0\0\0", None),
            (b"\0\0\0\x20ftypheic\0\0\0\0", None),
            (b"\0\0\0\x20ftyp", None),
            (b"", None),
        ] {
            assert_eq!(recording_extension_of(bytes), extension, "{bytes:?}");
        }
    }
}
