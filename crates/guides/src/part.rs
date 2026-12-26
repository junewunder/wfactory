use std::path::Path;

use facts::harness::{Brings, Brought, Holds};
use facts::{Kind, Part};

use crate::checkout::is_a_guides_file;
use crate::document::Named;
use crate::guide::Guide;

pub const PART: Part = Part {
    kind: Kind::Guide,
    holds: Holds::Where(is_one),
    takes_only: None,
    brings: Some(Brings {
        named_in: documents_of,
        hops: 1,
    }),
};

fn is_one(path: &str) -> bool {
    is_a_guides_file(Path::new(path))
}

fn documents_of(path: &str, text: &str) -> Vec<Brought> {
    let guides = Guide::every_area_in(Path::new(path), text).unwrap_or_default();
    guides
        .into_iter()
        .filter_map(|guide| {
            let folder = guide.folder().to_path_buf();
            let from = guide.from?;
            let document = Named::read(&from, &folder)
                .ok()?
                .path()
                .to_str()?
                .to_owned();
            Some(Brought {
                path: document,
                words: Box::new(move |text| section(&from, &folder, text)),
            })
        })
        .collect()
}

fn section(from: &str, folder: &Path, text: &str) -> String {
    Named::read(from, folder)
        .ok()
        .and_then(|named| named.part_of(text))
        .map_or_else(|| text.to_owned(), |section| text[section].to_owned())
}

#[cfg(test)]
mod tests {
    use super::documents_of;

    #[test]
    fn a_guide_brings_only_the_section_it_takes_its_text_from() {
        let guide = "+++\ncue = \"a\"\npaths = [\"b\"]\nfrom = \"docs/a.md#one\"\n+++\n";
        let brought = documents_of("sub/guides/a.md", guide);
        assert_eq!(brought.len(), 1);
        assert_eq!(brought[0].path, "sub/docs/a.md");
        let words = (brought[0].words)("# One\n\nfirst\n\n# Two\n\nsecond\n");
        assert!(
            words.contains("first") && !words.contains("second"),
            "{words}"
        );
    }
}
