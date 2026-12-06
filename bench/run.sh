#!/usr/bin/env bash
# Local before/after bench for MichiN. See bench/README.md.
set -euo pipefail

BENCH_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
MICHIN="${MICHIN:-michin}"
SESSIONS_DIR="$HOME/.michin/sessions"
DEFAULT_TIMEOUT=1800
TIMEOUT_EXIT_CODE=124
KILL_GRACE_SECONDS=5

usage() {
    cat <<'EOF'
Usage:
  bench/run.sh --model <id> --rounds <n> --label <name> [--task <name>]... [--timeout <seconds>]
  bench/run.sh --check-fixtures
  bench/run.sh --self-test

Options:
  --timeout <seconds>  wall-clock limit per run (default 1800, 0 = none)

Env:
  MICHIN               michin binary (default: michin on PATH)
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

find_session() {
    local work="$1" index="$SESSIONS_DIR/index.json"
    [[ -f "$index" ]] || return 0
    jq -r --arg p "$work" \
        '[.sessions[] | select(.project == $p)] | sort_by(.created_at) | last | .path // empty' \
        "$index"
}

session_metrics() {
    local file="$1"
    if [[ -z "$file" || ! -s "$file" ]]; then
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

process_tree() {
    local child
    echo "$1"
    for child in $(pgrep -P "$1" || true); do
        process_tree "$child"
    done
}

any_alive() {
    local pid
    for pid in "$@"; do
        kill -0 "$pid" 2>/dev/null && return 0
    done
    return 1
}

# The bash tool puts each command in its own process group, so killing michin
# or its group would orphan a running build. Walk the tree instead.
kill_tree() {
    local pids waited=0
    read -r -a pids <<<"$(process_tree "$1" | tr '\n' ' ')"
    kill -TERM "${pids[@]}" 2>/dev/null || true
    while any_alive "${pids[@]}" && [[ "$waited" -lt "$KILL_GRACE_SECONDS" ]]; do
        sleep 1
        waited=$((waited + 1))
    done
    kill -KILL "${pids[@]}" 2>/dev/null || true
}

run_one() {
    local task="$1" round="$2" model="$3" label="$4" out="$5" timeout="$6"
    local tdir="$BENCH_DIR/tasks/$task" work log start end code pass session metrics pid timed_out=false
    work="$(cd "$(mktemp -d "${TMPDIR:-/tmp}/michin-bench-$task.XXXXXX")" && pwd -P)"
    log="$work.log"
    bash "$tdir/setup.sh" "$work" >/dev/null

    start=$(date +%s)
    code=0
    "$MICHIN" -m "$model" -C "$work" prompt "$(cat "$tdir/prompt.md")" >"$log" 2>&1 &
    pid=$!
    while kill -0 "$pid" 2>/dev/null; do
        if [[ "$timeout" -gt 0 && $(($(date +%s) - start)) -ge "$timeout" ]]; then
            kill_tree "$pid"
            timed_out=true
            break
        fi
        sleep 1
    done
    wait "$pid" || code=$?
    [[ "$timed_out" == false ]] || code=$TIMEOUT_EXIT_CODE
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
         + {session: (if $session == "" then null else $session end), log: $log}' >>"$out"
    echo "$task round $round: pass=$pass exit=$code wall=$((end - start))s"
    rm -rf "$work"
}

run_bench() {
    local model="" rounds="" label="" timeout="$DEFAULT_TIMEOUT" tasks=() task round out
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --model) model="$2"; shift 2 ;;
            --rounds) rounds="$2"; shift 2 ;;
            --label) label="$2"; shift 2 ;;
            --task) tasks+=("$2"); shift 2 ;;
            --timeout) timeout="$2"; shift 2 ;;
            *) usage >&2; die "unknown argument: $1" ;;
        esac
    done
    [[ -n "$model" && -n "$rounds" && -n "$label" ]] || { usage >&2; die "--model, --rounds and --label are required"; }
    [[ "$rounds" =~ ^[1-9][0-9]*$ ]] || die "--rounds must be a positive integer"
    [[ "$timeout" =~ ^[0-9]+$ ]] || die "--timeout must be a non-negative integer"
    [[ "$label" =~ ^[A-Za-z0-9._-]+$ ]] || die "--label may use only letters, digits, '.', '_' and '-'"
    [[ ${#tasks[@]} -gt 0 ]] || read -r -a tasks <<<"$(task_names | tr '\n' ' ')"
    for task in "${tasks[@]}"; do
        [[ -d "$BENCH_DIR/tasks/$task" ]] || die "no such task: $task"
    done

    mkdir -p "$BENCH_DIR/results"
    out="$BENCH_DIR/results/$label.jsonl"
    [[ ! -e "$out" ]] || die "$out exists; use a new --label"
    for round in $(seq 1 "$rounds"); do
        for task in "${tasks[@]}"; do
            run_one "$task" "$round" "$model" "$label" "$out" "$timeout"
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

    mkdir -p "$tmp/bench/tasks/stub" "$tmp/home/.michin/sessions"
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
: >"$HOME/.michin/sessions/s1.jsonl"
jq -n --arg p "$work" --arg f "$HOME/.michin/sessions/s1.jsonl" \
    '{sessions: [{id: "s1", path: $f, project: $p, created_at: 1}]}' >"$HOME/.michin/sessions/index.json"
sleep "${STUB_SLEEP:-0}"
touch "$work/done.txt"
cp "$FIXTURE_SESSION" "$HOME/.michin/sessions/s1.jsonl"
EOF
    chmod +x "$tmp/michin"

    run_stub() {
        MICHIN="$tmp/michin" HOME="$tmp/home" \
            FIXTURE_SESSION="$BENCH_DIR/fixtures/session.jsonl" \
            bash "$tmp/bench/run.sh" --model stub-model --rounds 1 "$@" >/dev/null
    }
    run_stub --label selftest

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

    STUB_SLEEP=30 run_stub --label timeout --timeout 1
    line="$(cat "$tmp/bench/results/timeout.jsonl")"
    if ! jq -e '.exit_code == 124 and .pass == false and .wall_seconds < 10 and .turns == null' <<<"$line" >/dev/null; then
        echo "FAIL run.sh: unexpected timed-out row: $line"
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
