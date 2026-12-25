use super::Kind;
use crate::guide::Guide;

pub const KIND: Kind = Kind {
    key: "words",
    fault,
    called_for: |_| Vec::new(),
};

fn plain(text: &str) -> Vec<String> {
    text.split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn fault(words: &str) -> Option<String> {
    plain(words)
        .is_empty()
        .then(|| format!("{words:?} holds no letter or digit, so no text can say it"))
}

pub fn are_said_in<'a>(guide: &Guide, texts: impl IntoIterator<Item = &'a str>) -> bool {
    let wanted: Vec<Vec<String>> = guide
        .called_for_by(KIND.key)
        .iter()
        .map(|words| plain(words))
        .collect();
    texts.into_iter().any(|text| {
        let said = plain(text);
        wanted
            .iter()
            .any(|words| said.windows(words.len()).any(|here| here == words))
    })
}
