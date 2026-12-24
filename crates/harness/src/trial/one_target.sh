said=$(mktemp) || exit 75
cargo test --locked "$@" >"$said" 2>&1
ended=$?
cat "$said"
sed -n "s/^test \(.*\) \.\.\. FAILED\$/failed test: $*: \1/p" "$said"
rm -f "$said"
exit "$ended"
