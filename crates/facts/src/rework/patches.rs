use anyhow::Context;
use jiff::Timestamp;

const COMMIT_BEGINS: u8 = 0;
const HEADER_FIELDS: usize = 5;
pub const PULL_REQUEST_MERGED: &str = "Merge pull request #";

pub const FORMAT: &str = "--format=%x00%H%x00%ct%x00%P%x00%s%x00%b%x00";

pub struct Landed<'a> {
    pub commit: String,
    pub at: Timestamp,
    pub title: String,
    pub has_a_parent: bool,
    pub files: Vec<File<'a>>,
}

#[derive(Default)]
pub struct File<'a> {
    pub was: String,
    pub path: String,
    pub is_gone: bool,
    pub is_binary: bool,
    pub hunks: Vec<Hunk<'a>>,
}

pub struct Hunk<'a> {
    pub at: usize,
    pub removed: Vec<&'a [u8]>,
    pub added: Vec<&'a [u8]>,
}

pub struct Patches<'a> {
    log: &'a [u8],
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn title(subject: &str, body: &str) -> String {
    let number = subject
        .strip_prefix(PULL_REQUEST_MERGED)
        .and_then(|rest| rest.split(' ').next());
    let first = body.lines().map(str::trim).find(|line| !line.is_empty());
    match number.zip(first) {
        Some((number, first)) => format!("{first} (#{number})"),
        None => subject.to_owned(),
    }
}

fn path_on_both_sides(names: &[u8]) -> String {
    let old = text(&names[..names.len() / 2]);
    match old.strip_prefix("\"a/") {
        Some(quoted) => format!("\"{quoted}"),
        None => old.strip_prefix("a/").unwrap_or(&old).to_owned(),
    }
}

fn start_and_count(range: &str) -> Option<(usize, usize)> {
    let (start, count) = range.split_once(',').unwrap_or((range, "1"));
    Some((start.parse().ok()?, count.parse().ok()?))
}

fn ranges(line: &str) -> Option<(usize, usize, usize)> {
    let mut words = line.split(' ');
    let (start, removed) = start_and_count(words.next()?.strip_prefix('-')?)?;
    let (_, added) = start_and_count(words.next()?.strip_prefix('+')?)?;
    let at = if removed == 0 {
        start
    } else {
        start.checked_sub(1)?
    };
    Some((at, removed, added))
}

impl<'a> Patches<'a> {
    pub fn of(log: &'a [u8]) -> Patches<'a> {
        Patches { log }
    }

    fn line(&mut self) -> Option<&'a [u8]> {
        if self.log.is_empty() {
            return None;
        }
        let end = self.log.iter().position(|byte| *byte == b'\n');
        let line = &self.log[..end.unwrap_or(self.log.len())];
        self.log = &self.log[end.map_or(self.log.len(), |end| end + 1)..];
        Some(line)
    }

    fn changed_lines(&mut self, sign: u8, count: usize) -> anyhow::Result<Vec<&'a [u8]>> {
        let mut lines = Vec::new();
        while lines.len() < count {
            let line = self.line().context("git's log ends inside a hunk")?;
            match line.split_first() {
                Some((first, rest)) if *first == sign => lines.push(rest),
                Some((b'\\', _)) => {}
                _ => anyhow::bail!("cannot read git's line {:?} in a hunk", text(line)),
            }
        }
        Ok(lines)
    }

    fn header(&mut self) -> anyhow::Result<Landed<'a>> {
        let mut parts = self.log[1..].splitn(HEADER_FIELDS + 1, |byte| *byte == COMMIT_BEGINS);
        let mut field = || {
            parts
                .next()
                .context("git's log ends inside what it says of a commit")
        };
        let (commit, at, parents) = (text(field()?), text(field()?), field()?);
        let (subject, body) = (text(field()?), text(field()?));
        self.log = field()?;
        Ok(Landed {
            at: Timestamp::from_second(at.parse()?)?,
            title: title(&subject, &body),
            has_a_parent: !parents.is_empty(),
            commit,
            files: Vec::new(),
        })
    }

    fn files(&mut self) -> anyhow::Result<Vec<File<'a>>> {
        let mut files: Vec<File<'a>> = Vec::new();
        while self
            .log
            .first()
            .is_some_and(|first| *first != COMMIT_BEGINS)
        {
            let Some(line) = self.line() else { break };
            if let Some(names) = line.strip_prefix(b"diff --git ") {
                let path = path_on_both_sides(names);
                files.push(File {
                    was: path.clone(),
                    path,
                    ..File::default()
                });
                continue;
            }
            let Some(file) = files.last_mut() else {
                continue;
            };
            if let Some(was) = line.strip_prefix(b"rename from ") {
                file.was = text(was);
            } else if let Some(path) = line.strip_prefix(b"rename to ") {
                file.path = text(path);
            } else if line.starts_with(b"deleted file mode ") {
                file.is_gone = true;
            } else if line.starts_with(b"Binary files ") {
                file.is_binary = true;
            } else if let Some(rest) = line.strip_prefix(b"@@ ") {
                let (at, removed, added) = ranges(&text(rest))
                    .with_context(|| format!("cannot read git's line {:?}", text(line)))?;
                let hunk = Hunk {
                    at,
                    removed: self.changed_lines(b'-', removed)?,
                    added: self.changed_lines(b'+', added)?,
                };
                file.hunks.push(hunk);
            }
        }
        Ok(files)
    }

    fn landed(&mut self) -> anyhow::Result<Landed<'a>> {
        let mut landed = self.header()?;
        landed.files = self.files()?;
        Ok(landed)
    }
}

impl<'a> Iterator for Patches<'a> {
    type Item = anyhow::Result<Landed<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        while self.log.first() == Some(&b'\n') {
            self.log = &self.log[1..];
        }
        if self.log.is_empty() {
            return None;
        }
        let landed = if self.log[0] == COMMIT_BEGINS {
            self.landed()
        } else {
            Err(anyhow::anyhow!(
                "git's log has a line where a commit should begin: {:?}",
                text(self.line().unwrap_or_default())
            ))
        };
        if landed.is_err() {
            self.log = &[];
        }
        Some(landed)
    }
}
