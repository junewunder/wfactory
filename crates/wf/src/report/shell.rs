use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(Word),
    Separator,
    Pipe,
    Redirect { op: String, takes_target: bool },
    Heredoc(usize),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Word {
    text: String,
    quoted: bool,
    literal: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Simple {
    words: Vec<Word>,
    heredoc: Option<String>,
    here_string: Option<String>,
    redirects: Vec<(String, Option<String>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipeline {
    pub text: String,
    pub commands: Vec<Simple>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineScript {
    pub interpreter: String,
    pub code: String,
}

struct Pending {
    delimiter: String,
    strip_tabs: bool,
    slot: usize,
}

struct Lexer {
    chars: Vec<char>,
    at: usize,
    tokens: Vec<Token>,
    bodies: Vec<String>,
    word: Option<Word>,
    pending: Vec<Pending>,
}

impl Lexer {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    fn word(&mut self) -> &mut Word {
        self.word.get_or_insert_with(Word::default)
    }

    fn end_word(&mut self) {
        if let Some(word) = self.word.take() {
            self.tokens.push(Token::Word(word));
        }
    }

    fn take_until(&mut self, close: char, escapes: bool) -> String {
        let mut text = String::new();
        while let Some(c) = self.peek(0) {
            self.at += 1;
            if c == close {
                break;
            }
            if escapes
                && c == '\\'
                && let Some(next) = self.peek(0)
            {
                self.at += 1;
                if !matches!(next, '"' | '\\' | '$' | '`') {
                    text.push('\\');
                }
                text.push(next);
                continue;
            }
            text.push(c);
        }
        text
    }

    fn take_substitution(&mut self) -> String {
        let mut text = String::from("$(");
        self.at += 2;
        let mut depth = 1;
        while let Some(c) = self.peek(0) {
            self.at += 1;
            text.push(c);
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        text
    }

    fn take_delimiter(&mut self) -> String {
        while matches!(self.peek(0), Some(' ' | '\t')) {
            self.at += 1;
        }
        let mut delimiter = String::new();
        while let Some(c) = self.peek(0) {
            match c {
                '\'' | '"' => {
                    self.at += 1;
                    delimiter.push_str(&self.take_until(c, false));
                }
                '\\' => self.at += 1,
                c if c.is_whitespace() || matches!(c, ';' | '&' | '|' | '<' | '>' | ')') => break,
                c => {
                    self.at += 1;
                    delimiter.push(c);
                }
            }
        }
        delimiter
    }

    fn read_bodies(&mut self) {
        for pending in std::mem::take(&mut self.pending) {
            let mut body = Vec::new();
            loop {
                if self.at >= self.chars.len() {
                    break;
                }
                let start = self.at;
                while self.peek(0).is_some_and(|c| c != '\n') {
                    self.at += 1;
                }
                let line: String = self.chars[start..self.at].iter().collect();
                if self.peek(0) == Some('\n') {
                    self.at += 1;
                }
                let line = if pending.strip_tabs {
                    line.trim_start_matches('\t').to_owned()
                } else {
                    line
                };
                if line == pending.delimiter {
                    break;
                }
                body.push(line);
            }
            if let Some(slot) = self.bodies.get_mut(pending.slot) {
                *slot = body.join("\n");
            }
        }
    }

    fn redirect(&mut self, fd: String) {
        let mut op = fd;
        let first = self.peek(0).unwrap_or('>');
        op.push(first);
        self.at += 1;
        if first == '<' && self.peek(0) == Some('<') {
            self.at += 1;
            if self.peek(0) == Some('<') {
                self.at += 1;
                self.tokens.push(Token::Redirect {
                    op: String::from("<<<"),
                    takes_target: true,
                });
                return;
            }
            let strip_tabs = self.peek(0) == Some('-');
            if strip_tabs {
                self.at += 1;
            }
            let delimiter = self.take_delimiter();
            let slot = self.bodies.len();
            self.bodies.push(String::new());
            self.pending.push(Pending {
                delimiter,
                strip_tabs,
                slot,
            });
            self.tokens.push(Token::Heredoc(slot));
            return;
        }
        if matches!(self.peek(0), Some('>' | '|')) && first == '>' {
            op.push('>');
            self.at += 1;
        }
        if self.peek(0) == Some('&') {
            op.push('&');
            self.at += 1;
            let mut target = String::new();
            while let Some(c) = self.peek(0).filter(|c| c.is_ascii_digit() || *c == '-') {
                target.push(c);
                self.at += 1;
            }
            if !target.is_empty() {
                op.push_str(&target);
                self.tokens.push(Token::Redirect {
                    op,
                    takes_target: false,
                });
                return;
            }
        }
        self.tokens.push(Token::Redirect {
            op,
            takes_target: true,
        });
    }

    fn run(mut self) -> (Vec<Token>, Vec<String>) {
        while let Some(c) = self.peek(0) {
            match c {
                '\n' => {
                    self.end_word();
                    self.at += 1;
                    self.tokens.push(Token::Separator);
                    self.read_bodies();
                }
                ' ' | '\t' | '\r' => {
                    self.end_word();
                    self.at += 1;
                }
                '\\' => {
                    self.at += 1;
                    match self.peek(0) {
                        Some('\n') => self.at += 1,
                        Some(next) => {
                            self.at += 1;
                            self.word().text.push(next);
                        }
                        None => {}
                    }
                }
                '\'' | '"' => {
                    self.at += 1;
                    let text = self.take_until(c, c == '"');
                    let word = self.word();
                    word.text.push_str(&text);
                    word.quoted = true;
                    word.literal |= c == '\'';
                }
                '`' => {
                    self.at += 1;
                    let text = self.take_until('`', false);
                    let word = self.word();
                    word.text.push('`');
                    word.text.push_str(&text);
                    word.text.push('`');
                }
                '$' if self.peek(1) == Some('(') => {
                    let text = self.take_substitution();
                    self.word().text.push_str(&text);
                }
                '#' if self.word.is_none() => {
                    while self.peek(0).is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                }
                ';' | '(' | ')' => {
                    self.end_word();
                    self.at += 1;
                    self.tokens.push(Token::Separator);
                }
                '&' if self.peek(1) == Some('>') => {
                    self.end_word();
                    self.at += 1;
                    self.redirect(String::from("&"));
                }
                '&' => {
                    self.end_word();
                    self.at += if self.peek(1) == Some('&') { 2 } else { 1 };
                    self.tokens.push(Token::Separator);
                }
                '|' if self.peek(1) == Some('|') => {
                    self.end_word();
                    self.at += 2;
                    self.tokens.push(Token::Separator);
                }
                '|' => {
                    self.end_word();
                    self.at += if self.peek(1) == Some('&') { 2 } else { 1 };
                    self.tokens.push(Token::Pipe);
                }
                '<' | '>' => {
                    let fd = match &self.word {
                        Some(word)
                            if !word.quoted
                                && !word.text.is_empty()
                                && word.text.chars().all(|c| c.is_ascii_digit()) =>
                        {
                            self.word.take().map(|word| word.text).unwrap_or_default()
                        }
                        _ => {
                            self.end_word();
                            String::new()
                        }
                    };
                    self.redirect(fd);
                }
                c => {
                    self.at += 1;
                    self.word().text.push(c);
                }
            }
        }
        self.end_word();
        self.read_bodies();
        (self.tokens, self.bodies)
    }
}

pub fn pipelines(command: &str) -> Vec<Pipeline> {
    let (tokens, bodies) = Lexer {
        chars: command.chars().collect(),
        at: 0,
        tokens: Vec::new(),
        bodies: Vec::new(),
        word: None,
        pending: Vec::new(),
    }
    .run();
    let mut found = Vec::new();
    let mut commands = vec![Simple::default()];
    let mut text: Vec<String> = Vec::new();
    let mut tokens = tokens.into_iter().peekable();
    let finish = |commands: &mut Vec<Simple>, text: &mut Vec<String>, found: &mut Vec<Pipeline>| {
        let taken: Vec<Simple> = std::mem::take(commands)
            .into_iter()
            .filter(|simple| !simple.words.is_empty())
            .collect();
        if !taken.is_empty() {
            found.push(Pipeline {
                text: text.join(" "),
                commands: taken,
            });
        }
        text.clear();
        commands.push(Simple::default());
    };
    while let Some(token) = tokens.next() {
        let Some(simple) = commands.last_mut() else {
            continue;
        };
        match token {
            Token::Word(word) => {
                text.push(shown(&word));
                simple.words.push(word);
            }
            Token::Separator => finish(&mut commands, &mut text, &mut found),
            Token::Pipe => {
                text.push(String::from("|"));
                commands.push(Simple::default());
            }
            Token::Heredoc(slot) => {
                text.push(String::from("<<EOF"));
                simple.heredoc = bodies.get(slot).cloned();
            }
            Token::Redirect { op, takes_target } => {
                let target = if takes_target {
                    match tokens.peek() {
                        Some(Token::Word(_)) => match tokens.next() {
                            Some(Token::Word(word)) => Some(word),
                            _ => None,
                        },
                        _ => None,
                    }
                } else {
                    None
                };
                text.push(match &target {
                    Some(word) => format!("{op}{}", shown(word)),
                    None => op.clone(),
                });
                if op == "<<<" {
                    simple.here_string = target.map(|word| word.text);
                } else {
                    simple.redirects.push((op, target.map(|word| word.text)));
                }
            }
        }
    }
    finish(&mut commands, &mut text, &mut found);
    found
}

fn shown(word: &Word) -> String {
    if word.quoted && word.text.chars().any(|c| c.is_whitespace() || c == '\'') {
        format!("{:?}", word.text)
    } else if word.quoted {
        format!("'{}'", word.text)
    } else {
        word.text.clone()
    }
}

fn is_assignment(word: &Word) -> bool {
    match word.text.split_once('=') {
        Some((name, _)) => {
            !name.is_empty()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !name.starts_with(|c: char| c.is_ascii_digit())
        }
        None => false,
    }
}

fn program_of(word: &Word) -> String {
    word.text
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(&word.text)
        .to_owned()
}

fn is_subcommand(word: &Word) -> bool {
    !word.quoted
        && word.text.starts_with(|c: char| c.is_ascii_lowercase())
        && word
            .text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn is_number(text: &str) -> bool {
    !text.is_empty()
        && text.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '+')
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | '+' | ':'))
        && text.chars().any(|c| c.is_ascii_digit())
}

fn placeholder(word: &Word) -> String {
    let text = &word.text;
    if word.quoted {
        return String::from("<str>");
    }
    if text.starts_with('-') && text.len() > 1 && !is_number(text) {
        return match text.split_once('=') {
            Some((flag, _)) => format!("{flag}=<v>"),
            None => text.clone(),
        };
    }
    if is_number(text) {
        String::from("<n>")
    } else if text.contains(['/', '.', '~', '*', '$']) {
        String::from("<path>")
    } else {
        String::from("<arg>")
    }
}

impl Simple {
    fn command_words(&self) -> &[Word] {
        let skip = self
            .words
            .iter()
            .take_while(|word| is_assignment(word))
            .count();
        &self.words[skip..]
    }

    pub fn program_and_arguments(&self) -> Vec<&str> {
        self.command_words()
            .iter()
            .map(|word| word.text.as_str())
            .collect()
    }

    pub fn shape(&self) -> String {
        let words = self.command_words();
        let mut parts: Vec<String> = Vec::new();
        let mut rest = words.iter();
        if let Some(program) = rest.next() {
            parts.push(program_of(program));
        }
        let mut rest = rest.peekable();
        if let Some(sub) = rest.peek()
            && is_subcommand(sub)
        {
            parts.push(sub.text.clone());
            rest.next();
        }
        for word in rest {
            let next = placeholder(word);
            if next.starts_with('<') && parts.last() == Some(&next) {
                continue;
            }
            parts.push(next);
        }
        if self.heredoc.is_some() {
            parts.push(String::from("<<EOF"));
        }
        if self.here_string.is_some() {
            parts.push(String::from("<<<<str>"));
        }
        for (op, target) in &self.redirects {
            parts.push(match target {
                Some(_) => format!("{op}<path>"),
                None => op.clone(),
            });
        }
        parts.join(" ")
    }

    pub fn inline_script(&self) -> Option<InlineScript> {
        let words = self.command_words();
        let program = program_of(words.first()?);
        let (interpreter, code_flags): (&str, &[&str]) = if program.starts_with("python")
            && program["python".len()..]
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.')
        {
            ("python", &["-c"])
        } else {
            match program.as_str() {
                "node" | "nodejs" => ("node", &["-e", "-p", "--eval", "--print"]),
                "ruby" => ("ruby", &["-e"]),
                "perl" => ("perl", &["-e", "-E"]),
                "php" => ("php", &["-r"]),
                _ => return None,
            }
        };
        let args = &words[1..];
        for (n, word) in args.iter().enumerate() {
            if code_flags.contains(&word.text.as_str()) {
                return args.get(n + 1).map(|code| InlineScript {
                    interpreter: interpreter.to_owned(),
                    code: code.text.clone(),
                });
            }
        }
        let first_operand = args
            .iter()
            .find(|word| !word.text.starts_with('-') || word.text == "-");
        let reads_stdin = first_operand.is_none_or(|word| word.text == "-");
        if !reads_stdin {
            return None;
        }
        self.heredoc
            .clone()
            .or_else(|| self.here_string.clone())
            .map(|code| InlineScript {
                interpreter: interpreter.to_owned(),
                code,
            })
    }

    pub fn reads(&self) -> Vec<String> {
        let words = self.command_words();
        let Some(program) = words.first().map(program_of) else {
            return Vec::new();
        };
        let args = &words[1..];
        let valued: &[&str] = match program.as_str() {
            "cat" | "less" | "bat" | "nl" => &[],
            "head" | "tail" => &["-n", "-c"],
            "sed" => &["-e", "-f", "-l"],
            _ => return Vec::new(),
        };
        if program == "sed" && !args.iter().any(|word| word.text == "-n") {
            return Vec::new();
        }
        let mut operands = Vec::new();
        let mut words = args.iter();
        while let Some(word) = words.next() {
            if valued.contains(&word.text.as_str()) {
                words.next();
            } else if !(word.text.starts_with('-') && word.text.len() > 1) {
                operands.push(word.text.clone());
            }
        }
        if program == "sed" && !args.iter().any(|word| word.text == "-e") && !operands.is_empty() {
            operands.remove(0);
        }
        operands.retain(|operand| operand != "-");
        operands
    }
}

const KEYWORDS_BEFORE_A_COMMAND: [&str; 10] = [
    "do", "then", "else", "if", "elif", "while", "until", "time", "{", "!",
];

fn substituted(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(['$', '`']) {
        let from = &rest[at..];
        let inside = if let Some(quoted) = from.strip_prefix('`') {
            quoted.split_once('`').map(|(inside, _)| inside)
        } else if from.starts_with("$((") {
            None
        } else {
            from.strip_prefix("$(").and_then(up_to_the_closing_paren)
        };
        match inside {
            Some(inside) => {
                found.push(inside.to_owned());
                let past_the_opening = if from.starts_with('`') { 1 } else { 2 };
                rest = &from[past_the_opening + inside.len() + 1..];
            }
            None => rest = &from[1..],
        }
    }
    found
}

fn up_to_the_closing_paren(text: &str) -> Option<&str> {
    let mut depth = 1;
    for (at, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(&text[..at]);
        }
    }
    None
}

const SHORT_SEARCH_FLAGS_TAKING_A_NUMBER: [char; 7] = ['A', 'B', 'C', 'm', 'j', 'M', 'd'];
const LONG_SEARCH_FLAGS_TAKING_A_NUMBER: [&str; 9] = [
    "--after-context",
    "--before-context",
    "--context",
    "--max-count",
    "--threads",
    "--max-columns",
    "--max-depth",
    "--maxdepth",
    "--depth",
];

fn is_flag(word: &Word) -> bool {
    !word.quoted && word.text.starts_with('-') && word.text.len() > 1
}

fn takes_the_next_number(flag: &Word) -> bool {
    if !is_flag(flag) {
        return false;
    }
    if flag.text.starts_with("--") {
        return LONG_SEARCH_FLAGS_TAKING_A_NUMBER.contains(&flag.text.as_str());
    }
    flag.text
        .ends_with(SHORT_SEARCH_FLAGS_TAKING_A_NUMBER.as_slice())
}

fn search_pattern(args: &[Word]) -> Option<&Word> {
    let mut before: Option<&Word> = None;
    args.iter().find(|word| {
        let is_a_flag_value = is_number(&word.text) && before.is_some_and(takes_the_next_number);
        before = Some(word);
        !is_flag(word) && !is_a_flag_value
    })
}

impl Simple {
    fn after_keywords(&self) -> &[Word] {
        let words = self.command_words();
        let skip = words
            .iter()
            .take_while(|word| KEYWORDS_BEFORE_A_COMMAND.contains(&word.text.as_str()))
            .count();
        &words[skip..]
    }

    pub fn program_and_arguments_after_keywords_and_assignments(&self) -> Vec<&str> {
        self.after_keywords()
            .iter()
            .skip_while(|word| is_assignment(word))
            .map(|word| word.text.as_str())
            .collect()
    }

    pub fn paths_named(&self) -> Vec<String> {
        let Some((program, args)) = self.after_keywords().split_first() else {
            return Vec::new();
        };
        let program = program_of(program);
        if matches!(program.as_str(), "echo" | "printf") {
            return Vec::new();
        }
        let (flags, mut operands): (Vec<&Word>, Vec<&Word>) =
            args.iter().partition(|word| is_flag(word));
        let takes_a_pattern = matches!(
            program.as_str(),
            "grep" | "egrep" | "fgrep" | "zgrep" | "rg" | "ag"
        );
        let pattern_in_a_flag = flags.iter().any(|word| {
            short_flag_has(word, 'e')
                || short_flag_has(word, 'f')
                || ["--regexp", "--file"]
                    .iter()
                    .any(|flag| word.text.starts_with(flag))
        });
        if takes_a_pattern
            && !pattern_in_a_flag
            && let Some(pattern) = search_pattern(args)
        {
            operands.retain(|word| !std::ptr::eq(*word, pattern));
        }
        flags
            .iter()
            .filter_map(|word| word.text.split_once('=').map(|(_, value)| value))
            .chain(operands.iter().map(|word| word.text.as_str()))
            .map(String::from)
            .collect()
    }

    pub fn changes_directory_to(&self) -> Option<String> {
        let (program, args) = self.after_keywords().split_first()?;
        if !matches!(program.text.as_str(), "cd" | "pushd") {
            return None;
        }
        let target = args
            .iter()
            .find(|word| word.text == "-" || !word.text.starts_with('-'));
        Some(target.map_or_else(|| String::from("~"), |word| word.text.clone()))
    }

    pub fn shell_variables_set(&self) -> Vec<(String, String)> {
        let assigned = match self.after_keywords().split_first() {
            None => self.words.as_slice(),
            Some((program, args)) if program.text == "export" => args,
            Some(_) => return Vec::new(),
        };
        assigned
            .iter()
            .filter(|word| is_assignment(word))
            .filter_map(|word| word.text.split_once('='))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect()
    }

    pub fn substitutions(&self) -> Vec<Pipeline> {
        self.words
            .iter()
            .filter(|word| !word.literal)
            .flat_map(|word| substituted(&word.text))
            .flat_map(|command| pipelines(&command))
            .collect()
    }
}

pub const SCRIPT_WRITES: [&str; 8] = [
    ".write_text(",
    ".write_bytes(",
    "writeFileSync(",
    "appendFileSync(",
    "File.write(",
    "shutil.copy",
    "os.remove(",
    "unlinkSync(",
];
pub const OPEN_WRITE_MODES: [&str; 10] = ["w", "wb", "wt", "w+", "a", "ab", "a+", "x", "r+", "rb+"];

fn in_work_tree(path: &str, workspace: Option<&Path>) -> bool {
    if path.starts_with("/dev/") || path.starts_with("&") {
        return false;
    }
    if !path.starts_with('/') && !path.starts_with('~') {
        return true;
    }
    workspace.is_none_or(|workspace| Path::new(path).starts_with(workspace))
}

fn script_writes(code: &str) -> bool {
    SCRIPT_WRITES.iter().any(|call| code.contains(call))
        || code.match_indices("open(").any(|(at, _)| {
            let call = &code[at..];
            let end = call.find(')').unwrap_or(call.len());
            OPEN_WRITE_MODES.iter().any(|mode| {
                call[..end].contains(&format!("'{mode}'"))
                    || call[..end].contains(&format!("\"{mode}\""))
            })
        })
}

fn short_flag_has(word: &Word, letter: char) -> bool {
    !word.quoted
        && word.text.starts_with('-')
        && !word.text.starts_with("--")
        && word
            .text
            .chars()
            .skip(1)
            .take_while(|c| c.is_ascii_alphabetic())
            .any(|c| c == letter)
}

impl Simple {
    fn operands(&self) -> Vec<&Word> {
        self.command_words()
            .iter()
            .skip(1)
            .filter(|word| word.quoted || !(word.text.starts_with('-') && word.text.len() > 1))
            .collect()
    }

    pub fn writes_file(&self, workspace: Option<&Path>) -> bool {
        let redirected = self.redirects.iter().any(|(op, target)| {
            op.contains('>')
                && target
                    .as_deref()
                    .is_some_and(|path| in_work_tree(path, workspace))
        });
        if redirected {
            return true;
        }
        let words = self.command_words();
        let Some(program) = words.first().map(program_of) else {
            return false;
        };
        let args = &words[1..];
        if program == "perl" && args.iter().any(|word| short_flag_has(word, 'i')) {
            return true;
        }
        if let Some(script) = self.inline_script() {
            return script_writes(&script.code);
        }
        let operands = self.operands();
        let any_inside =
            |paths: &[&Word]| paths.iter().any(|word| in_work_tree(&word.text, workspace));
        match program.as_str() {
            "tee" | "rm" | "touch" => any_inside(&operands),
            "cp" | "mv" | "install" => {
                operands.len() > 1 && any_inside(&operands[operands.len() - 1..])
            }
            "sed" => args
                .iter()
                .any(|word| short_flag_has(word, 'i') || word.text.starts_with("--in-place")),
            "patch" => true,
            "git" => {
                operands.first().is_some_and(|sub| sub.text == "apply")
                    && !args.iter().any(|word| {
                        matches!(word.text.as_str(), "--check" | "--stat" | "--numstat")
                    })
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmitCommand(Vec<String>);

impl SubmitCommand {
    pub fn as_logged(logged: &str) -> Option<SubmitCommand> {
        let words: Vec<String> = pipelines(logged)
            .into_iter()
            .next()?
            .commands
            .into_iter()
            .next()?
            .command_words()
            .iter()
            .map(|word| word.text.clone())
            .collect();
        (!words.is_empty()).then_some(SubmitCommand(words))
    }

    pub fn runs(&self, pipeline: &Pipeline) -> bool {
        pipeline.commands.first().is_some_and(|simple| {
            let words = simple.command_words();
            words.len() >= self.0.len()
                && words
                    .iter()
                    .zip(&self.0)
                    .all(|(word, said)| &word.text == said)
        })
    }
}

pub fn writes_file(command: &str, workspace: Option<&Path>) -> bool {
    pipelines(command).iter().any(|pipeline| {
        pipeline
            .commands
            .iter()
            .any(|simple| simple.writes_file(workspace))
    })
}

pub fn normalize_code(code: &str, interpreter: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    let hash_comments = interpreter != "node";
    let slash_comments = matches!(interpreter, "node" | "php");
    let mut out = String::new();
    let mut at = 0;
    let mut space = false;
    let push = |out: &mut String, space: &mut bool, text: &str| {
        if *space && !out.is_empty() {
            out.push(' ');
        }
        *space = false;
        out.push_str(text);
    };
    while let Some(&c) = chars.get(at) {
        let next = chars.get(at + 1).copied();
        if c.is_whitespace() {
            space = true;
            at += 1;
        } else if (hash_comments && c == '#') || (slash_comments && c == '/' && next == Some('/')) {
            while chars.get(at).is_some_and(|c| *c != '\n') {
                at += 1;
            }
            space = true;
        } else if matches!(c, '\'' | '"' | '`') {
            let triple = chars.get(at + 1) == Some(&c) && chars.get(at + 2) == Some(&c);
            at += if triple { 3 } else { 1 };
            loop {
                match chars.get(at) {
                    None => break,
                    Some('\\') => at += 2,
                    Some(found) if *found == c => {
                        if !triple {
                            at += 1;
                            break;
                        }
                        if chars.get(at + 1) == Some(&c) && chars.get(at + 2) == Some(&c) {
                            at += 3;
                            break;
                        }
                        at += 1;
                    }
                    Some(_) => at += 1,
                }
            }
            push(&mut out, &mut space, "<str>");
        } else if c.is_ascii_digit()
            && !out
                .chars()
                .last()
                .is_some_and(|last| !space && (last.is_alphanumeric() || last == '_'))
        {
            while chars
                .get(at)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '_')
            {
                at += 1;
            }
            push(&mut out, &mut space, "<n>");
        } else {
            let mut text = String::new();
            text.push(c);
            push(&mut out, &mut space, &text);
            at += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{normalize_code, pipelines};

    fn shapes(command: &str) -> Vec<String> {
        pipelines(command)
            .iter()
            .map(|pipeline| {
                pipeline
                    .commands
                    .iter()
                    .map(super::Simple::shape)
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .collect()
    }

    #[test]
    fn a_command_keeps_its_program_subcommand_and_flags_and_hides_its_arguments() {
        assert_eq!(
            shapes("cargo test -p lane --test run"),
            ["cargo test -p <arg> --test <arg>"]
        );
        assert_eq!(
            shapes("/usr/bin/git log --oneline -5"),
            ["git log --oneline <n>"]
        );
        assert_eq!(
            shapes("cat src/a.rs tests/b.rs"),
            shapes("cat src/other.rs"),
            "a run of paths is one placeholder"
        );
        assert_eq!(
            shapes("git diff --stat=40 HEAD~1"),
            ["git diff --stat=<v> <path>"]
        );
        assert_ne!(shapes("git status"), shapes("git log"));
        assert_eq!(
            shapes("RUST_LOG=debug cargo run"),
            shapes("cargo run"),
            "variables set for one run are not part of its shape"
        );
    }

    #[test]
    fn a_line_splits_at_and_or_and_semicolons_and_keeps_pipes_together() {
        assert_eq!(
            shapes("cd /work && grep -rn 'fn main' src | head -n 20; echo done"),
            [
                "cd <path>",
                "grep -rn <str> <arg> | head -n <n>",
                "echo done"
            ]
        );
        assert_eq!(
            shapes("make 2>&1 > out.log || true"),
            ["make 2>&1 ><path>", "true"]
        );
    }

    #[test]
    fn a_heredoc_body_belongs_to_its_command_and_its_lines_are_not_commands() {
        let found =
            pipelines("python3 - <<'EOF'\nimport json\nprint(json.load(open('x')))\nEOF\nls");
        assert_eq!(found.len(), 2);
        let script = found[0].commands[0].inline_script().unwrap();
        assert_eq!(script.interpreter, "python");
        assert_eq!(script.code, "import json\nprint(json.load(open('x')))");
        assert_eq!(found[1].commands[0].shape(), "ls");
    }

    #[test]
    fn an_interpreter_given_code_inline_is_a_script_and_one_given_a_file_is_not() {
        let script = |command: &str| {
            pipelines(command)
                .first()
                .and_then(|pipeline| pipeline.commands[0].inline_script())
        };
        assert_eq!(script("python -c 'print(1)'").unwrap().code, "print(1)");
        assert_eq!(
            script("node -e \"console.log(2)\"").unwrap().interpreter,
            "node"
        );
        assert_eq!(
            script("python3.12 <<EOF\nprint(3)\nEOF").unwrap().code,
            "print(3)"
        );
        assert!(script("python3 -m unittest -v tests/test_a.py").is_none());
        assert!(script("python3 tool.py <<EOF\nx\nEOF").is_none());
        assert!(script("cat <<EOF\nnot code\nEOF").is_none());
    }

    #[test]
    fn code_differing_only_in_literals_whitespace_and_comments_normalizes_alike() {
        let one = normalize_code(
            "import json\n# look at unit 12\nd = json.load(open('a.json'))\nprint(d['x'][12])",
            "python",
        );
        let two = normalize_code(
            "import json\nd = json.load(open(\"b.json\"))\n\n  print(d[\"y\"][3])",
            "python",
        );
        assert_eq!(one, two);
        assert_eq!(
            one,
            "import json d = json.load(open(<str>)) print(d[<str>][<n>])"
        );
        assert_ne!(one, normalize_code("import csv", "python"));
        assert_eq!(normalize_code("x2 = 2", "python"), "x2 = <n>");
        assert_eq!(
            normalize_code("s = \"\"\"a\nb\"\"\"", "python"),
            "s = <str>"
        );
    }

    #[test]
    fn a_redirect_into_the_work_tree_writes_and_one_to_dev_null_or_a_stream_does_not() {
        let writes = |command: &str| super::writes_file(command, None);
        assert!(writes("cat >src/toy/x.py <<'EOF'\nx = 1\nEOF"));
        assert!(writes("echo hi >> notes.txt"));
        assert!(writes("make &> build.log"));
        assert!(writes("make 2> errors.txt"));
        assert!(!writes("ls missing 2>/dev/null"));
        assert!(!writes("make 2>&1 | tail"));
        assert!(!writes("make > /dev/null"));
        assert!(!writes("make &>/dev/null"));
        assert!(!writes("echo 'a > b.txt'"));
        assert!(!writes("grep -c \">\" src/lib.rs"));
    }

    #[test]
    fn a_redirect_outside_a_known_work_tree_does_not_write_in_it() {
        let work = std::path::Path::new("/w/t1");
        assert!(super::writes_file(
            "cat > /w/t1/src/a.py <<EOF\nx\nEOF",
            Some(work)
        ));
        assert!(!super::writes_file(
            "cat > /tmp/scratch.txt <<EOF\nx\nEOF",
            Some(work)
        ));
        assert!(super::writes_file("echo x > src/a.py", Some(work)));
    }

    #[test]
    fn tee_sed_i_perl_i_cp_mv_rm_and_patches_write() {
        let writes = |command: &str| super::writes_file(command, None);
        assert!(writes("echo x | tee src/a.py"));
        assert!(!writes("make | tee /dev/null"));
        assert!(writes("sed -i 's/a/b/' src/a.py"));
        assert!(writes("sed -E -i.bak 's/a/b/' src/a.py"));
        assert!(writes("sed --in-place 's/a/b/' src/a.py"));
        assert!(!writes("sed -n '1,5p' src/a.py"));
        assert!(!writes("sed 's/i/j/' src/a.py"));
        assert!(writes("perl -pi -e 's/a/b/' src/a.py"));
        assert!(!writes("perl -ne 'print' src/a.py"));
        assert!(writes("cp /tmp/a.py src/a.py"));
        assert!(!writes("cp src/a.py /dev/null"));
        assert!(writes("mv src/a.py src/b.py"));
        assert!(writes("rm -f src/a.py"));
        assert!(writes("git apply fix.patch"));
        assert!(!writes("git apply --check fix.patch"));
        assert!(!writes("git status"));
        assert!(writes("patch -p1 < fix.patch"));
    }

    #[test]
    fn an_inline_script_that_opens_a_file_for_writing_writes() {
        let writes = |command: &str| super::writes_file(command, None);
        assert!(writes(
            "python3 - <<'EOF'\nopen('src/a.py', 'w').write('x')\nEOF"
        ));
        assert!(writes(
            "python3 -c \"open('a', mode=\\\"a\\\").write('x')\""
        ));
        assert!(writes(
            "python3 <<EOF\nfrom pathlib import Path\nPath('a').write_text('x')\nEOF"
        ));
        assert!(writes("node -e \"require('fs').writeFileSync('a', 'x')\""));
        assert!(!writes(
            "python3 - <<'EOF'\nprint(open('src/a.py').read())\nEOF"
        ));
        assert!(!writes(
            "python3 -c \"import json; print(json.load(open('a.json')))\""
        ));
    }

    #[test]
    fn cat_head_tail_and_sed_n_read_their_file_operands() {
        let reads = |command: &str| {
            pipelines(command)
                .iter()
                .flat_map(|pipeline| pipeline.commands.iter().flat_map(super::Simple::reads))
                .collect::<Vec<_>>()
        };
        assert_eq!(reads("cat a.rs b.rs"), ["a.rs", "b.rs"]);
        assert_eq!(reads("head -n 40 src/lib.rs"), ["src/lib.rs"]);
        assert_eq!(reads("sed -n '10,20p' src/main.rs"), ["src/main.rs"]);
        assert_eq!(reads("sed -i 's/a/b/' src/main.rs"), Vec::<String>::new());
        assert_eq!(reads("cat > out.txt <<EOF\nx\nEOF"), Vec::<String>::new());
        assert_eq!(reads("git log | tail -5"), Vec::<String>::new());
    }

    #[test]
    fn a_command_names_its_operands_and_flag_values_but_not_a_pattern_or_printed_text() {
        let named = |command: &str| pipelines(command)[0].commands[0].paths_named();
        assert_eq!(named("ls -t out"), ["out"]);
        assert_eq!(named("tool --in=out x"), ["out", "x"]);
        assert_eq!(named("grep -rn -A 3 FAILED out"), ["3", "out"]);
        assert_eq!(named("grep -rn 463 out"), ["out"]);
        assert_eq!(named("grep -rl \"65\" out"), ["out"]);
        assert_eq!(named("grep -rnA 3 463 out"), ["3", "out"]);
        assert_eq!(named("grep -rn -A3 463 out"), ["out"]);
        assert_eq!(named("rg --max-depth 1 101 out"), ["1", "out"]);
        assert_eq!(named("grep -rne FAILED out"), ["FAILED", "out"]);
        assert_eq!(named("rg out"), Vec::<String>::new());
        assert_eq!(named("echo out"), Vec::<String>::new());
        assert_eq!(named("do cat out"), ["out"]);
    }

    #[test]
    fn a_substituted_command_is_read_unless_single_quotes_keep_it_as_text() {
        let inside = |command: &str| -> Vec<String> {
            pipelines(command)[0].commands[0]
                .substitutions()
                .into_iter()
                .map(|pipeline| pipeline.text)
                .collect()
        };
        assert_eq!(
            inside("tail $(ls -t out | head -1)"),
            ["ls -t out | head -1"]
        );
        assert_eq!(inside("tail \"$(ls \"out\")\""), ["ls out"]);
        assert_eq!(inside("X=`ls out`"), ["ls out"]);
        assert_eq!(inside("echo '$(ls out)'"), Vec::<String>::new());
        assert_eq!(inside("echo $((1 + 2)) $("), Vec::<String>::new());
    }
}
