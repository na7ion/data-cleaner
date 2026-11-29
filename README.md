# DataPrep for Power BI

A portable Windows app (one `.exe`, no install) that turns messy multi-sheet Excel files into
Power BI-ready Parquet. It also writes a privacy-safe schema prompt you can paste into Claude for
a dashboard design.

- End-user guide: [docs/HOW-TO-USE.md](docs/HOW-TO-USE.md)
- Core cleaning logic: `src/lib.rs` · GUI: `src/main.rs` · End-to-end test: `tests/end_to_end.rs`

## Build
Every push builds the app with GitHub Actions (**Actions** tab → latest run → **DataPrep-windows** artifact).
Push a tag such as `v1.0.0` to attach a zip to a GitHub Release, which gives you a permanent download link.

Local build (requires Rust): `cargo test --release && cargo build --release` → `target/release/DataPrep.exe`.

## Deploying to coworkers
Copy `DataPrep.exe` anywhere, for example a shared drive or `C:\Tools\`, and give people a desktop shortcut.
It's unsigned, so:
- **SmartScreen** shows "Windows protected your PC" on first run. Users click **More info → Run anyway**.
- PCs with **Smart App Control** turned on block unsigned apps outright. To run it there, code-sign the exe,
  for example with Azure Trusted Signing.
