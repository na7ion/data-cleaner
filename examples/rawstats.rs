//! Developer tool: raw value statistics for one sheet.
//! cargo run --example rawstats -- file.xlsx Sheet Col1,Col2
use calamine::{open_workbook_auto, Data, Reader};
use std::collections::BTreeMap;

fn shape(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_digit() { '9' } else if c.is_alphabetic() { 'a' } else { c }).collect()
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut wb = open_workbook_auto(&a[1]).unwrap();
    let r = wb.worksheet_range(&a[2]).unwrap();
    let rows: Vec<&[Data]> = r.rows().collect();
    let header: Vec<String> = rows[0].iter().map(|c| c.to_string()).collect();
    for col in a[3].split(',') {
        let j = header.iter().position(|h| h == col).unwrap();
        let mut vals: BTreeMap<String, usize> = BTreeMap::new();
        let mut shapes: BTreeMap<String, usize> = BTreeMap::new();
        for row in &rows[1..] {
            let c = &row[j];
            let key = match c {
                Data::String(s) => { *shapes.entry(format!("S:{}", shape(s))).or_default() += 1; format!("{s:?}") }
                Data::Float(_) => { *shapes.entry("Float".into()).or_default() += 1; "<float>".into() }
                Data::DateTime(_) => { *shapes.entry("DateTime".into()).or_default() += 1; "<datetime>".into() }
                other => { let k = format!("{other:?}"); *shapes.entry(k.clone()).or_default() += 1; k }
            };
            *vals.entry(key).or_default() += 1;
        }
        println!("== {col}: {} distinct", vals.len());
        if vals.len() <= 60 { println!("   values: {vals:?}"); }
        let mut sh: Vec<_> = shapes.into_iter().collect();
        sh.sort_by(|x, y| y.1.cmp(&x.1));
        println!("   shapes: {:?}", &sh[..sh.len().min(40)]);
    }
}
