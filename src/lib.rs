//! DataPrep core: read Excel workbooks, clean them, write Power BI-ready
//! Parquet/CSV, and build a privacy-safe schema summary + Claude prompt.

use anyhow::{anyhow, Context, Result};
use arrow_array::{
    ArrayRef, BooleanArray, Date32Array, Float64Array, Int64Array, RecordBatch, StringArray,
    TimestampMillisecondArray,
};
use arrow_schema::{DataType as ArrowType, Field, Schema, TimeUnit};
use calamine::{open_workbook_auto, Data, Reader};
use chrono::{NaiveDate, NaiveDateTime, Timelike};
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const SUPPORTED_EXTENSIONS: &[&str] = &["xlsx", "xlsm", "xlsb", "xls", "ods"];

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct SheetMeta {
    pub name: String,
    pub rows: usize,
    pub cols: usize,
}

#[derive(Clone, Debug)]
pub struct SheetRef {
    pub file: PathBuf,
    pub sheet: String,
}

#[derive(Clone, Debug)]
pub struct Options {
    /// true = stack all sheets into one table; false = one table per sheet.
    pub combine: bool,
    /// Skip title/banner rows and find the real header row automatically.
    pub auto_header: bool,
    /// "Amount ($)" -> "Amount", "Transaction Date" -> "Transaction_Date".
    pub clean_column_names: bool,
    /// Treat "N/A", "-", "null", "#N/A" ... as blank.
    pub blank_placeholders: bool,
    /// Drop rows whose first cells say "Total", "Grand Total", "Subtotal".
    pub drop_total_rows: bool,
    /// Drop rows that are exact duplicates of an earlier row.
    pub drop_duplicates: bool,
    /// "sales", "Sales", "SALES" -> most common spelling.
    pub fix_capitalization: bool,
    /// If >=95% of a column is numeric, blank out the few stray text values.
    pub coerce_mostly_numeric: bool,
    /// Interpret ambiguous text dates like 03/04/2026 as day-first.
    pub day_first: bool,
    /// Also write a CSV copy (opens in Excel).
    pub write_csv: bool,
    /// Hide all real values in the Claude prompt (patterns / ranges only).
    pub strict_privacy: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            combine: true,
            auto_header: true,
            clean_column_names: true,
            blank_placeholders: true,
            drop_total_rows: true,
            drop_duplicates: false,
            fix_capitalization: true,
            coerce_mostly_numeric: true,
            day_first: false,
            write_csv: true,
            strict_privacy: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PromptContext {
    pub domain: String,
    pub goal: String,
}

#[derive(Clone, Debug)]
pub struct ColumnProfile {
    pub name: String,
    pub type_label: String,
    pub blanks: usize,
    pub distinct: usize,
    pub description: String,
}

#[derive(Clone, Debug)]
pub struct TableSummary {
    pub name: String,
    pub file_name: String,
    pub rows: usize,
    pub profiles: Vec<ColumnProfile>,
    pub preview_header: Vec<String>,
    pub preview: Vec<Vec<String>>,
}

#[derive(Clone, Debug)]
pub struct RunResult {
    pub out_dir: PathBuf,
    pub tables: Vec<TableSummary>,
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
    pub prompt: String,
    pub files: Vec<PathBuf>,
}

// ---------------------------------------------------------------------------
// Internal types
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Cell {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    DateTime(NaiveDateTime),
}

impl Cell {
    fn is_null(&self) -> bool {
        matches!(self, Cell::Null)
    }
}

struct RawTable {
    file: PathBuf,
    sheet: String,
    columns: Vec<String>,
    rows: Vec<Vec<Cell>>,
}

enum ColumnData {
    Bool(Vec<Option<bool>>),
    Int(Vec<Option<i64>>),
    Float(Vec<Option<f64>>),
    Date(Vec<Option<NaiveDate>>),
    DateTime(Vec<Option<NaiveDateTime>>),
    Text(Vec<Option<String>>),
}

impl ColumnData {
    fn len(&self) -> usize {
        match self {
            ColumnData::Bool(v) => v.len(),
            ColumnData::Int(v) => v.len(),
            ColumnData::Float(v) => v.len(),
            ColumnData::Date(v) => v.len(),
            ColumnData::DateTime(v) => v.len(),
            ColumnData::Text(v) => v.len(),
        }
    }

    fn display(&self, i: usize) -> String {
        match self {
            ColumnData::Bool(v) => v[i].map(|b| if b { "TRUE" } else { "FALSE" }.to_string()),
            ColumnData::Int(v) => v[i].map(|x| x.to_string()),
            ColumnData::Float(v) => v[i].map(fmt_float),
            ColumnData::Date(v) => v[i].map(|d| d.format("%Y-%m-%d").to_string()),
            ColumnData::DateTime(v) => v[i].map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string()),
            ColumnData::Text(v) => v[i].clone(),
        }
        .unwrap_or_default()
    }
}

struct Column {
    name: String,
    data: ColumnData,
}

struct Table {
    name: String,
    columns: Vec<Column>,
}

impl Table {
    fn rows(&self) -> usize {
        self.columns.first().map(|c| c.data.len()).unwrap_or(0)
    }
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

pub fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUPPORTED_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// List the sheets in a workbook with their used size.
pub fn list_sheets(path: &Path) -> Result<Vec<SheetMeta>> {
    let mut wb = open_workbook_auto(path)
        .with_context(|| format!("Could not open {}", path.display()))?;
    let names = wb.sheet_names().to_vec();
    let mut out = Vec::new();
    for name in names {
        let (rows, cols) = match wb.worksheet_range(&name) {
            Ok(r) => (r.height(), r.width()),
            Err(_) => (0, 0), // chart sheets etc.
        };
        out.push(SheetMeta { name, rows, cols });
    }
    Ok(out)
}

const PLACEHOLDERS: &[&str] = &[
    "n/a", "na", "#n/a", "null", "nil", "none", "-", "--", "---", "?", "nan", "#value!",
    "#ref!", "#div/0!", "#name?", "#num!", "#null!", "(blank)", "blank", "tbd",
];

fn clean_text(s: &str, opts: &Options) -> Cell {
    let mut out = String::with_capacity(s.len());
    let mut last_space = false;
    for ch in s.chars() {
        let ch = if ch == '\u{a0}' || ch == '\t' || ch == '\r' || ch == '\n' { ' ' } else { ch };
        if ch.is_control() {
            continue;
        }
        if ch == ' ' {
            if !last_space && !out.is_empty() {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    let t = out.trim_end().to_string();
    if t.is_empty() {
        return Cell::Null;
    }
    if opts.blank_placeholders && PLACEHOLDERS.contains(&t.to_lowercase().as_str()) {
        return Cell::Null;
    }
    Cell::Text(t)
}

fn data_to_cell(d: &Data, opts: &Options) -> Cell {
    match d {
        Data::Empty => Cell::Null,
        Data::Int(i) => Cell::Int(*i),
        Data::Float(f) => {
            if f.is_finite() {
                Cell::Float(*f)
            } else {
                Cell::Null
            }
        }
        Data::Bool(b) => Cell::Bool(*b),
        Data::String(s) => clean_text(s, opts),
        Data::DateTime(dt) => match dt.as_datetime() {
            Some(x) if !dt.is_duration() => Cell::DateTime(x),
            _ => Cell::Float(dt.as_f64()),
        },
        Data::DateTimeIso(s) => match parse_any_iso(s) {
            Some(x) => Cell::DateTime(x),
            None => clean_text(s, opts),
        },
        Data::DurationIso(s) => clean_text(s, opts),
        Data::Error(_) => Cell::Null,
    }
}

fn cell_to_header(c: &Cell) -> String {
    match c {
        Cell::Null => String::new(),
        Cell::Text(s) => s.clone(),
        Cell::Int(i) => i.to_string(),
        Cell::Float(f) => fmt_float(*f),
        Cell::Bool(b) => b.to_string(),
        Cell::DateTime(d) => {
            if d.time().num_seconds_from_midnight() == 0 {
                d.format("%Y-%m-%d").to_string()
            } else {
                d.format("%Y-%m-%d %H:%M").to_string()
            }
        }
    }
}

fn clean_name(raw: &str, clean: bool) -> String {
    let raw = raw.trim();
    if !clean {
        return raw.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    let expanded = raw.replace('%', " Pct ").replace('#', " No ").replace('&', " and ");
    let mut out = String::new();
    let mut pending_us = false;
    for ch in expanded.chars() {
        if ch.is_alphanumeric() {
            if pending_us && !out.is_empty() {
                out.push('_');
            }
            pending_us = false;
            out.push(ch);
        } else {
            pending_us = true;
        }
    }
    out
}

fn unique_name(base: &str, taken: &mut HashSet<String>) -> String {
    let mut name = base.to_string();
    let mut n = 2;
    while taken.contains(&name.to_lowercase()) {
        name = format!("{base}_{n}");
        n += 1;
    }
    taken.insert(name.to_lowercase());
    name
}

fn is_total_label(s: &str) -> bool {
    let l = s.trim().to_lowercase();
    for p in ["grand total", "sub-total", "sub total", "subtotal", "total"] {
        if let Some(rest) = l.strip_prefix(p) {
            if rest.chars().next().map(|c| !c.is_alphanumeric()).unwrap_or(true) {
                return true;
            }
        }
    }
    false
}

fn read_sheet(r: &SheetRef, opts: &Options, notes: &mut Vec<String>) -> Result<Option<RawTable>> {
    let mut wb = open_workbook_auto(&r.file)
        .with_context(|| format!("Could not open {}", r.file.display()))?;
    let range = wb
        .worksheet_range(&r.sheet)
        .map_err(|e| anyhow!("Could not read sheet '{}': {e}", r.sheet))?;

    let grid: Vec<Vec<Cell>> = range
        .rows()
        .map(|row| row.iter().map(|d| data_to_cell(d, opts)).collect())
        .collect();
    let width = range.width();
    let label = format!("'{}'", r.sheet);

    // --- find the header row -------------------------------------------------
    let scan = grid.len().min(30);
    let counts: Vec<usize> = grid[..scan]
        .iter()
        .map(|row| row.iter().filter(|c| !c.is_null()).count())
        .collect();
    let max = counts.iter().copied().max().unwrap_or(0);
    if max == 0 {
        notes.push(format!("Sheet {label} is empty — skipped."));
        return Ok(None);
    }
    let first_nonempty = counts.iter().position(|&c| c > 0).unwrap();
    let header_idx = if opts.auto_header {
        (0..scan)
            .find(|&i| {
                let row = &grid[i];
                let nonnull = counts[i];
                let text = row.iter().filter(|c| matches!(c, Cell::Text(_))).count();
                nonnull > 0 && nonnull as f64 >= 0.6 * max as f64 && text as f64 >= 0.6 * nonnull as f64
            })
            .unwrap_or(first_nonempty)
    } else {
        first_nonempty
    };
    if header_idx > 0 {
        notes.push(format!(
            "Sheet {label}: skipped {header_idx} title/blank row(s) above the header (header is Excel row {}).",
            header_idx + 1 + range.start().map(|s| s.0 as usize).unwrap_or(0)
        ));
    }

    let header: Vec<String> = (0..width)
        .map(|j| grid[header_idx].get(j).map(cell_to_header).unwrap_or_default())
        .collect();

    // --- data rows -------------------------------------------------------------
    let mut rows: Vec<Vec<Cell>> = Vec::new();
    let (mut empty, mut repeated, mut totals) = (0usize, 0usize, 0usize);
    for row in grid.into_iter().skip(header_idx + 1) {
        let mut row = row;
        row.resize(width, Cell::Null);
        let nonnull: Vec<&Cell> = row.iter().filter(|c| !c.is_null()).collect();
        if nonnull.is_empty() {
            empty += 1;
            continue;
        }
        // repeated header rows (common when sheets are pasted together)
        let same_as_header = row
            .iter()
            .zip(&header)
            .filter(|(c, h)| !c.is_null() && !h.is_empty())
            .all(|(c, h)| matches!(c, Cell::Text(s) if s.eq_ignore_ascii_case(h)));
        if same_as_header && nonnull.len() >= 2 {
            repeated += 1;
            continue;
        }
        if opts.drop_total_rows
            && nonnull.iter().take(2).any(|c| matches!(c, Cell::Text(s) if is_total_label(s)))
        {
            totals += 1;
            continue;
        }
        rows.push(row);
    }
    if empty > 0 {
        notes.push(format!("Sheet {label}: removed {empty} blank row(s)."));
    }
    if repeated > 0 {
        notes.push(format!("Sheet {label}: removed {repeated} repeated header row(s)."));
    }
    if totals > 0 {
        notes.push(format!("Sheet {label}: removed {totals} Total/Subtotal row(s)."));
    }

    // --- drop empty columns, name the rest ------------------------------------------
    let mut keep = Vec::new();
    let mut dropped_named = Vec::new();
    for j in 0..width {
        let has_data = rows.iter().any(|r| !r[j].is_null());
        if has_data {
            keep.push(j);
        } else if !header[j].trim().is_empty() {
            dropped_named.push(header[j].clone());
        }
    }
    if !dropped_named.is_empty() {
        notes.push(format!(
            "Sheet {label}: removed {} column(s) with no data: {}.",
            dropped_named.len(),
            dropped_named.join(", ")
        ));
    }
    let mut taken = HashSet::new();
    let columns: Vec<String> = keep
        .iter()
        .map(|&j| {
            let mut n = clean_name(&header[j], opts.clean_column_names);
            if n.is_empty() {
                n = format!("Column_{}", j + 1);
            }
            unique_name(&n, &mut taken)
        })
        .collect();
    let rows: Vec<Vec<Cell>> = rows
        .into_iter()
        .map(|mut r| keep.iter().map(|&j| std::mem::replace(&mut r[j], Cell::Null)).collect())
        .collect();

    if rows.is_empty() {
        notes.push(format!("Sheet {label} has a header but no data rows — skipped."));
        return Ok(None);
    }
    Ok(Some(RawTable { file: r.file.clone(), sheet: r.sheet.clone(), columns, rows }))
}

// ---------------------------------------------------------------------------
// Type inference
// ---------------------------------------------------------------------------

fn fmt_float(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        let s = format!("{:.6}", f);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn parse_number(s: &str) -> Option<f64> {
    let mut t = s.trim();
    let mut neg = false;
    if t.len() > 2 && t.starts_with('(') && t.ends_with(')') {
        neg = true;
        t = &t[1..t.len() - 1];
    }
    let mut x = t.trim().to_string();
    let pct = x.ends_with('%');
    if pct {
        x.pop();
    }
    // thousands separators must be in groups of 3
    let int_part = x.split('.').next().unwrap_or("");
    if int_part.contains(',') {
        for seg in int_part.split(',').skip(1) {
            if seg.chars().filter(|c| c.is_ascii_digit()).count() != 3 {
                return None;
            }
        }
    }
    let cleaned: String = x
        .chars()
        .filter(|c| !matches!(c, ',' | ' ' | '$' | '€' | '£' | '¥' | '₱' | '₹' | '\u{a0}'))
        .collect();
    if !cleaned.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    if !cleaned.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')) {
        return None;
    }
    let digits = cleaned.trim_start_matches(['-', '+']);
    // keep IDs like 00123 and long account numbers as text
    if digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.") {
        return None;
    }
    if digits.chars().filter(|c| c.is_ascii_digit()).count() > 15 {
        return None;
    }
    let mut v: f64 = cleaned.parse().ok()?;
    if neg {
        v = -v;
    }
    if pct {
        v /= 100.0;
    }
    v.is_finite().then_some(v)
}

const ISO_FORMATS: &[&str] = &[
    "%Y-%m-%d",
    "%Y/%m/%d",
    "%Y-%m-%d %H:%M:%S",
    "%Y-%m-%dT%H:%M:%S",
    "%Y-%m-%d %H:%M",
    "%Y-%m-%dT%H:%M:%S%.f",
    "%Y-%m-%d %H:%M:%S%.f",
];
const NAMED_FORMATS: &[&str] = &[
    "%d-%b-%Y", "%d %b %Y", "%b %d, %Y", "%B %d, %Y", "%d %B %Y", "%b %d %Y", "%d-%b-%y",
];
const MDY_FORMATS: &[&str] = &[
    "%m/%d/%Y", "%m/%d/%Y %H:%M:%S", "%m/%d/%Y %H:%M", "%m/%d/%Y %I:%M %p", "%m-%d-%Y", "%m/%d/%y",
];
const DMY_FORMATS: &[&str] = &[
    "%d/%m/%Y", "%d/%m/%Y %H:%M:%S", "%d/%m/%Y %H:%M", "%d-%m-%Y", "%d.%m.%Y", "%d/%m/%y",
];

fn parse_with(s: &str, fmt: &str) -> Option<NaiveDateTime> {
    let dt = NaiveDateTime::parse_from_str(s, fmt)
        .ok()
        .or_else(|| NaiveDate::parse_from_str(s, fmt).ok().and_then(|d| d.and_hms_opt(0, 0, 0)))?;
    use chrono::Datelike;
    (1900..=2200).contains(&dt.year()).then_some(dt)
}

fn parse_any_iso(s: &str) -> Option<NaiveDateTime> {
    ISO_FORMATS.iter().find_map(|f| parse_with(s.trim(), f))
}

/// Returns a parser for text dates if *every* given text parses with one
/// consistent family of formats.
fn pick_date_family(texts: &[&str], day_first: bool) -> Option<Vec<&'static str>> {
    let base: Vec<&str> = ISO_FORMATS.iter().chain(NAMED_FORMATS).copied().collect();
    let (first, second) = if day_first { (DMY_FORMATS, MDY_FORMATS) } else { (MDY_FORMATS, DMY_FORMATS) };
    let families = [
        base.clone(),
        base.iter().chain(first).copied().collect::<Vec<_>>(),
        base.iter().chain(second).copied().collect::<Vec<_>>(),
    ];
    families
        .into_iter()
        .find(|fam| texts.iter().all(|t| fam.iter().any(|f| parse_with(t, f).is_some())))
}

fn convert_column(name: &str, cells: Vec<Cell>, opts: &Options, notes: &mut Vec<String>) -> ColumnData {
    let nonnull = cells.iter().filter(|c| !c.is_null()).count();
    if nonnull == 0 {
        return ColumnData::Text(vec![None; cells.len()]);
    }

    // ---- dates
    let all_date_like = cells
        .iter()
        .all(|c| matches!(c, Cell::Null | Cell::DateTime(_) | Cell::Text(_)));
    let has_text = cells.iter().any(|c| matches!(c, Cell::Text(_)));
    if all_date_like {
        let texts: Vec<&str> = {
            let mut seen = HashSet::new();
            cells
                .iter()
                .filter_map(|c| if let Cell::Text(s) = c { Some(s.as_str()) } else { None })
                .filter(|s| seen.insert(*s))
                .collect()
        };
        let family = if has_text { pick_date_family(&texts, opts.day_first) } else { Some(vec![]) };
        if let Some(fam) = family {
            let values: Vec<Option<NaiveDateTime>> = cells
                .iter()
                .map(|c| match c {
                    Cell::DateTime(d) => Some(*d),
                    Cell::Text(s) => fam.iter().find_map(|f| parse_with(s, f)),
                    _ => None,
                })
                .collect();
            if has_text {
                notes.push(format!("Column '{name}': converted text dates to real dates."));
            }
            let has_time = values.iter().flatten().any(|d| d.time().num_seconds_from_midnight() != 0);
            return if has_time {
                ColumnData::DateTime(values)
            } else {
                ColumnData::Date(values.into_iter().map(|o| o.map(|d| d.date())).collect())
            };
        }
    }

    // ---- booleans
    let as_bool = |c: &Cell| -> Option<Option<bool>> {
        match c {
            Cell::Null => Some(None),
            Cell::Bool(b) => Some(Some(*b)),
            Cell::Text(s) if s.eq_ignore_ascii_case("true") => Some(Some(true)),
            Cell::Text(s) if s.eq_ignore_ascii_case("false") => Some(Some(false)),
            _ => None,
        }
    };
    if cells.iter().all(|c| as_bool(c).is_some()) {
        return ColumnData::Bool(cells.iter().map(|c| as_bool(c).unwrap()).collect());
    }

    // ---- numbers
    let nums: Vec<Option<f64>> = cells
        .iter()
        .map(|c| match c {
            Cell::Int(i) => Some(*i as f64),
            Cell::Float(f) => Some(*f),
            Cell::Text(s) => parse_number(s),
            _ => None,
        })
        .collect();
    let num_ok = nums.iter().flatten().count();
    let numeric = num_ok == nonnull
        || (opts.coerce_mostly_numeric && nonnull >= 20 && num_ok as f64 >= 0.95 * nonnull as f64);
    if numeric && num_ok > 0 {
        let bad: Vec<String> = cells
            .iter()
            .zip(&nums)
            .filter(|(c, n)| !c.is_null() && n.is_none())
            .map(|(c, _)| cell_to_header(c))
            .collect();
        if !bad.is_empty() {
            let mut examples: Vec<String> = bad.iter().take(3).map(|s| format!("\"{s}\"")).collect();
            examples.dedup();
            notes.push(format!(
                "Column '{name}': {} non-numeric value(s) (e.g. {}) were set to blank so the column stays numeric.",
                bad.len(),
                examples.join(", ")
            ));
        }
        if cells.iter().any(|c| matches!(c, Cell::Text(_))) && num_ok > 0 {
            notes.push(format!("Column '{name}': converted numbers stored as text (commas, currency, %) to real numbers."));
        }
        let all_int = nums.iter().flatten().all(|v| v.fract() == 0.0 && v.abs() < 9.0e15);
        return if all_int {
            ColumnData::Int(nums.into_iter().map(|o| o.map(|v| v as i64)).collect())
        } else {
            ColumnData::Float(nums)
        };
    }

    // ---- text
    let mut texts: Vec<Option<String>> = cells
        .iter()
        .map(|c| if c.is_null() { None } else { Some(cell_to_header(c)) })
        .collect();
    if opts.fix_capitalization {
        let mut freq: HashMap<&str, usize> = HashMap::new();
        for t in texts.iter().flatten() {
            *freq.entry(t.as_str()).or_default() += 1;
        }
        let mut best: HashMap<String, (&str, usize)> = HashMap::new();
        for (v, n) in &freq {
            let e = best.entry(v.to_lowercase()).or_insert((*v, *n));
            if *n > e.1 || (*n == e.1 && *v < e.0) {
                *e = (*v, *n);
            }
        }
        let map: HashMap<String, String> = freq
            .keys()
            .filter_map(|v| {
                let canon = best[&v.to_lowercase()].0;
                (*v != canon).then(|| (v.to_string(), canon.to_string()))
            })
            .collect();
        if !map.is_empty() {
            let mut changed = 0;
            for t in texts.iter_mut().flatten() {
                if let Some(c) = map.get(t.as_str()) {
                    *t = c.clone();
                    changed += 1;
                }
            }
            notes.push(format!(
                "Column '{name}': unified {changed} value(s) that differed only in capitalization."
            ));
        }
    }
    ColumnData::Text(texts)
}

// ---------------------------------------------------------------------------
// Building tables
// ---------------------------------------------------------------------------

fn table_name(raw: &str, taken: &mut HashSet<String>) -> String {
    let mut n = clean_name(raw, true);
    if n.is_empty() {
        n = "Sheet".into();
    }
    unique_name(&n, taken)
}

fn build_table(
    name: String,
    columns: Vec<String>,
    mut rows: Vec<Vec<Cell>>,
    mut extra: Vec<(String, Vec<String>)>,
    opts: &Options,
    notes: &mut Vec<String>,
) -> Table {
    if opts.drop_duplicates {
        let before = rows.len();
        let mut seen = HashSet::new();
        let mut keep_idx = Vec::new();
        for (i, r) in rows.iter().enumerate() {
            if seen.insert(format!("{r:?}")) {
                keep_idx.push(i);
            }
        }
        if keep_idx.len() != before {
            let keep: HashSet<usize> = keep_idx.iter().copied().collect();
            let mut i = 0;
            rows.retain(|_| {
                let k = keep.contains(&i);
                i += 1;
                k
            });
            for (_, v) in extra.iter_mut() {
                let mut i = 0;
                v.retain(|_| {
                    let k = keep.contains(&i);
                    i += 1;
                    k
                });
            }
            notes.push(format!("Table '{name}': removed {} duplicate row(s).", before - rows.len()));
        }
    }

    let ncols = columns.len();
    let mut col_cells: Vec<Vec<Cell>> = (0..ncols).map(|_| Vec::with_capacity(rows.len())).collect();
    for r in rows {
        for (j, c) in r.into_iter().enumerate() {
            col_cells[j].push(c);
        }
    }
    let mut out = Vec::new();
    let mut taken: HashSet<String> = columns.iter().map(|c| c.to_lowercase()).collect();
    for (cname, cells) in columns.into_iter().zip(col_cells) {
        let data = convert_column(&cname, cells, opts, notes);
        out.push(Column { name: cname, data });
    }
    for (ename, vals) in extra {
        let n = unique_name(&ename, &mut taken);
        out.push(Column { name: n, data: ColumnData::Text(vals.into_iter().map(Some).collect()) });
    }
    Table { name, columns: out }
}

fn build_tables(raws: Vec<RawTable>, opts: &Options, notes: &mut Vec<String>, warnings: &mut Vec<String>) -> Vec<Table> {
    let mut taken = HashSet::new();
    if !opts.combine || raws.len() == 1 {
        let single = raws.len() == 1;
        return raws
            .into_iter()
            .map(|r| {
                let name = if single && opts.combine {
                    "cleaned_data".to_string()
                } else {
                    table_name(&r.sheet, &mut taken)
                };
                build_table(name, r.columns, r.rows, vec![], opts, notes)
            })
            .collect();
    }

    // Combine: union columns by (case-insensitive) name, in order of first appearance.
    let multi_file = raws.iter().map(|r| &r.file).collect::<HashSet<_>>().len() > 1;
    let mut order: Vec<String> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for r in &raws {
        for c in &r.columns {
            let k = c.to_lowercase();
            if !index.contains_key(&k) {
                index.insert(k, order.len());
                order.push(c.clone());
            }
        }
    }
    // warn about sheets that don't look like the same table
    let first: HashSet<String> = raws[0].columns.iter().map(|c| c.to_lowercase()).collect();
    for r in raws.iter().skip(1) {
        let cols: HashSet<String> = r.columns.iter().map(|c| c.to_lowercase()).collect();
        let inter = first.intersection(&cols).count();
        let union = first.union(&cols).count();
        if (inter as f64) < 0.5 * union as f64 {
            warnings.push(format!(
                "Sheet '{}' has mostly different columns from sheet '{}'. If they are different kinds of data (e.g. a lookup list), untick it or choose \"One table per sheet\".",
                r.sheet, raws[0].sheet
            ));
        }
        let missing: Vec<&String> = raws[0].columns.iter().filter(|c| !cols.contains(&c.to_lowercase())).collect();
        if !missing.is_empty() && (inter as f64) >= 0.5 * union as f64 {
            notes.push(format!(
                "Sheet '{}' has no {} column(s); those cells are blank for its rows.",
                r.sheet,
                missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
            ));
        }
    }

    let mut rows = Vec::new();
    let mut src_sheet = Vec::new();
    let mut src_file = Vec::new();
    for r in raws {
        let map: Vec<usize> = r.columns.iter().map(|c| index[&c.to_lowercase()]).collect();
        let fname = r.file.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        for row in r.rows {
            let mut out = vec![Cell::Null; order.len()];
            for (j, c) in row.into_iter().enumerate() {
                out[map[j]] = c;
            }
            rows.push(out);
            src_sheet.push(r.sheet.clone());
            src_file.push(fname.clone());
        }
    }
    let mut extra = vec![("Source_Sheet".to_string(), src_sheet)];
    if multi_file {
        extra.push(("Source_File".to_string(), src_file));
    }
    vec![build_table("cleaned_data".into(), order, rows, extra, opts, notes)]
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

fn write_parquet(t: &Table, path: &Path) -> Result<()> {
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
                Arc::new(Date32Array::from(
                    v.iter().map(|o| o.map(|d| (d - epoch).num_days() as i32)).collect::<Vec<_>>(),
                )),
            ),
            ColumnData::DateTime(v) => (
                ArrowType::Timestamp(TimeUnit::Millisecond, None),
                Arc::new(TimestampMillisecondArray::from(
                    v.iter().map(|o| o.map(|d| d.and_utc().timestamp_millis())).collect::<Vec<_>>(),
                )),
            ),
            ColumnData::Text(v) => (ArrowType::Utf8, Arc::new(StringArray::from(v.clone()))),
        };
        fields.push(Field::new(&c.name, dt, true));
        arrays.push(arr);
    }
    let schema = Arc::new(Schema::new(fields));
    let batch = RecordBatch::try_new(schema.clone(), arrays)?;
    let file = File::create(path).with_context(|| {
        format!("Could not create {} (is it open in Power BI or Excel?)", path.display())
    })?;
    let props = WriterProperties::builder().set_compression(Compression::SNAPPY).build();
    let mut w = ArrowWriter::try_new(file, schema, Some(props))?;
    w.write(&batch)?;
    w.close()?;
    Ok(())
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn write_csv(t: &Table, path: &Path) -> Result<()> {
    let file = File::create(path)
        .with_context(|| format!("Could not create {} (is it open in Excel?)", path.display()))?;
    let mut w = BufWriter::new(file);
    w.write_all("\u{feff}".as_bytes())?; // BOM so Excel reads UTF-8
    let header: Vec<String> = t.columns.iter().map(|c| csv_escape(&c.name)).collect();
    writeln!(w, "{}", header.join(","))?;
    for i in 0..t.rows() {
        let line: Vec<String> = t.columns.iter().map(|c| csv_escape(&c.data.display(i))).collect();
        writeln!(w, "{}", line.join(","))?;
    }
    w.flush()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Profiling (privacy-aware)
// ---------------------------------------------------------------------------

fn mask_pattern(s: &str) -> String {
    let mut out: String = s
        .chars()
        .take(24)
        .map(|c| {
            if c.is_ascii_digit() {
                '9'
            } else if c.is_uppercase() {
                'X'
            } else if c.is_alphabetic() {
                'x'
            } else {
                c
            }
        })
        .collect();
    if s.chars().count() > 24 {
        out.push('…');
    }
    out
}

fn name_tokens(name: &str) -> Vec<String> {
    // split on _ and camelCase boundaries
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for ch in name.chars() {
        if !ch.is_alphanumeric() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if ch.is_uppercase() && prev_lower && !cur.is_empty() {
            tokens.push(std::mem::take(&mut cur));
        }
        prev_lower = ch.is_lowercase();
        cur.extend(ch.to_lowercase());
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn looks_personal_name(name: &str) -> bool {
    const ALWAYS: &[&str] = &[
        "email", "mail", "phone", "mobile", "cellphone", "telephone", "tel", "address", "street",
        "ssn", "sss", "tin", "passport", "birthday", "birthdate", "dob", "salary", "salaries",
        "wage", "wages", "iban", "password", "pwd", "ip", "nric", "philhealth", "pagibig",
        "gsis", "license", "licence", "surname", "firstname", "lastname", "fullname",
        "middlename", "employee", "customer", "client", "patient", "student", "username",
    ];
    const PERSON: &[&str] = &[
        "first", "last", "full", "middle", "employee", "emp", "customer", "client", "contact",
        "user", "staff", "person", "patient", "student", "manager", "owner", "agent", "rep",
        "requester", "assignee", "approver", "buyer", "seller", "member", "applicant",
    ];
    let t = name_tokens(name);
    if t.len() == 1 && t[0] == "name" {
        return true;
    }
    // "Employee" alone is usually a name; "Employee_Count"/"Customer_Type" aren't.
    let has_qualifier = |w: &str| {
        ["count", "type", "id", "no", "number", "segment", "group", "category", "status", "class", "level"]
            .contains(&w)
    };
    for (i, w) in t.iter().enumerate() {
        if ALWAYS.contains(&w.as_str()) {
            let is_role_word = PERSON.contains(&w.as_str());
            if !is_role_word || !t.iter().any(|x| has_qualifier(x.as_str())) {
                return true;
            }
        }
        if w == "name" && i > 0 && PERSON.contains(&t[i - 1].as_str()) {
            return true;
        }
        if (w == "account" || w == "card" || w == "acct")
            && t.get(i + 1).map(|n| ["number", "no", "num"].contains(&n.as_str())).unwrap_or(false)
        {
            return true;
        }
    }
    false
}

fn looks_personal_values(vals: &[&str]) -> bool {
    let sample: Vec<&&str> = vals.iter().take(200).collect();
    if sample.is_empty() {
        return false;
    }
    let email = sample.iter().filter(|v| v.contains('@') && v.contains('.') && !v.contains(' ')).count();
    let phone = sample
        .iter()
        .filter(|v| {
            let digits = v.chars().filter(|c| c.is_ascii_digit()).count();
            digits >= 7 && v.chars().all(|c| c.is_ascii_digit() || " +-().".contains(c))
        })
        .count();
    (email + phone) * 2 > sample.len()
}

fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn fmt_num(v: f64, decimals: bool) -> String {
    let neg = v < 0.0;
    let a = v.abs();
    let int = a.trunc() as u64;
    let mut s = thousands(int as usize);
    if decimals {
        let frac = ((a - a.trunc()) * 100.0).round() as u64;
        if frac == 100 {
            s = thousands(int as usize + 1);
            s.push_str(".00");
        } else {
            s.push_str(&format!(".{frac:02}"));
        }
    }
    if neg {
        format!("-{s}")
    } else {
        s
    }
}

fn magnitude(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    let p = v.abs().log10().floor() as i32;
    let m = 10f64.powi(p.max(0));
    let s = fmt_num(m, false);
    if v < 0.0 {
        format!("-{s}")
    } else {
        s
    }
}

fn profile(c: &Column, opts: &Options) -> ColumnProfile {
    let n = c.data.len();
    let strict = opts.strict_privacy;
    let (type_label, blanks, distinct, description) = match &c.data {
        ColumnData::Bool(v) => {
            let blanks = v.iter().filter(|x| x.is_none()).count();
            let t = v.iter().filter(|x| **x == Some(true)).count();
            let nn = n - blanks;
            let pct = if nn > 0 { 100 * t / nn } else { 0 };
            ("True/False".to_string(), blanks, v.iter().flatten().collect::<HashSet<_>>().len(),
             format!("TRUE/FALSE flag, ~{pct}% TRUE"))
        }
        ColumnData::Int(_) | ColumnData::Float(_) => {
            let (vals, is_int): (Vec<f64>, bool) = match &c.data {
                ColumnData::Int(v) => (v.iter().flatten().map(|x| *x as f64).collect(), true),
                ColumnData::Float(v) => (v.iter().flatten().copied().collect(), false),
                _ => unreachable!(),
            };
            let blanks = n - vals.len();
            let distinct = vals.iter().map(|x| x.to_bits()).collect::<HashSet<_>>().len();
            let min = vals.iter().copied().fold(f64::INFINITY, f64::min);
            let max = vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let avg = if vals.is_empty() { 0.0 } else { vals.iter().sum::<f64>() / vals.len() as f64 };
            let private = strict || looks_personal_name(&c.name);
            let desc = if vals.is_empty() {
                "no values".into()
            } else if private {
                format!(
                    "values roughly between {} and {} (exact values hidden){}",
                    magnitude(min),
                    magnitude(max) + "+",
                    if min < 0.0 { "; includes negatives" } else { "" }
                )
            } else {
                format!(
                    "range {} to {}, average {}",
                    fmt_num(min, !is_int),
                    fmt_num(max, !is_int),
                    fmt_num(avg, true)
                )
            };
            let label = if is_int { "Whole Number" } else { "Decimal" };
            (label.to_string(), blanks, distinct, desc)
        }
        ColumnData::Date(v) => {
            let vals: Vec<&NaiveDate> = v.iter().flatten().collect();
            let blanks = n - vals.len();
            let distinct = vals.iter().collect::<HashSet<_>>().len();
            let desc = match (vals.iter().min(), vals.iter().max()) {
                (Some(a), Some(b)) if strict => format!("spans {} to {}", a.format("%Y-%m"), b.format("%Y-%m")),
                (Some(a), Some(b)) => format!("range {} to {}", a.format("%Y-%m-%d"), b.format("%Y-%m-%d")),
                _ => "no values".into(),
            };
            ("Date: YYYY-MM-DD".to_string(), blanks, distinct, desc)
        }
        ColumnData::DateTime(v) => {
            let vals: Vec<&NaiveDateTime> = v.iter().flatten().collect();
            let blanks = n - vals.len();
            let distinct = vals.iter().collect::<HashSet<_>>().len();
            let desc = match (vals.iter().min(), vals.iter().max()) {
                (Some(a), Some(b)) if strict => format!("spans {} to {}", a.format("%Y-%m"), b.format("%Y-%m")),
                (Some(a), Some(b)) => format!("range {} to {}", a.format("%Y-%m-%d %H:%M"), b.format("%Y-%m-%d %H:%M")),
                _ => "no values".into(),
            };
            ("Date/Time: YYYY-MM-DD HH:MM:SS".to_string(), blanks, distinct, desc)
        }
        ColumnData::Text(v) => {
            let vals: Vec<&str> = v.iter().flatten().map(|s| s.as_str()).collect();
            let blanks = n - vals.len();
            let mut freq: HashMap<&str, usize> = HashMap::new();
            for s in vals.iter().copied() {
                *freq.entry(s).or_default() += 1;
            }
            let distinct = freq.len();
            let mut by_freq: Vec<(&str, usize)> = freq.into_iter().collect();
            by_freq.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            let personal = looks_personal_name(&c.name) || looks_personal_values(&vals);
            let categorical = distinct <= 50 && (distinct as f64) <= 0.5 * vals.len().max(1) as f64;
            let desc = if vals.is_empty() {
                "no values".into()
            } else if categorical && !personal && !strict {
                let top: Vec<String> = by_freq.iter().take(4).map(|(s, _)| format!("\"{s}\"")).collect();
                format!("category with {distinct} distinct value(s), e.g. {}", top.join(", "))
            } else {
                let mut pats: Vec<String> = Vec::new();
                for (s, _) in by_freq.iter() {
                    let p = format!("\"{}\"", mask_pattern(s));
                    if !pats.contains(&p) {
                        pats.push(p);
                    }
                    if pats.len() == 2 {
                        break;
                    }
                }
                let kind = if personal {
                    "possible personal data — values masked"
                } else if categorical {
                    "category — values masked"
                } else {
                    "free text / identifier — values masked"
                };
                format!(
                    "{kind}; {} distinct value(s); pattern e.g. {} (X=letter, 9=digit)",
                    thousands(distinct),
                    pats.join(", ")
                )
            };
            ("Text".to_string(), blanks, distinct, desc)
        }
    };
    ColumnProfile { name: c.name.clone(), type_label, blanks, distinct, description }
}

// ---------------------------------------------------------------------------
// Prompt + summary
// ---------------------------------------------------------------------------

fn schema_block(tables: &[TableSummary]) -> String {
    let mut s = String::new();
    for t in tables {
        if tables.len() > 1 {
            s.push_str(&format!("\n#### Table `{}` — file `{}` ({} rows)\n", t.name, t.file_name, thousands(t.rows)));
        }
        for p in &t.profiles {
            let blank = if t.rows > 0 && p.blanks > 0 {
                format!("; {}% blank", ((p.blanks as f64 / t.rows as f64) * 100.0).ceil() as usize)
            } else {
                String::new()
            };
            s.push_str(&format!("- `{}` ({}) — {}{}\n", p.name, p.type_label, p.description, blank));
        }
    }
    s
}

fn build_prompt(tables: &[TableSummary], _notes: &[String], ctx: &PromptContext, opts: &Options) -> String {
    let domain = if ctx.domain.trim().is_empty() {
        "Not specified — infer the most likely domain from the column names".to_string()
    } else {
        ctx.domain.trim().to_string()
    };
    let goal = if ctx.goal.trim().is_empty() {
        "Not specified — propose the most valuable KPIs and trends for this data".to_string()
    } else {
        ctx.goal.trim().to_string()
    };
    let total_rows: usize = tables.iter().map(|t| t.rows).sum();
    let files: Vec<String> = tables.iter().map(|t| format!("`{}`", t.file_name)).collect();
    let mut cleaning: Vec<String> = vec![
        "Header rows detected and column names standardized (spaces → underscores)".into(),
        "Whitespace trimmed; placeholder values like N/A, -, #N/A treated as blank".into(),
        "Numbers stored as text and text dates converted to real numeric/date types".into(),
    ];
    if opts.combine && tables.len() == 1 && tables[0].profiles.iter().any(|p| p.name == "Source_Sheet") {
        cleaning.push("All selected sheets stacked into one table; `Source_Sheet` records the original Excel tab".into());
    }
    if opts.drop_total_rows {
        cleaning.push("Total / Subtotal rows removed (so sums are not double-counted)".into());
    }
    if opts.drop_duplicates {
        cleaning.push("Exact duplicate rows removed".into());
    }

    format!(
"I have cleaned and transformed a multi-sheet Excel dataset locally using a custom data pipeline and exported it as Power BI-ready Parquet ({files}). To protect data privacy, I am sharing only the table structure, column names, data types, and anonymized sample values below — not the actual dataset.

Act as an expert Power BI Architect and Data Analyst. Based on the schema below, design a complete, executive-ready Power BI dashboard blueprint that I can build immediately in Power BI Desktop.

### Dataset Details
- **Domain / Department:** {domain}
- **File Format:** Parquet ({files})
- **Row Count:** {rows} rows{table_count}
- **Business Goal:** {goal}

### Cleaned Schema & Sample Structure
{schema}
### Cleaning Already Applied
{cleaning}

### Please Provide:
1. **Data Modeling & Date Table:**
   - Whether I should create a separate DAX `Calendar` table and how to link it to my date column(s).
   - Any recommended star-schema splits if this is a single flat table (and how to build them in Power Query).
2. **Essential DAX Measures:**
   - Copy-pasteable DAX code for 6–8 high-value KPIs (including totals, averages, MoM/YoY comparisons, and ratios relevant to my domain), using my exact table and column names.
3. **Dashboard Layout & Visual Specifications (Page by Page):**
   - **Top Row (KPI Cards):** Which measures to place at the top.
   - **Main Charts:** Exact Power BI visual types (e.g., Clustered Bar, Line Chart, Matrix), which columns go into the X-axis, Y-axis, and Legend, and any sorting rules.
   - **Slicers & Filters:** Which fields to turn into slicers for clean interactivity.
4. **Power BI Setup Tips:**
   - Formatting rules (currency, percentages, conditional formatting) and performance tips specific to this structure.
   - Point out anything in the schema that limits what can be measured (e.g. missing cost or target columns).
",
        files = files.join(", "),
        domain = domain,
        rows = thousands(total_rows),
        table_count = if tables.len() > 1 { format!(" across {} tables", tables.len()) } else { String::new() },
        goal = goal,
        schema = schema_block(tables),
        cleaning = cleaning.iter().map(|c| format!("- {c}")).collect::<Vec<_>>().join("\n"),
    )
}

fn build_summary_md(res: &RunResult) -> String {
    let mut s = String::from("# DataPrep — Cleaning Report & Schema\n\n");
    s.push_str(&format!("Generated: {}\n\n", chrono::Local::now().format("%Y-%m-%d %H:%M")));
    if !res.warnings.is_empty() {
        s.push_str("## ⚠ Warnings\n");
        for w in &res.warnings {
            s.push_str(&format!("- {w}\n"));
        }
        s.push('\n');
    }
    s.push_str("## Output tables\n");
    for t in &res.tables {
        s.push_str(&format!("\n### `{}` — {} rows, {} columns\n\n", t.file_name, thousands(t.rows), t.profiles.len()));
        s.push_str("| Column | Type | Blank | Distinct | Details |\n|---|---|---|---|---|\n");
        for p in &t.profiles {
            s.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                p.name,
                p.type_label,
                thousands(p.blanks),
                thousands(p.distinct),
                p.description.replace('|', "/")
            ));
        }
    }
    s.push_str("\n## What was cleaned\n");
    if res.notes.is_empty() {
        s.push_str("- Nothing needed fixing.\n");
    }
    for n in &res.notes {
        s.push_str(&format!("- {n}\n"));
    }
    s.push_str("\n## Load into Power BI\n1. Power BI Desktop → **Get Data → Parquet** (or More… → Parquet).\n2. Paste the full path of the `.parquet` file, e.g. `");
    s.push_str(&res.out_dir.join(&res.tables[0].file_name).display().to_string());
    s.push_str("`.\n3. Click **Load**. Column types come through automatically.\n4. To refresh after re-running DataPrep, save to the same folder and click **Refresh** in Power BI.\n");
    s
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub fn run(sheets: &[SheetRef], opts: &Options, ctx: &PromptContext, out_dir: &Path) -> Result<RunResult> {
    if sheets.is_empty() {
        return Err(anyhow!("No sheets selected."));
    }
    std::fs::create_dir_all(out_dir)
        .with_context(|| format!("Could not create output folder {}", out_dir.display()))?;

    let mut notes = Vec::new();
    let mut warnings = Vec::new();
    let mut raws = Vec::new();
    for s in sheets {
        if let Some(t) = read_sheet(s, opts, &mut notes)? {
            raws.push(t);
        }
    }
    if raws.is_empty() {
        return Err(anyhow!("None of the selected sheets contain data."));
    }
    let tables = build_tables(raws, opts, &mut notes, &mut warnings);

    let mut files = Vec::new();
    let mut summaries = Vec::new();
    for t in &tables {
        let pq = out_dir.join(format!("{}.parquet", t.name));
        write_parquet(t, &pq)?;
        files.push(pq);
        if opts.write_csv {
            let csv = out_dir.join(format!("{}.csv", t.name));
            write_csv(t, &csv)?;
            files.push(csv);
        }
        let preview_rows = t.rows().min(50);
        summaries.push(TableSummary {
            name: t.name.clone(),
            file_name: format!("{}.parquet", t.name),
            rows: t.rows(),
            profiles: t.columns.iter().map(|c| profile(c, opts)).collect(),
            preview_header: t.columns.iter().map(|c| c.name.clone()).collect(),
            preview: (0..preview_rows)
                .map(|i| t.columns.iter().map(|c| c.data.display(i)).collect())
                .collect(),
        });
    }

    let prompt = build_prompt(&summaries, &notes, ctx, opts);
    let mut res = RunResult { out_dir: out_dir.to_path_buf(), tables: summaries, notes, warnings, prompt, files };

    let prompt_path = out_dir.join("claude_prompt.md");
    std::fs::write(&prompt_path, &res.prompt)?;
    let summary_path = out_dir.join("schema_summary.md");
    std::fs::write(&summary_path, build_summary_md(&res))?;
    res.files.push(prompt_path);
    res.files.push(summary_path);
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(parse_number("1,234.50"), Some(1234.5));
        assert_eq!(parse_number("$15,400.50"), Some(15400.5));
        assert_eq!(parse_number("(200)"), Some(-200.0));
        assert_eq!(parse_number("12.5%"), Some(0.125));
        assert_eq!(parse_number("00123"), None);
        assert_eq!(parse_number("1,23"), None);
        assert_eq!(parse_number("abc"), None);
        assert_eq!(parse_number("2026-01-15"), None);
    }

    #[test]
    fn names() {
        assert_eq!(clean_name(" Amount ($) ", true), "Amount");
        assert_eq!(clean_name("Transaction Date", true), "Transaction_Date");
        assert_eq!(clean_name("Growth %", true), "Growth_Pct");
        assert!(is_total_label("Grand Total"));
        assert!(is_total_label("TOTAL:"));
        assert!(!is_total_label("Totalizer"));
    }

    #[test]
    fn pii() {
        assert!(looks_personal_name("Employee_Name"));
        assert!(looks_personal_name("Email"));
        assert!(looks_personal_name("Name"));
        assert!(!looks_personal_name("Product_Name"));
        assert!(!looks_personal_name("Customer_Type"));
        assert!(!looks_personal_name("Department"));
        assert!(looks_personal_name("Salary"));
    }

    #[test]
    fn dates() {
        let fam = pick_date_family(&["01/15/2026", "02/03/2026"], false).unwrap();
        let d = fam.iter().find_map(|f| parse_with("02/03/2026", f)).unwrap();
        assert_eq!(d.date(), NaiveDate::from_ymd_opt(2026, 2, 3).unwrap());
        let fam = pick_date_family(&["15/01/2026", "02/03/2026"], false).unwrap();
        let d = fam.iter().find_map(|f| parse_with("02/03/2026", f)).unwrap();
        assert_eq!(d.date(), NaiveDate::from_ymd_opt(2026, 3, 2).unwrap());
        let fam = pick_date_family(&["1/5/24"], false).unwrap();
        let d = fam.iter().find_map(|f| parse_with("1/5/24", f)).unwrap();
        assert_eq!(d.date(), NaiveDate::from_ymd_opt(2024, 1, 5).unwrap());
    }
}
