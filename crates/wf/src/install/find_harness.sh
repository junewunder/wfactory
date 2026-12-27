find_harness() {
  looked=$top;
  until "$@"; do
    outer=$(git -C "$top" rev-parse --show-superproject-working-tree 2>/dev/null) || return 1;
    case $top in "$outer"/*) [ -n "$outer" ] || return 1 ;; *) return 1 ;; esac;
    top=$outer;
    looked="$looked, $top";
  done;
}
