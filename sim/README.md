# Simulation: 12 messy department workbooks

`examples/gen_sim.rs` writes 12 workbooks (3 sales, 2 HR, 5 finance, 1 IT, 1 logistics)
with realistic problems, plus a ground-truth file for each. Report/pivot sheets are computed
from the clean data, so DataPrep's own reconciliation scores it.

    cargo run --release --example gen_sim -- <sim_dir>       # generate
    bash sim/sim-run.sh                                       # clean all 12 (paths inside)
    python3 sim/sim-score.py                                  # score against the truth (66 checks)

`custom/` holds the `custom_mappings.csv` a person would write for true synonyms
(Hotel → Lodging) that no rule can guess.
