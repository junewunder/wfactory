use std::iter::Peekable;
use std::vec::IntoIter;

use crate::json::{Json, null, text};
use crate::words::Words;
use crate::{Answer, Refused};

const MARKS: &str = "{}()[]:!$=";
const VARIABLE_FLAGS: [&str; 4] = ["-f", "-F", "--raw-field", "--field"];

pub struct Query {
    pub changes: bool,
    pub picks: Vec<Pick>,
}

pub enum Pick {
    Field(Field),
    Of { kind: String, picks: Vec<Pick> },
}

pub struct Field {
    pub name: String,
    pub shown_as: String,
    pub given: Vec<(String, Json)>,
    pub picks: Vec<Pick>,
}

impl Field {
    pub fn given(&self, name: &str) -> Option<&Json> {
        let (_, given) = self.given.iter().find(|(held, _)| held == name)?;
        (*given != null()).then_some(given)
    }

    pub fn word(&self, name: &str) -> Answer<String> {
        self.given(name).map(Json::plain).ok_or_else(|| {
            Refused::because(format!("gh: Field '{}' lacks argument '{name}'", self.name))
        })
    }

    pub fn allows(&self, name: &str, value: &str) -> bool {
        match self.given(name) {
            None => true,
            Some(Json::List(any)) => any.iter().any(|one| one.plain() == value),
            Some(one) => one.plain() == value,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Mark(char),
    Spread,
    Name(String),
    Text(String),
    Number(String),
}

struct Reader {
    left: Peekable<IntoIter<Token>>,
    variables: Vec<(String, Json)>,
}

fn tokens(query: &str) -> Answer<Vec<Token>> {
    let mut found = Vec::new();
    let mut left = query;
    while let Some(first) = left.chars().next() {
        let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if first.is_whitespace() || first == ',' {
            left = &left[first.len_utf8()..];
        } else if let Some(after) = left.strip_prefix("...") {
            found.push(Token::Spread);
            left = after;
        } else if MARKS.contains(first) {
            found.push(Token::Mark(first));
            left = &left[1..];
        } else if let Some(after) = left.strip_prefix('"') {
            let (text, after) = after
                .split_once('"')
                .ok_or_else(|| Refused::because("gh: a text in the query does not end"))?;
            found.push(Token::Text(text.to_owned()));
            left = after;
        } else if is_name(first) {
            let end = left.find(|c| !is_name(c)).unwrap_or(left.len());
            let word = left[..end].to_owned();
            found.push(match first.is_ascii_digit() {
                true => Token::Number(word),
                false => Token::Name(word),
            });
            left = &left[end..];
        } else {
            return Err(Refused::does_not_know(&format!("{first:?} in a query")));
        }
    }
    Ok(found)
}

fn variable_given(words: &Words, name: &str, is_a_list: bool) -> Option<Json> {
    if is_a_list {
        let each = words.fields(&format!("{name}[]")).map(text).collect();
        return Some(Json::List(each));
    }
    words
        .iter()
        .zip(words.iter().skip(1))
        .filter(|(flag, _)| VARIABLE_FLAGS.contains(flag))
        .find_map(|(flag, given)| {
            let (given, value) = given.split_once('=')?;
            let is_typed = ["-F", "--field"].contains(&flag);
            (given == name).then(|| match value {
                "{owner}" if is_typed => text("o"),
                "{repo}" if is_typed => text("r"),
                value if is_typed && value.parse::<u64>().is_ok() => Json::Word(value.to_owned()),
                value => text(value),
            })
        })
}

impl Query {
    pub fn read(words: &Words) -> Answer<Query> {
        let mut reader = Reader {
            left: tokens(words.field("query"))?.into_iter().peekable(),
            variables: Vec::new(),
        };
        let changes = match reader.left.peek() {
            Some(Token::Mark('{')) => false,
            _ => {
                let kind = reader.name()?;
                if !["query", "mutation"].contains(&kind.as_str()) {
                    return Err(Refused::does_not_know(&format!("a {kind} in GraphQL")));
                }
                if let Some(Token::Name(_)) = reader.left.peek() {
                    reader.name()?;
                }
                reader.declares(words)?;
                kind == "mutation"
            }
        };
        let picks = reader.picks()?;
        match reader.left.next() {
            None => Ok(Query { changes, picks }),
            Some(token) => Err(unexpected(Some(token), "the end of the query")),
        }
    }
}

fn unexpected(token: Option<Token>, wanted: &str) -> Refused {
    Refused::because(format!("gh: Expected {wanted}, found {token:?}"))
}

impl Reader {
    fn takes(&mut self, mark: char) -> bool {
        self.left.next_if_eq(&Token::Mark(mark)).is_some()
    }

    fn needs(&mut self, mark: char) -> Answer {
        match self.left.next() {
            Some(Token::Mark(found)) if found == mark => Ok(()),
            other => Err(unexpected(other, &format!("{mark:?}"))),
        }
    }

    fn name(&mut self) -> Answer<String> {
        match self.left.next() {
            Some(Token::Name(name)) => Ok(name),
            other => Err(unexpected(other, "a name")),
        }
    }

    fn declares(&mut self, words: &Words) -> Answer {
        if !self.takes('(') {
            return Ok(());
        }
        while !self.takes(')') {
            self.needs('$')?;
            let name = self.name()?;
            self.needs(':')?;
            let is_a_list = self.takes('[');
            self.name()?;
            if is_a_list {
                self.takes('!');
                self.needs(']')?;
            }
            let is_needed = self.takes('!');
            let given = variable_given(words, &name, is_a_list);
            if given.is_none() && is_needed {
                return Err(Refused::because(format!(
                    "gh: Variable ${name} was provided no value"
                )));
            }
            self.variables.push((name, given.unwrap_or_else(null)));
        }
        Ok(())
    }

    fn picks(&mut self) -> Answer<Vec<Pick>> {
        self.needs('{')?;
        let mut picks = Vec::new();
        while !self.takes('}') {
            picks.push(match self.left.next_if_eq(&Token::Spread) {
                Some(_) => {
                    let on = self.name()?;
                    if on != "on" {
                        return Err(Refused::does_not_know(&format!("the fragment {on}")));
                    }
                    Pick::Of {
                        kind: self.name()?,
                        picks: self.picks()?,
                    }
                }
                None => Pick::Field(self.field()?),
            });
        }
        Ok(picks)
    }

    fn field(&mut self) -> Answer<Field> {
        let shown_as = self.name()?;
        let name = match self.takes(':') {
            true => self.name()?,
            false => shown_as.clone(),
        };
        let mut given = Vec::new();
        if self.takes('(') {
            while !self.takes(')') {
                given.push(self.named_value()?);
            }
        }
        let picks = match self.left.peek() {
            Some(Token::Mark('{')) => self.picks()?,
            _ => Vec::new(),
        };
        Ok(Field {
            name,
            shown_as,
            given,
            picks,
        })
    }

    fn named_value(&mut self) -> Answer<(String, Json)> {
        let name = self.name()?;
        self.needs(':')?;
        Ok((name, self.value()?))
    }

    fn value(&mut self) -> Answer<Json> {
        Ok(match self.left.next() {
            Some(Token::Mark('$')) => {
                let name = self.name()?;
                let held = self.variables.iter().find(|(held, _)| *held == name);
                held.map(|(_, value)| value.clone()).ok_or_else(|| {
                    Refused::because(format!("gh: Variable ${name} is used but not declared"))
                })?
            }
            Some(Token::Mark('[')) => {
                let mut items = Vec::new();
                while !self.takes(']') {
                    items.push(self.value()?);
                }
                Json::List(items)
            }
            Some(Token::Mark('{')) => {
                let mut fields = Vec::new();
                while !self.takes('}') {
                    fields.push(self.named_value()?);
                }
                Json::Object(fields)
            }
            Some(Token::Name(word)) if ["true", "false", "null"].contains(&word.as_str()) => {
                Json::Word(word)
            }
            Some(Token::Name(word) | Token::Text(word)) => Json::Text(word),
            Some(Token::Number(number)) => Json::Word(number),
            other => return Err(unexpected(other, "a value")),
        })
    }
}
