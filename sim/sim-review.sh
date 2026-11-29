#!/bin/bash
# Compact review: truth expectations + output schema for each simulation file.
# Usage: sim-review.sh [name-filter] [column-regex]
SIM="/mnt/c/Users/IT Admin/Documents/Autism/DataPrep_Simulation"
for t in "$SIM"/truth/*.md; do
  n=$(basename "$t" .md)
  [ -n "$1" ] && [[ "$n" != *"$1"* ]] && continue
  echo "=================================================================== $n"
  sed -n '/## Expected/,$p' "$t" | tail -n +2
  echo "--- output"
  grep -E '^(### `|\| )' "$SIM/output/$n/schema_summary.md" | grep -vE '^\|---|^\| Column \|' | grep -E "${2:-.}" | cut -c1-230
  grep -E "^- (✅|⚠️)" "$SIM/output/$n/schema_summary.md" | cut -c1-260
done
