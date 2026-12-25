use crate::guard::standing::Broken;
use crate::up::local_time;

fn times(count: u32) -> String {
    match count {
        1 => String::from("once"),
        n => format!("{n} times"),
    }
}

impl Broken {
    fn when_it_worked(&self) -> String {
        match (self.last_worked, self.not_worked_since) {
            (Some(at), _) => format!("last worked at {}", local_time(at)),
            (None, Some(since)) => format!("has not worked since {}", local_time(since)),
            (None, None) => String::from("is not known to have worked"),
        }
    }

    fn line(&self, did: &str) -> String {
        let left_out = self.left_out_until.map_or_else(String::new, |until| {
            format!(", and is left out until {}", local_time(until))
        });
        format!(
            "  {} {did} {}, last at {}, and {}{left_out}: {}\n",
            self.name,
            times(self.times),
            local_time(self.last_broke),
            self.when_it_worked(),
            self.reason
        )
    }
}

pub fn lines(guards: &[Broken], inputs: &[Broken]) -> String {
    let mut text = String::new();
    if !guards.is_empty() {
        text.push_str(
            "guards that broke in the last day, and let through each call they broke on:\n",
        );
        text.extend(guards.iter().map(|guard| guard.line("broke")));
    }
    if !inputs.is_empty() {
        text.push_str("apps whose hook input could not be read in the last day, so that guards let it through, most likely since the app was updated and this factory's wf was not:\n");
        text.extend(inputs.iter().map(|input| input.line("sent such input")));
    }
    text
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};

    use super::lines;
    use crate::guard::standing::Broken;
    use crate::up::local_time;

    #[test]
    fn a_broken_guard_is_shown_with_how_often_why_when_it_worked_and_until_when_it_is_left_out() {
        let broke = Timestamp::UNIX_EPOCH;
        let until = broke + SignedDuration::from_mins(10);
        let guard = Broken {
            name: String::from("no-shred"),
            times: 5,
            last_broke: broke,
            reason: String::from("it panicked"),
            last_worked: None,
            not_worked_since: Some(broke),
            left_out_until: Some(until),
        };
        let input = Broken {
            name: String::from("codex"),
            times: 1,
            last_worked: Some(broke),
            left_out_until: None,
            ..guard.clone()
        };
        let (at, until) = (local_time(broke), local_time(until));
        let text = lines(&[guard], &[input]);
        assert!(
            text.contains(&format!("  no-shred broke 5 times, last at {at}, and has not worked since {at}, and is left out until {until}: it panicked\n")),
            "{text}"
        );
        assert!(
            text.contains(&format!(
                "  codex sent such input once, last at {at}, and last worked at {at}: it panicked\n"
            )),
            "{text}"
        );
        assert_eq!(lines(&[], &[]), "");
    }
}
