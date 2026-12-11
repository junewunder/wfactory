# Contributing to wfactory

Visibility: public (github.com/junewunder/wfactory). The maintainer's own agents have a standing OK to push here as needed; anyone else's follow their own rules.

The code is wfactory 2, in `wf2/`: its rules are `wf2/AGENTS.md`, its reasons `wf2/docs/decisions.md`, and its gate `cargo xtask check`, run from `wf2/`, which must pass at every commit. There is no pre-push hook: the gate takes two to three minutes, so run it before you push.

wfactory 1 is retired and lives only at the tag `wfactory-1`. Nothing new goes into it.

`private/` and `rehearsals/` are gitignored folders that exist only in the main checkout and name projects; `.ignore` keeps them searchable. Leave them on disk. Nothing pushed names a person, a hostname or a path of a particular setup.
