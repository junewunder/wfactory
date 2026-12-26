use std::ops::AddAssign;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub sessions: u64,
    pub usage_unknown: u64,
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

pub(crate) fn sum_of_known(left: Option<u64>, right: Option<u64>) -> Option<u64> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.saturating_add(right)),
        (known, None) | (None, known) => known,
    }
}

impl AddAssign for Usage {
    fn add_assign(&mut self, other: Usage) {
        self.sessions += other.sessions;
        self.usage_unknown += other.usage_unknown;
        self.input_tokens = sum_of_known(self.input_tokens, other.input_tokens);
        self.cached_input_tokens =
            sum_of_known(self.cached_input_tokens, other.cached_input_tokens);
        self.output_tokens = sum_of_known(self.output_tokens, other.output_tokens);
    }
}

impl Usage {
    pub fn in_words(&self, tokens: Option<u64>) -> String {
        match tokens {
            None if self.sessions == 0 => String::from("0"),
            tokens => tokens_in_words(tokens, self.usage_unknown),
        }
    }
}

pub(crate) fn tokens_in_words(tokens: Option<u64>, usage_unknown: u64) -> String {
    match tokens {
        Some(tokens) if usage_unknown > 0 => format!("at least {}", grouped(tokens)),
        Some(tokens) => grouped(tokens),
        None => String::from("unknown"),
    }
}

pub(crate) fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut shown = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            shown.push(',');
        }
        shown.push(digit);
    }
    shown
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Figures {
    pub attempts_counted: u32,
    pub attempts_not_counted: u32,
    pub implementation: Usage,
    pub repair: Usage,
    pub review: Usage,
    pub total: Usage,
}

impl AddAssign for Figures {
    fn add_assign(&mut self, other: Figures) {
        self.attempts_counted += other.attempts_counted;
        self.attempts_not_counted += other.attempts_not_counted;
        self.implementation += other.implementation;
        self.repair += other.repair;
        self.review += other.review;
        self.total += other.total;
    }
}

#[cfg(test)]
mod tests {
    use super::{Usage, grouped};

    #[test]
    fn thousands_are_grouped() {
        assert_eq!(
            [0, 999, 1_000, 1_234_567].map(grouped),
            ["0", "999", "1,000", "1,234,567"]
        );
    }

    #[test]
    fn tokens_are_zero_only_when_no_session_ran() {
        let none_ran = Usage::default();
        assert_eq!(none_ran.in_words(none_ran.input_tokens), "0");
        let unreported = Usage {
            sessions: 1,
            usage_unknown: 1,
            ..Usage::default()
        };
        assert_eq!(unreported.in_words(unreported.input_tokens), "unknown");
    }
}
