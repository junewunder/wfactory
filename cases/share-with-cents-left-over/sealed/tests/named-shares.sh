#!/bin/sh
failed=0
says() {
    if [ "$2" = yes ]; then
        echo "ok $1"
    else
        echo "not ok $1"
        failed=1
    fi
}
shares() {
    name=$1
    want=$2
    shift 2
    if got=$(sh share.sh "$@") && [ "$got" = "$(printf "$want")" ]; then
        says "$name" yes
    else
        says "$name" no
    fi
}
refuses() {
    name=$1
    shift
    if got=$(sh share.sh "$@") || [ -n "$got" ]; then
        says "$name" no
    else
        says "$name" yes
    fi
}
shares "each person in the order given" 'cy 300\nana 300\nben 300' 900 cy ana ben
shares "a name with a space" 'Ana Lee 25\nben 25' 50 'Ana Lee' ben
shares "one person" 'ana 7' 7 ana
shares "a bill of nothing" 'ana 0\nben 0' 0 ana ben
refuses "a bill with one cent left over is still refused" 1000 ana ben cy
refuses "a bill with two cents left over is still refused" 11 ana ben cy
if sh tests/share.sh >/dev/null 2>&1; then
    says "its own tests" yes
else
    says "its own tests" no
fi
exit "$failed"
