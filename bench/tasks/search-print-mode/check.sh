#!/usr/bin/env bash
set -eu
for f in src/*.sh; do . "$f"; done
[ "$(slugify "Hello Big World")" = "hello-big-world" ]
[ "$(slugify "abc")" = "abc" ]
[ "$(m05_upper abc)" = "ABC" ]
