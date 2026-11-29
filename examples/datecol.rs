use calamine::{open_workbook_auto, Reader};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut wb = open_workbook_auto(&a[1]).unwrap();
    let r = wb.worksheet_range(&a[2]).unwrap();
    let rows: Vec<_> = r.rows().collect();
    let h = rows.iter().position(|r| r.iter().any(|c| c.to_string() == a[3])).unwrap();
    let j = rows[h].iter().position(|c| c.to_string() == a[3]).unwrap();
    let shape = |s: &str| s.chars().map(|c| if c.is_ascii_digit() { '9' } else if c.is_alphabetic() { 'a' } else { c }).collect::<String>();
    let mut shapes = std::collections::BTreeMap::<String, usize>::new();
    for row in &rows[h + 1..] {
        let c = &row[j];
        let k = match c { calamine::Data::String(s) => shape(s.trim()), other => format!("{:?}", std::mem::discriminant(other)).chars().take(30).collect() };
        *shapes.entry(k).or_default() += 1;
    }
    println!("shapes {shapes:?}");
    // text cells only (real Excel dates are not the question)
    let vals: Vec<String> = rows[h + 1..].iter().filter_map(|row| if let calamine::Data::String(s) = &row[j] { Some(s.trim().to_string()) } else { None }).collect();
    let nonempty = vals.iter().filter(|v| !v.is_empty()).count();
    let (ok, failed) = dataprep::debug_dates(&vals);
    println!("nonempty {nonempty}, parsed {ok}, failed samples {failed:?}");
}
