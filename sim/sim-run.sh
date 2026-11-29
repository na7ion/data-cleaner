#!/bin/bash
# Run DataPrep's CLI on every simulation workbook.
source ~/.cargo/env
cd ~/dp || exit 1
SIM="/mnt/c/Users/IT Admin/Documents/Autism/DataPrep_Simulation"
rm -rf "$SIM" ~/dp/input ~/dp/truth
./target/release/examples/gen_sim "$SIM"
for f in "$SIM"/input/*/*.xlsx; do
  n=$(basename "$f" .xlsx)
  echo
  echo "################ $n"
  mkdir -p "$SIM/output/$n"
  [ -f "/mnt/c/Users/IT Admin/Documents/Autism/sim-custom/$n.csv" ] && cp "/mnt/c/Users/IT Admin/Documents/Autism/sim-custom/$n.csv" "$SIM/output/$n/custom_mappings.csv"
  ./target/release/examples/clean "$f" "$SIM/output/$n" 2>&1 | head -40| head -40
done
