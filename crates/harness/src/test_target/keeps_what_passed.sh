test -f xtask/src/test_run/as_cargo_test.rs && exec cargo run --quiet --package xtask -- test "$@"; exec cargo test "$@"
