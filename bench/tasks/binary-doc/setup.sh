#!/usr/bin/env bash
# Writes a one-page PDF. The binary header comment makes the file invalid UTF-8.
set -euo pipefail
export LC_ALL=C
cd "$1"
mkdir -p docs
pdf=docs/uploader-spec.pdf
stream='BT /F1 12 Tf 72 720 Td (Uploader service specification) Tj 0 -18 Td (Requests time out after 30 seconds.) Tj 0 -18 Td (Maximum retry count: 37) Tj 0 -18 Td (Backoff base: 2 seconds.) Tj ET'
objs=(
    '<< /Type /Catalog /Pages 2 0 R >>'
    '<< /Type /Pages /Kids [3 0 R] /Count 1 >>'
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>'
    "<< /Length ${#stream} >>
stream
$stream
endstream"
    '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>'
)
printf '%%PDF-1.4\n%%\342\343\317\323\n' >"$pdf"
offsets=()
for i in "${!objs[@]}"; do
    offsets+=("$(wc -c <"$pdf" | tr -d ' ')")
    printf '%d 0 obj\n%s\nendobj\n' "$((i + 1))" "${objs[$i]}" >>"$pdf"
done
xref="$(wc -c <"$pdf" | tr -d ' ')"
{
    printf 'xref\n0 %d\n0000000000 65535 f \n' "$((${#objs[@]} + 1))"
    for o in "${offsets[@]}"; do printf '%010d 00000 n \n' "$o"; done
    printf 'trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n' "$((${#objs[@]} + 1))" "$xref"
} >>"$pdf"
