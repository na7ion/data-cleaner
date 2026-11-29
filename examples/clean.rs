//! Command-line runner (also used for testing on Linux):
//! cargo run --release --example clean -- <file.xlsx> <out_dir> [--all-sheets] [--sheets "Sheet A,Sheet B"] [--apply-suggested]
use dataprep::{list_sheets, run, Options, PromptContext, SheetRef};
use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let file = PathBuf::from(&args[1]);
    let out = PathBuf::from(&args[2]);
    let all = args.iter().any(|a| a == "--all-sheets");
    // --sheets "A,B": exactly these sheets, like ticking them in the app
    let only: Option<Vec<String>> = args
        .iter()
        .position(|a| a == "--sheets")
        .and_then(|i| args.get(i + 1))
        .map(|s| s.split(',').map(|x| x.trim().to_string()).collect());
    let opts = Options { apply_suggested_merges: args.iter().any(|a| a == "--apply-suggested"), ..Options::default() };
    let sheets: Vec<SheetRef> = list_sheets(&file)?
        .into_iter()
        .inspect(|m| eprintln!("sheet {:<28} {:>6} rows  {}", m.name, m.rows, m.kind.label()))
        .filter(|m| match &only {
            Some(o) => o.contains(&m.name),
            None => all || m.kind.include_by_default(),
        })
        .map(|m| SheetRef { file: file.clone(), sheet: m.name })
        .collect();
    let res = run(&sheets, &opts, &PromptContext::default(), &out)?;
    for t in &res.tables {
        eprintln!("table {:<28} {:>6} rows  {}", t.file_name, t.rows, t.role);
    }
    for c in &res.checks {
        eprintln!("{} {}", if c.ok { "PASS" } else { "WARN" }, c.text);
    }
    eprintln!("rejected={} problem_rows={} repaired_rows={} mappings={} suggested={}", res.rejected, res.flagged_rows, res.repaired_rows, res.mappings.len(), res.mappings.iter().filter(|m| m.rule.starts_with("SUGGESTED")).count());
    Ok(())
}
