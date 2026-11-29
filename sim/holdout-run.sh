#!/bin/bash
# Generate the hold-out set and clean every file (with timing).
source ~/.cargo/env
cd ~/dp || exit 1
H="/mnt/c/Users/IT Admin/Documents/Autism/DataPrep_Holdout"
rm -rf "$H"
cargo build -q --release --example gen_holdout --example clean 2>&1 | grep -E "^error" -A 8
./target/release/examples/gen_holdout "$H"
for f in "$H"/input/*.xlsx; do
  n=$(basename "$f" .xlsx)
  echo
  echo "################ $n"
  start=$(date +%s.%N)
  ./target/release/examples/clean "$f" "$H/output/$n" 2>&1 | head -40
  end=$(date +%s.%N)
  echo "seconds=$(echo "$end - $start" | bc)" | tee "$H/output/$n/time.txt"
done
