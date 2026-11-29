use calamine::{open_workbook_auto, Reader};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut wb = open_workbook_auto(&a[1]).unwrap();
    let r = wb.worksheet_range(&a[2]).unwrap();
    let rows: Vec<_> = r.rows().collect();
    let j = rows[0].iter().position(|c| c.to_string() == a[3]).unwrap();
    let vals: Vec<String> = rows[1..].iter().map(|row| row[j].to_string().trim().to_string()).collect();
    let nonempty = vals.iter().filter(|v| !v.is_empty()).count();
    let (ok, failed) = dataprep::debug_dates(&vals);
    println!("nonempty {nonempty}, parsed {ok}, failed samples {failed:?}");
}
