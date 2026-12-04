#!/usr/bin/env bash
# Local before/after bench for MichiN. See bench/README.md.
set -euo pipefail

BENCH_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
MICHIN="${MICHIN:-michin}"
SESSIONS_DIR="${MICHIN_SESSIONS_DIR:-$HOME/.michin/sessions}"

usage() {
    cat <<'EOF'
Usage:
  bench/run.sh --model <id> --rounds <n> --label <name> [--task <name>]...
  bench/run.sh --check-fixtures
  bench/run.sh --self-test

Env:
  MICHIN               michin binary (default: michin on PATH)
  MICHIN_SESSIONS_DIR  session dir michin writes to (default: ~/.michin/sessions)
EOF
}

die() {
    echo "error: $*" >&2
    exit 2
}

task_names() {
    local d
    for d in "$BENCH_DIR"/tasks/*/; do
        basename "$d"
    done
}

# Prints the session JSONL path michin created for working dir $1, if any.
find_session() {
    local work="$1" index="$SESSIONS_DIR/index.json"
    [[ -f "$index" ]] || return 0
    jq -r --arg p "$work" \
        '[.sessions[] | select(.project == $p)] | sort_by(.created_at) | last | .path // empty' \
        "$index"
}

# Prints {turns, tool_calls, input_tokens, cached_tokens, output_tokens} for session $1.
session_metrics() {
    local file="$1"
    if [[ -z "$file" || ! -f "$file" ]]; then
        echo '{"turns":null,"tool_calls":null,"input_tokens":null,"cached_tokens":null,"output_tokens":null}'
        return
    fi
    jq -s '[.[] | select(.type == "assistant")] | {
        turns: length,
        tool_calls: (map([.content[]? | select(.type == "tool_call")] | length) | add // 0),
        input_tokens: (map(.usage.input_tokens // 0) | add // 0),
        cached_tokens: (map(.usage.cache_read_tokens // 0) | add // 0),
        output_tokens: (map(.usage.output_tokens // 0) | add // 0)
    }' "$file"
}

# Runs task $1 once; appends one JSON line to $out.
run_one() {
    local task="$1" round="$2" model="$3" label="$4" out="$5"
    local tdir="$BENCH_DIR/tasks/$task" work log start end code pass session metrics
    work="$(cd "$(mktemp -d "${TMPDIR:-/tmp}/michin-bench-$task.XXXXXX")" && pwd -P)"
    log="$work.log"
    bash "$tdir/setup.sh" "$work" >/dev/null

    start=$(date +%s)
    code=0
    "$MICHIN" -m "$model" -C "$work" prompt "$(cat "$tdir/prompt.md")" >"$log" 2>&1 || code=$?
    end=$(date +%s)

    pass=false
    if (cd "$work" && bash "$tdir/check.sh") >>"$log" 2>&1; then
        pass=true
    fi

    session="$(find_session "$work")"
    metrics="$(session_metrics "$session")"
    jq -nc \
        --arg label "$label" --arg model "$model" --arg task "$task" \
        --argjson round "$round" --argjson pass "$pass" --argjson exit_code "$code" \
        --argjson wall_seconds "$((end - start))" --arg session "$session" --arg log "$log" \
        --argjson m "$metrics" \
        '{label: $label, model: $model, task: $task, round: $round, pass: $pass,
          exit_code: $exit_code, wall_seconds: $wall_seconds} + $m
         + {session: $session, log: $log}' >>"$out"
    echo "$task round $round: pass=$pass exit=$code wall=$((end - start))s"
    rm -rf "$work"
}

run_bench() {
    local model="" rounds="" label="" tasks=() task round out
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --model) model="$2"; shift 2 ;;
            --rounds) rounds="$2"; shift 2 ;;
            --label) label="$2"; shift 2 ;;
            --task) tasks+=("$2"); shift 2 ;;
            *) usage >&2; die "unknown argument: $1" ;;
        esac
    done
    [[ -n "$model" && -n "$rounds" && -n "$label" ]] || { usage >&2; die "--model, --rounds and --label are required"; }
    [[ "$rounds" =~ ^[1-9][0-9]*$ ]] || die "--rounds must be a positive integer"
    [[ "$label" =~ ^[A-Za-z0-9._-]+$ ]] || die "--label may use only letters, digits, '.', '_' and '-'"
    [[ ${#tasks[@]} -gt 0 ]] || read -r -a tasks <<<"$(task_names | tr '\n' ' ')"

    mkdir -p "$BENCH_DIR/results"
    out="$BENCH_DIR/results/$label.jsonl"
    for round in $(seq 1 "$rounds"); do
        for task in "${tasks[@]}"; do
            [[ -d "$BENCH_DIR/tasks/$task" ]] || die "no such task: $task"
            run_one "$task" "$round" "$model" "$label" "$out"
        done
    done
    echo "results: $out"
}

check_fixtures() {
    local task work failed=0
    for task in $(task_names); do
        work="$(mktemp -d "${TMPDIR:-/tmp}/michin-bench-fixture.XXXXXX")"
        bash "$BENCH_DIR/tasks/$task/setup.sh" "$work" >/dev/null
        if (cd "$work" && bash "$BENCH_DIR/tasks/$task/check.sh") >/dev/null 2>&1; then
            echo "FAIL $task: check.sh passes on the untouched fixture"
            failed=1
        else
            echo "ok   $task: check.sh fails on the untouched fixture"
        fi
        rm -rf "$work"
    done
    return "$failed"
}

self_test() {
    local tmp line field failed=0 cmp
    tmp="$(mktemp -d "${TMPDIR:-/tmp}/michin-bench-selftest.XXXXXX")"
    trap 'rm -rf "$tmp"' RETURN

    mkdir -p "$tmp/bench/tasks/stub" "$tmp/sessions"
    cp "$BENCH_DIR/run.sh" "$tmp/bench/"
    echo 'touch "$1/seed"' >"$tmp/bench/tasks/stub/setup.sh"
    echo 'Create done.txt.' >"$tmp/bench/tasks/stub/prompt.md"
    echo 'test -f seed && test -f done.txt' >"$tmp/bench/tasks/stub/check.sh"

    cat >"$tmp/michin" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
while [[ $# -gt 0 ]]; do
    case "$1" in
        -C) work="$2"; shift 2 ;;
        *) shift ;;
    esac
done
touch "$work/done.txt"
cp "$FIXTURE_SESSION" "$MICHIN_SESSIONS_DIR/s1.jsonl"
jq -n --arg p "$work" --arg f "$MICHIN_SESSIONS_DIR/s1.jsonl" \
    '{sessions: [{id: "s1", path: $f, project: $p, created_at: 1}]}' >"$MICHIN_SESSIONS_DIR/index.json"
EOF
    chmod +x "$tmp/michin"

    MICHIN="$tmp/michin" MICHIN_SESSIONS_DIR="$tmp/sessions" \
        FIXTURE_SESSION="$BENCH_DIR/fixtures/session.jsonl" \
        bash "$tmp/bench/run.sh" --model stub-model --rounds 1 --label selftest >/dev/null

    line="$(cat "$tmp/bench/results/selftest.jsonl")"
    for field in label model task round pass exit_code wall_seconds turns tool_calls \
        input_tokens cached_tokens output_tokens; do
        if ! jq -e --arg f "$field" 'has($f) and .[$f] != null' <<<"$line" >/dev/null; then
            echo "FAIL run.sh: field '$field' missing or null"
            failed=1
        fi
    done
    if ! jq -e '.task == "stub" and .pass == true and .turns == 2 and .tool_calls == 3
        and .input_tokens == 3000 and .cached_tokens == 1500 and .output_tokens == 300' \
        <<<"$line" >/dev/null; then
        echo "FAIL run.sh: unexpected values: $line"
        failed=1
    fi

    cmp="$(bash "$BENCH_DIR/compare.sh" "$BENCH_DIR/fixtures/a.jsonl" "$BENCH_DIR/fixtures/b.jsonl")"
    if ! grep -Eq '^small-bugfix +.*pass +0\.50 +1\.00 +\+0\.50' <<<"$cmp" \
        || ! grep -Eq '^TOTAL +.*input_tokens +2000\.0 +1500\.0 +-500\.0' <<<"$cmp"; then
        echo "FAIL compare.sh: unexpected output:"
        echo "$cmp"
        failed=1
    fi

    if [[ "$failed" -eq 0 ]]; then
        echo "self-test ok"
    fi
    return "$failed"
}

case "${1:-}" in
    --self-test) self_test ;;
    --check-fixtures) check_fixtures ;;
    -h|--help|"") usage ;;
    *) run_bench "$@" ;;
esac
