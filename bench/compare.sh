#!/usr/bin/env bash
# Prints per-task and total means for two bench result files, and the delta (b - a).
set -euo pipefail

if [[ $# -ne 2 ]]; then
    echo "Usage: bench/compare.sh <a.jsonl> <b.jsonl>" >&2
    exit 2
fi

jq -nr --slurpfile a "$1" --slurpfile b "$2" '
  def metrics: ["pass", "turns", "tool_calls", "input_tokens", "cached_tokens", "output_tokens", "wall_seconds"];
  def mean(f): (map(f | select(. != null)) | if length == 0 then null else add / length end);
  def val(m): if m == "pass" then (if .pass then 1 else 0 end) else .[m] end;
  def dec(n): ((. * pow(10; n)) | round / pow(10; n) | tostring | split(".")) as $p
              | $p[0] + "." + (($p[1] // "") + ("0" * n))[:n];
  def fmt(m): if . == null then "-" elif m == "pass" then dec(2) else dec(1) end;
  def signed(m): if . == null then "-" elif . >= 0 then "+" + fmt(m) else fmt(m) end;
  def pad(n): tostring | . + (" " * ([n - length, 0] | max));
  def rows(name; ra; rb):
    metrics[] as $m
    | (ra | mean(val($m))) as $x | (rb | mean(val($m))) as $y
    | [ (name | pad(24)), ($m | pad(14)), ($x | fmt($m) | pad(12)), ($y | fmt($m) | pad(12)),
        (if $x == null or $y == null then null else $y - $x end | signed($m)) ] | join(" ");
  ([("task" | pad(24)), ("metric" | pad(14)), ("a" | pad(12)), ("b" | pad(12)), "delta"] | join(" ")),
  (($a + $b | map(.task) | unique)[] as $t
    | rows($t; $a | map(select(.task == $t)); $b | map(select(.task == $t)))),
  rows("TOTAL"; $a; $b)
'
