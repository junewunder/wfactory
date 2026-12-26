use std::path::Path;

use anyhow::bail;

use crate::git;

const VENDORED: &str = "linguist-vendored";
const GENERATED: &str = "linguist-generated";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Marked {
    pub vendored: Option<bool>,
    pub generated: Option<bool>,
}

fn said(value: &[u8]) -> Option<bool> {
    match value {
        b"unspecified" => None,
        b"unset" | b"false" => Some(false),
        _ => Some(true),
    }
}

pub fn of(top: &Path, paths: &[&[u8]]) -> anyhow::Result<Vec<Marked>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let asks = ["check-attr", "-z", "--stdin", VENDORED, GENERATED];
    let answer = git::answer_about(top, &asks, paths)?;
    let fields: Vec<&[u8]> = answer.split(|byte| *byte == 0).collect();
    let marks: Vec<Marked> = fields
        .as_chunks::<6>()
        .0
        .iter()
        .map(|[_, _, vendored, _, _, generated]| Marked {
            vendored: said(vendored),
            generated: said(generated),
        })
        .collect();
    if marks.len() != paths.len() {
        bail!(
            "git told the attributes of {} of {} files",
            marks.len(),
            paths.len()
        );
    }
    Ok(marks)
}
