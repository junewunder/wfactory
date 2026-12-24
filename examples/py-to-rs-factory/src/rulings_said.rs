use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use py_to_rs_factory::{Applied, Library, Ruling, Rulings, Wants};
use wf::anyhow::{self, Context, bail};

use crate::compare::{VALUE_SHOWN_CHARACTERS, excerpt};

pub const RULINGS: &str = "rulings";

pub fn usable_rulings(
    written: Option<String>,
    path: &str,
    original: &str,
) -> anyhow::Result<Rulings> {
    let Some(written) = written else {
        return Ok(Rulings::none(original));
    };
    let rulings = Rulings::read(&written)
        .map_err(anyhow::Error::msg)
        .with_context(|| format!("the rulings {path} cannot be used"))?;
    if rulings.function != original {
        bail!(
            "the rulings {path} are on {}, not on {original}",
            rulings.function
        );
    }
    Ok(rulings)
}

pub fn read_rulings(path: Option<&PathBuf>, original: &str) -> anyhow::Result<Rulings> {
    let Some(path) = path else {
        return Ok(Rulings::none(original));
    };
    usable_rulings(read_if_there(path)?, &path.display().to_string(), original)
}

pub fn read_if_there(path: &Path) -> anyhow::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(written) => Ok(Some(written)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("the rulings {}", path.display())),
    }
}

pub fn said_of(original: &str, applied: &[Applied], unconfirmed: &[i64]) -> String {
    let shown = |value: &str| excerpt(value, 0, VALUE_SHOWN_CHARACTERS);
    let mut said: String = applied
        .iter()
        .map(|ruled| {
            let Applied {
                question,
                words,
                input,
                ruled,
                original,
            } = ruled;
            let original = original
                .as_ref()
                .map(|answer| format!(", where the original answers {}", shown(answer)));
            format!(
                "ruled by the owner (q:{question}, {:?}): {}\t=> {}{}\n",
                shown(words),
                shown(input),
                shown(ruled),
                original.unwrap_or_default()
            )
        })
        .collect();
    for question in unconfirmed {
        said.push_str(&format!("{}\n", needs_confirmation(original, *question)));
    }
    said
}

pub fn needs_confirmation(original: &str, question: i64) -> String {
    format!(
        "needs confirmation: the source of {original} changed after the owner ruled on it (q:{question}). The ruling counts until the owner rules again"
    )
}

pub fn told(rulings: &Rulings, library: &Library) -> String {
    let original = &rulings.function;
    rulings
        .rulings
        .iter()
        .map(|ruling| {
            let confirm = match ruling.needs_confirmation(original, library) {
                true => format!("  {}\n", needs_confirmation(original, ruling.question)),
                false => String::new(),
            };
            format!("{original}, {}{confirm}", told_of(ruling))
        })
        .collect()
}

pub fn told_of(ruling: &Ruling) -> String {
    let Ruling {
        question,
        chose,
        words,
        wants,
        ..
    } = ruling;
    let wanted = match wants {
        Wants::Waived => String::from("  the function needs no port\n"),
        Wants::Answers(answers) => answers
            .iter()
            .map(|(input, answer)| format!("  {input}\t=> {answer}\n"))
            .collect(),
    };
    format!("q:{question}: the owner chose {chose:?} and said {words:?}\n{wanted}")
}
