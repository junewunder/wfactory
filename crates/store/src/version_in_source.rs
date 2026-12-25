const LIST_BEGINS: &str = "\nconst MIGRATIONS: &[Migration] = &[\n";
const LIST_ENDS: &str = "\n];";
const ENTRY_BEGINS: &str = "    Migration {";

pub fn schema_version_in(schema_rs: &str) -> Option<i64> {
    let (_, from_the_list) = schema_rs.split_once(LIST_BEGINS)?;
    let (list, _) = from_the_list.split_once(LIST_ENDS)?;
    let entries = list.lines().filter(|line| *line == ENTRY_BEGINS).count();
    i64::try_from(entries).ok().filter(|version| *version > 0)
}

#[cfg(test)]
mod tests {
    use super::schema_version_in;

    #[test]
    fn the_version_of_a_checkout_is_read_from_its_source_without_a_build() {
        assert_eq!(
            schema_version_in(include_str!("schema.rs")),
            Some(crate::SCHEMA_VERSION),
            "builds already installed read a checkout's store version from the list MIGRATIONS in schema.rs: keep the list and its entries laid out as version_in_source.rs reads them"
        );
    }

    #[test]
    fn a_source_with_no_such_list_has_no_version() {
        for source in [
            "",
            "\nconst MIGRATIONS: &[Migration] = &[\n];\n",
            "\nconst MIGRATIONS: &[Migration] = &[\n    Migration {\n",
        ] {
            assert_eq!(schema_version_in(source), None, "{source:?}");
        }
    }
}
