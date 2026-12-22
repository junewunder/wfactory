#!/bin/sh
# a wf factory's MCP launcher, written by its mcp --install: wfactory
# Starts the newest wf build here that can open the state, because a client gives up on
# its server sooner than cargo builds one. With none, it builds: the build goes on when
# the client gives up, so the next session finds it.
main=$(git rev-parse --path-format=absolute --git-common-dir)/..
IFS='
'
for built in $(ls -t "$main"/.wf/run/*/wfactory "$main"/target/release/wfactory "$main"/crates/harness/target/release/wfactory target/release/wfactory crates/harness/target/release/wfactory 2>/dev/null); do
  "$built" job list </dev/null >/dev/null 2>&1 && exec "$built" mcp
done
cargo build -q --release --manifest-path crates/harness/Cargo.toml --bin wfactory </dev/null >&2
exec cargo run -q --release --manifest-path crates/harness/Cargo.toml --bin wfactory -- mcp
