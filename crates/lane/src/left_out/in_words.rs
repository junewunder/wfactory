use super::{LeftOut, LineLeftOut, MergeSide};

const SHORT: usize = 12;
const ABOUT: &str = "One side had added each line below since the two parted, and the result has it nowhere. Lines that only moved or changed their white space are left out. Most lines like these were reworded or dropped on purpose: look for those that were not.";
const NOTHING: &str = "Every line that a side had added since the two parted is in the result.";

fn short(commit: &str) -> &str {
    commit.get(..SHORT).unwrap_or(commit)
}

impl LeftOut {
    pub fn to_text(&self) -> String {
        let mut text = format!(
            "# What the settling of a merge left out\n\nThe merge {} brought {} into {}.",
            short(&self.merge),
            short(&self.merged_in),
            short(&self.merged_into),
        );
        text.push_str("\n\n");
        text.push_str(match self.functions.is_empty() && self.lines.is_empty() {
            true => NOTHING,
            false => ABOUT,
        });
        if !self.functions.is_empty() {
            text.push_str("\n\n## Whole functions and tests\n");
        }
        for function in &self.functions {
            let what = match function.is_test {
                true => "test",
                false => "function",
            };
            text.push_str(&format!(
                "\n- {what} `{}`, {}:{}-{} at {}:\n",
                function.name,
                function.file,
                function.first_line,
                function.last_line,
                self.commit_of(function.side),
            ));
            push_lines(&mut text, &function.lines);
        }
        if !self.lines.is_empty() {
            text.push_str("\n\n## Other lines\n");
        }
        for file in &self.lines {
            text.push_str(&format!(
                "\n- {} at {}:\n",
                file.file,
                self.commit_of(file.side)
            ));
            push_lines(&mut text, &file.lines);
        }
        if !self.not_read.files.is_empty() {
            text.push_str(&format!(
                "\n\n## Not read, since they were settled {}\n",
                self.not_read.how
            ));
            for file in &self.not_read.files {
                text.push_str(&format!("\n- {file}"));
            }
            text.push('\n');
        }
        text
    }

    fn commit_of(&self, side: MergeSide) -> String {
        match side {
            MergeSide::MergedInto => format!("{}, the side merged into", short(&self.merged_into)),
            MergeSide::MergedIn => format!("{}, the side merged in", short(&self.merged_in)),
        }
    }
}

fn push_lines(text: &mut String, lines: &[LineLeftOut]) {
    for of_one_commit in lines.chunk_by(|one, next| one.added_by == next.added_by) {
        if let Some(LineLeftOut { added_by, .. }) = of_one_commit.first() {
            text.push_str(&format!(
                "  added by {} {}\n",
                short(&added_by.commit),
                added_by.subject
            ));
        }
        for line in of_one_commit {
            text.push_str(&format!("    {}: {}\n", line.line, line.text));
        }
    }
}
