#!/bin/sh
# a wf factory's MCP launcher, written by its mcp --install: wfactory
# Starts a build that is there, because a client gives up on its server sooner than cargo
# builds one: this checkout's release build, else the main checkout's, else a run's copy,
# passing over any that cannot open the state. With none, it builds: the build goes on
# when the client gives up, so the next session finds it.
main=$(cd "$(git rev-parse --path-format=absolute --git-common-dir)/.." && pwd)
IFS='
'
for built in $(
  ls -t target/release/wfactory crates/harness/target/release/wfactory 2>/dev/null
  ls -t "$main"/target/release/wfactory "$main"/crates/harness/target/release/wfactory 2>/dev/null
  ls -t "$main"/.wf/run/*/wfactory 2>/dev/null
); do
  "$built" job list </dev/null >/dev/null 2>&1 && exec "$built" mcp
done
cargo build -q --release --manifest-path crates/harness/Cargo.toml --bin wfactory </dev/null >&2
exec cargo run -q --release --manifest-path crates/harness/Cargo.toml --bin wfactory -- mcp
