const NOUNS: [&str; 6] = [
    "issues",
    "issue",
    "prs",
    "pr",
    "pull requests",
    "pull request",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Number,
    Prefix,
    Link,
}

const MARKS: [(&str, Mark); 4] = [
    ("#", Mark::Number),
    ("gh-", Mark::Prefix),
    ("/issues/", Mark::Link),
    ("/pull/", Mark::Link),
];

#[derive(Debug, Clone, Copy)]
pub struct Repository<'a> {
    host: &'a str,
    name: &'a str,
}

#[derive(Debug)]
pub struct Reference {
    pub start: usize,
    pub issue: Option<String>,
}

pub fn without_scheme(url: &str) -> &str {
    url.split_once("://").map_or(url, |(_, rest)| rest)
}

fn is_repository_name(name: &str) -> bool {
    name.split_once('/').is_some_and(|(owner, repository)| {
        !owner.is_empty() && !repository.is_empty() && !repository.contains('/')
    })
}

impl<'a> Repository<'a> {
    pub fn of_issue(url: &'a str) -> Option<Repository<'a>> {
        let (repository, _) = without_scheme(url).rsplit_once("/issues/")?;
        let (host, name) = repository.split_once('/')?;
        is_repository_name(name).then_some(Repository { host, name })
    }

    pub fn references(self, lowercase: &str) -> Vec<Reference> {
        lowercase
            .char_indices()
            .filter_map(|(at, _)| self.reference_marked_at(lowercase, at))
            .collect()
    }

    fn reference_marked_at(self, text: &str, at: usize) -> Option<Reference> {
        let (mark, after) = MARKS
            .into_iter()
            .find_map(|(written, mark)| Some((mark, text[at..].strip_prefix(written)?)))?;
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let (number, rest) = after.split_at(digits);
        if number.is_empty() || rest.starts_with(|c: char| c.is_ascii_alphanumeric()) {
            return None;
        }
        let before = &text[..at];
        let outside = before.trim_end_matches(|c: char| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')
        });
        let named = before[outside.len()..].trim_start_matches(['_', '-', '.']);
        let is_html_entity = mark == Mark::Number && before.ends_with('&');
        if is_html_entity || (mark == Mark::Prefix && !named.is_empty()) {
            return None;
        }
        let name = match mark {
            Mark::Number | Mark::Prefix if named.is_empty() => Some(self.name),
            Mark::Number | Mark::Prefix => Some(named),
            Mark::Link => {
                let link = named.strip_prefix("//").unwrap_or(named);
                let link = link.strip_prefix("www.").unwrap_or(link);
                link.strip_prefix(self.host)
                    .and_then(|path| path.strip_prefix('/'))
            }
        };
        let start = at - named.len();
        let scheme = ["https:", "http:"]
            .into_iter()
            .find(|scheme| named.starts_with("//") && text[..start].ends_with(scheme));
        Some(Reference {
            start: start - scheme.map_or(0, str::len),
            issue: name
                .filter(|name| is_repository_name(name))
                .map(|name| format!("{}/{name}/issues/{number}", self.host)),
        })
    }
}

pub fn before_reference(before: &str) -> &str {
    let opening = |c: char| c.is_whitespace() || matches!(c, ':' | '*' | '_' | '(' | '[' | '<');
    let before = before
        .strip_suffix("](")
        .and_then(|link| link.rsplit_once('['))
        .map_or(before, |(before_link, _)| before_link)
        .trim_end_matches(opening);
    NOUNS
        .into_iter()
        .find_map(|noun| {
            before
                .strip_suffix(noun)
                .filter(|before| before.ends_with(opening))
        })
        .unwrap_or(before)
        .trim_end_matches(opening)
}
