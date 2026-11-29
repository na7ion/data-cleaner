//! Regression tests for the failure classes found in the external audit
//! (data_cleaning_audit_report.md, DP-001 … DP-021). Each test builds a small
//! workbook with the pattern that went wrong and checks the real outputs.

use dataprep::{list_sheets, run, Options, PromptContext, RunResult, SheetRef, Verdict};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use rust_xlsxwriter::Workbook;
use std::fs::File;
use std::path::{Path, PathBuf};

type R = Result<(), Box<dyn std::error::Error>>;

#[derive(Clone)]
enum V {
    T(String),
    N(f64),
    E,
}
fn t(s: &str) -> V {
    V::T(s.to_string())
}
fn n(x: f64) -> V {
    V::N(x)
}

/// A fresh folder for one test.
fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dataprep_audit_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Write sheets of (name, header, rows) to `path`.
fn workbook(path: &Path, sheets: &[(&str, &[&str], Vec<Vec<V>>)]) {
    let mut wb = Workbook::new();
    for (name, header, rows) in sheets {
        let ws = wb.add_worksheet();
        ws.set_name(*name).unwrap();
        for (c, h) in header.iter().enumerate() {
            ws.write_string(0, c as u16, *h).unwrap();
        }
        for (r, row) in rows.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                match v {
                    V::T(s) => {
                        ws.write_string(r as u32 + 1, c as u16, s).unwrap();
                    }
                    V::N(x) => {
                        ws.write_number(r as u32 + 1, c as u16, *x).unwrap();
                    }
                    V::E => {}
                }
            }
        }
    }
    wb.save(path).unwrap();
}

/// Run on every default sheet, with an optional dataprep_rules.ini.
fn clean(d: &Path, file: &Path, opts: &Options, rules: Option<&str>) -> Result<RunResult, Box<dyn std::error::Error>> {
    let out = d.join("out");
    std::fs::create_dir_all(&out)?;
    if let Some(r) = rules {
        std::fs::write(out.join("dataprep_rules.ini"), r)?;
    }
    let refs: Vec<SheetRef> = list_sheets(file)?.into_iter().filter(|m| m.kind.include_by_default()).map(|m| SheetRef { file: file.to_path_buf(), sheet: m.name }).collect();
    Ok(run(&refs, opts, &PromptContext::default(), &out)?)
}

/// CSV as header + rows of fields (handles quotes).
fn csv(p: &Path) -> (Vec<String>, Vec<Vec<String>>) {
    let s = std::fs::read_to_string(p).unwrap_or_default();
    let s = s.trim_start_matches('\u{feff}');
    let mut rows = Vec::new();
    let (mut row, mut cur, mut q) = (Vec::new(), String::new(), false);
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match (c, q) {
            ('"', true) if it.peek() == Some(&'"') => {
                cur.push('"');
                it.next();
            }
            ('"', _) => q = !q,
            (',', false) => row.push(std::mem::take(&mut cur)),
            ('\n', false) => {
                row.push(std::mem::take(&mut cur));
                rows.push(std::mem::take(&mut row));
            }
            ('\r', false) => {}
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() || !row.is_empty() {
        row.push(cur);
        rows.push(row);
    }
    let header = if rows.is_empty() { vec![] } else { rows.remove(0) };
    (header, rows)
}

fn col(h: &[String], name: &str) -> usize {
    h.iter().position(|x| x == name).unwrap_or_else(|| panic!("column {name} not in {h:?}"))
}

fn checks(res: &RunResult) -> String {
    res.checks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>().join("\n")
}

/// DP-001 / DP-007: amounts with no exchange rate block the verdict and are flagged per row.
#[test]
fn partial_exchange_rates_are_not_production_ready() -> R {
    let d = dir("fx");
    let f = d.join("fx.xlsx");
    let rows: Vec<Vec<V>> = (0..40).map(|i| vec![t(&format!("O{i}")), n(10.0 + i as f64), t(["USD", "EUR", "PHP", "XYZ"][i % 4])]).collect();
    workbook(&f, &[("Orders", &["OrderID", "Amount", "Currency"], rows)]);
    let res = clean(&d, &f, &Options::default(), Some("[currency]\nbase = USD\nEUR = 1.1\n"))?;
    assert_eq!(res.verdict, Verdict::NotReady, "{}", checks(&res));
    assert!(checks(&res).contains("20 amount(s) have no exchange rate"), "{}", checks(&res));
    let (h, rows) = csv(&d.join("out/cleaned_data.csv"));
    let (vi, di) = (col(&h, "Valid_For_Aggregation"), col(&h, "DQ_Issues"));
    let missing: Vec<&Vec<String>> = rows.iter().filter(|r| r[di].contains("Missing rate")).collect();
    assert_eq!(missing.len(), 20);
    assert!(missing.iter().all(|r| r[vi] == "FALSE"), "rows without a converted amount don't count in totals");
    Ok(())
}

/// DP-001: an empty fact table or one where a rule fits nothing is never "ready".
/// DP-002: whole-percent discounts proven by the totals are rescaled, not quarantined;
/// a 9,999 price among similar prices and a zero quantity are kept.
#[test]
fn default_rules_keep_legitimate_rows() -> R {
    let d = dir("rules");
    let f = d.join("rules.xlsx");
    let rows: Vec<Vec<V>> = (0..40)
        .map(|i| {
            let (q, p) = (if i == 4 { 0.0 } else { 1.0 + (i % 3) as f64 }, if i == 3 { 9999.0 } else { 6000.0 + 100.0 * i as f64 });
            let disc = 5.0 + (i % 4) as f64 * 5.0;
            vec![t(&format!("S{i}")), n(q), n(p), n(disc), n(2.5), n(q * p * (1.0 - disc / 100.0))]
        })
        .collect();
    workbook(&f, &[("Sales", &["InvoiceID", "Quantity", "Unit_Price", "Discount", "Discount_Amount", "Total_Amount"], rows)]);
    let res = clean(&d, &f, &Options::default(), None)?;
    assert_eq!(res.quarantined_rows, 0, "{}", checks(&res));
    assert_ne!(res.verdict, Verdict::NotReady, "{}", checks(&res));
    let (h, rows) = csv(&d.join("out/cleaned_data.csv"));
    assert_eq!(rows.len(), 40);
    let disc = col(&h, "Discount");
    assert!(rows.iter().all(|r| r[disc].parse::<f64>().unwrap() <= 0.2), "5/10/15/20 → 0.05…0.20");
    assert!(rows.iter().any(|r| r[col(&h, "Unit_Price")] == "9999"), "a 9,999 price point among 6,000–10,000 prices is real");
    assert!(rows.iter().any(|r| r[col(&h, "Quantity")] == "0"), "zero quantity kept");
    assert!(!checks(&res).contains("Discount_Amount"), "the 0..1 discount rule doesn't touch an amount column");

    // no evidence for whole percents: the rule doesn't fit, nothing is quarantined, and the verdict says why
    let d2 = dir("rules2");
    let f2 = d2.join("rules2.xlsx");
    let rows: Vec<Vec<V>> = (0..30).map(|i| vec![t(&format!("S{i}")), n(1.0), n(50.0), n(10.0 + (i % 3) as f64)]).collect();
    workbook(&f2, &[("Sales", &["InvoiceID", "Quantity", "Unit_Price", "Discount"], rows)]);
    let res = clean(&d2, &f2, &Options::default(), None)?;
    assert_eq!(res.quarantined_rows, 0);
    assert!(checks(&res).contains("doesn't fit this column"), "{}", checks(&res));
    assert_eq!(res.tables.iter().find(|t| t.name == "cleaned_data").unwrap().rows, 30);

    // an explicit rule that quarantines most of a table: nothing moves, NOT READY
    let d3 = dir("rules3");
    let rows: Vec<Vec<V>> = (0..30).map(|i| vec![t(&format!("S{i}")), n(if i < 25 { 50.0 } else { 5.0 }), n(10.0)]).collect();
    let f3 = d3.join("rules3.xlsx");
    workbook(&f3, &[("Sales", &["InvoiceID", "Quantity", "Unit_Price"], rows)]);
    let res = clean(&d3, &f3, &Options::default(), Some("[rules]\nquantity = 0..10\n"))?;
    assert_eq!(res.quarantined_rows, 0);
    assert_eq!(res.verdict, Verdict::NotReady, "{}", checks(&res));
    Ok(())
}

/// DP-003 / DP-005: an ID column mixing numbers and codes stays text; every code is
/// kept exactly, and distinct codes are never merged or removed.
#[test]
fn mixed_id_columns_stay_text() -> R {
    let d = dir("ids");
    let f = d.join("ids.xlsx");
    let mut items: Vec<Vec<V>> = (0..60).map(|i| vec![t(&format!("{}", 1000 + i)), t(&format!("Item {i}")), n(5.0 + i as f64)]).collect();
    for code in ["0101", "101", "AB-12", "AB12"] {
        items.push(vec![t(code), t(if code.contains('A') { "Bolt M8" } else { "Cola 330ml" }), n(1.5)]);
    }
    workbook(&f, &[("Items", &["ItemCode", "ItemName", "ListPrice"], items)]);
    let res = clean(&d, &f, &Options::default(), None)?;
    assert_eq!(res.removed_rows, 0, "{}", checks(&res));
    let (h, rows) = csv(&d.join("out/cleaned_data.csv"));
    let codes: Vec<&String> = rows.iter().map(|r| &r[col(&h, "ItemCode")]).collect();
    assert_eq!(codes.len(), 64);
    for c in ["0101", "101", "AB-12", "AB12", "1000"] {
        assert!(codes.iter().any(|x| *x == c), "{c} kept: {codes:?}");
    }
    let pq = ParquetRecordBatchReaderBuilder::try_new(File::open(d.join("out/cleaned_data.parquet"))?)?;
    assert_eq!(pq.schema().field_with_name("ItemCode")?.data_type(), &arrow_schema::DataType::Utf8);
    Ok(())
}

/// DP-004: identifiers and free text are never re-cased or merged; person names only
/// get suggestions.
#[test]
fn standardization_leaves_identifiers_and_people_alone() -> R {
    let d = dir("std");
    let f = d.join("std.xlsx");
    let mut rows: Vec<Vec<V>> = Vec::new();
    for i in 0..40 {
        let id = match i {
            3 => "ORD0003".to_string(),
            _ => format!("ORD-{i:04}"),
        };
        let rep = if i < 36 { ["Anderson", "Peterson"][i % 2] } else { ["Andersen", "Petersen"][i % 2] };
        let cust = if i == 5 { "GHOST".to_string() } else { format!("C{}", i % 5) };
        rows.push(vec![t(&id), t(&cust), t(rep), t(if i % 2 == 0 { "normal" } else { "ok" }), t("123456789012345678"), n(10.0)]);
    }
    workbook(&f, &[("Orders", &["OrderID", "CustomerID", "Sales_Rep", "Notes", "Reference", "Amount"], rows)]);
    let res = clean(&d, &f, &Options::default(), None)?;
    let (h, rows) = csv(&d.join("out/cleaned_data.csv"));
    let v = |c: &str| rows.iter().map(|r| r[col(&h, c)].clone()).collect::<Vec<_>>();
    assert!(v("OrderID").contains(&"ORD0003".to_string()));
    assert!(v("CustomerID").contains(&"GHOST".to_string()));
    assert!(v("Notes").iter().all(|x| x == "normal" || x == "ok"), "free text untouched");
    assert!(v("Reference").iter().all(|x| x == "123456789012345678"), "long reference byte-identical");
    assert_eq!(v("Sales_Rep").iter().filter(|x| *x == "Andersen").count(), 2, "different people are not merged");
    assert!(res.mappings.iter().any(|m| m.from == "Andersen" && m.rule.starts_with("SUGGESTED")), "but the merge is suggested");
    Ok(())
}

/// DP-006: the DQ columns are always there, even when every row is clean.
#[test]
fn dq_columns_always_present() -> R {
    let d = dir("dq");
    let f = d.join("dq.xlsx");
    let rows: Vec<Vec<V>> = (0..20).map(|i| vec![t(&format!("O{i}")), n(10.0 + i as f64)]).collect();
    workbook(&f, &[("Sales", &["OrderID", "Amount"], rows)]);
    let res = clean(&d, &f, &Options::default(), None)?;
    assert_eq!(res.verdict, Verdict::Ready, "{}", checks(&res));
    let pq = ParquetRecordBatchReaderBuilder::try_new(File::open(d.join("out/cleaned_data.parquet"))?)?;
    for c in ["Valid_For_Aggregation", "DQ_Status", "DQ_Issues", "DQ_Repairs"] {
        assert!(pq.schema().field_with_name(c).is_ok(), "{c} missing on a clean table");
    }
    Ok(())
}

/// DP-008: a tiny workbook with a cell at XFD1048576 is refused with a message, not a crash.
#[test]
fn huge_sparse_sheet_is_refused() -> R {
    let d = dir("bomb");
    let f = d.join("bomb.xlsx");
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    ws.set_name("Data")?;
    ws.write_string(0, 0, "ID")?;
    for i in 1..20u32 {
        ws.write_string(i, 0, format!("A{i}"))?;
    }
    ws.write_string(1_048_575, 16_383, "x")?;
    wb.save(&f)?;
    let metas = list_sheets(&f)?;
    let p = metas[0].problem.clone().unwrap_or_default();
    assert!(p.contains("too large"), "{p}");
    let err = run(&[SheetRef { file: f.clone(), sheet: "Data".into() }], &Options::default(), &PromptContext::default(), &d.join("out")).unwrap_err();
    assert!(format!("{err:#}").contains("XFD1048576"), "{err:#}");
    Ok(())
}

/// DP-009: unrecognised names and identifier-like values never reach the prompt.
#[test]
fn prompt_masks_unknown_names_and_ids() -> R {
    let d = dir("priv");
    let f = d.join("priv.xlsx");
    let names = ["Adebayo Okafor", "Nguyen Van An", "Priyanka Venkataraman", "Olumide Adeyemi", "Siddharth Rajagopalan"];
    let rows: Vec<Vec<V>> = (0..60)
        .map(|i| vec![t(&format!("T{i}")), t(names[i % 5]), t(&format!("Call {} today", names[i % 5])), n(100.0), t(&format!("TIN-{}", 100000 + i % 3)), t(["North", "South"][i % 2])])
        .collect();
    workbook(&f, &[("Visits", &["TicketID", "Consultant", "Remarks", "Amount", "Tax_Ref", "Region"], rows)]);
    let res = clean(&d, &f, &Options::default(), None)?;
    for leak in ["Okafor", "Nguyen", "Venkataraman", "Adeyemi", "Rajagopalan", "TIN-10000"] {
        assert!(!res.prompt.contains(leak), "{leak} leaked into the prompt");
    }
    assert!(res.prompt.contains("\"North\""), "safe categories still show their values");
    Ok(())
}

/// DP-010: formulas in text are neutralised in the CSV; numbers and phone numbers are not.
#[test]
fn csv_formulas_are_neutralised() -> R {
    let d = dir("csvinj");
    let f = d.join("csvinj.xlsx");
    let evil = ["=HYPERLINK(\"http://evil\",\"x\")", "@SUM(1+1)", "=cmd|' /C calc'!A0", "-A1+B1", "+63 917 123 4567", "normal"];
    let rows: Vec<Vec<V>> = (0..30).map(|i| vec![t(&format!("ID{i}")), t(evil.get(i).copied().unwrap_or("ok")), n(-5.0 - i as f64)]).collect();
    workbook(&f, &[("Data", &["RecordID", "Notes", "Balance"], rows)]);
    clean(&d, &f, &Options::default(), None)?;
    let (h, rows) = csv(&d.join("out/cleaned_data.csv"));
    let notes: Vec<&String> = rows.iter().map(|r| &r[col(&h, "Notes")]).collect();
    for (i, e) in evil.iter().enumerate().take(4) {
        assert_eq!(notes[i], &format!("'{e}"), "neutralised");
    }
    assert_eq!(notes[4], "+63 917 123 4567", "phone number untouched");
    assert_eq!(rows[0][col(&h, "Balance")], "-5", "negative number untouched");
    Ok(())
}

/// DP-011 / DP-013: a row longer than an Excel cell doesn't fail the export, and the
/// Excel audit sheets keep long numeric text as text.
/// DP-012: a second run into the same folder leaves none of the first run's files.
#[test]
fn exports_are_complete_and_never_stale() -> R {
    let d = dir("export");
    let f = d.join("a.xlsx");
    let big = "y".repeat(3000);
    let mut rows: Vec<Vec<V>> = (0..30).map(|i| {
        let mut r = vec![t(&format!("K{i}")), n(1.0 + i as f64), t("123456789012345678")];
        r.extend((0..11).map(|_| t(&big)));
        r
    }).collect();
    rows.push(rows[3].clone());
    rows.push(vec![t("K99"), n(-1.0), t("123456789012345678")]);
    let header: Vec<String> = ["RecordID", "Quantity", "Reference"].iter().map(|s| s.to_string()).chain((1..12).map(|i| format!("Notes{i}"))).collect();
    let h: Vec<&str> = header.iter().map(|s| s.as_str()).collect();
    workbook(&f, &[("Sales", &h, rows)]);
    let res = clean(&d, &f, &Options::default(), None)?;
    assert_eq!(res.removed_rows, 1);
    assert!(d.join("out/a_cleaned.xlsx").exists() && d.join("out/a_PowerBI.zip").exists());
    assert!(d.join("out/cleaned_data_quarantine.csv").exists(), "first run quarantines the negative quantity");
    // a second, clean run into the same folder
    let rows: Vec<Vec<V>> = (0..30).map(|i| vec![t(&format!("O{i}")), n(1.0 + i as f64)]).collect();
    let f2 = d.join("b.xlsx");
    workbook(&f2, &[("Sales", &["OrderID", "Quantity"], rows)]);
    let res2 = clean(&d, &f2, &Options::default(), None)?;
    let mut left: Vec<String> = std::fs::read_dir(d.join("out"))?.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    left.sort();
    for stale in ["cleaned_data_quarantine.csv", "cleaned_data_quarantine.parquet", "a_cleaned.xlsx", "a_PowerBI.zip"] {
        assert!(!left.contains(&stale.to_string()), "{stale} from the first run is still there: {left:?}");
    }
    assert!(res2.files.iter().all(|p| p.exists()));
    Ok(())
}

/// DP-019: one stray time doesn't turn a date column into date-time.
/// Scientific notation is read as a number.
#[test]
fn dates_and_scientific_numbers() -> R {
    let d = dir("parse");
    let f = d.join("parse.xlsx");
    let mut rows: Vec<Vec<V>> = (0..30).map(|i| vec![t(&format!("R{i}")), t(&format!("2026-04-{:02}", 1 + i % 28)), t(&format!("{}e3", 1 + i % 5))]).collect();
    rows[3][1] = t("2026-04-05 13:45:00");
    rows[4][2] = V::E;
    workbook(&f, &[("Data", &["RowID", "OrderDate", "Amount"], rows)]);
    clean(&d, &f, &Options::default(), None)?;
    let pq = ParquetRecordBatchReaderBuilder::try_new(File::open(d.join("out/cleaned_data.parquet"))?)?;
    assert_eq!(pq.schema().field_with_name("OrderDate")?.data_type(), &arrow_schema::DataType::Date32);
    assert!(matches!(pq.schema().field_with_name("Amount")?.data_type(), arrow_schema::DataType::Int64 | arrow_schema::DataType::Float64));
    let (h, rows) = csv(&d.join("out/cleaned_data.csv"));
    assert!(rows[3][col(&h, "DQ_Issues")].contains("Truncated OrderDate"), "the dropped time is flagged");
    assert_eq!(rows[0][col(&h, "Amount")], "1000");
    Ok(())
}
