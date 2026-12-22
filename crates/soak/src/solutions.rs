pub const SOLUTIONS: [(&str, &str); 5] = [
    (
        "slugify",
        r#"import re


def slugify(text):
    return "-".join(re.findall(r"[a-z0-9]+", text.lower()))
"#,
    ),
    (
        "clamp",
        r#"def clamp(value, low, high):
    return max(low, min(high, value))
"#,
    ),
    (
        "chunks",
        r#"def chunks(items, size):
    if size < 1:
        raise ValueError(size)
    return [items[at:at + size] for at in range(0, len(items), size)]
"#,
    ),
    (
        "is_palindrome",
        r#"def is_palindrome(text):
    kept = [letter for letter in text.lower() if letter.isalnum()]
    return kept == kept[::-1]
"#,
    ),
    (
        "roman",
        r#"def roman(number):
    if not 1 <= number <= 3999:
        raise ValueError(number)
    written = ""
    for value, letters in [
        (1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"),
        (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I"),
    ]:
        while number >= value:
            written += letters
            number -= value
    return written
"#,
    ),
];

pub fn functions() -> [&'static str; SOLUTIONS.len()] {
    SOLUTIONS.map(|(function, _)| function)
}
