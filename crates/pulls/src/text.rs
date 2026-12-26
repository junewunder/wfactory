const LONGEST_QUOTE: usize = 160;

pub fn one_line(text: &str) -> String {
    let shown: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    match shown.char_indices().nth(LONGEST_QUOTE) {
        Some((end, _)) => format!("{}…", &shown[..end]),
        None => shown,
    }
}
