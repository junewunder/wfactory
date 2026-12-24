use std::collections::BTreeMap;
use std::str::FromStr;

use sha2::{Digest, Sha256};

use crate::bench::Case;
use crate::exchange::{read_input, written_input};

const FORMAT: &str = "1";
const ANSWERS: &str = "\t=> ";
const DIGEST: &str = "sha256:";
const END: &str = "end ";

#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    pub original: String,
    pub source: String,
    pub files: BTreeMap<String, String>,
    pub inputs: BTreeMap<String, String>,
    pub python: String,
    pub unicode: String,
    pub generator: u32,
    pub seed: u64,
    pub drawn: usize,
    pub unstable: usize,
    pub cases: Vec<Case>,
}

impl Case {
    pub fn read(line: &str) -> Option<Case> {
        let (input, answer) = line.split_once(ANSWERS)?;
        Some(Case {
            input: read_input(input)?,
            answer: String::from(answer),
        })
    }

    pub fn written(&self) -> String {
        format!("{}{ANSWERS}{}", written_input(&self.input), self.answer)
    }
}

impl Recording {
    pub fn lines_before_the_cases(&self) -> usize {
        self.header().lines().count()
    }

    pub fn written(&self) -> String {
        let mut written = self.header();
        for case in &self.cases {
            written.push_str(&format!("{}\n", case.written()));
        }
        let end = end_of(&written);
        written.push_str(&end);
        written
    }

    pub fn read(written: &str) -> Result<Recording, String> {
        Recording::read_if(written, is_whole)
    }

    pub fn read_though_not_whole(written: &str) -> Result<Recording, String> {
        Recording::read_if(written, |_, _| Ok(()))
    }

    fn read_if(
        written: &str,
        may_be_used: fn(&str, usize) -> Result<(), String>,
    ) -> Result<Recording, String> {
        let mut header = Header {
            lines: written.lines().peekable(),
            at: 0,
        };
        header.exactly("recording", FORMAT)?;
        let original = header.text("original")?;
        let source = header.digest("source")?;
        let mut files = BTreeMap::new();
        while let Some(file) = header.next_if("file") {
            let (path, sha256) = file
                .rsplit_once(' ')
                .ok_or_else(|| header.lacks("a file and its digest"))?;
            let sha256 = sha256
                .strip_prefix(DIGEST)
                .ok_or_else(|| header.lacks("the digest of a file"))?;
            files.insert(String::from(path), String::from(sha256));
        }
        let mut inputs = BTreeMap::new();
        while let Some(given) = header.next_if("inputs") {
            let (name, annotation) = given
                .split_once(' ')
                .ok_or_else(|| header.lacks("an argument and its type"))?;
            inputs.insert(String::from(name), String::from(annotation));
        }
        let python = header.text("python")?;
        let unicode = header.text("unicode")?;
        let generator = header.number("generator")?;
        let seed = header.number("seed")?;
        let drawn = header.number("drawn")?;
        let unstable = header.number("unstable")?;
        let count: usize = header.number("cases")?;
        may_be_used(written, count)?;
        let cases = header
            .lines
            .take_while(|line| !line.starts_with(END))
            .map(Case::read)
            .collect::<Option<Vec<Case>>>()
            .ok_or("it holds a line that is not an input and its answer")?;
        Ok(Recording {
            original,
            source,
            files,
            inputs,
            python,
            unicode,
            generator,
            seed,
            drawn,
            unstable,
            cases,
        })
    }

    fn header(&self) -> String {
        let files: String = self
            .files
            .iter()
            .map(|(path, sha256)| format!("file {path} {DIGEST}{sha256}\n"))
            .collect();
        let inputs: String = self
            .inputs
            .iter()
            .map(|(name, annotation)| format!("inputs {name} {annotation}\n"))
            .collect();
        format!(
            "recording {FORMAT}\noriginal {}\nsource {DIGEST}{}\n{files}{inputs}python {}\nunicode {}\ngenerator {}\nseed {}\ndrawn {}\nunstable {}\ncases {}\n",
            self.original,
            self.source,
            self.python,
            self.unicode,
            self.generator,
            self.seed,
            self.drawn,
            self.unstable,
            self.cases.len()
        )
    }
}

fn is_whole(written: &str, count: usize) -> Result<(), String> {
    let held = written
        .lines()
        .filter(|line| line.contains(ANSWERS))
        .count();
    if held != count {
        return Err(format!(
            "its header counts {count} cases and it holds {held}"
        ));
    }
    let body = written
        .trim_end_matches('\n')
        .rfind('\n')
        .map_or("", |last| &written[..=last]);
    if written != format!("{body}{}", end_of(body)) {
        return Err(String::from(
            "its last line does not match the lines above it, so one was changed, moved or removed",
        ));
    }
    Ok(())
}

fn end_of(above: &str) -> String {
    format!("{END}{DIGEST}{:x}\n", Sha256::digest(above.as_bytes()))
}

struct Header<'a> {
    lines: std::iter::Peekable<std::str::Lines<'a>>,
    at: usize,
}

impl<'a> Header<'a> {
    fn next_if(&mut self, name: &str) -> Option<&'a str> {
        let value = self.lines.peek()?.strip_prefix(name)?.strip_prefix(' ')?;
        self.lines.next();
        self.at += 1;
        Some(value)
    }

    fn lacks(&self, what: &str) -> String {
        format!("line {} of its header should be {what}", self.at + 1)
    }

    fn text(&mut self, name: &str) -> Result<String, String> {
        self.next_if(name)
            .map(String::from)
            .ok_or_else(|| self.lacks(&format!("\"{name} ...\"")))
    }

    fn number<T: FromStr>(&mut self, name: &str) -> Result<T, String> {
        self.text(name)?
            .parse()
            .map_err(|_| format!("its header gives no number for {name}"))
    }

    fn digest(&mut self, name: &str) -> Result<String, String> {
        self.text(name)?
            .strip_prefix(DIGEST)
            .map(String::from)
            .ok_or_else(|| format!("its header gives no digest for {name}"))
    }

    fn exactly(&mut self, name: &str, value: &str) -> Result<(), String> {
        match self.text(name)? {
            found if found == value => Ok(()),
            found => Err(format!(
                "its first line says {name} {found}, and this factory reads {name} {value}"
            )),
        }
    }
}
