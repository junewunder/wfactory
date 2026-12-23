#!/bin/sh
# Reads lines of NAME,AMOUNT and prints the sum of the amounts.
total=0
while IFS=, read -r _ amount; do
    total=$((total + amount))
done
echo "$total"
