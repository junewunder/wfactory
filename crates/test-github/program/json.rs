use std::fmt::{self, Display, Formatter};

use crate::words::quoted;
use crate::{Answer, Refused};

#[derive(Clone, PartialEq)]
pub enum Json {
    Word(String),
    Text(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

pub fn text(text: impl Into<String>) -> Json {
    Json::Text(text.into())
}

pub fn number(number: u64) -> Json {
    Json::Word(number.to_string())
}

pub fn null() -> Json {
    Json::Word(String::from("null"))
}

pub fn object<const N: usize>(fields: [(&str, Json); N]) -> Json {
    Json::Object(fields.map(|(name, value)| (name.to_owned(), value)).into())
}

impl Json {
    pub fn read(text: &str) -> Answer<Json> {
        let mut reader = Reader { left: text };
        let read = reader.value()?;
        reader.skip_spaces();
        if reader.left.is_empty() {
            Ok(read)
        } else {
            Err(reader.expected("nothing more"))
        }
    }

    pub fn get(&self, name: &str) -> Option<&Json> {
        let Json::Object(fields) = self else {
            return None;
        };
        let field = fields.iter().find(|(held, _)| held == name);
        field.map(|(_, value)| value)
    }

    pub fn needed(&self, name: &str) -> Answer<&Json> {
        self.get(name)
            .ok_or_else(|| Refused::because(format!("the fake gh finds no {name:?} in {self}")))
    }

    pub fn set(&mut self, name: &str, value: Json) {
        let Json::Object(fields) = self else {
            return;
        };
        match fields.iter_mut().find(|(held, _)| held == name) {
            Some((_, held)) => *held = value,
            None => fields.push((name.to_owned(), value)),
        }
    }

    pub fn text_of(&self, name: &str) -> Answer<&str> {
        match self.needed(name)? {
            Json::Text(text) => Ok(text),
            other => Err(Refused::because(format!(
                "the fake gh finds {other} for {name:?}, not a text"
            ))),
        }
    }

    pub fn list_of(&self, name: &str) -> Vec<Json> {
        match self.get(name) {
            Some(Json::List(list)) => list.clone(),
            _ => Vec::new(),
        }
    }

    pub fn plain(&self) -> String {
        match self {
            Json::Text(text) => text.clone(),
            other => other.to_string(),
        }
    }

    pub fn is_number(&self, wanted: &str) -> bool {
        matches!(self, Json::Word(word) if word == wanted)
    }
}

impl Display for Json {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Json::Word(word) => f.write_str(word),
            Json::Text(text) => f.write_str(&quoted(text)),
            Json::List(items) => {
                let items: Vec<String> = items.iter().map(Json::to_string).collect();
                write!(f, "[{}]", items.join(", "))
            }
            Json::Object(fields) => {
                let fields: Vec<String> = fields
                    .iter()
                    .map(|(name, value)| format!("{}: {value}", quoted(name)))
                    .collect();
                write!(f, "{{{}}}", fields.join(", "))
            }
        }
    }
}

struct Reader<'a> {
    left: &'a str,
}

impl Reader<'_> {
    fn expected(&self, what: &str) -> Refused {
        let found: String = self.left.chars().take(40).collect();
        Refused::because(format!(
            "the fake gh reads JSON and expected {what} at {found:?}"
        ))
    }

    fn skip_spaces(&mut self) {
        self.left = self.left.trim_start();
    }

    fn takes(&mut self, mark: char) -> bool {
        self.skip_spaces();
        let after = self.left.strip_prefix(mark);
        self.left = after.unwrap_or(self.left);
        after.is_some()
    }

    fn needs(&mut self, mark: char) -> Answer {
        if self.takes(mark) {
            Ok(())
        } else {
            Err(self.expected(&format!("{mark:?}")))
        }
    }

    fn value(&mut self) -> Answer<Json> {
        self.skip_spaces();
        match self.left.chars().next() {
            Some('"') => Ok(Json::Text(self.text()?)),
            Some('[') => Ok(Json::List(self.items('[', ']', Reader::value)?)),
            Some('{') => Ok(Json::Object(self.items('{', '}', |reader| {
                let name = reader.text()?;
                reader.needs(':')?;
                Ok((name, reader.value()?))
            })?)),
            _ => self.word(),
        }
    }

    fn items<T>(
        &mut self,
        opens: char,
        closes: char,
        item: impl Fn(&mut Self) -> Answer<T>,
    ) -> Answer<Vec<T>> {
        self.needs(opens)?;
        let mut items = Vec::new();
        if self.takes(closes) {
            return Ok(items);
        }
        loop {
            items.push(item(self)?);
            if self.takes(closes) {
                return Ok(items);
            }
            self.needs(',')?;
        }
    }

    fn word(&mut self) -> Answer<Json> {
        let is_part = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
        let end = self.left.find(|c| !is_part(c)).unwrap_or(self.left.len());
        let (word, after) = self.left.split_at(end);
        let is_known = ["true", "false", "null"].contains(&word) || word.parse::<f64>().is_ok();
        if !is_known {
            return Err(self.expected("a value"));
        }
        self.left = after;
        Ok(Json::Word(word.to_owned()))
    }

    fn text(&mut self) -> Answer<String> {
        self.needs('"')?;
        let mut text = String::new();
        loop {
            match self.next_char()? {
                '"' => return Ok(text),
                '\\' => text.push(self.escaped()?),
                c => text.push(c),
            }
        }
    }

    fn next_char(&mut self) -> Answer<char> {
        let mut chars = self.left.chars();
        let next = chars.next();
        self.left = chars.as_str();
        next.ok_or_else(|| self.expected("the end of a text"))
    }

    fn escaped(&mut self) -> Answer<char> {
        Ok(match self.next_char()? {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            'b' => '\u{8}',
            'f' => '\u{c}',
            'u' => {
                let first = self.unit()?;
                let mut units = vec![first];
                if (0xd800..0xdc00).contains(&first) && self.left.starts_with("\\u") {
                    self.left = &self.left[2..];
                    units.push(self.unit()?);
                }
                char::decode_utf16(units)
                    .next()
                    .and_then(Result::ok)
                    .unwrap_or(char::REPLACEMENT_CHARACTER)
            }
            itself => itself,
        })
    }

    fn unit(&mut self) -> Answer<u16> {
        let unit = self
            .left
            .get(..4)
            .and_then(|digits| u16::from_str_radix(digits, 16).ok())
            .ok_or_else(|| self.expected("four hexadecimal digits"))?;
        self.left = &self.left[4..];
        Ok(unit)
    }
}
