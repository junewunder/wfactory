+++
cue = "This work may change the tables or views of the log."
paths = ["crates/logdb/src/schema.rs"]
quotes = [{ file = "crates/logdb/src/schema.rs", words = "found => return Err(Error::SchemaUnknown { found })" }]
+++

The log has one version and, unlike the store, no list of migrations. No test opens an older log, so none tells you when an edit breaks the logs that exist:

- Text added to `VERSION_1` reaches new files only. An existing log never gets the table, column or view, and a query that names it fails there.
- A higher `VERSION` makes every existing log an unknown one. wf then goes on without logging.

What to do:

1. Try to need no change. A new event, or a new field of one, goes into the `fields` JSON and needs none.
2. If the schema must change, first give the log a list like `MIGRATIONS` in `crates/store/src/schema.rs`, with `VERSION_1` as its first entry and the version counted from the list's length. Add the change as a new entry at the end, with no number in it: two branches can each add one, and whichever lands second takes the next place.
3. Test it on a file made at version 1 with rows in it.
4. A run keeps its older build, which refuses a newer log. Say so in the commit message.
