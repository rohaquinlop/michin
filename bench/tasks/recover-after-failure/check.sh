#!/usr/bin/env bash
set -eu
[ "$(cat config.ini)" = "$(printf '[server]\nhost = db.internal\nport = 5433\nuser = svc_report')" ]
