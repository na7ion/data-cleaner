//! End-to-end tests. `messy_workbook` builds a workbook with the failure modes
//! found in review (README sheet, pivot with totals, decimal commas, currency
//! codes, mixed date formats, region aliases, percent scale mix, duplicate keys,
//! blanks recoverable from a master table) and checks real outcomes.
//!
//! `pilot_regression` runs a real workbook when DATAPREP_PILOT=<path> is set.

use arrow_schema::DataType;
use dataprep::{list_sheets, run, Options, PromptContext, RunResult, SheetKind, SheetRef};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;

type R = Result<(), Box<dyn std::error::Error>>;

struct Product {
    id: &'static str,
    name: &'static str,
    cat: &'static str,
    price: f64,
}
const PRODUCTS: [Product; 3] = [
    Product { id: "P1", name: "Laptop A1", cat: "Electronics", price: 1000.0 },
    Product { id: "P2", name: "Chair B2", cat: "Furniture", price: 210.22 },
    Product { id: "P3", name: "Pens C3", cat: "Office Supplies", price: 2.5 },
];
const HEADERS: [&str; 10] = ["OrderID", "Order Date", "Region", "ProductID", "Category", "Qty", "Unit Price", "Discount", "Revenue", "Sales Rep"];

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

struct Row {
    id: String,
    month: u8,
    day: u8,
    region: &'static str,
    p: usize,
    qty: f64,
    disc: f64,
}
impl Row {
    fn revenue(&self) -> f64 {
        r2(self.qty * PRODUCTS[self.p].price * (1.0 - self.disc))
    }
}

fn rows_for(month: u8, n: u32) -> Vec<Row> {
    (0..n)
        .map(|i| Row {
            id: format!("ORD-{}", month as u32 * 1000 + i),
            month,
            day: (i % 28 + 1) as u8,
            region: ["Asia Pacific", "Europe"][(i % 2) as usize],
            p: (i % 3) as usize,
            qty: (i % 5 + 1) as f64,
            disc: [0.0, 0.05, 0.1][(i % 3) as usize],
        })
        .collect()
}

fn write_rows(ws: &mut rust_xlsxwriter::Worksheet, start: u32, rows: &[Row], text_dates: bool, date_fmt: &Format) -> Result<(), Box<dyn std::error::Error>> {
    let asia = ["Asia Pacific", "APAC", "asia pacific ", "Asia-Pacific"];
    let europe = ["Europe", "EU", "Europe.", "EUROPE"];
    let reps = ["Daniel Cole", "Cole, Daniel", "Maria Santos", "maria santos"];
    for (k, r) in rows.iter().enumerate() {
        let row = start + k as u32;
        let i = k as u32;
        let pr = &PRODUCTS[r.p];
        ws.write_string(row, 0, &r.id)?;
        if text_dates {
            ws.write_string(row, 1, &format!("{:02}-{:02}-2026", r.day, r.month))?; // day-first, proven by days > 12
        } else {
            let dt = ExcelDateTime::from_ymd(2026, r.month, r.day)?;
            ws.write_datetime_with_format(row, 1, &dt, date_fmt)?;
        }
        let reg = if r.region == "Asia Pacific" { asia[(i / 2 % 4) as usize] } else { europe[(i / 2 % 4) as usize] };
        ws.write_string(row, 2, reg)?;
        ws.write_string(row, 3, if i % 7 == 3 { pr.id.to_lowercase() } else { pr.id.to_string() })?;
        // category: variant, blank (recoverable from Products), or clean
        if i % 9 == 4 {
            // blank
        } else if pr.cat == "Electronics" && i % 4 == 0 {
            ws.write_string(row, 4, "Elec.")?;
        } else {
            ws.write_string(row, 4, pr.cat)?;
        }
        ws.write_number(row, 5, r.qty)?;
        if pr.id == "P2" && i % 2 == 0 {
            ws.write_string(row, 6, "210,22")?;
        } else {
            ws.write_number(row, 6, pr.price)?;
        }
        if i % 4 == 0 {
            ws.write_number(row, 7, r.disc * 100.0)?; // 5 / 10 instead of 0.05 / 0.10
        } else if i % 4 == 1 {
            ws.write_string(row, 7, &format!("{}%", r.disc * 100.0))?;
        } else {
            ws.write_number(row, 7, r.disc)?;
        }
        match i % 3 {
            0 => ws.write_string(row, 8, &format!("USD {:.2}", r.revenue()))?,
            1 => ws.write_string(row, 8, &format!("${}", fmt_thousands(r.revenue())))?,
            _ => ws.write_number(row, 8, r.revenue())?,
        };
        ws.write_string(row, 9, reps[(i % 4) as usize])?;
    }
    Ok(())
}

fn fmt_thousands(v: f64) -> String {
    let s = format!("{v:.2}");
    let (int, frac) = s.split_once('.').unwrap();
    let mut out = String::new();
    for (k, ch) in int.chars().enumerate() {
        if k > 0 && (int.len() - k) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    format!("{out}.{frac}")
}

fn make_workbook(path: &Path) -> R {
    let mut wb = Workbook::new();
    let date_fmt = Format::new().set_num_format("yyyy-mm-dd");
    let jan = rows_for(1, 30);
    let feb = rows_for(2, 20);
    {
        let ws = wb.add_worksheet();
        ws.set_name("README")?;
        ws.write_string(0, 0, "Pilot dataset - CONFIDENTIAL")?;
        ws.write_string(2, 0, "Coverage")?;
        ws.write_string(2, 1, "January and February 2026 orders for two regions and three products")?;
        ws.write_string(3, 0, "Pivot")?;
        ws.write_string(3, 1, "Wide report of revenue by region and month with a grand total row")?;
    }
    {
        let ws = wb.add_worksheet();
        ws.set_name("Jan_2026")?;
        ws.write_string(0, 0, "Orders - January")?;
        for (c, h) in HEADERS.iter().enumerate() {
            ws.write_string(2, c as u16, *h)?;
        }
        write_rows(ws, 3, &jan, false, &date_fmt)?;
        // exact duplicate of the first order, and a subtotal row
        write_rows(ws, 3 + jan.len() as u32, &jan[..1], false, &date_fmt)?;
        ws.write_string(4 + jan.len() as u32, 2, "Europe Total")?;
        ws.write_number(4 + jan.len() as u32, 8, 99999.0)?;
    }
    {
        let ws = wb.add_worksheet();
        ws.set_name("Feb_2026")?;
        for (c, h) in HEADERS.iter().enumerate() {
            ws.write_string(0, c as u16, *h)?;
        }
        write_rows(ws, 1, &feb, true, &date_fmt)?;
    }
    {
        let ws = wb.add_worksheet();
        ws.set_name("Products")?;
        for (c, h) in ["ProductID", "ProductName", "Category", "UnitPrice"].iter().enumerate() {
            ws.write_string(0, c as u16, *h)?;
        }
        for (k, p) in PRODUCTS.iter().enumerate() {
            let r = 1 + k as u32;
            ws.write_string(r, 0, p.id)?;
            ws.write_string(r, 1, p.name)?;
            ws.write_string(r, 2, p.cat)?;
            ws.write_number(r, 3, p.price)?;
        }
    }
    {
        // report sheet computed from the CLEAN data
        let mut sums: BTreeMap<(&str, u8), f64> = BTreeMap::new();
        for r in jan.iter().chain(&feb) {
            *sums.entry((r.region, r.month)).or_default() += r.revenue();
        }
        let ws = wb.add_worksheet();
        ws.set_name("Pivot_Region")?;
        ws.write_string(0, 0, "Revenue by Region and Month")?;
        for (c, h) in ["Region", "Jan-2026", "Feb-2026", "Total"].iter().enumerate() {
            ws.write_string(2, c as u16, *h)?;
        }
        let mut row = 3;
        for reg in ["Asia Pacific", "Europe"] {
            let (a, b) = (r2(sums[&(reg, 1)]), r2(sums[&(reg, 2)]));
            ws.write_string(row, 0, reg)?;
            ws.write_string(row, 1, &format!("${}", fmt_thousands(a)))?;
            ws.write_number(row, 2, b)?;
            ws.write_number(row, 3, r2(a + b))?;
            row += 1;
        }
        ws.write_string(row, 0, "Grand Total")?;
        ws.write_number(row, 1, 1.0)?;
        ws.write_number(row, 2, 1.0)?;
    }
    wb.save(path)?;
    Ok(())
}

fn profile<'a>(res: &'a RunResult, table: &str, col: &str) -> &'a dataprep::ColumnProfile {
    res.tables.iter().find(|t| t.name == table).unwrap_or_else(|| panic!("table {table}")).profiles.iter().find(|p| p.name == col).unwrap_or_else(|| panic!("{table}.{col}"))
}

#[test]
fn messy_workbook() -> R {
    let dir = std::env::temp_dir().join(format!("dataprep_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let xlsx = dir.join("messy.xlsx");
    make_workbook(&xlsx)?;

    let metas = list_sheets(&xlsx)?;
    let kinds: Vec<(String, SheetKind)> = metas.iter().map(|m| (m.name.clone(), m.kind)).collect();
    assert_eq!(kinds[0].1, SheetKind::Notes, "{kinds:?}");
    assert_eq!(kinds[1].1, SheetKind::Table);
    assert_eq!(kinds[4].1, SheetKind::Report, "{kinds:?}");

    let refs: Vec<SheetRef> = metas
        .iter()
        .filter(|m| m.kind.include_by_default())
        .map(|m| SheetRef { file: xlsx.clone(), sheet: m.name.clone() })
        .collect();
    assert_eq!(refs.len(), 4, "README unticked by default");
    let out = dir.join("out");
    let ctx = PromptContext { domain: "Sales".into(), goal: "Track revenue".into() };
    let res = run(&refs, &Options::default(), &ctx, &out)?;
    for n in &res.notes {
        println!("note: {n}");
    }
    for c in &res.checks {
        println!("check: {} {}", c.ok, c.text);
    }

    // tables & roles: Jan+Feb stacked (same columns), Products dimension, pivot separate
    let names: Vec<(&str, &str)> = res.tables.iter().map(|t| (t.name.as_str(), t.role.as_str())).collect();
    assert_eq!(names, [("Jan_to_Feb_2026", "fact table"), ("Products", "dimension table"), ("Pivot_Region", "report sheet, unpivoted")], "{names:?}");
    let fact = &res.tables[0];
    assert_eq!(fact.rows, 50, "30 Jan + 20 Feb; duplicate and 'Europe Total' removed");
    assert_eq!(fact.key.as_deref(), Some("OrderID"));

    // types in the Parquet file
    let file = File::open(out.join("Jan_to_Feb_2026.parquet"))?;
    let reader = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let schema = reader.schema().clone();
    let ty = |n: &str| schema.field_with_name(n).unwrap().data_type().clone();
    assert_eq!(ty("Order_Date"), DataType::Date32, "Excel dates + text dd-mm-yyyy");
    assert_eq!(ty("Revenue"), DataType::Float64, "USD 1,078.42 / $1,234.50 parsed");
    assert_eq!(ty("Unit_Price"), DataType::Float64);
    assert_eq!(ty("Discount"), DataType::Float64);

    // labels standardized
    assert_eq!(profile(&res, "Jan_to_Feb_2026", "Region").distinct, 2, "APAC/EU/Europe./… → 2 regions");
    assert_eq!(profile(&res, "Jan_to_Feb_2026", "Category").distinct, 3, "Elec. → Electronics, blanks filled");
    assert_eq!(profile(&res, "Jan_to_Feb_2026", "Category").blanks, 0);
    assert_eq!(profile(&res, "Jan_to_Feb_2026", "Sales_Rep").distinct, 2, "'Cole, Daniel' → 'Daniel Cole'");
    assert_eq!(profile(&res, "Jan_to_Feb_2026", "ProductID").distinct, 3);
    assert_eq!(profile(&res, "Jan_to_Feb_2026", "Unit_Price").blanks, 0, "210,22 is a decimal comma, not blanked");
    assert!(profile(&res, "Jan_to_Feb_2026", "Discount").description.contains("to 0.10"), "5 / 10 rescaled to 0.05 / 0.10: {}", profile(&res, "Jan_to_Feb_2026", "Discount").description);
    assert!(profile(&res, "Jan_to_Feb_2026", "Order_Date").description.contains("2026-01-01 to 2026-02-20"), "{}", profile(&res, "Jan_to_Feb_2026", "Order_Date").description);
    assert_eq!(res.rejected, 0);

    // the pivot reconciles exactly with the cleaned facts
    assert!(res.checks.iter().any(|c| c.ok && c.text.contains("Reconciliation") && c.text.contains("(100%)")), "{:#?}", res.checks);
    assert!(res.relationships.iter().any(|r| r.contains("Jan_to_Feb_2026.ProductID → Products.ProductID")), "{:?}", res.relationships);

    // privacy: rep names, README text never reach the prompt; categories do
    for secret in ["Daniel", "Maria", "CONFIDENTIAL", "Laptop A1"] {
        assert!(!res.prompt.contains(secret), "{secret} leaked");
    }
    assert!(res.prompt.contains("\"Electronics\""));
    assert!(res.prompt.contains("**Domain / Department:** Sales"));
    assert!(res.prompt.contains("Duplicate rows removed (same OrderID): 1"));
    assert!(!res.prompt.contains("Text dates converted to real dates: 0"));
    for f in ["Jan_to_Feb_2026.parquet", "Products.parquet", "Pivot_Region.parquet", "value_mappings.csv", "claude_prompt.md", "schema_summary.md"] {
        assert!(out.join(f).exists(), "{f} missing");
    }

    // one table per sheet keeps Jan and Feb apart
    let sep = Options { stack_similar: false, ..Options::default() };
    let res2 = run(&refs, &sep, &ctx, &dir.join("sep"))?;
    assert!(res2.tables.iter().any(|t| t.name == "Feb_2026"));

    // strict privacy hides category values too
    let strict = Options { strict_privacy: true, ..Options::default() };
    let res3 = run(&refs, &strict, &ctx, &dir.join("strict"))?;
    assert!(!res3.prompt.contains("\"Electronics\""));

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

/// Needs the real pilot workbook, so it is not part of a plain `cargo test`:
/// DATAPREP_PILOT=/path/pilot_sales_data.xlsx cargo test --release pilot -- --ignored --nocapture
#[test]
#[ignore = "needs DATAPREP_PILOT=<path to pilot_sales_data.xlsx>"]
fn pilot_regression() -> R {
    let p = std::env::var("DATAPREP_PILOT").expect("set DATAPREP_PILOT=<path to pilot_sales_data.xlsx> to run this test");
    let file = std::path::PathBuf::from(p);
    let refs: Vec<SheetRef> = list_sheets(&file)?
        .into_iter()
        .filter(|m| m.kind.include_by_default())
        .map(|m| SheetRef { file: file.clone(), sheet: m.name })
        .collect();
    let out = std::env::temp_dir().join(format!("dataprep_pilot_{}", std::process::id()));
    let res = run(&refs, &Options::default(), &PromptContext::default(), &out)?;
    for c in &res.checks {
        println!("{} {}", if c.ok { "PASS" } else { "WARN" }, c.text);
    }
    let fact = "Sales_Transactions";
    // 174 exact copies removed; 6 near-duplicates (same OrderID, 1–2 values different) kept and flagged
    // and 1 order (quantity -3, revenue matching no valid quantity) is quarantined by the quantity rule
    assert_eq!(res.tables.iter().find(|t| t.name == fact).unwrap().rows, 6005);
    assert_eq!(res.tables.iter().find(|t| t.name == "Sales_Transactions_quarantine").map(|t| t.rows), Some(1));
    let csv = std::fs::read_to_string(out.join("Sales_Transactions.csv"))?;
    assert_eq!(csv.matches("Near-duplicate OrderID").count(), 6);
    let strict = Options { remove_near_duplicates: true, ..Options::default() };
    let res_strict = run(&refs, &strict, &PromptContext::default(), &out.join("strict"))?;
    assert_eq!(res_strict.tables.iter().find(|t| t.name == fact).unwrap().rows, 5999, "option removes them");
    assert_eq!(profile(&res, fact, "Region").distinct, 5);
    assert_eq!(profile(&res, fact, "Category").distinct, 5);
    assert_eq!(profile(&res, fact, "SalesRep").distinct, 8);
    assert_eq!(profile(&res, fact, "Channel").distinct, 4);
    assert_eq!(profile(&res, fact, "OrderID").distinct, 5999, "one order is in the quarantine table");
    assert_eq!(profile(&res, fact, "OrderDate").type_label, "Date: YYYY-MM-DD");
    assert_eq!(profile(&res, fact, "OrderDate").blanks, 0);
    assert_eq!(profile(&res, fact, "Revenue").type_label, "Decimal");
    assert_eq!(profile(&res, fact, "UnitPrice").blanks, 0);
    assert_eq!(profile(&res, fact, "Category").blanks, 0);
    assert_eq!(profile(&res, fact, "CustomerName").blanks, 0);
    assert!(!res.prompt.contains("Olivia"), "sales rep names must be masked");
    let rec = |needle: &str| res.checks.iter().find(|c| c.text.contains(needle)).map(|c| c.ok).unwrap_or(false);
    assert!(rec("Pivot_Region_x_Month vs Sales_Transactions.Revenue"), "region × month reconciliation");
    // by default the kept near-duplicates inflate category totals — and the check says why
    let cat = res.checks.iter().find(|c| c.text.contains("Pivot_Category_x_Quarter vs Sales_Transactions.Revenue")).unwrap();
    assert!(cat.ok || cat.text.contains("near-duplicate"), "{}", cat.text);
    let rec_s = |needle: &str| res_strict.checks.iter().find(|c| c.text.contains(needle)).map(|c| c.ok).unwrap_or(false);
    assert!(rec_s("Pivot_Region_x_Month vs Sales_Transactions.Revenue"));
    assert!(rec_s("Pivot_Category_x_Quarter vs Sales_Transactions.Revenue"), "with near-duplicates removed the category pivot reconciles");
    let _ = std::fs::remove_dir_all(&out);
    Ok(())
}

/// Return lines: a negative quantity whose revenue is the matching negative
/// amount is kept (flagged "Return line", still valid for totals); a negative
/// quantity whose revenue doesn't add up is quarantined; with
/// `allow_returns = no` both are quarantined.
#[test]
fn return_lines() -> R {
    let dir = std::env::temp_dir().join(format!("dataprep_returns_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let xlsx = dir.join("returns.xlsx");
    {
        let mut wb = Workbook::new();
        let date_fmt = Format::new().set_num_format("yyyy-mm-dd");
        let ws = wb.add_worksheet();
        ws.set_name("Sales")?;
        for (j, h) in ["OrderID", "OrderDate", "ProductID", "Quantity", "UnitPrice", "Discount", "Revenue"].iter().enumerate() {
            ws.write_string(0, j as u16, *h)?;
        }
        // (id, qty, price, discount, revenue)
        let mut rows: Vec<(String, f64, f64, f64, f64)> = (0..40)
            .map(|i| {
                let (q, p, d) = (1.0 + (i % 5) as f64, 50.0 + i as f64, if i % 3 == 0 { 0.1 } else { 0.0 });
                (format!("SO-{}", 1000 + i), q, p, d, r2(q * p * (1.0 - d)))
            })
            .collect();
        rows.push(("SO-RET1".into(), -2.0, 100.0, 0.1, -180.0)); // consistent: -2 × 100 × 0.9
        rows.push(("SO-RET2".into(), -2.0, 100.0, 0.0, -350.0)); // inconsistent
        for (i, (id, q, p, d, rv)) in rows.iter().enumerate() {
            let r = i as u32 + 1;
            ws.write_string(r, 0, id)?;
            ws.write_datetime_with_format(r, 1, &ExcelDateTime::from_ymd(2026, 3, 1 + (i % 28) as u8)?, &date_fmt)?;
            ws.write_string(r, 2, format!("P{}", 1 + i % 3))?;
            ws.write_number(r, 3, *q)?;
            ws.write_number(r, 4, *p)?;
            ws.write_number(r, 5, *d)?;
            ws.write_number(r, 6, *rv)?;
        }
        wb.save(&xlsx)?;
    }
    let refs = vec![SheetRef { file: xlsx.clone(), sheet: "Sales".into() }];
    let line = |csv: &str, id: &str| csv.lines().find(|l| l.contains(id)).map(str::to_string);

    // default: allow_returns = yes
    let out = dir.join("out");
    let res = run(&refs, &Options::default(), &PromptContext::default(), &out)?;
    let main = std::fs::read_to_string(out.join("cleaned_data.csv"))?;
    let quar = std::fs::read_to_string(out.join("cleaned_data_quarantine.csv")).unwrap_or_default();
    let ret1 = line(&main, "SO-RET1").expect("consistent return line stays in the main table");
    assert!(ret1.contains("Return line") && ret1.contains("TRUE"), "{ret1}");
    assert!(line(&quar, "SO-RET1").is_none());
    assert!(line(&main, "SO-RET2").is_none(), "inconsistent negative line is not kept");
    let ret2 = line(&quar, "SO-RET2").expect("inconsistent negative line is quarantined");
    assert!(ret2.contains("Rule Quantity"), "{ret2}");
    assert_eq!(res.tables.iter().find(|t| t.name == "cleaned_data").unwrap().rows, 41);

    // allow_returns = no: both negative lines are quarantined
    let out2 = dir.join("out_no");
    std::fs::create_dir_all(&out2)?;
    std::fs::write(out2.join("dataprep_rules.ini"), "[rules]\nallow_returns = no\n")?;
    let res2 = run(&refs, &Options::default(), &PromptContext::default(), &out2)?;
    let main2 = std::fs::read_to_string(out2.join("cleaned_data.csv"))?;
    let quar2 = std::fs::read_to_string(out2.join("cleaned_data_quarantine.csv"))?;
    assert!(!main2.contains("Return line"));
    assert!(line(&main2, "SO-RET1").is_none() && line(&main2, "SO-RET2").is_none());
    assert!(line(&quar2, "SO-RET1").is_some() && line(&quar2, "SO-RET2").is_some());
    assert_eq!(res2.tables.iter().find(|t| t.name == "cleaned_data").unwrap().rows, 40);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

/// A price column with notes and ranges ("For dispose", "15,000-20,000") still
/// becomes a number column; the text is kept in <column>_Note. Every output
/// file is also in one <file>_PowerBI.zip.
#[test]
fn notes_in_number_columns_and_zip() -> R {
    let dir = std::env::temp_dir().join(format!("dataprep_notes_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let xlsx = dir.join("assets.xlsx");
    {
        let mut wb = Workbook::new();
        let ws = wb.add_worksheet();
        ws.set_name("Assets")?;
        ws.write_string(0, 0, "Asset_ID")?;
        ws.write_string(0, 1, "Brand")?;
        ws.write_string(0, 2, "Market price")?;
        for i in 0..20u32 {
            ws.write_string(i + 1, 0, format!("AST-{:03}", i + 1))?;
            ws.write_string(i + 1, 1, if i % 2 == 0 { "Lenovo" } else { "Acer" })?;
            match i {
                0..=11 => { ws.write_number(i + 1, 2, 15000.0 + 500.0 * i as f64)?; }
                12..=15 => { ws.write_string(i + 1, 2, "For dispose")?; }
                16..=18 => { ws.write_string(i + 1, 2, "15,000-20,000")?; }
                _ => {}
            }
        }
        wb.save(&xlsx)?;
    }
    let refs = vec![SheetRef { file: xlsx.clone(), sheet: "Assets".into() }];
    let out = dir.join("out");
    let res = run(&refs, &Options::default(), &PromptContext::default(), &out)?;
    let t = "cleaned_data";
    assert_ne!(profile(&res, t, "Market_price").type_label, "Text", "the price column is numeric");
    assert!(!res.checks.iter().any(|c| !c.ok && c.text.contains("Market_price should hold numbers")), "no text-measure blocker");
    let csv = std::fs::read_to_string(out.join("cleaned_data.csv"))?;
    let header = csv.lines().next().unwrap();
    assert!(header.contains("Market_price_Note"), "{header}");
    assert!(csv.matches("For dispose").count() >= 4, "notes kept as text");
    assert!(csv.contains("a range, not one number"));
    let rejected = std::fs::read_to_string(out.join("rejected_values.csv"))?;
    assert_eq!(rejected.lines().count(), 1 + 7, "every note and range is listed in rejected_values.csv");

    // one zip with every output file
    let zp = out.join("assets_PowerBI.zip");
    assert!(res.files.contains(&zp));
    let mut z = zip::ZipArchive::new(File::open(&zp)?)?;
    let names: Vec<String> = (0..z.len()).map(|i| z.by_index(i).unwrap().name().unwrap().to_string()).collect();
    for f in ["cleaned_data.parquet", "cleaned_data.csv", "claude_prompt.md", "assets_cleaned.xlsx", "rejected_values.csv"] {
        assert!(names.iter().any(|n| n == f), "{f} missing from zip: {names:?}");
    }
    assert!(!names.iter().any(|n| n.ends_with(".zip")), "the zip doesn't contain itself");

    // option off: no zip
    let out2 = dir.join("out_nozip");
    run(&refs, &Options { write_zip: false, ..Options::default() }, &PromptContext::default(), &out2)?;
    assert!(!out2.join("assets_PowerBI.zip").exists());
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
