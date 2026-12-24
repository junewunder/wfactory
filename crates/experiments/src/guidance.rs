pub const GUIDANCE: &str = "\
First ask whether work that has to be done anyway can answer the question. Compare such units by a number with no top, such as cost per landed change, review rounds, or mistakes found after landing.
Where cases are needed, take them from work that really went wrong, not from planted faults. The baseline arm runs first, and a case it passes every time is set aside: no other arm can do better on it.
Where both arms pass, compare cost and time: with compare_cost_and_time = true under [arms], both arms run every case.";

pub const ASK_AGAIN: &str = "Close the experiment as inconclusive or abandoned, and ask again on cases from work that really went wrong, or with compare_cost_and_time = true under [arms] when cost and time are the question";

pub(crate) fn as_comments(text: &str) -> String {
    text.lines().map(|line| format!("# {line}\n")).collect()
}
