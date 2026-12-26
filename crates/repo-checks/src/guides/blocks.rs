use instructions::CodeBlock;

const SHELLS: [&str; 5] = ["sh", "bash", "shell", "zsh", "fish"];
const SESSIONS: [&str; 5] = [
    "console",
    "terminal",
    "shell-session",
    "shellsession",
    "sh-session",
];
const PROMPT: &str = "$ ";
const BEGIN_MORE_THAN_A_COMMAND: [&str; 10] = [
    "for", "while", "until", "if", "case", "function", "select", "{", "(", "do",
];

#[derive(Debug, PartialEq, Eq)]
pub struct Typed {
    pub line: usize,
    pub command: String,
    pub comment: Option<String>,
}

pub fn typed_in(block: &CodeBlock) -> Vec<Typed> {
    let has_prompts = block
        .text
        .lines()
        .any(|line| line.trim_start().starts_with(PROMPT));
    let is_one = SHELLS.contains(&block.language.as_str())
        || (has_prompts
            && (block.language.is_empty() || SESSIONS.contains(&block.language.as_str())));
    if !is_one {
        return Vec::new();
    }
    commands(block, has_prompts).unwrap_or_default()
}

fn commands(block: &CodeBlock, has_prompts: bool) -> Option<Vec<Typed>> {
    let mut typed = Vec::new();
    let mut above: Option<String> = None;
    let mut lines = block.text.lines().enumerate();
    while let Some((at, line)) = lines.next() {
        let line = line.trim();
        let mut command = match line.strip_prefix(PROMPT) {
            Some(command) => command.trim().to_owned(),
            None if line.is_empty() || line.starts_with('#') || !has_prompts => line.to_owned(),
            None => continue,
        };
        while command.ends_with('\\') {
            command.pop();
            let (_, more) = lines.next()?;
            command = format!("{} {}", command.trim_end(), more.trim());
        }
        let (command, comment) = without_its_comment(&command)?;
        if command.is_empty() {
            above = comment;
            continue;
        }
        let first = command.split_whitespace().next().unwrap_or_default();
        if BEGIN_MORE_THAN_A_COMMAND.contains(&first) || command.contains("<<") {
            return None;
        }
        typed.push(Typed {
            line: block.line + at,
            command,
            comment: comment.or_else(|| above.clone()),
        });
    }
    Some(typed)
}

fn without_its_comment(line: &str) -> Option<(String, Option<String>)> {
    let mut quote = None;
    let mut before = ' ';
    let mut letters = line.char_indices();
    while let Some((at, letter)) = letters.next() {
        match quote {
            Some(opened) if opened == letter => quote = None,
            Some('"') | None if letter == '\\' => {
                letters.next();
            }
            Some(_) => {}
            None if letter == '\'' || letter == '"' => quote = Some(letter),
            None if letter == '#' && before.is_whitespace() => {
                let comment = line[at..].trim_start_matches('#').trim();
                let comment = (!comment.is_empty()).then(|| comment.to_owned());
                return Some((line[..at].trim().to_owned(), comment));
            }
            None => {}
        }
        before = letter;
    }
    quote.is_none().then(|| (line.trim().to_owned(), None))
}

#[cfg(test)]
mod tests {
    use instructions::CodeBlock;

    use super::typed_in;

    fn typed(language: &str, text: &str) -> Vec<(usize, String, Option<String>)> {
        let block = CodeBlock {
            line: 5,
            language: language.to_owned(),
            text: text.to_owned(),
        };
        typed_in(&block)
            .into_iter()
            .map(|typed| (typed.line, typed.command, typed.comment))
            .collect()
    }

    #[test]
    fn each_line_of_a_shell_block_is_a_command_with_the_comment_that_is_about_it() {
        let own = |line, command: &str, comment: Option<&str>| {
            (line, command.to_owned(), comment.map(str::to_owned))
        };
        assert_eq!(
            typed("sh", "# All\nx a '#1' # slow\nx b \\\n  --c\n\nx d#e\n"),
            [
                own(6, "x a '#1'", Some("slow")),
                own(7, "x b --c", Some("All")),
                own(10, "x d#e", None),
            ]
        );
        for language in ["console", "", "bash"] {
            let found = typed(language, "$ x a\nAll is well\n$ x b\n");
            assert_eq!(found, [own(5, "x a", None), own(7, "x b", None)]);
        }
        for (language, text) in [
            ("", "x a\n"),
            ("console", "x a\n"),
            ("js", "$ x\n"),
            ("sh", "for f in *; do\n  x $f\ndone\n"),
            ("sh", "x <<E\ny z\nE\n"),
            ("sh", "x 'a\ny z'\n"),
        ] {
            assert_eq!(typed(language, text), [], "{language} {text}");
        }
    }
}
