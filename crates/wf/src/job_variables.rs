use std::collections::BTreeMap;
use std::env::VarError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobVariables {
    pub(crate) job: String,
    pub(crate) needs: Vec<String>,
    pub(crate) takes: Vec<String>,
}

pub(crate) type Variables = BTreeMap<String, String>;

impl JobVariables {
    pub fn of(job: &str) -> JobVariables {
        JobVariables {
            job: job.to_owned(),
            needs: Vec::new(),
            takes: Vec::new(),
        }
    }

    pub fn needs<N: Into<String>>(mut self, names: impl IntoIterator<Item = N>) -> JobVariables {
        self.needs.extend(names.into_iter().map(Into::into));
        self
    }

    pub fn takes<N: Into<String>>(mut self, names: impl IntoIterator<Item = N>) -> JobVariables {
        self.takes.extend(names.into_iter().map(Into::into));
        self
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &String> {
        self.needs.iter().chain(&self.takes)
    }

    pub(crate) fn read(
        &self,
        from: impl Fn(&str) -> Result<String, VarError>,
    ) -> Result<Variables, String> {
        let from = |name: &str| match from(name) {
            Ok(value) if is_its_own_name(&value, name) => Err(VarError::NotPresent),
            read => read,
        };
        let needed = read_all(&self.needs, from).map_err(|unread| {
            format!(
                "the job {} is not started: {}. wf takes them from the environment of its tool server, which is that of the app this session runs in, so a variable set in the session's shell does not count. Tell the person, who sets them where the app starts and starts the session again",
                self.job,
                unread.in_words("it needs")
            )
        })?;
        let there: Vec<String> = self
            .takes
            .iter()
            .filter(|name| from(name) != Err(VarError::NotPresent))
            .cloned()
            .collect();
        let mut variables = read_all(&there, from).map_err(|unread| {
            format!(
                "the job {} is not started: {}",
                self.job,
                unread.in_words("it takes")
            )
        })?;
        variables.extend(needed);
        Ok(variables)
    }

    fn in_words(&self) -> String {
        let of = |verb: &str, names: &[String], end: &str| {
            (!names.is_empty()).then(|| format!("{verb} {}{end}", names.join(", ")))
        };
        let said = [
            of("needs", &self.needs, ""),
            of("takes", &self.takes, " if set"),
        ];
        format!(
            "{} {}",
            self.job,
            said.into_iter().flatten().collect::<Vec<_>>().join(" and ")
        )
    }
}

fn is_its_own_name(value: &str, name: &str) -> bool {
    value.strip_prefix('$') == Some(name)
}

pub(crate) fn of_the_jobs(declared: &[JobVariables], jobs: &[&str]) -> String {
    let said: Vec<String> = declared
        .iter()
        .filter(|of| jobs.contains(&of.job.as_str()) && of.names().next().is_some())
        .map(JobVariables::in_words)
        .collect();
    match said.as_slice() {
        [] => String::new(),
        said => format!(
            " Variables handed on from the environment of this tool server: {}. A start without a needed one is refused.",
            said.join("; ")
        ),
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Unread {
    not_set: Vec<String>,
    not_text: Vec<String>,
}

impl Unread {
    fn in_words(&self, wanted: &str) -> String {
        let of = |names: &[String], what: &str| {
            let is = if names.len() == 1 { "is" } else { "are" };
            (!names.is_empty()).then(|| format!("{wanted} {}, which {is} {what}", names.join(", ")))
        };
        let said = [
            of(&self.not_set, "not set"),
            of(&self.not_text, "set to bytes that are not UTF-8 text"),
        ];
        said.into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", and ")
    }
}

fn read_all(
    names: &[String],
    from: impl Fn(&str) -> Result<String, VarError>,
) -> Result<Variables, Unread> {
    let mut variables = Variables::new();
    let mut unread = Unread::default();
    for name in names {
        match from(name) {
            Ok(value) => {
                variables.insert(name.clone(), value);
            }
            Err(VarError::NotPresent) => unread.not_set.push(name.clone()),
            Err(VarError::NotUnicode(_)) => unread.not_text.push(name.clone()),
        }
    }
    if unread == Unread::default() {
        Ok(variables)
    } else {
        Err(unread)
    }
}

pub(crate) fn passed_from_the_shell(
    names: &[String],
    given: &[(String, String)],
    command: &[String],
    from: impl Fn(&str) -> Result<String, VarError>,
) -> Result<Variables, String> {
    if let Some(both) = names
        .iter()
        .find(|name| given.iter().any(|(given, _)| given == *name))
    {
        return Err(format!(
            "--env and --pass both name {both}, so it is unclear which value the job gets: keep one of them"
        ));
    }
    read_all(names, from).map_err(|unread| {
        format!(
            "the job {} is not started: {}. Set and export it in this shell, or leave its --pass out",
            os::logged_argv(command),
            unread.in_words("--pass names")
        )
    })
}

pub(crate) fn refused_name(name: &str) -> Option<String> {
    let mut letters = name.chars();
    let is_a_name = letters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && letters.all(|rest| rest.is_ascii_alphanumeric() || rest == '_');
    if !is_a_name {
        return Some(String::from(
            "this takes the name of a variable alone, in letters, digits and _, such as TOKEN, and never its value",
        ));
    }
    os::PROMISE_ENV.contains(&name).then(|| {
        format!("wf sets {name} itself for every job, so no other value of it can be passed")
    })
}

#[cfg(test)]
mod tests {
    use std::env::VarError;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    use super::*;

    fn shell(name: &str) -> Result<String, VarError> {
        match name {
            "TOKEN" => Ok(String::from("made-up")),
            "EMPTY" => Ok(String::new()),
            "UNFILLED" => Ok(String::from("$UNFILLED")),
            "BYTES" => Err(VarError::NotUnicode(OsString::from_vec(vec![0xff]))),
            _ => Err(VarError::NotPresent),
        }
    }

    fn names(variables: &Variables) -> Vec<(&str, &str)> {
        let pairs = variables.iter();
        pairs.map(|(k, v)| (k.as_str(), v.as_str())).collect()
    }

    #[test]
    fn a_job_gets_what_it_needs_and_what_is_there_of_what_it_takes_and_an_empty_one_counts() {
        let deploy = JobVariables::of("deploy")
            .needs(["TOKEN", "EMPTY"])
            .takes(["ABSENT", "UNFILLED"]);
        assert_eq!(
            names(&deploy.read(shell).unwrap()),
            [("EMPTY", ""), ("TOKEN", "made-up")]
        );
        assert!(JobVariables::of("plain").read(shell).unwrap().is_empty());
    }

    #[test]
    fn every_missing_variable_is_named_with_the_job_and_no_value_is_said() {
        let deploy = JobVariables::of("deploy").needs(["TOKEN", "ABSENT", "UNFILLED", "BYTES"]);
        let why = deploy.read(shell).unwrap_err();
        assert!(
            why.starts_with("the job deploy is not started: it needs ABSENT, UNFILLED, which are not set, and it needs BYTES, which is set to bytes that are not UTF-8 text."),
            "{why}"
        );
        assert!(!why.contains("made-up"), "{why}");
        let taken = JobVariables::of("deploy").takes(["BYTES"]).read(shell);
        assert!(
            taken
                .unwrap_err()
                .contains("it takes BYTES, which is set to")
        );
    }

    #[test]
    fn a_name_is_letters_digits_and_underscores_and_none_that_wf_sets_itself() {
        for name in ["TOKEN", "_a1"] {
            assert_eq!(refused_name(name), None, "{name}");
        }
        for name in ["", "1A", "A-B", "TOKEN=made-up", os::PROMISE_ENV[0]] {
            let why = refused_name(name).unwrap();
            assert!(!why.contains("made-up"), "{why}");
        }
    }
}
