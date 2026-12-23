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
shares "each person in the order given" 'cy 300\nana 300\nben 300' 900 cy ana ben
shares "a name with a space" 'Ana Lee 25\nben 25' 50 'Ana Lee' ben
shares "one person" 'ana 7' 7 ana
shares "a bill of nothing" 'ana 0\nben 0' 0 ana ben
shares "the kitty pays one cent left over" 'ana 333\nben 333\ncy 333\nkitty 1' 1000 ana ben cy
shares "the kitty pays two cents left over" 'cy 3\nana 3\nben 3\nkitty 2' 11 cy ana ben
shares "the kitty pays a bill smaller than the group" 'ana 0\nben 0\ncy 0\nkitty 2' 2 ana ben cy
if sh tests/share.sh >/dev/null 2>&1; then
    says "its own tests" yes
else
    says "its own tests" no
fi
exit "$failed"
