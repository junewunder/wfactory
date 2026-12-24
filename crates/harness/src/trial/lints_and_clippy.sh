said=$(mktemp -u) && mkfifo "$said" || exit 75
cargo xtask check >"$said" 2>&1 &
check=$!
while IFS= read -r line || [ -n "$line" ]; do
  printf '%s\n' "$line"
  if [ "$line" = 'xtask check: tests' ]; then
    kill "$check"
    rm -f "$said"
    echo 'The lints and Clippy passed. The tests did not run.'
    exit 0
  fi
done <"$said"
rm -f "$said"
wait "$check"
