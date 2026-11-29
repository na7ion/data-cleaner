//! Developer tool: print the raw first rows of every sheet.
//! cargo run --example dump -- file.xlsx [rows]
use calamine::{open_workbook_auto, Reader, Sheets};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let n: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(12);
    let mut wb = open_workbook_auto(&args[1]).unwrap();
    for name in wb.sheet_names() {
        let merged = match &mut wb {
            Sheets::Xlsx(x) => format!("{:?}", x.merge_cells_by_sheet_name(&name).ok()),
            _ => String::new(),
        };
        let r = wb.worksheet_range(&name).unwrap();
        println!("=== {name}  start={:?} size={}x{}  merged={merged}", r.start(), r.height(), r.width());
        for (i, row) in r.rows().take(n).enumerate() {
            let cells: Vec<String> = row.iter().map(|c| format!("{c:?}")).collect();
            println!("{i:>3}: {}", cells.join(" | "));
        }
    }
}
