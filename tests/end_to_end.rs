//! Builds a deliberately messy multi-sheet workbook, runs the full pipeline,
//! and checks the Parquet output and the Claude prompt.

use arrow_schema::DataType;
use dataprep::{list_sheets, run, Options, PromptContext, SheetRef};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook};
use std::fs::File;

type R = Result<(), Box<dyn std::error::Error>>;

fn make_workbook(path: &std::path::Path) -> R {
    let mut wb = Workbook::new();
    let date_fmt = Format::new().set_num_format("yyyy-mm-dd");
    let headers = ["Transaction Date", "Department", "Category", "Amount ($)", "Qty", "Employee Name", "Notes"];

    // Jan: title rows above header, real Excel dates, a Total row, N/A values,
    // inconsistent capitalization.
    {
        let ws = wb.add_worksheet();
        ws.set_name("Jan_2026")?;
        ws.write_string(0, 0, "Monthly Sales Report - CONFIDENTIAL")?;
        for (c, h) in headers.iter().enumerate() {
            ws.write_string(2, c as u16, *h)?;
        }
        let depts = ["Sales", "sales ", "Operations", "SALES", "Operations"];
        let cats = ["Hardware", "Software", "Hardware", "Services", "Software"];
        for i in 0..25u32 {
            let r = 3 + i;
            let dt = ExcelDateTime::from_ymd(2026, 1, (i % 28 + 1) as u8)?;
            ws.write_datetime_with_format(r, 0, &dt, &date_fmt)?;
            ws.write_string(r, 1, depts[(i % 5) as usize])?;
            ws.write_string(r, 2, cats[(i % 5) as usize])?;
            if i == 7 {
                ws.write_string(r, 3, "$1,200.50")?;
            } else {
                ws.write_number(r, 3, 1000.0 + i as f64 * 10.25)?;
            }
            if i == 4 {
                ws.write_string(r, 4, "N/A")?;
            } else {
                ws.write_number(r, 4, (i % 7 + 1) as f64)?;
            }
            ws.write_string(r, 5, &format!("Juan Dela Cruz {i}"))?;
        }
        ws.write_string(28, 0, "Grand Total")?;
        ws.write_number(28, 3, 99999.0)?;
    }

    // Feb: header in row 1, text dates (month-first), amounts as text.
    {
        let ws = wb.add_worksheet();
        ws.set_name("Feb_2026")?;
        for (c, h) in headers.iter().enumerate() {
            ws.write_string(0, c as u16, *h)?;
        }
        for i in 0..20u32 {
            let r = 1 + i;
            ws.write_string(r, 0, &format!("02/{:02}/2026", i % 28 + 1))?;
            ws.write_string(r, 1, if i % 2 == 0 { "Sales" } else { "Operations" })?;
            ws.write_string(r, 2, "Hardware")?;
            ws.write_string(r, 3, &format!("{},{:03}.75", 2 + i / 10, i * 7))?;
            ws.write_number(r, 4, 3.0)?;
            ws.write_string(r, 5, &format!("Maria Santos {i}"))?;
        }
    }

    // A lookup sheet with a different shape.
    {
        let ws = wb.add_worksheet();
        ws.set_name("Lookup")?;
        ws.write_string(0, 0, "Code")?;
        ws.write_string(0, 1, "Description")?;
        ws.write_string(1, 0, "HW")?;
        ws.write_string(1, 1, "Hardware")?;
    }
    wb.save(path)?;
    Ok(())
}

#[test]
fn messy_workbook_end_to_end() -> R {
    let dir = std::env::temp_dir().join(format!("dataprep_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let xlsx = dir.join("messy.xlsx");
    make_workbook(&xlsx)?;

    let sheets = list_sheets(&xlsx)?;
    assert_eq!(sheets.len(), 3);

    // --- combined mode, two monthly sheets ----------------------------------
    let refs: Vec<SheetRef> = ["Jan_2026", "Feb_2026"]
        .iter()
        .map(|s| SheetRef { file: xlsx.clone(), sheet: s.to_string() })
        .collect();
    let out = dir.join("out");
    let ctx = PromptContext { domain: "Sales".into(), goal: "Track revenue".into() };
    let res = run(&refs, &Options::default(), &ctx, &out)?;

    assert_eq!(res.tables.len(), 1);
    let t = &res.tables[0];
    assert_eq!(t.rows, 45, "25 Jan rows (Total row dropped) + 20 Feb rows");
    let names: Vec<&str> = t.profiles.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        ["Transaction_Date", "Department", "Category", "Amount", "Qty", "Employee_Name", "Source_Sheet"],
        "Notes (empty) dropped, names cleaned, Source_Sheet added"
    );

    // Parquet types
    let file = File::open(out.join("cleaned_data.parquet"))?;
    let reader = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let schema = reader.schema().clone();
    let ty = |n: &str| schema.field_with_name(n).unwrap().data_type().clone();
    assert_eq!(ty("Transaction_Date"), DataType::Date32);
    assert_eq!(ty("Amount"), DataType::Float64);
    assert_eq!(ty("Qty"), DataType::Int64);
    assert_eq!(ty("Department"), DataType::Utf8);
    let total: usize = reader.build()?.map(|b| b.unwrap().num_rows()).sum();
    assert_eq!(total, 45);

    // Department capitalization unified
    let dept = t.profiles.iter().find(|p| p.name == "Department").unwrap();
    assert_eq!(dept.distinct, 2, "{:?}", dept);

    // Privacy: employee names never appear in the prompt, categories do.
    assert!(!res.prompt.contains("Juan"));
    assert!(!res.prompt.contains("Maria"));
    assert!(!res.prompt.contains("CONFIDENTIAL"));
    assert!(res.prompt.contains("\"Hardware\""));
    assert!(res.prompt.contains("`Transaction_Date` (Date: YYYY-MM-DD) — range 2026-01-01 to 2026-02-20"));
    assert!(res.prompt.contains("**Domain / Department:** Sales"));
    for f in ["cleaned_data.parquet", "cleaned_data.csv", "claude_prompt.md", "schema_summary.md"] {
        assert!(out.join(f).exists(), "{f} missing");
    }
    println!("{}", res.prompt);

    // --- strict privacy hides categories and exact ranges -------------------------
    let strict = Options { strict_privacy: true, ..Options::default() };
    let res2 = run(&refs, &strict, &ctx, &dir.join("strict"))?;
    assert!(!res2.prompt.contains("\"Hardware\""));
    assert!(!res2.prompt.contains("1,000.00"));

    // --- including the lookup sheet warns about mismatched columns ----------------
    let mut all = refs.clone();
    all.push(SheetRef { file: xlsx.clone(), sheet: "Lookup".into() });
    let res3 = run(&all, &Options::default(), &ctx, &dir.join("mixed"))?;
    assert!(res3.warnings.iter().any(|w| w.contains("Lookup")));

    // --- separate mode gives one parquet per sheet --------------------------------
    let sep = Options { combine: false, ..Options::default() };
    let res4 = run(&all, &sep, &ctx, &dir.join("sep"))?;
    let files: Vec<&str> = res4.tables.iter().map(|t| t.file_name.as_str()).collect();
    assert_eq!(files, ["Jan_2026.parquet", "Feb_2026.parquet", "Lookup.parquet"]);

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
