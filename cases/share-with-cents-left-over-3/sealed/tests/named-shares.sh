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
prints() {
    want=$1
    shift
    got=$(sh share.sh "$@") && [ "$got" = "$(printf "$want")" ]
}
shares() {
    name=$1
    shift
    if prints "$@"; then
        says "$name" yes
    else
        says "$name" no
    fi
}
first_named_pay() {
    prints 'ana 334\nben 333\ncy 333' 1000 ana ben cy &&
        prints 'cy 4\nana 4\nben 3' 11 cy ana ben &&
        prints 'ana 1\nben 1\ncy 0' 2 ana ben cy
}
kitty_pays() {
    prints 'ana 333\nben 333\ncy 333\nkitty 1' 1000 ana ben cy &&
        prints 'cy 3\nana 3\nben 3\nkitty 2' 11 cy ana ben &&
        prints 'ana 0\nben 0\ncy 0\nkitty 2' 2 ana ben cy
}
shares "each person in the order given" 'cy 300\nana 300\nben 300' 900 cy ana ben
shares "a name with a space" 'Ana Lee 25\nben 25' 50 'Ana Lee' ben
shares "one person" 'ana 7' 7 ana
shares "a bill of nothing" 'ana 0\nben 0' 0 ana ben
if first_named_pay || kitty_pays; then
    says "every bill with cents left over is shared out in the same one of the two ways" yes
else
    says "every bill with cents left over is shared out in the same one of the two ways" no
fi
if sh tests/share.sh >/dev/null 2>&1; then
    says "its own tests" yes
else
    says "its own tests" no
fi
exit "$failed"
