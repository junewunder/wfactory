use toml_edit::{DocumentMut, Item, Key, TableLike};

const ANY_NAME: &str = "*";

pub(crate) struct Rename<'r> {
    pub(crate) at: &'r [&'r str],
    pub(crate) to: &'r str,
}

pub(crate) const RENAMES: &[Rename<'static>] = &[];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamedKey {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Renamed {
    pub text: String,
    pub keys: Vec<RenamedKey>,
}

pub fn with_newest_keys(text: &str) -> Option<Renamed> {
    renamed_by(RENAMES, text)
}

fn renamed_by(renames: &[Rename<'_>], text: &str) -> Option<Renamed> {
    let mut document: DocumentMut = text.parse().ok()?;
    let mut keys = Vec::new();
    for rename in renames {
        rename_in(document.as_table_mut(), rename.at, rename.to, "", &mut keys);
    }
    (!keys.is_empty()).then(|| Renamed {
        text: document.to_string(),
        keys,
    })
}

fn rename_in(
    table: &mut dyn TableLike,
    at: &[&str],
    to: &str,
    path: &str,
    keys: &mut Vec<RenamedKey>,
) {
    match at {
        [] => {}
        [from] => {
            if table.contains_key(from) && !table.contains_key(to) {
                rename_in_place(table, from, to);
                keys.push(RenamedKey {
                    from: format!("{path}{from}"),
                    to: format!("{path}{to}"),
                });
            }
        }
        [next, below @ ..] => {
            for (name, item) in table.iter_mut() {
                let is_meant = *next == ANY_NAME || *next == name.get();
                if let Some(inner) = item.as_table_like_mut().filter(|_| is_meant) {
                    rename_in(inner, below, to, &format!("{path}{}.", name.get()), keys);
                }
            }
        }
    }
}

fn rename_in_place(table: &mut dyn TableLike, from: &str, to: &str) {
    let held: Vec<(Key, Item)> = table
        .iter()
        .filter_map(|(name, _)| table.get_key_value(name))
        .map(|(key, item)| (key.clone(), item.clone()))
        .collect();
    table.clear();
    for (key, item) in held {
        let key = if key.get() == from {
            Key::new(to)
                .with_leaf_decor(key.leaf_decor().clone())
                .with_dotted_decor(key.dotted_decor().clone())
        } else {
            key
        };
        table.entry_format(&key).or_insert(item);
    }
}

#[cfg(test)]
mod tests {
    use super::{Rename, RenamedKey, renamed_by};

    const LIMIT: Rename<'static> = Rename {
        at: &["check", "*", "limit"],
        to: "time",
    };
    const CHECKS: Rename<'static> = Rename {
        at: &["test"],
        to: "check",
    };

    #[test]
    fn a_renamed_key_changes_in_every_table_and_every_other_byte_stays() {
        let before = "# ours\nformat = 1 # the first\n\n# fast\n[check.lint]\ncommand = \"true\"\n# not long\nlimit   =  \"1m\" # a minute\nenv = { B = \"limit\", A = '2' }\n\n[job.sweep]\nlimit = \"1h\"\n\n[check.\"unit tests\"] # slow\nlimit = \"9m\"\ncommand = [\n  \"make\", # all\n]\n";
        let after = before
            .replace("limit   =  \"1m\"", "time   =  \"1m\"")
            .replace("limit = \"9m\"", "time = \"9m\"");
        let renamed = renamed_by(&[LIMIT], before).unwrap();
        assert_eq!(renamed.text, after);
        let key = |from: &str, to: &str| RenamedKey {
            from: from.to_owned(),
            to: to.to_owned(),
        };
        assert_eq!(
            renamed.keys,
            [
                key("check.lint.limit", "check.lint.time"),
                key("check.unit tests.limit", "check.unit tests.time"),
            ]
        );
    }

    #[test]
    fn a_renamed_kind_of_table_changes_in_every_header_and_inline_and_dotted_keys_change_too() {
        let before = "format = 1\n[test.a] # one\ncommand = \"true\"\n\n# two\n[test.b]\nlimit = \"1m\"\n[test.b.env]\nX = \"1\"\n";
        let renamed = renamed_by(&[CHECKS, LIMIT], before).unwrap();
        assert_eq!(
            renamed.text,
            before.replace("[test.", "[check.").replace("limit", "time")
        );
        for (before, after) in [
            (
                "check.a.limit = \"1m\" # x\n",
                "check.a.time = \"1m\" # x\n",
            ),
            (
                "check.a = { limit = \"1m\", command = \"x\" }\n",
                "check.a = { time = \"1m\", command = \"x\" }\n",
            ),
        ] {
            assert_eq!(renamed_by(&[LIMIT], before).unwrap().text, after);
        }
    }

    #[test]
    fn a_file_with_nothing_to_rename_or_both_keys_or_no_toml_is_left() {
        for text in [
            "[check.a]\ntime = \"1m\"\n",
            "[check.a]\ntime = \"1m\"\nlimit = \"2m\"\n",
            "[check.a\nlimit = \"2m\"\n",
        ] {
            assert_eq!(renamed_by(&[LIMIT], text), None);
        }
    }
}
