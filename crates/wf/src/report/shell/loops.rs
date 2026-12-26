use std::ops::Range;

use super::reading::{Place, RanIn};
use super::through::as_one_word;
use super::{Joint, Part, Ran, Scope, Simple, is_keyword, parts, typed};

const NEGATES: &str = "!";
const ENDS_A_LOOP: &str = "done";
const COUNTS_THROUGH: [&str; 2] = ["for", "select"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GoesOn {
    WhileItsConditionHolds,
    UntilItsConditionHolds,
    ThroughAList,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Loop {
    pub goes_on: GoesOn,
    pub condition: Vec<Asks>,
    pub ran_in_condition: Vec<RanIn>,
    pub ran_in_body: Vec<RanIn>,
    uses_of_list: Vec<(usize, Simple)>,
    pub place: Place,
    pub shells_around_hold: Vec<String>,
    pub is_ended_by_timeout: bool,
}

impl Loop {
    fn list(&self) -> Option<(&str, &[String])> {
        let header = &self.ran_in_condition.first()?.ran;
        let [variable, keyword, values @ ..] = header.args_as_sh_splits_them.as_slice() else {
            return None;
        };
        (header.program == "for" && keyword == "in").then_some((variable, values))
    }

    pub(crate) fn with_list_filled_in(&self) -> impl Iterator<Item = (&RanIn, String)> {
        let (variable, values) = self.list().unwrap_or_default();
        self.uses_of_list.iter().flat_map(move |(at, simple)| {
            let found = &self.ran_in_body[*at];
            values.iter().filter_map(move |value| {
                if found.variables.contains_key(variable) {
                    return None;
                }
                let mut variables = found.variables.clone();
                variables.insert(variable.to_owned(), value.clone());
                let scope = Scope::from(variables);
                let words = scope.words_run(simple)?;
                let mut command = typed(&words.iter().map(String::as_str).collect::<Vec<_>>());
                for target in scope.opened_to_write(simple) {
                    command.push_str(" > ");
                    command.push_str(&as_one_word(&target.word));
                }
                Some((found, command))
            })
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Asks {
    pub follows: Joint,
    pub is_negated: bool,
    pub commands: Vec<Called>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Called {
    pub ran: Option<Ran>,
    pub substituted: Vec<Vec<Asks>>,
}

impl Asks {
    fn begun_by(simple: &Simple, follows: Joint) -> Asks {
        let negations = simple
            .words
            .iter()
            .take_while(|word| is_keyword(word))
            .filter(|word| word.text == NEGATES)
            .count();
        Asks {
            follows,
            is_negated: negations % 2 == 1,
            commands: Vec::new(),
        }
    }

    fn says_nothing(&self) -> bool {
        !self.is_negated
            && matches!(self.commands.as_slice(), [Called { ran: None, substituted }] if substituted.is_empty())
    }
}

impl Called {
    fn by(simple: &Simple, scope: &Scope) -> Called {
        Called {
            ran: scope.ran(simple),
            substituted: simple
                .substitutions_it_runs()
                .map(|script| asked_by(script, scope.inside()))
                .collect(),
        }
    }
}

fn asked_by(script: &str, mut scope: Scope) -> Vec<Asks> {
    let mut asked = Vec::new();
    for Part {
        pipeline, follows, ..
    } in &parts(script).parts
    {
        let Some(first) = pipeline.commands.first() else {
            continue;
        };
        let mut asks = Asks::begun_by(first, *follows);
        for simple in &pipeline.commands {
            scope.enter(simple);
            asks.commands.push(Called::by(simple, &scope));
            scope.follow(simple);
        }
        asked.push(asks);
    }
    asked
}

pub(super) struct FoundLoop {
    goes_on: GoesOn,
    condition: Vec<Asks>,
    condition_ran: Range<usize>,
    body_ran: Range<usize>,
    uses_of_list: Vec<(usize, Simple)>,
    place: Place,
    shells_around_hold: Vec<String>,
    is_ended_by_timeout: bool,
}

impl FoundLoop {
    pub(super) fn with_what_ran(self, ran: &[RanIn]) -> Loop {
        Loop {
            goes_on: self.goes_on,
            condition: self.condition,
            ran_in_condition: ran[self.condition_ran].to_vec(),
            ran_in_body: ran[self.body_ran].to_vec(),
            uses_of_list: self.uses_of_list,
            place: self.place,
            shells_around_hold: self.shells_around_hold,
            is_ended_by_timeout: self.is_ended_by_timeout,
        }
    }
}

struct OpenLoop {
    goes_on: GoesOn,
    condition: Vec<Asks>,
    condition_from: usize,
    body_from: Option<usize>,
    variable: Option<String>,
    uses_of_list: Vec<(usize, Simple)>,
}

#[derive(Default)]
pub(super) struct OpenLoops(Vec<OpenLoop>);

#[derive(Debug, Clone)]
pub(super) struct Around {
    pub(super) place: Place,
    pub(super) shells_hold: Vec<String>,
    pub(super) is_ended_by_timeout: bool,
}

impl OpenLoops {
    pub(super) fn reach(
        &mut self,
        simple: &Simple,
        begins_a_pipeline: Option<Joint>,
        scope: &Scope,
        around: &Around,
        found: usize,
    ) -> Option<FoundLoop> {
        if simple.is_only_data() {
            self.go_on_with(simple, begins_a_pipeline, scope);
            return None;
        }
        let keywords = simple.words.iter().take_while(|word| is_keyword(word));
        let mut opens = false;
        for word in keywords.clone() {
            match word.text.as_str() {
                "while" => self.open(GoesOn::WhileItsConditionHolds, found, None),
                "until" => self.open(GoesOn::UntilItsConditionHolds, found, None),
                "do" => {
                    if let Some(open) = self.0.last_mut() {
                        open.body_from.get_or_insert(found);
                    }
                    continue;
                }
                _ => continue,
            }
            opens = true;
        }
        let at = keywords.count();
        let first = simple.words.get(at);
        let first = first.filter(|word| !word.quoted);
        let program = first.map_or("", |word| word.text.as_str());
        if COUNTS_THROUGH.contains(&program) {
            let variable = simple.words.get(at + 1).map(|word| word.text.clone());
            self.open(GoesOn::ThroughAList, found, variable);
            return None;
        }
        if program == ENDS_A_LOOP {
            return self.close(around, found);
        }
        let begins = begins_a_pipeline.or(opens.then_some(Joint::Sequence));
        self.go_on_with(simple, begins, scope);
        None
    }

    pub(super) fn uses_in_body(&mut self, simple: &Simple, found: usize) {
        if self.0.is_empty() {
            return;
        }
        let redirects = simple
            .redirects
            .iter()
            .filter_map(|(_, word)| word.as_ref());
        for used in simple
            .words
            .iter()
            .chain(redirects)
            .flat_map(|word| &word.variables)
        {
            let binds = |open: &&mut OpenLoop| open.variable.as_ref() == Some(&used.name);
            if let Some(open) = self.0.iter_mut().rev().find(binds)
                && let Some(start) = open.body_from
                && open
                    .uses_of_list
                    .last()
                    .is_none_or(|(at, _)| *at != found - start)
            {
                open.uses_of_list.push((found - start, simple.clone()));
            }
        }
    }

    fn open(&mut self, goes_on: GoesOn, found: usize, variable: Option<String>) {
        self.0.push(OpenLoop {
            goes_on,
            condition: Vec::new(),
            condition_from: found,
            body_from: None,
            variable,
            uses_of_list: Vec::new(),
        });
    }

    fn close(&mut self, around: &Around, found: usize) -> Option<FoundLoop> {
        let open = self.0.pop()?;
        let body_from = open.body_from?;
        let Around {
            place,
            shells_hold,
            is_ended_by_timeout,
        } = around.clone();
        Some(FoundLoop {
            goes_on: open.goes_on,
            condition: open.condition,
            condition_ran: open.condition_from..body_from,
            body_ran: body_from..found,
            uses_of_list: open.uses_of_list,
            place,
            shells_around_hold: shells_hold,
            is_ended_by_timeout,
        })
    }

    fn go_on_with(&mut self, simple: &Simple, begins: Option<Joint>, scope: &Scope) {
        let Some(open) = self.0.last_mut() else {
            return;
        };
        if open.body_from.is_some() || open.goes_on == GoesOn::ThroughAList {
            return;
        }
        if let Some(follows) = begins {
            open.condition.push(Asks::begun_by(simple, follows));
        }
        let Some(asks) = open.condition.last_mut() else {
            return;
        };
        asks.commands.push(Called::by(simple, scope));
        let only_opens_the_loop = open.condition.len() == 1 && open.condition[0].says_nothing();
        if only_opens_the_loop {
            open.condition.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::{Joint, read_command};
    use super::{Asks, GoesOn, Loop};
    use crate::report::shell::Place;

    fn loops(command: &str) -> Vec<Loop> {
        read_command(command, Path::new("/")).loops
    }

    fn only(command: &str) -> Loop {
        let mut found = loops(command);
        assert_eq!(found.len(), 1, "{command}: {found:?}");
        found.remove(0)
    }

    fn told(asks: &Asks) -> String {
        let programs: Vec<&str> = asks
            .commands
            .iter()
            .map(|called| called.ran.as_ref().map_or("?", |ran| ran.program.as_str()))
            .collect();
        let negated = if asks.is_negated { "! " } else { "" };
        format!("{negated}{}", programs.join(" | "))
    }

    fn programs(ran: &[super::RanIn]) -> Vec<&str> {
        ran.iter().map(|found| found.ran.program.as_str()).collect()
    }

    #[test]
    fn a_loop_is_told_with_what_its_condition_asks_and_what_its_body_runs() {
        let waits = only("a; until ! b x | c && d; do e; f $(g); done; h");
        assert_eq!(waits.goes_on, GoesOn::UntilItsConditionHolds);
        let condition: Vec<String> = waits.condition.iter().map(told).collect();
        assert_eq!(condition, ["! b | c", "d"]);
        assert_eq!(waits.condition[1].follows, Joint::And);
        assert_eq!(programs(&waits.ran_in_condition), ["b", "c", "d"]);
        assert_eq!(programs(&waits.ran_in_body), ["e", "f", "g"]);
        assert_eq!(waits.place, Place::ThisMachine);
    }

    #[test]
    fn a_condition_is_the_same_however_its_lines_and_groups_are_written() {
        for (command, condition) in [
            ("while a; do b; done", vec!["a"]),
            ("while\na\ndo\nb\ndone", vec!["a"]),
            ("while\n! a\ndo b; done", vec!["! a"]),
            ("x | while a; do b; done | c", vec!["a"]),
            ("if y; then while a; do b; done; fi", vec!["a"]),
            ("{ while a; do b; done; }", vec!["a"]),
            ("(while a; do b; done) & c", vec!["a"]),
            ("while a; do b; done < c", vec!["a"]),
            ("while ! (a); do b; done", vec!["! ?", "a"]),
        ] {
            let found = only(command);
            let told: Vec<String> = found.condition.iter().map(told).collect();
            assert_eq!(told, condition, "{command}");
            assert_eq!(programs(&found.ran_in_body), ["b"], "{command}");
        }
    }

    #[test]
    fn a_substitution_in_a_condition_is_told_with_the_values_set_before_it() {
        let waits = only("p=x; while [ -n \"$(a $p | b)\" ]; do c; done");
        let substituted = &waits.condition[0].commands[0].substituted;
        assert_eq!(substituted.len(), 1);
        assert_eq!(told(&substituted[0][0]), "a | b");
        let first = substituted[0][0].commands[0].ran.as_ref().unwrap();
        assert_eq!(first.args, ["x"]);
    }

    #[test]
    fn each_word_of_a_for_list_goes_only_where_its_variable_is_used() {
        let command = r#"
            dir=jobs
            for file in "$dir/a b" "$dir/c"; do
                cat '$file' "$files"
                cp "$file" "${file}.bak"
                for file in copy; do rm "$file"; done
            done
            rm "$file"
        "#;
        let found = loops(command);
        let calls: Vec<_> = found
            .iter()
            .flat_map(Loop::with_list_filled_in)
            .map(|(_, command)| command)
            .collect();
        assert_eq!(
            calls,
            [
                "rm copy",
                "cp 'jobs/a b' 'jobs/a b.bak'",
                "cp jobs/c jobs/c.bak"
            ]
        );
    }

    #[test]
    fn a_loop_inside_a_loop_is_told_apart_from_the_one_around_it() {
        let found = loops("for i in 1 2; do while a; do b; done; c; done");
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].goes_on, GoesOn::WhileItsConditionHolds);
        assert_eq!(programs(&found[0].ran_in_body), ["b"]);
        assert_eq!(found[1].goes_on, GoesOn::ThroughAList);
        assert_eq!(found[1].condition, []);
        assert!(programs(&found[1].ran_in_body).ends_with(&["c"]));
    }

    #[test]
    fn words_that_only_look_like_a_loop_are_none() {
        for command in [
            "echo until a; echo done",
            "git commit -m 'until a; do b; done'",
            "cat <<'EOF'\nuntil a; do b; done\nEOF",
            "'until' a; 'done'",
            "until a; do b",
            "done",
        ] {
            assert_eq!(loops(command), [], "{command}");
        }
    }

    #[test]
    fn a_loop_is_told_with_what_the_command_lines_of_the_shells_around_it_hold() {
        const LOOP: &str = "while a; do b; done";
        let host = || Place::OtherMachine(String::from("host"));
        let container = || Place::Container(String::from("box"));
        for (command, place, held_there) in [
            (LOOP.to_owned(), Place::ThisMachine, vec!["ALL"]),
            (
                format!("bash -c '{LOOP}'"),
                Place::ThisMachine,
                vec!["ALL", LOOP],
            ),
            (
                format!("bash <<'EOF'\n{LOOP}\nEOF"),
                Place::ThisMachine,
                vec!["ALL"],
            ),
            (format!("x=$({LOOP})"), Place::ThisMachine, vec!["ALL"]),
            (format!("ssh host '{LOOP}'"), host(), vec![LOOP]),
            (
                format!("ssh host bash -s <<'EOF'\n{LOOP}\nEOF"),
                host(),
                vec!["bash -s"],
            ),
            (format!("ssh host <<'EOF'\n{LOOP}\nEOF"), host(), vec![]),
            (
                format!("docker exec box sh -c '{LOOP}'"),
                container(),
                vec!["sh -c 'while a; do b; done'", LOOP],
            ),
        ] {
            let found = only(&command);
            assert_eq!(found.place, place, "{command}");
            let held: Vec<&str> = held_there
                .into_iter()
                .map(|held| if held == "ALL" { &command } else { held })
                .collect();
            assert_eq!(found.shells_around_hold, held, "{command}");
        }
    }

    #[test]
    fn a_timeout_ends_the_loop_of_the_shell_it_runs_but_none_on_another_machine() {
        for (command, is_ended) in [
            ("while a; do b; done", false),
            ("timeout 9 bash -c 'while a; do b; done'", true),
            ("timeout 9 bash <<< 'while a; do b; done'", true),
            ("timeout 9 bash -c 'x; eval \"while a; do b; done\"'", true),
            ("timeout 9 c; while a; do b; done", false),
            ("timeout 9 ssh host 'while a; do b; done'", false),
            ("ssh host \"timeout 9 bash -c 'while a; do b; done'\"", true),
        ] {
            assert_eq!(only(command).is_ended_by_timeout, is_ended, "{command}");
        }
    }
}
