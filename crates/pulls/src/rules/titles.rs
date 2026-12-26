use serde::Serialize;

use crate::rules::{Share, too_few};
use crate::text::one_line;

const TYPES: [&str; 21] = [
    "build", "bugfix", "chore", "ci", "deps", "doc", "docs", "feat", "feature", "fix", "hotfix",
    "perf", "refactor", "release", "revert", "security", "style", "test", "tests", "types", "wip",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleForm {
    Type,
    Area,
    Bracket,
    Ticket,
    Emoji,
    Plain,
}

impl TitleForm {
    const ALL: [TitleForm; 6] = [
        TitleForm::Type,
        TitleForm::Area,
        TitleForm::Bracket,
        TitleForm::Ticket,
        TitleForm::Emoji,
        TitleForm::Plain,
    ];

    pub fn human(self) -> &'static str {
        match self {
            TitleForm::Type => "`type: …`",
            TitleForm::Area => "`area: …`",
            TitleForm::Bracket => "`[area] …`",
            TitleForm::Ticket => "an issue's key or number first, as in `ABC-123: …` or `#12 …`",
            TitleForm::Emoji => "an emoji first",
            TitleForm::Plain => "plain words with no prefix",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WithForm {
    pub form: TitleForm,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Titles {
    pub counted: usize,
    pub one_form: Option<TitleForm>,
    pub forms: Vec<WithForm>,
    pub with_scope: usize,
    pub types: Vec<String>,
}

struct Typed<'t> {
    name: &'t str,
    scoped: bool,
}

fn is_one_word(name: &str) -> bool {
    name.chars().any(char::is_alphabetic)
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "_-".contains(c))
}

fn typed(title: &str) -> Option<Typed<'_>> {
    let (prefix, _) = title.split_once(": ")?;
    let prefix = prefix.strip_suffix('!').unwrap_or(prefix);
    let (name, scoped) = match prefix.split_once('(') {
        Some((name, scope)) => (
            name,
            scope.strip_suffix(')').map(|scope| !scope.is_empty())?,
        ),
        None => (prefix, false),
    };
    let is_known = TYPES.iter().any(|known| known.eq_ignore_ascii_case(name));
    (is_known || (scoped && is_one_word(name))).then_some(Typed { name, scoped })
}

fn is_an_issues_key(word: &str) -> bool {
    let word = word.trim_end_matches(':');
    let word = word
        .strip_prefix('[')
        .and_then(|word| word.strip_suffix(']'))
        .unwrap_or(word);
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    match (word.strip_prefix('#'), word.split_once('-')) {
        (Some(number), _) => digits(number),
        (None, Some((project, number))) => {
            let upper = project
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
            project.len() > 1 && (upper || project == "gh") && digits(number)
        }
        (None, None) => false,
    }
}

fn is_an_area(prefix: &str) -> bool {
    prefix.split(", ").all(|area| {
        area.chars().any(char::is_alphanumeric)
            && area
                .chars()
                .all(|c| c.is_alphanumeric() || "_-./*,{}()@+!".contains(c))
    })
}

fn starts_with_an_emoji(title: &str) -> bool {
    let named = title
        .strip_prefix(':')
        .and_then(|rest| rest.split_once(':'));
    named.is_some_and(|(name, _)| {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_+-".contains(c))
    }) || title
        .chars()
        .next()
        .is_some_and(|first| first >= '\u{203c}' && !first.is_alphanumeric())
}

fn form_of(title: &str) -> TitleForm {
    let title = title.trim();
    let first = title.split_whitespace().next().unwrap_or_default();
    if typed(title).is_some() {
        TitleForm::Type
    } else if is_an_issues_key(first) {
        TitleForm::Ticket
    } else if title.starts_with('[') && title.contains(']') {
        TitleForm::Bracket
    } else if starts_with_an_emoji(title) {
        TitleForm::Emoji
    } else if title
        .split_once(": ")
        .is_some_and(|(prefix, _)| is_an_area(prefix))
    {
        TitleForm::Area
    } else {
        TitleForm::Plain
    }
}

fn without_its_form(title: &str) -> &str {
    let title = title.trim();
    let cut = match form_of(title) {
        TitleForm::Type | TitleForm::Area => title.split_once(": "),
        TitleForm::Bracket => title.split_once(']'),
        TitleForm::Ticket | TitleForm::Emoji => title.split_once(' '),
        TitleForm::Plain => None,
    };
    cut.map(|(_, rest)| rest.trim())
        .filter(|rest| !rest.is_empty())
        .unwrap_or(title)
}

impl Titles {
    pub fn counted<'t>(titles: impl Iterator<Item = &'t str>) -> Titles {
        let titles: Vec<&str> = titles.map(str::trim).collect();
        let mut forms: Vec<WithForm> = TitleForm::ALL
            .into_iter()
            .map(|form| WithForm {
                form,
                count: titles.iter().filter(|title| form_of(title) == form).count(),
            })
            .filter(|with| with.count > 0)
            .collect();
        forms.sort_by_key(|with| std::cmp::Reverse(with.count));
        let typed: Vec<Typed<'_>> = titles.iter().filter_map(|title| typed(title)).collect();
        let mut types: Vec<String> = typed.iter().map(|typed| typed.name.to_owned()).collect();
        types.sort();
        types.dedup();
        Titles {
            counted: titles.len(),
            one_form: forms
                .first()
                .filter(|with| {
                    Share {
                        count: with.count,
                        of: titles.len(),
                    }
                    .is_a_habit()
                })
                .map(|with| with.form),
            with_scope: typed.iter().filter(|typed| typed.scoped).count(),
            forms,
            types,
        }
    }

    pub fn asks_nothing(&self) -> bool {
        too_few(self.counted) || self.one_form == Some(TitleForm::Plain)
    }

    pub fn misfit(&self, title: &str) -> Option<String> {
        let form = self.one_form.filter(|form| *form != form_of(title))?;
        let count = self.forms.first().map_or(0, |with| with.count);
        Some(format!(
            "the title does not have the form of this repository's titles, {}, which {count} of the latest {} have: for example `{}`",
            form.human(),
            self.counted,
            self.example(form, without_its_form(title))
        ))
    }

    fn example(&self, form: TitleForm, title: &str) -> String {
        let title = one_line(title);
        match form {
            TitleForm::Type => {
                let usual = ["fix", "feat"]
                    .into_iter()
                    .find(|usual| self.types.iter().any(|used| used == usual));
                let used = usual.or(self.types.first().map(String::as_str));
                let used = one_line(used.unwrap_or("fix"));
                match self.with_scope == self.counted {
                    true => format!("{used}(area): {title}"),
                    false => format!("{used}: {title}"),
                }
            }
            TitleForm::Area => format!("area: {title}"),
            TitleForm::Bracket => format!("[area] {title}"),
            TitleForm::Ticket => format!("ABC-123: {title}"),
            TitleForm::Emoji => format!(":bug: {title}"),
            TitleForm::Plain => title,
        }
    }

    pub fn human(&self) -> String {
        let all = self.counted;
        if too_few(all) {
            return format!("too few were merged to tell a form: {all}");
        }
        let Some(first) = self.forms.first().filter(|_| self.one_form.is_some()) else {
            let forms: Vec<String> = self
                .forms
                .iter()
                .map(|with| format!("{} of {all} have {}", with.count, with.form.human()))
                .collect();
            return format!("there is no one form: {}", forms.join(", "));
        };
        let count = first.count;
        let form = first.form.human();
        if first.form != TitleForm::Type {
            return format!("{form}, in {count} of {all}");
        }
        let types: Vec<String> = self.types.iter().map(|name| one_line(name)).collect();
        let types = types.join(", ");
        match self.with_scope {
            0 => format!("{form}, in {count} of {all}. Types used: {types}"),
            scoped if scoped == count => {
                format!("`type(scope): …`, in {count} of {all}. Types used: {types}")
            }
            scoped => format!(
                "{form}, in {count} of {all}, {scoped} of them with a scope as in `type(scope): …`. Types used: {types}"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_goes_by_what_it_starts_with() {
        for (title, form) in [
            ("fix(web): keep the lamp lit", TitleForm::Type),
            ("feat!: drop the old lamp", TitleForm::Type),
            ("Docs: name the lamp", TitleForm::Type),
            ("infra(web): keep the lamp lit", TitleForm::Type),
            ("i18n(app)!: name the lamp", TitleForm::Type),
            ("infra: keep the lamp lit", TitleForm::Area),
            ("infra(): keep the lamp lit", TitleForm::Area),
            ("net/http(client): close the body", TitleForm::Area),
            ("net/http: close the body", TitleForm::Area),
            ("cmd/go, runtime: start faster", TitleForm::Area),
            ("[web] keep the lamp lit", TitleForm::Bracket),
            ("LAMP-12: keep it lit", TitleForm::Ticket),
            ("[LAMP-12] keep it lit", TitleForm::Ticket),
            ("gh-1234: keep it lit", TitleForm::Ticket),
            ("#12 keep it lit", TitleForm::Ticket),
            (":bug: keep it lit", TitleForm::Emoji),
            ("🐛 keep it lit", TitleForm::Emoji),
            ("Keep the lamp lit", TitleForm::Plain),
            ("Why it broke: the lamp", TitleForm::Plain),
            ("Élan for the lamp", TitleForm::Plain),
        ] {
            assert_eq!(form_of(title), form, "{title}");
        }
    }
}
