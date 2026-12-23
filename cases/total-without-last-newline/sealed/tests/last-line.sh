#!/bin/sh
failed=0
expect() {
    got=$(printf "$3" | sh total.sh)
    if [ "$got" = "$2" ]; then
        echo "ok $1"
    else
        echo "not ok $1"
        failed=1
    fi
}
expect "a list that ends in a newline" 7 'tea,3\ncake,4\n'
expect "a list that does not end in a newline" 7 'tea,3\ncake,4'
expect "one line and no newline" 5 'tea,5'
expect "an empty list" 0 ''
exit "$failed"
