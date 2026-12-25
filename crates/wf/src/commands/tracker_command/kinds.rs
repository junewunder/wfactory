use tracker::DEFAULT_KIND;

pub(super) fn refuse_a_kind_with_no_program(
    kind: &str,
    kinds: Option<&[String]>,
) -> anyhow::Result<()> {
    match kinds {
        Some(kinds) if !works(kinds, kind) => anyhow::bail!(
            "this factory has no program for kind {kind:?}: {}",
            if kinds.is_empty() {
                String::from("it registers none")
            } else {
                format!("its kinds are {}", kinds.join(", "))
            }
        ),
        _ => Ok(()),
    }
}

pub(super) fn kind_when_none_is_given(kinds: Option<&[String]>) -> anyhow::Result<&str> {
    match kinds {
        None => Ok(DEFAULT_KIND),
        Some(kinds) if works(kinds, DEFAULT_KIND) => Ok(DEFAULT_KIND),
        Some([only]) => Ok(only),
        Some([]) => anyhow::bail!("this factory has no program to work a unit: it registers none"),
        Some(kinds) => anyhow::bail!(
            "this factory works several kinds and none is called {DEFAULT_KIND}: name one with --kind, of {}",
            kinds.join(", ")
        ),
    }
}

fn works(kinds: &[String], kind: &str) -> bool {
    kinds.iter().any(|known| known == kind)
}
