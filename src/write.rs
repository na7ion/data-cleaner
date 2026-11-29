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

/// The table as written: plus a DQ_Issues column when any row has issues.
pub(crate) fn with_dq_column(t: &Table) -> Table {
    let mut out = t.clone();
    if t.issues.iter().any(|i| !i.is_empty()) {
        let vals = t.issues.iter().map(|i| if i.is_empty() { None } else { Some(i.join("; ")) }).collect();
        out.columns.push(Column { name: "DQ_Issues".into(), data: ColumnData::Text(vals) });
    }
    out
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

fn esc(s: &str) -> String {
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
