use crate::{Ruling, Wants, is_short_source, read_input, read_wanted};
use wf::{Answer, Reply};

pub const WAIVE: &str = "waive";

pub fn opening(original: &str, source: &str) -> String {
    format!("{original} at {source}: ")
}

pub fn ruling_of(answer: &Answer, original: &str, arguments: usize) -> Result<Ruling, String> {
    let source = answer
        .title
        .strip_prefix(original)
        .and_then(|rest| rest.strip_prefix(" at "))
        .and_then(|rest| rest.split_once(':'))
        .map(|(source, _)| source)
        .filter(|source| is_short_source(source))
        .ok_or_else(|| {
            format!(
                "its question does not begin with the function and its source, as in {:?}",
                opening(original, "0123456789ab")
            )
        })?;
    let (option, words) = match &answer.reply {
        Reply::Answered {
            option: Some(option),
            note,
            ..
        } => (option, note),
        Reply::Answered { option: None, .. } => {
            return Err(String::from("its question offered no options"));
        }
        Reply::Withdrawn { .. } => return Err(String::from("the project withdrew the question")),
        Reply::Defaulted { .. } => {
            return Err(String::from(
                "nobody answered the question and its default was taken, which is no ruling",
            ));
        }
    };
    let wants = match option.key == WAIVE {
        true => Wants::Waived,
        false => {
            let covers = |line: &str| {
                read_wanted(line)
                    .filter(|(input, _)| {
                        read_input(input).is_some_and(|input| input.len() == arguments)
                    })
                    .ok_or_else(|| {
                        format!(
                            "the option {} changes {line:?}, which is not an input and its answer as recording.txt writes them",
                            option.key
                        )
                    })
            };
            let lines = option.changes.lines().map(str::trim);
            Wants::Answers(
                lines
                    .filter(|line| !line.is_empty())
                    .map(covers)
                    .collect::<Result<_, _>>()?,
            )
        }
    };
    if wants == Wants::Answers(Default::default()) {
        return Err(format!("the option {} names no input", option.key));
    }
    Ok(Ruling {
        question: answer.question.0,
        source: String::from(source),
        chose: option.label.clone(),
        words: words.clone(),
        wants,
    })
}

#[cfg(test)]
mod tests {
    use wf::{Answer, QuestionId, QuestionOption, Reply};

    use super::{WAIVE, opening, ruling_of};

    const ORIGINAL: &str = "kit.sizes:sheets";
    const RULED: &str = "whole 7\twhole 0\t=> whole 0";

    fn chosen(key: &str, changes: &str) -> Reply {
        Reply::Answered {
            github: None,
            option: Some(QuestionOption {
                key: String::from(key),
                label: String::from("No pages"),
                changes: String::from(changes),
            }),
            note: String::from("nothing to print"),
        }
    }

    fn why_not(title: &str, reply: Reply) -> Option<String> {
        let answer = Answer {
            question: QuestionId(3),
            title: String::from(title),
            reply,
        };
        ruling_of(&answer, ORIGINAL, 2).err()
    }

    #[test]
    fn an_answer_rules_only_when_it_says_the_function_and_each_input_exactly() {
        let title = format!("{}no pages?", opening(ORIGINAL, "0123456789ab"));
        let rules = |reply| assert_eq!(why_not(&title, reply), None);
        rules(chosen("none", RULED));
        rules(chosen(
            "none",
            &format!("{RULED}\n\nwhole 8\twhole 0\t=> raises ValueError\n"),
        ));
        rules(chosen(WAIVE, "nothing calls it"));

        let Reply::Answered { option, note, .. } = chosen("none", RULED) else {
            unreachable!("chosen answers");
        };
        let by_silence = Reply::Defaulted { option, note };
        let another = title.replace("sheets", "area");
        for (title, reply, why) in [
            (another.as_str(), chosen("none", RULED), "does not begin"),
            ("Which locale?", chosen(WAIVE, "none"), "does not begin"),
            (&title, chosen("none", "0 pages"), "not an input"),
            (
                &title,
                chosen("none", "whole 7\t=> whole 0"),
                "not an input",
            ),
            (
                &title,
                chosen("none", "whole 7\twhole 0\t=> 0"),
                "not an input",
            ),
            (&title, chosen("none", " \n"), "names no input"),
            (
                &title,
                Reply::Answered {
                    github: None,
                    option: None,
                    note: String::from(RULED),
                },
                "no options",
            ),
            (
                &title,
                Reply::Withdrawn {
                    note: String::from(RULED),
                },
                "the project withdrew the question",
            ),
            (&title, by_silence, "no ruling"),
        ] {
            let said = why_not(title, reply).unwrap_or_default();
            assert!(said.contains(why), "{said}");
        }
    }
}
