#!/usr/bin/env bash
# Render utterances.tsv to 16 kHz mono 16-bit WAV with macOS `say`, one folder per voice.
# Usage: render.sh [voice ...]   (defaults below). Output: audio/<voice>/<id>.wav (gitignored).
set -euo pipefail
cd "$(dirname "$0")"
voices=("$@")
[ ${#voices[@]} -eq 0 ] && voices=(Samantha Reed Daniel Karen Rishi)
while IFS=$'\t' read -r id text; do
  [ -z "$id" ] && continue
  for v in "${voices[@]}"; do
    mkdir -p "audio/$v"
    say -v "$v" -o "audio/$v/$id.wav" --data-format=LEI16@16000 "$text"
  done
done < utterances.tsv
echo "rendered $(wc -l < utterances.tsv | tr -d ' ') utterances x ${#voices[@]} voices into audio/" >&2
