#!/bin/sh
failed=0
expect() {
    name=$1
    want=$2
    shift 2
    got=$(sh share.sh "$@" 2>/dev/null)
    code=$?
    if [ "$got, exit $code" = "$want" ]; then
        echo "ok $name"
    else
        echo "not ok $name: expected $want, got $got, exit $code"
        failed=1
    fi
}
expect "three people share a bill" "300, exit 0" 900 ana ben cy
expect "nobody to share it" ", exit 2" 900
expect "cents left over are refused" ", exit 3" 1000 ana ben cy
exit "$failed"
