const NOUNS: [&str; 6] = [
    "issues",
    "issue",
    "prs",
    "pr",
    "pull requests",
    "pull request",
];

#[derive(Debug, Clone, Copy)]
pub struct Repository<'a> {
    host: &'a str,
    name: &'a str,
}

impl<'a> Repository<'a> {
    pub fn of_issue(url: &'a str) -> Option<Repository<'a>> {
        let repository = url.rsplit_once("/issues/")?.0;
        let (owner_at, _) = repository.rmatch_indices('/').nth(1)?;
        Some(Repository {
            host: &repository[..owner_at],
            name: &repository[owner_at + 1..],
        })
    }

    fn issue(self, name: &str, number: &str) -> String {
        format!("{}/{name}/issues/{number}", self.host)
    }

    fn leading_issue(self, text: &str) -> Option<(String, &str)> {
        let word = text
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | ')' | ']'))
            .next()?;
        let (name, from) = if let Some(path) = word.strip_prefix(self.host) {
            ["/issues/", "/pull/"].into_iter().find_map(|kind| {
                let (name, _) = path.strip_prefix('/')?.split_once(kind)?;
                Some((name, self.host.len() + 1 + name.len() + kind.len()))
            })?
        } else {
            let (name, _) = word.split_once('#')?;
            (name, name.len() + 1)
        };
        let length = text[from..].bytes().take_while(u8::is_ascii_digit).count();
        let rest = &text[from + length..];
        let whole = length > 0 && !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_');
        let named = name.split_once('/').is_some_and(|(owner, repository)| {
            let plain = |part: &str| {
                !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            };
            plain(owner) && plain(repository)
        });
        let name = match name {
            "" => self.name,
            _ if named => name,
            _ => return None,
        };
        whole.then(|| (self.issue(name, &text[from..from + length]), rest))
    }

    pub fn leading_issues(self, text: &str) -> (Vec<String>, &str) {
        let mut issues = Vec::new();
        let mut rest = text;
        let mut next = text;
        while let Some((issue, after)) = self.leading_issue(next) {
            issues.push(issue);
            rest = after_link_and_aside(after);
            next = after_separator(rest);
        }
        (issues, rest)
    }

    pub fn first_issues(self, text: &str) -> Option<(&str, Vec<String>, &str)> {
        let mut before = None;
        for (at, c) in text.char_indices() {
            let starts_here = !before.is_some_and(is_inside_a_reference);
            before = Some(c);
            if starts_here && self.leading_issue(&text[at..]).is_some() {
                let (issues, rest) = self.leading_issues(&text[at..]);
                return Some((&text[..at], issues, rest));
            }
        }
        None
    }

    pub fn issues_in(self, text: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut unread = text;
        while let Some((_, issues, rest)) = self.first_issues(unread) {
            found.extend(issues);
            unread = rest;
        }
        found
    }
}

fn is_inside_a_reference(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | '#')
}

fn after_link_and_aside(text: &str) -> &str {
    let text = text
        .strip_prefix("](")
        .and_then(|link| link.split_once(')'))
        .map_or(text, |(_, after)| after);
    text.strip_prefix(" (")
        .and_then(|aside| aside.split_once(')'))
        .map_or(text, |(_, after)| after)
}

fn after_separator(text: &str) -> &str {
    let text = text.trim_start_matches([',', ' ', '/', '&', '*', '_']);
    let text = ["and ", "or "]
        .into_iter()
        .find_map(|joins| text.strip_prefix(joins))
        .unwrap_or(text);
    before_issue(text)
}

pub fn before_issue(text: &str) -> &str {
    let opening = |c: char| c.is_whitespace() || matches!(c, ':' | '*' | '_' | '(' | '[');
    let text = text.trim_start_matches(opening);
    NOUNS
        .into_iter()
        .find_map(|noun| {
            let (start, after) = text.split_at_checked(noun.len())?;
            let is_noun = start.eq_ignore_ascii_case(noun);
            is_noun.then(|| after.strip_prefix(' ')).flatten()
        })
        .unwrap_or(text)
        .trim_start_matches(opening)
}
