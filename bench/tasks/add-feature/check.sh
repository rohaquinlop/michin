#!/usr/bin/env bash
set -eu
t="$(mktemp -d)"
trap 'rm -rf "$t"' EXIT
export TODO_FILE="$t/todo.txt"
./todo.sh add a
./todo.sh add b
./todo.sh done 2
[ "$(./todo.sh list)" = "$(printf '1. a\n2. [x] b')" ]
before="$(cat "$TODO_FILE")"
if ./todo.sh done 9 2>/dev/null; then exit 1; fi
[ "$(cat "$TODO_FILE")" = "$before" ]
