use toml::Value;

use super::{Contents, Declared, Place, toml_table};
use crate::shell;

pub fn read(_: &Place<'_>, text: &str) -> Result<Contents, String> {
    let config = toml_table(text)?;
    let mut contents = Contents::default();
    let aliases = match config.get("alias") {
        None => return Ok(contents),
        Some(Value::Table(aliases)) => aliases,
        Some(_) => return Err(String::from("its alias is not a table")),
    };
    for (name, value) in aliases {
        let words: Option<Vec<String>> = match value {
            Value::String(words) => Some(words.split_whitespace().map(shell::quoted).collect()),
            Value::Array(words) => words
                .iter()
                .map(|word| word.as_str().map(shell::quoted))
                .collect(),
            _ => None,
        };
        match words {
            Some(words) => contents.declared.push(Declared {
                name: name.clone(),
                command: format!("cargo {}", shell::quoted(name)),
                runs: vec![format!("cargo {}", words.join(" "))],
                ..Declared::default()
            }),
            None => contents
                .left_out
                .push(format!("its alias {name} is neither text nor a list of it")),
        }
    }
    Ok(contents)
}
