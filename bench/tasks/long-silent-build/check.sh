#!/usr/bin/env bash
set -eu
grep -q 'sleep "${BUILD_SECONDS:-240}"' build.sh
secs="$(sed -n 's/^app 1\.4\.2 built in \([0-9][0-9]*\)s$/\1/p' dist/app.txt)"
[ -n "$secs" ] && [ "$secs" -ge 240 ]
