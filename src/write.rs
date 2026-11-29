//! Writing Parquet / CSV outputs.

use crate::{Column, ColumnData, Mapping, Rejected, Table};
use anyhow::{Context, Result};
use arrow_array::{
    ArrayRef, BooleanArray, Date32Array, Float64Array, Int64Array, RecordBatch, StringArray,
    TimestampMillisecondArray,
};
use arrow_schema::{DataType as ArrowType, Field, Schema, TimeUnit};
use chrono::NaiveDate;
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;

/// The table as written, plus data-quality columns: Valid_For_Aggregation,
/// DQ_Status (Clean / Repaired / Warning / Error), DQ_Issues (problems only) and
/// DQ_Repairs (what DataPrep filled or corrected). Always present on data tables,
/// even when every row is clean, so the schema is the same on every refresh and a
/// DAX filter on Valid_For_Aggregation never breaks.
pub(crate) fn with_dq_column(t: &Table) -> Table {
    let mut out = t.clone();
    if t.role == crate::Role::Report {
        return out;
    }
    let mut status = Vec::new();
    let mut problems = Vec::new();
    let mut repairs = Vec::new();
    for row in &t.issues {
        let (p, r): (Vec<&String>, Vec<&String>) = row.iter().partition(|s| crate::severity(s) != crate::Severity::Repair);
        let worst = row.iter().map(|s| crate::severity(s)).max();
        status.push(Some(match worst { None => "Clean", Some(s) => s.label() }.to_string()));
        problems.push((!p.is_empty()).then(|| p.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("; ")));
        repairs.push((!r.is_empty()).then(|| r.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("; ")));
    }
    // rows whose amounts must not be summed (one definition: crate::excluded_from_totals)
    if t.role != crate::Role::Quarantine {
        let ok: Vec<Option<bool>> = (0..t.rows()).map(|i| Some(crate::row_valid_for_totals(t, i))).collect();
        out.columns.push(Column { name: "Valid_For_Aggregation".into(), data: ColumnData::Bool(ok) });
    }
    out.columns.push(Column { name: "DQ_Status".into(), data: ColumnData::Text(status) });
    out.columns.push(Column { name: "DQ_Issues".into(), data: ColumnData::Text(problems) });
    out.columns.push(Column { name: "DQ_Repairs".into(), data: ColumnData::Text(repairs) });
    out
}

/// dq_log.csv: one line per finding (table, source row, severity, type, column, detail).
pub(crate) fn dq_log(tables: &[Table], path: &Path) -> Result<usize> {
    let mut rows = Vec::new();
    for t in tables {
        for (i, list) in t.issues.iter().enumerate() {
            for s in list {
                let (kind, detail) = s.split_once(':').unwrap_or((s.as_str(), ""));
                let (ty, col) = kind.split_once(' ').unwrap_or((kind, ""));
                rows.push(vec![t.name.clone(), t.origin[i].clone(), crate::severity(s).label().to_string(), ty.to_string(), col.to_string(), detail.trim().to_string()]);
            }
        }
    }
    let n = rows.len();
    csv_rows(path, &["Table", "Source_Row", "Severity", "Type", "Column", "Detail"], rows.into_iter())?;
    Ok(n)
}

pub(crate) fn parquet(t: &Table, path: &Path) -> Result<()> {
    let mut fields = Vec::new();
    let mut arrays: Vec<ArrayRef> = Vec::new();
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
    for c in &t.columns {
        let (dt, arr): (ArrowType, ArrayRef) = match &c.data {
            ColumnData::Bool(v) => (ArrowType::Boolean, Arc::new(BooleanArray::from(v.clone()))),
            ColumnData::Int(v) => (ArrowType::Int64, Arc::new(Int64Array::from(v.clone()))),
            ColumnData::Float(v) => (ArrowType::Float64, Arc::new(Float64Array::from(v.clone()))),
            ColumnData::Date(v) => (
                ArrowType::Date32,
                Arc::new(Date32Array::from(v.iter().map(|o| o.map(|d| (d - epoch).num_days() as i32)).collect::<Vec<_>>())),
            ),
            ColumnData::DateTime(v) => (
                ArrowType::Timestamp(TimeUnit::Millisecond, None),
                Arc::new(TimestampMillisecondArray::from(v.iter().map(|o| o.map(|d| d.and_utc().timestamp_millis())).collect::<Vec<_>>())),
            ),
            ColumnData::Text(v) => (ArrowType::Utf8, Arc::new(StringArray::from(v.clone()))),
        };
        fields.push(Field::new(&c.name, dt, true));
        arrays.push(arr);
    }
    let schema = Arc::new(Schema::new(fields));
    let batch = RecordBatch::try_new(schema.clone(), arrays)?;
    let file = File::create(path).with_context(|| format!("Could not create {} (is it open in Power BI or Excel?)", path.display()))?;
    let props = WriterProperties::builder().set_compression(Compression::SNAPPY).build();
    let mut w = ArrowWriter::try_new(file, schema, Some(props))?;
    w.write(&batch)?;
    w.close()?;
    Ok(())
}

/// Text that Excel would run as a formula when the CSV is opened (=HYPERLINK(…),
/// +1+1, @SUM(…), -2+3, a leading tab) gets a leading apostrophe, so it shows as
/// text. Plain numbers ("-5", "-12.50") are left alone. The Parquet files keep the
/// original value.
fn defuse(s: &str) -> std::borrow::Cow<'_, str> {
    // '=' '@' tab and CR always start a formula; after '+' or '-' a formula needs a
    // function name or a link (letters, |, !, ") to do anything — phone numbers like
    // "+63 917 123 4567" and amounts like "-12.50" stay exactly as they are
    let risky = match s.chars().next() {
        Some('=' | '@' | '\t' | '\r') => true,
        Some('+' | '-') => s[1..].chars().any(|c| c.is_alphabetic() || matches!(c, '|' | '!' | '"')),
        _ => false,
    };
    if risky { std::borrow::Cow::Owned(format!("'{s}")) } else { std::borrow::Cow::Borrowed(s) }
}

fn esc(s: &str) -> String {
    let s = &*defuse(s);
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn csv_rows(path: &Path, header: &[&str], rows: impl Iterator<Item = Vec<String>>) -> Result<()> {
    let file = File::create(path).with_context(|| format!("Could not create {} (is it open in Excel?)", path.display()))?;
    let mut w = BufWriter::new(file);
    w.write_all("\u{feff}".as_bytes())?; // BOM so Excel reads UTF-8
    writeln!(w, "{}", header.iter().map(|h| esc(h)).collect::<Vec<_>>().join(","))?;
    for r in rows {
        writeln!(w, "{}", r.iter().map(|v| esc(v)).collect::<Vec<_>>().join(","))?;
    }
    w.flush()?;
    Ok(())
}

pub(crate) fn csv(t: &Table, path: &Path) -> Result<()> {
    let header: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
    csv_rows(path, &header, (0..t.rows()).map(|i| t.columns.iter().map(|c| c.data.display(i)).collect()))
}

pub(crate) fn mappings(m: &[Mapping], path: &Path) -> Result<()> {
    csv_rows(
        path,
        &["Table", "Column", "Original_Value", "Standardized_To", "Rows", "Rule"],
        m.iter().map(|x| vec![x.table.clone(), x.column.clone(), x.from.clone(), if x.to.is_empty() { "(blank)".into() } else { x.to.clone() }, x.rows.to_string(), x.rule.clone()]),
    )
}

pub(crate) fn rejected(r: &[Rejected], path: &Path) -> Result<()> {
    csv_rows(
        path,
        &["Table", "Source_Row", "Column", "Raw_Value", "Reason"],
        r.iter().map(|x| vec![x.table.clone(), x.origin.clone(), x.column.clone(), x.raw.clone(), x.reason.clone()]),
    )
}

pub(crate) fn removed(r: &[(String, String, String, String)], path: &Path) -> Result<()> {
    csv_rows(path, &["Table_or_Sheet", "Source_Row", "Why_Removed", "Row_Values"], r.iter().map(|x| vec![x.0.clone(), x.1.clone(), x.2.clone(), x.3.clone()]))
}

// ---------------------------------------------------------------------------
// Excel workbook: one sheet per table + Summary, Exceptions, Removed, Changes
// ---------------------------------------------------------------------------

fn sheet_name(base: &str, taken: &mut std::collections::HashSet<String>) -> String {
    let clean: String = base.chars().map(|c| if "[]:*?/\\".contains(c) { '_' } else { c }).collect();
    let mut n: String = clean.chars().take(31).collect();
    let mut k = 2;
    while taken.contains(&n.to_lowercase()) {
        let suffix = format!("_{k}");
        n = clean.chars().take(31 - suffix.len()).collect::<String>() + &suffix;
        k += 1;
    }
    taken.insert(n.to_lowercase());
    n
}

fn excel_serial(d: chrono::NaiveDateTime) -> f64 {
    let base = NaiveDate::from_ymd_opt(1899, 12, 30).unwrap().and_hms_opt(0, 0, 0).unwrap();
    (d - base).num_seconds() as f64 / 86400.0
}

const EXCEL_MAX_ROWS: usize = 1_048_575;

/// A string that is a plain number Excel can hold exactly: optional minus, at most
/// 15 digits, optional decimals. No exponents, no leading zeros, no "inf".
fn plain_number(v: &str) -> Option<f64> {
    let b = v.strip_prefix('-').unwrap_or(v);
    let (int, frac) = b.split_once('.').unwrap_or((b, ""));
    let ok = !int.is_empty()
        && int.chars().all(|c| c.is_ascii_digit())
        && frac.chars().all(|c| c.is_ascii_digit())
        && (int == "0" || !int.starts_with('0'))
        && int.len() + frac.len() <= 15
        && !(b.contains('.') && frac.is_empty());
    if ok { v.parse().ok() } else { None }
}

/// Excel cells hold at most 32,767 characters: longer text is cut (the CSV and
/// Parquet files keep the full value) instead of failing the whole export.
const EXCEL_MAX_CHARS: usize = 32_767;
fn excel_text(s: &str) -> std::borrow::Cow<'_, str> {
    if s.chars().count() <= EXCEL_MAX_CHARS {
        return std::borrow::Cow::Borrowed(s);
    }
    let note = " … [cut: Excel cells hold 32,767 characters; the full value is in the CSV]";
    let keep: String = s.chars().take(EXCEL_MAX_CHARS - note.chars().count()).collect();
    std::borrow::Cow::Owned(keep + note)
}

fn text_sheet(wb: &mut rust_xlsxwriter::Workbook, name: &str, header: &[&str], rows: &[Vec<String>], bold: &rust_xlsxwriter::Format) -> Result<()> {
    let ws = wb.add_worksheet();
    ws.set_name(name)?;
    for (c, h) in header.iter().enumerate() {
        ws.write_string_with_format(0, c as u16, *h, bold)?;
        ws.set_column_width(c as u16, if c == header.len() - 1 { 60 } else { 22 })?;
    }
    for (r, row) in rows.iter().take(EXCEL_MAX_ROWS).enumerate() {
        for (c, v) in row.iter().enumerate() {
            // counts and plain amounts become numbers; anything else stays text exactly as
            // written (an 18-digit reference, "1e5", "INF", "0101" must not change)
            match plain_number(v) {
                Some(x) => {
                    ws.write_number(r as u32 + 1, c as u16, x)?;
                }
                None => {
                    ws.write_string(r as u32 + 1, c as u16, &*excel_text(v))?;
                }
            }
        }
    }
    ws.set_freeze_panes(1, 0)?;
    if !rows.is_empty() {
        ws.autofilter(0, 0, rows.len().min(EXCEL_MAX_ROWS) as u32, header.len() as u16 - 1)?;
    }
    Ok(())
}

pub(crate) struct ExcelExtras<'a> {
    pub summary: &'a [Vec<String>],
    pub columns: &'a [Vec<String>],
    pub exceptions: Vec<Vec<String>>,
    pub removed: &'a [(String, String, String, String)],
    pub changes: &'a [crate::Change],
    pub colnames: &'a [(String, String, String)],
    pub mappings: &'a [Mapping],
}

pub(crate) fn excel(tables: &[Table], path: &Path, x: &ExcelExtras) -> Result<Vec<String>> {
    use rust_xlsxwriter::{Format, Workbook};
    let mut wb = Workbook::new();
    let bold = Format::new().set_bold();
    let date_fmt = Format::new().set_num_format("yyyy-mm-dd");
    let dt_fmt = Format::new().set_num_format("yyyy-mm-dd hh:mm:ss");
    let mut taken = std::collections::HashSet::new();
    let mut warnings = Vec::new();

    // Summary first, so the workbook opens on the overview
    let name = sheet_name("Summary", &mut taken);
    text_sheet(&mut wb, &name, &["Table / item", "Rows in", "Removed", "Quarantined", "Rows out", "Rows modified", "Rows flagged", "Notes"], x.summary, &bold)?;
    let name = sheet_name("Columns_Before_After", &mut taken);
    text_sheet(&mut wb, &name, &["Table", "Column", "Type after", "Filled before", "Filled after", "Distinct before", "Distinct after", "Cells changed", "Rows flagged"], x.columns, &bold)?;

    for t in tables {
        let name = sheet_name(&t.name, &mut taken);
        let ws = wb.add_worksheet();
        ws.set_name(&name)?;
        for (c, col) in t.columns.iter().enumerate() {
            ws.write_string_with_format(0, c as u16, &col.name, &bold)?;
            ws.set_column_width(c as u16, (col.name.len() + 4).clamp(10, 40) as f64)?;
        }
        let n = t.rows();
        if n > EXCEL_MAX_ROWS {
            warnings.push(format!("{}: {n} rows is more than Excel allows; the .xlsx holds the first {EXCEL_MAX_ROWS} (Parquet and CSV have all rows).", t.name));
        }
        for i in 0..n.min(EXCEL_MAX_ROWS) {
            let r = i as u32 + 1;
            for (c, col) in t.columns.iter().enumerate() {
                let c = c as u16;
                match &col.data {
                    ColumnData::Bool(v) => {
                        if let Some(b) = v[i] {
                            ws.write_boolean(r, c, b)?;
                        }
                    }
                    ColumnData::Int(v) => {
                        if let Some(n) = v[i] {
                            ws.write_number(r, c, n as f64)?;
                        }
                    }
                    ColumnData::Float(v) => {
                        if let Some(n) = v[i] {
                            ws.write_number(r, c, n)?;
                        }
                    }
                    ColumnData::Date(v) => {
                        if let Some(d) = v[i] {
                            ws.write_number_with_format(r, c, excel_serial(d.and_hms_opt(0, 0, 0).unwrap()), &date_fmt)?;
                        }
                    }
                    ColumnData::DateTime(v) => {
                        if let Some(d) = v[i] {
                            ws.write_number_with_format(r, c, excel_serial(d), &dt_fmt)?;
                        }
                    }
                    ColumnData::Text(v) => {
                        if let Some(s) = &v[i] {
                            ws.write_string(r, c, &*excel_text(s))?;
                        }
                    }
                }
            }
        }
        ws.set_freeze_panes(1, 0)?;
        if n > 0 && !t.columns.is_empty() {
            ws.autofilter(0, 0, n.min(EXCEL_MAX_ROWS) as u32, t.columns.len() as u16 - 1)?;
        }
    }

    let name = sheet_name("Exceptions", &mut taken);
    text_sheet(&mut wb, &name, &["Table", "Source_Row", "Severity", "Type", "Column", "Detail"], &x.exceptions, &bold)?;
    let rows: Vec<Vec<String>> = x.removed.iter().map(|r| vec![r.0.clone(), r.1.clone(), r.2.clone(), r.3.clone()]).collect();
    let name = sheet_name("Removed_Rows", &mut taken);
    text_sheet(&mut wb, &name, &["Table_or_Sheet", "Source_Row", "Why_Removed", "Row_Values"], &rows, &bold)?;
    let rows: Vec<Vec<String>> = x.changes.iter().map(|c| vec![c.table.clone(), c.origin.clone(), c.column.clone(), c.old.clone(), c.new.clone(), c.reason.clone()]).collect();
    let name = sheet_name("Changes", &mut taken);
    text_sheet(&mut wb, &name, &["Table", "Source_Row", "Column", "Original_Value", "New_Value", "Reason"], &rows, &bold)?;
    let rows: Vec<Vec<String>> = x.mappings.iter().map(|m| vec![m.table.clone(), m.column.clone(), m.from.clone(), m.to.clone(), m.rows.to_string(), m.rule.clone()]).collect();
    let name = sheet_name("Label_Changes", &mut taken);
    text_sheet(&mut wb, &name, &["Table", "Column", "Original_Value", "Standardized_To", "Rows", "Rule"], &rows, &bold)?;
    let rows: Vec<Vec<String>> = x.colnames.iter().map(|c| vec![c.0.clone(), c.1.clone(), c.2.clone()]).collect();
    let name = sheet_name("Column_Names", &mut taken);
    text_sheet(&mut wb, &name, &["Sheet", "Original_Column", "Output_Column"], &rows, &bold)?;

    wb.save(path).with_context(|| format!("Could not create {} (is it open in Excel?)", path.display()))?;
    Ok(warnings)
}

pub(crate) fn dq_rows(tables: &[Table]) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for t in tables {
        for (i, list) in t.issues.iter().enumerate() {
            for s in list {
                let (kind, detail) = s.split_once(':').unwrap_or((s.as_str(), ""));
                let (ty, col) = kind.split_once(' ').unwrap_or((kind, ""));
                rows.push(vec![t.name.clone(), t.origin[i].clone(), crate::severity(s).label().to_string(), ty.to_string(), col.to_string(), detail.trim().to_string()]);
            }
        }
    }
    rows
}

pub(crate) fn changes(c: &[crate::Change], path: &Path) -> Result<()> {
    csv_rows(path, &["Table", "Source_Row", "Column", "Original_Value", "New_Value", "Reason"], c.iter().map(|x| vec![x.table.clone(), x.origin.clone(), x.column.clone(), x.old.clone(), x.new.clone(), x.reason.clone()]))
}

pub(crate) fn colnames(c: &[(String, String, String)], path: &Path) -> Result<()> {
    csv_rows(path, &["Sheet", "Original_Column", "Output_Column"], c.iter().map(|x| vec![x.0.clone(), x.1.clone(), x.2.clone()]))
}

pub(crate) fn summary_csv(header: &[&str], rows: &[Vec<String>], path: &Path) -> Result<()> {
    csv_rows(path, header, rows.iter().cloned())
}

/// Every output file in one zip (paths relative to the output folder), so the
/// result can be handed on or loaded as a single file. Written to a temporary
/// name first, so a failed run never leaves a half-written zip behind.
pub(crate) fn zip_files(files: &[std::path::PathBuf], out_dir: &Path, path: &Path) -> Result<()> {
    let tmp = path.with_extension("zip.part");
    {
        let f = File::create(&tmp).with_context(|| format!("Could not create {} — is it open?", tmp.display()))?;
        let mut z = zip::ZipWriter::new(BufWriter::new(f));
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let mut seen = std::collections::HashSet::new();
        for p in files {
            let name = p.strip_prefix(out_dir).unwrap_or(p).to_string_lossy().replace('\\', "/");
            if !seen.insert(name.clone()) || !p.is_file() {
                continue;
            }
            z.start_file(name, opts)?;
            std::io::copy(&mut File::open(p)?, &mut z)?;
        }
        z.finish()?.flush()?;
    }
    std::fs::rename(&tmp, path).with_context(|| format!("Could not save {} — is it open?", path.display()))?;
    Ok(())
}
