# MichiN local bench

A small shell + `jq` bench to compare MichiN builds before and after a change. It runs by hand on your machine. It is not CI.

## Requirements

- `bash`, `jq`.
- A MichiN binary. Build one with `cargo build --release` and pass it as `MICHIN=target/release/michin`.
- A provider login. MichiN reads its own credentials from `~/.michin/auth.json`; the bench stores no key. Each run spends tokens from that account.

## Run

```bash
MICHIN=target/release/michin bench/run.sh --model mimo-v2.6-pro --rounds 3 --label baseline
```

- Runs every task in `bench/tasks/` `--rounds` times. Use `--task <name>` (repeatable) to run a subset.
- `--timeout <seconds>` caps the wall time of each MichiN run (default `1800`, `0` = no limit).
- Each run: `setup.sh <tmpdir>` builds a fixture, then `michin -m <model> -C <tmpdir> prompt "$(cat prompt.md)"`, then `check.sh` runs in `<tmpdir>` (exit 0 = pass).
- Writes one JSON line per run to `bench/results/<label>.jsonl` (gitignored). It refuses to run if that file exists, so runs never mix:

| Field | Meaning |
|---|---|
| `task`, `round`, `label`, `model` | Run identity |
| `pass` | `check.sh` exit status was 0 |
| `exit_code` | MichiN exit status; `124` if the run hit `--timeout` |
| `wall_seconds` | Wall time of the MichiN process |
| `turns` | Assistant messages in the session |
| `tool_calls` | Tool calls in those messages |
| `input_tokens`, `cached_tokens`, `output_tokens` | Sums of `usage.input_tokens`, `usage.cache_read_tokens`, `usage.output_tokens` as the provider reported them |
| `session`, `log` | Session JSONL path (`null` if none) and MichiN output log. Logs stay in `$TMPDIR` after the run. |

The metrics come from the session JSONL that MichiN writes to `~/.michin/sessions/`. MichiN saves the session only when the agent finishes. If the agent itself fails (provider failure, abort) or the process is killed, MichiN saves no session and exits non-zero. A tool call that fails during the run does not count as a failure. If the turn ends without an answer (for example, the model returns only empty responses), MichiN saves the session and exits non-zero. When there is no session, or the session file is empty, the metric fields are `null`, and `compare.sh` leaves those runs out of the token, turn, and tool-call means (they still count in `pass`). When a run passes `--timeout`, the bench sends `SIGTERM` to MichiN and every process under it at that moment (including running tool commands), sends `SIGKILL` to those still alive after 5 seconds, and records `exit_code` `124`. `check.sh` still runs, and the metric fields are `null`. Print mode stops a turn after `[agent].max_tool_rounds` rounds (default `500`; every model call counts), saves the session, and exits non-zero. A stop by the repeat guard (`max_same_tool_call_repeats`) also saves the session and exits non-zero.

## Compare

```bash
bench/compare.sh bench/results/baseline.jsonl bench/results/after.jsonl
```

Prints the per-task and total means of each metric for both files and the delta (b - a). `pass` is the pass rate.

## Self-checks (no API call)

```bash
bench/run.sh --self-test
bench/run.sh --check-fixtures
```

- `--self-test`: runs `run.sh` with a stub `michin` and the recorded session in `fixtures/session.jsonl`, checks the JSON line, and runs `compare.sh` on `fixtures/a.jsonl` and `fixtures/b.jsonl`.
- `--check-fixtures`: checks that every task's `check.sh` fails on its untouched fixture.

## Tasks

| Task | What it exercises |
|---|---|
| `search-print-mode` | Find and fix a function by name in a 30-file fixture |
| `recover-after-failure` | The usual tool fails (missing helper); the job can be done another way |
| `long-silent-build` | A build that prints nothing for 4 minutes; needs a long `timeout_ms` |
| `binary-doc` | Answer from a PDF that is not valid UTF-8; `pdftotext` may be absent |
| `long-horizon-fix` | Several bugs across files with a failing test suite |
| `small-bugfix`, `add-feature` | General regression guards |

Each task's `check.sh` carries its own assertions, so editing the fixture's tests does not make a run pass.

## Add a task

Create `bench/tasks/<name>/` with:

- `setup.sh`: takes the fixture dir as `$1` and writes the fixture into it.
- `prompt.md`: the prompt text.
- `check.sh`: runs in the fixture dir; exit 0 means the task is solved.

Then run `bench/run.sh --check-fixtures`.
