#[derive(Debug, Clone, Copy)]
pub struct Flags {
    pub text: &'static [&'static str],
    pub file: &'static [&'static str],
    pub other_with_a_value: &'static [&'static str],
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Read {
    pub texts: Vec<(&'static str, String)>,
    pub files: Vec<String>,
    pub others: Vec<(&'static str, String)>,
    pub alone: Vec<String>,
    pub operands: Vec<String>,
}

impl Flags {
    fn takes_a_value(&self, flag: &str) -> Option<&'static str> {
        [self.text, self.file, self.other_with_a_value]
            .into_iter()
            .flatten()
            .find(|known| **known == flag)
            .copied()
    }

    fn keep(&self, read: &mut Read, flag: &'static str, value: String) {
        if self.text.contains(&flag) {
            read.texts.push((flag, value));
        } else if self.file.contains(&flag) {
            read.files.push(value);
        } else {
            read.others.push((flag, value));
        }
    }

    pub fn read(&self, args: &[String]) -> Read {
        let mut read = Read::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if arg == "--" {
                read.operands.extend(args.by_ref().cloned());
            } else if arg.starts_with("--") {
                let (name, value) = match arg.split_once('=') {
                    Some((name, value)) => (name, Some(value.to_owned())),
                    None => (arg.as_str(), None),
                };
                match self.takes_a_value(name) {
                    Some(flag) => {
                        if let Some(value) = value.or_else(|| args.next().cloned()) {
                            self.keep(&mut read, flag, value);
                        }
                    }
                    None => read.alone.push(name.to_owned()),
                }
            } else if let Some(letters) = arg.strip_prefix('-').filter(|rest| !rest.is_empty()) {
                for (at, letter) in letters.char_indices() {
                    let name = format!("-{letter}");
                    let Some(flag) = self.takes_a_value(&name) else {
                        read.alone.push(name);
                        continue;
                    };
                    let rest = &letters[at + letter.len_utf8()..];
                    let rest = rest.strip_prefix('=').unwrap_or(rest);
                    let value = if rest.is_empty() {
                        args.next().cloned()
                    } else {
                        Some(rest.to_owned())
                    };
                    if let Some(value) = value {
                        self.keep(&mut read, flag, value);
                    }
                    break;
                }
            } else {
                read.operands.push(arg.clone());
            }
        }
        read
    }
}

impl Read {
    pub fn other(&self, flags: &[&str]) -> Option<&str> {
        let mut given = self.others.iter().rev();
        given
            .find(|(flag, _)| flags.contains(flag))
            .map(|(_, value)| value.as_str())
    }

    pub fn has(&self, flags: &[&str]) -> bool {
        self.alone.iter().any(|flag| flags.contains(&flag.as_str()))
    }
}
