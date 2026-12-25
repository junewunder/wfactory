use tracker::{NewsKind, Tier};

pub fn listed() -> String {
    let lines: Vec<String> = NewsKind::ALL.into_iter().map(line).collect();
    format!(
        "Each kind of news, by the name --json prints, with its tier and when it is told. The tier wake ends a --wait; summary is read with the next news. A factory can move a kind to the other tier with Factory::news_tier, and its describe names those it moved.\n\n{}",
        lines.join("\n")
    )
}

fn line(kind: NewsKind) -> String {
    let tier = match kind.tier() {
        Tier::Wake => "wake",
        Tier::Summary => "summary",
    };
    format!("  {} ({tier}): {}", kind.name(), kind.told_when())
}
