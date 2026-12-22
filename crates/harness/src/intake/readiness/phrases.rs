pub struct Phrases {
    pub acceptance_titles: &'static [&'static str],
    pub prerequisite: &'static [&'static str],
    pub history: &'static [&'static str],
    pub tracking: &'static [&'static str],
    pub declares: &'static [&'static str],
    pub before_declares: &'static [&'static str],
}

pub const PHRASES: Phrases = Phrases {
    acceptance_titles: &[
        "done when",
        "acceptance",
        "acceptance criteria",
        "definition of done",
    ],
    prerequisite: &["Blocked by", "Depends on"],
    history: &["added in", "fixed in", "introduced in", "landed in"],
    tracking: &["tracking only"],
    declares: &[
        "fn",
        "struct",
        "enum",
        "trait",
        "impl",
        "mod",
        "type",
        "const",
        "static",
        "union",
        "macro_rules!",
        "def",
        "class",
        "function",
        "func",
        "interface",
    ],
    before_declares: &[
        "pub", "async", "unsafe", "const", "static", "extern", "export", "default", "abstract",
        "public", "private",
    ],
};
