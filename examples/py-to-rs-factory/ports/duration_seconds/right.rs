pub fn duration_seconds(text: &str) -> Result<i64, &'static str> {
    let mut rest = text.trim_matches(is_python_space);
    if rest.is_empty() {
        return Err("ValueError");
    }
    let mut seconds = 0;
    for (unit, worth) in [('h', 3600), ('m', 60), ('s', 1)] {
        let Some((number, after)) = rest.split_once(unit) else {
            continue;
        };
        if number.len() > 9 || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err("ValueError");
        }
        seconds += worth * number.parse::<i64>().map_err(|_| "ValueError")?;
        rest = after;
    }
    if rest.is_empty() {
        Ok(seconds)
    } else {
        Err("ValueError")
    }
}

fn is_python_space(letter: char) -> bool {
    letter.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&letter)
}
