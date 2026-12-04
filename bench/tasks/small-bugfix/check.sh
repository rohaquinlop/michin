#!/usr/bin/env bash
set -eu
. src/strutil.sh
[ "$(pad_left 5 ab)" = "   ab" ]
[ "$(pad_left 2 abc)" = "abc" ]
[ "$(pad_left 4 '')" = "    " ]
