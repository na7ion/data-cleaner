//! DataPrep core: read Excel workbooks, understand what each sheet is,
//! clean and validate the data, write Power BI-ready Parquet/CSV, and build a
//! privacy-safe, fact-based schema summary + Claude prompt.
//!
//! Pipeline (see `run`):
//!  1. load sheets → classify each as data table / report (pivot) / notes
//!  2. data tables: find header, drop blank/total rows, stack only sheets whose
//!     columns match, convert types (numbers, dates, percents) — never silently:
//!     unconvertible values go to `rejected_values.csv`
//!  3. reports: unpivot to long format (kept separate from the facts)
//!  4. standardize category labels across tables (logged to `value_mappings.csv`)
//!  5. detect keys & roles (fact / dimension), dedupe on the business key
//!  6. repair blanks from master tables and related columns, check formulas,
//!     flag invalid values/outliers/orphans in a `DQ_Issues` column
//!  7. reconcile report sheets against the cleaned facts
//!  8. write files + report + prompt built only from measured results

mod aliases;
mod convert;
mod parse;
mod pivot;
mod quality;
mod report;
mod write;
pub mod rules;
pub use rules::DateOrder;

use anyhow::{anyhow, Context, Result};
use calamine::{open_workbook_auto, Data, Reader, Sheets};
use chrono::{NaiveDate, NaiveDateTime, Timelike};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::BufReader;
use std::path::{Path, PathBuf};

pub const SUPPORTED_EXTENSIONS: &[&str] = &["xlsx", "xlsm", "xlsb", "xls", "ods"];

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetKind {
    Table,
    Report,
    Notes,
    Empty,
}

impl SheetKind {
    pub fn label(&self) -> &'static str {
        match self {
            SheetKind::Table => "data table",
            SheetKind::Report => "report / pivot",
            SheetKind::Notes => "notes / README",
            SheetKind::Empty => "empty",
        }
    }
    /// Whether the sheet should be ticked by default in the UI.
    pub fn include_by_default(&self) -> bool {
        matches!(self, SheetKind::Table | SheetKind::Report)
    }
}

#[derive(Clone, Debug)]
pub struct SheetMeta {
    pub name: String,
    pub rows: usize,
    pub cols: usize,
    pub kind: SheetKind,
    /// why the sheet could not be read (too large, damaged); it is then listed as empty
    pub problem: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SheetRef {
    pub file: PathBuf,
    pub sheet: String,
}

#[derive(Clone, Debug)]
pub struct Options {
    /// Stack sheets that share the same columns (e.g. Jan, Feb, Mar) into one
    /// table. Sheets with different columns always stay separate.
    pub stack_similar: bool,
    /// Skip title/banner rows and find the real header row automatically.
    pub auto_header: bool,
    /// "Amount ($)" -> "Amount", "Transaction Date" -> "Transaction_Date".
    pub clean_column_names: bool,
    /// Treat "N/A", "-", "null", "#N/A" ... as blank.
    pub blank_placeholders: bool,
    /// Drop rows labelled "Total", "Grand Total", "Europe Total", "Subtotal".
    pub drop_total_rows: bool,
    /// Remove rows that repeat the table's business key (e.g. OrderID) exactly.
    pub dedupe_on_key: bool,
    /// Also remove near-duplicates (same ID, 1–2 values different). Off: they are flagged for review.
    pub remove_near_duplicates: bool,
    /// Master tables (Products, Customers) keep one row per ID; extra versions are quarantined.
    pub enforce_unique_master_keys: bool,
    /// Remove rows that are exact copies of an earlier row (tables without a key).
    pub drop_duplicates: bool,
    /// Unify label variants: case, spacing, abbreviations, plurals, "Last, First".
    pub standardize_categories: bool,
    /// Also apply merges that add or drop a meaningful word ("Proposal Sent" → "Proposal",
    /// "Supplies" → "Office Supplies"). Off: they are only suggested in value_mappings.csv.
    pub apply_suggested_merges: bool,
    /// Fill blanks / fix invalid labels from master tables and related columns.
    pub repair_from_reference: bool,
    /// Check formulas, flag negatives/outliers/orphans in a DQ_Issues column.
    pub validate: bool,
    /// If >=95% of a column converts, convert it and list the rest as rejected.
    pub coerce_mostly_numeric: bool,
    /// How to read dates like 03/04/2026 that nothing in the column proves:
    /// Auto leaves them blank and flagged; DayFirst / MonthFirst reads them that way.
    /// A [dates] order in dataprep_rules.ini overrides this.
    pub date_order: rules::DateOrder,
    /// Also write a CSV copy (opens in Excel).
    pub write_csv: bool,
    /// Also write one .xlsx workbook with every table plus Summary / Exceptions / Changes sheets.
    pub write_excel: bool,
    /// Also put every output file into one <file>_PowerBI.zip in the output folder.
    pub write_zip: bool,
    /// Hide all real values in the Claude prompt (patterns / ranges only), even categories.
    pub strict_privacy: bool,
    /// Also show example values of text columns that aren't clearly safe categories
    /// (off: only columns named like Region, Status, Category… show their values).
    pub show_values: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            stack_similar: true,
            auto_header: true,
            clean_column_names: true,
            blank_placeholders: true,
            drop_total_rows: true,
            dedupe_on_key: true,
            remove_near_duplicates: false,
            enforce_unique_master_keys: true,
            drop_duplicates: false,
            standardize_categories: true,
            apply_suggested_merges: false,
            repair_from_reference: true,
            validate: true,
            coerce_mostly_numeric: true,
            date_order: rules::DateOrder::Auto,
            write_csv: true,
            write_excel: true,
            write_zip: true,
            strict_privacy: false,
            show_values: false,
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
    pub role: String,
    pub sheets: Vec<String>,
    pub rows: usize,
    pub key: Option<String>,
    pub profiles: Vec<ColumnProfile>,
    pub preview_header: Vec<String>,
    pub preview: Vec<Vec<String>>,
}

#[derive(Clone, Debug)]
pub struct QualityCheck {
    pub ok: bool,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Mapping {
    pub table: String,
    pub column: String,
    pub from: String,
    pub to: String,
    pub rows: usize,
    pub rule: String,
}

/// The final verdict on a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// nothing left to review
    Ready,
    /// safe to load; listed rows or columns should be reviewed
    ReadyWithWarnings,
    /// totals would be wrong; the blockers must be fixed first
    NotReady,
}

#[derive(Clone, Debug)]
pub struct RunResult {
    pub out_dir: PathBuf,
    pub tables: Vec<TableSummary>,
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
    pub checks: Vec<QualityCheck>,
    pub mappings: Vec<Mapping>,
    pub relationships: Vec<String>,
    pub rejected: usize,
    /// rows with a warning or error (DQ_Status Warning/Error)
    pub flagged_rows: usize,
    /// rows DataPrep filled or corrected (DQ_Repairs)
    pub repaired_rows: usize,
    /// rows with at least one changed value
    pub modified_rows: usize,
    /// rows taken out (blank, total, duplicate…) — all in removed_rows.csv
    pub removed_rows: usize,
    /// rows moved to *_quarantine tables (kept with reasons)
    pub quarantined_rows: usize,
    /// the clean tables can be loaded: verdict is Ready or ReadyWithWarnings
    pub production_ready: bool,
    /// READY / READY WITH WARNINGS / NOT READY (see quality::production_check)
    pub verdict: Verdict,
    pub prompt: String,
    pub files: Vec<PathBuf>,
}

// ---------------------------------------------------------------------------
// Internal types
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Cell {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    DateTime(NaiveDateTime),
}

impl Cell {
    pub(crate) fn is_null(&self) -> bool {
        matches!(self, Cell::Null)
    }
    pub(crate) fn label(&self) -> String {
        match self {
            Cell::Null => String::new(),
            Cell::Text(s) => s.clone(),
            Cell::Int(i) => i.to_string(),
            Cell::Float(f) => fmt_float(*f),
            Cell::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
            Cell::DateTime(d) => {
                if d.time().num_seconds_from_midnight() == 0 {
                    d.format("%Y-%m-%d").to_string()
                } else {
                    d.format("%Y-%m-%d %H:%M:%S").to_string()
                }
            }
        }
    }
}

pub(crate) struct Rejected {
    pub table: String,
    pub origin: String,
    pub column: String,
    pub raw: String,
    pub reason: String,
}

/// Shared state for one run: options plus everything we measure along the way.
pub(crate) struct Ctx {
    pub opts: Options,
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
    /// Facts for "Cleaning Already Applied" (description -> count).
    pub applied: BTreeMap<String, usize>,
    pub mappings: Vec<Mapping>,
    pub rejected: Vec<Rejected>,
    pub checks: Vec<QualityCheck>,
    pub reconciliation: Vec<(bool, String)>,
    pub relationships: Vec<String>,
    /// (column or *, value key, replacement) from custom_mappings.csv and [labels]
    pub custom: Vec<(String, String, String)>,
    /// configurable rules (dataprep_rules.ini or defaults)
    pub rules: rules::Rules,
    /// rows taken out (table or sheet, source row, reason, the row's values) → removed_rows.csv
    pub removed: Vec<(String, String, String, String)>,
    /// cell-level value changes → changes.csv (rollback)
    pub changes: Vec<Change>,
    /// (sheet, original header, output column name) → column_names.csv
    pub colnames: Vec<(String, String, String)>,
    /// (sheet, data rows below the header) for the before/after summary
    pub rows_in: Vec<(String, usize)>,
    /// tables where most rows would have been quarantined, so nothing was moved
    pub quarantine_stopped: Vec<String>,
    /// amounts that could not be converted to the base currency: (table, column, rows)
    pub unconverted: Vec<(String, String, usize)>,
}

#[derive(Clone, Debug)]
pub(crate) struct Change {
    pub table: String,
    pub origin: String,
    pub column: String,
    pub old: String,
    pub new: String,
    pub reason: String,
}

impl Ctx {
    fn new(opts: Options) -> Self {
        Self {
            opts,
            notes: vec![],
            warnings: vec![],
            applied: BTreeMap::new(),
            mappings: vec![],
            rejected: vec![],
            checks: vec![],
            reconciliation: vec![],
            relationships: vec![],
            custom: vec![],
            rules: rules::Rules::default(),
            removed: vec![],
            changes: vec![],
            colnames: vec![],
            rows_in: vec![],
            quarantine_stopped: vec![],
            unconverted: vec![],
        }
    }
    pub(crate) fn applied(&mut self, what: &str, n: usize) {
        if n > 0 {
            *self.applied.entry(what.to_string()).or_default() += n;
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum ColumnData {
    Bool(Vec<Option<bool>>),
    Int(Vec<Option<i64>>),
    Float(Vec<Option<f64>>),
    Date(Vec<Option<NaiveDate>>),
    DateTime(Vec<Option<NaiveDateTime>>),
    Text(Vec<Option<String>>),
}

fn retain_vec<T>(v: &mut Vec<T>, keep: &[bool]) {
    let mut k = keep.iter();
    v.retain(|_| *k.next().unwrap());
}

impl ColumnData {
    pub(crate) fn len(&self) -> usize {
        match self {
            ColumnData::Bool(v) => v.len(),
            ColumnData::Int(v) => v.len(),
            ColumnData::Float(v) => v.len(),
            ColumnData::Date(v) => v.len(),
            ColumnData::DateTime(v) => v.len(),
            ColumnData::Text(v) => v.len(),
        }
    }

    pub(crate) fn is_null(&self, i: usize) -> bool {
        match self {
            ColumnData::Bool(v) => v[i].is_none(),
            ColumnData::Int(v) => v[i].is_none(),
            ColumnData::Float(v) => v[i].is_none(),
            ColumnData::Date(v) => v[i].is_none(),
            ColumnData::DateTime(v) => v[i].is_none(),
            ColumnData::Text(v) => v[i].is_none(),
        }
    }

    pub(crate) fn nonnull(&self) -> usize {
        (0..self.len()).filter(|&i| !self.is_null(i)).count()
    }

    pub(crate) fn display(&self, i: usize) -> String {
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

    pub(crate) fn is_numeric(&self) -> bool {
        matches!(self, ColumnData::Int(_) | ColumnData::Float(_))
    }
    pub(crate) fn is_text(&self) -> bool {
        matches!(self, ColumnData::Text(_))
    }
    pub(crate) fn is_date(&self) -> bool {
        matches!(self, ColumnData::Date(_) | ColumnData::DateTime(_))
    }

    pub(crate) fn f64_at(&self, i: usize) -> Option<f64> {
        match self {
            ColumnData::Int(v) => v[i].map(|x| x as f64),
            ColumnData::Float(v) => v[i],
            _ => None,
        }
    }

    pub(crate) fn text_at(&self, i: usize) -> Option<&str> {
        match self {
            ColumnData::Text(v) => v[i].as_deref(),
            _ => None,
        }
    }

    pub(crate) fn date_at(&self, i: usize) -> Option<NaiveDate> {
        match self {
            ColumnData::Date(v) => v[i],
            ColumnData::DateTime(v) => v[i].map(|d| d.date()),
            _ => None,
        }
    }

    /// Set a numeric value; an Int column becomes Float if needed.
    pub(crate) fn set_f64(&mut self, i: usize, v: f64) {
        match self {
            ColumnData::Float(x) => x[i] = Some(v),
            ColumnData::Int(x) => {
                if v.fract() == 0.0 && v.abs() < 9.0e15 {
                    x[i] = Some(v as i64);
                } else {
                    let f: Vec<Option<f64>> = x.iter().map(|o| o.map(|n| n as f64)).collect();
                    *self = ColumnData::Float(f);
                    self.set_f64(i, v);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn set_text(&mut self, i: usize, v: Option<String>) {
        if let ColumnData::Text(x) = self {
            x[i] = v;
        }
    }

    pub(crate) fn retain(&mut self, keep: &[bool]) {
        match self {
            ColumnData::Bool(v) => retain_vec(v, keep),
            ColumnData::Int(v) => retain_vec(v, keep),
            ColumnData::Float(v) => retain_vec(v, keep),
            ColumnData::Date(v) => retain_vec(v, keep),
            ColumnData::DateTime(v) => retain_vec(v, keep),
            ColumnData::Text(v) => retain_vec(v, keep),
        }
    }

    pub(crate) fn type_label(&self) -> &'static str {
        match self {
            ColumnData::Bool(_) => "True/False",
            ColumnData::Int(_) => "Whole Number",
            ColumnData::Float(_) => "Decimal",
            ColumnData::Date(_) => "Date: YYYY-MM-DD",
            ColumnData::DateTime(_) => "Date/Time: YYYY-MM-DD HH:MM:SS",
            ColumnData::Text(_) => "Text",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Column {
    pub name: String,
    pub data: ColumnData,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Fact,
    Dimension,
    Report,
    Table,
    /// rows moved out of a table for a reason (kept, never deleted)
    Quarantine,
}

impl Role {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Role::Fact => "fact table",
            Role::Dimension => "dimension table",
            Role::Report => "report sheet, unpivoted",
            Role::Table => "table",
            Role::Quarantine => "quarantined rows (excluded from the model)",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Table {
    pub name: String,
    pub sheets: Vec<String>,
    pub role: Role,
    pub columns: Vec<Column>,
    /// "Sheet!R12" for every row, for traceability.
    pub origin: Vec<String>,
    /// Data-quality issues per row (become the DQ_Issues column).
    pub issues: Vec<Vec<String>>,
    pub key: Option<usize>,
    /// second key column when one column alone isn't unique (OrderID + LineNo)
    pub key2: Option<usize>,
    /// per output column: (filled cells, distinct values) before cleaning
    pub before: HashMap<String, (usize, usize)>,
    /// a unique name column other tables refer to (Stores.Store), when they don't use the ID
    pub alt_key: Option<usize>,
    pub pivot: Option<pivot::PivotMeta>,
}

impl Table {
    pub(crate) fn rows(&self) -> usize {
        self.origin.len()
    }
    pub(crate) fn find(&self, ncol_name: &str) -> Option<usize> {
        self.columns.iter().position(|c| ncol(&c.name) == ncol_name)
    }
    pub(crate) fn retain_rows(&mut self, keep: &[bool]) {
        for c in &mut self.columns {
            c.data.retain(keep);
        }
        retain_vec(&mut self.origin, keep);
        retain_vec(&mut self.issues, keep);
    }
}

/// How serious a DQ finding is. Repairs are housekeeping; warnings and errors are problems.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Severity {
    Repair,
    Warning,
    Error,
}

impl Severity {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Severity::Repair => "Repaired",
            Severity::Warning => "Warning",
            Severity::Error => "Error",
        }
    }
}

/// Findings start with their type: "Filled Category: …", "Orphan CustomerID: …".
/// Does this finding make the row's amounts unsafe to add up? (→ Valid_For_Aggregation
/// = FALSE.) Yes when the amount itself is wrong or the row is a duplicate. No when
/// only a descriptive field is (an orphan CustomerID, an unreadable date): the amount
/// is still real and leaving it out would understate the totals — those rows keep
/// DQ_Status Error / Warning instead.
pub(crate) fn excluded_from_totals(s: &str) -> bool {
    let (head, _) = s.split_once(':').unwrap_or((s, ""));
    let mut w = head.splitn(2, ' ');
    let kind = w.next().unwrap_or("");
    let column = w.next().unwrap_or("");
    match kind {
        "Outlier" | "Near-duplicate" | "Duplicate" | "Placeholder" | "Rule" | "Quarantined" | "Mismatch" | "Unverified" => true,
        "Missing" if column.starts_with("rate ") => true,
        "Invalid" | "Missing" | "Ambiguous" => crate::quality::measure_like(column),
        _ => false,
    }
}

/// Row-level Valid_For_Aggregation: no finding excludes it. A Missing / Invalid /
/// Ambiguous measure only excludes the row while that value is still blank — once
/// it was filled or recomputed (DQ_Repairs), the amount is usable again.
pub(crate) fn row_valid_for_totals(t: &Table, i: usize) -> bool {
    !t.issues[i].iter().any(|s| {
        if !excluded_from_totals(s) {
            return false;
        }
        let head = s.split(':').next().unwrap_or("");
        match head.split_once(' ') {
            Some(("Invalid" | "Missing" | "Ambiguous", col)) if !col.starts_with("rate ") => t.columns.iter().find(|c| c.name == col).map(|c| c.data.is_null(i)).unwrap_or(true),
            _ => true,
        }
    })
}

pub(crate) fn severity(s: &str) -> Severity {
    match s.split([' ', ':']).next().unwrap_or("") {
        "Filled" | "Rescaled" | "Corrected" | "Blanked" | "Deduplicated" => Severity::Repair,
        "Invalid" | "Orphan" | "Rule" | "Placeholder" | "Quarantined" => Severity::Error,
        _ => Severity::Warning,
    }
}

/// Normalized column name for matching across tables: "Sales Rep" == "SalesRep".
pub(crate) fn ncol(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

pub(crate) fn fmt_float(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        let s = format!("{:.6}", f);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

// ---------------------------------------------------------------------------
// Reading sheets
// ---------------------------------------------------------------------------

pub(crate) struct Sheet {
    pub file: PathBuf,
    pub name: String,
    pub grid: Vec<Vec<Cell>>,
    /// merged regions (r1, c1, r2, c2) relative to grid
    pub merges: Vec<(usize, usize, usize, usize)>,
    /// 0-based Excel row of grid[0]
    pub row0: usize,
    pub width: usize,
    /// cells turned blank because they held a placeholder ("N/A", "TBD"): (row, col) → original text
    pub blanked: HashMap<(usize, usize), String>,
}

impl Sheet {
    pub(crate) fn excel_row(&self, i: usize) -> usize {
        self.row0 + i + 1
    }
}

type Workbook = Sheets<BufReader<std::fs::File>>;

pub fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUPPORTED_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Most cells a sheet may span (rows × columns from A1 to its last cell). A real
/// table of 1,000,000 rows × 50 columns fits; a stray cell at XFD1048576 (17
/// billion cells) does not — reading that would need hundreds of GB and crash the
/// app before any error could be shown.
const MAX_SHEET_CELLS: u64 = 50_000_000;

/// For .xlsx/.xlsm: find the sheet's last row and column by scanning its XML for
/// cell references, before anything is loaded, and refuse sheets that are too large.
fn guard_sheet_size(file: &Path, sheet: &str) -> Result<()> {
    let ext = file.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !matches!(ext.as_str(), "xlsx" | "xlsm") {
        return Ok(());
    }
    let Ok(f) = std::fs::File::open(file) else { return Ok(()) };
    let Ok(mut z) = zip::ZipArchive::new(std::io::BufReader::new(f)) else { return Ok(()) };
    let read_small = |z: &mut zip::ZipArchive<std::io::BufReader<std::fs::File>>, n: &str| -> Option<String> {
        use std::io::Read;
        let mut s = String::new();
        z.by_name(n).ok()?.take(64 << 20).read_to_string(&mut s).ok()?;
        Some(s)
    };
    let (Some(wbx), Some(rels)) = (read_small(&mut z, "xl/workbook.xml"), read_small(&mut z, "xl/_rels/workbook.xml.rels")) else { return Ok(()) };
    let attr = |tag: &str, a: &str| -> Option<String> {
        // `tag` starts right after "<sheet " — the first attribute has no space before it
        let tag = format!(" {tag}");
        let i = tag.find(&format!(" {a}=\""))? + a.len() + 3;
        Some(tag[i..].split('"').next()?.to_string())
    };
    let unescape = |s: &str| s.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'");
    let Some(rid) = wbx.split("<sheet ").skip(1).find(|t| attr(t, "name").map(|n| unescape(&n) == sheet).unwrap_or(false)).and_then(|t| attr(t, "r:id")) else { return Ok(()) };
    let Some(target) = rels.split("<Relationship ").skip(1).find(|t| attr(t, "Id").as_deref() == Some(rid.as_str())).and_then(|t| attr(t, "Target")) else { return Ok(()) };
    let path = if let Some(p) = target.strip_prefix('/') { p.to_string() } else { format!("xl/{target}") };
    let Ok(entry) = z.by_name(&path) else { return Ok(()) };
    // stream the sheet XML: every r="B12" (cell) or r="12" (row) reference
    use std::io::Read;
    let mut rd = std::io::BufReader::new(entry);
    let (mut max_row, mut max_col) = (0u64, 0u64);
    let mut buf = vec![0u8; 1 << 20];
    let mut carry: Vec<u8> = Vec::new();
    loop {
        let k = rd.read(&mut buf)?;
        if k == 0 {
            break;
        }
        let mut chunk = std::mem::take(&mut carry);
        chunk.extend_from_slice(&buf[..k]);
        let mut i = 0;
        while let Some(p) = chunk[i..].windows(4).position(|w| w == b" r=\"") {
            let s = i + p + 4;
            let end = match chunk[s..].iter().position(|&b| b == b'"') {
                Some(e) => s + e,
                None => break, // reference split across chunks: finish it in the next one
            };
            let r = &chunk[s..end];
            let letters = r.iter().take_while(|b| b.is_ascii_uppercase()).count();
            if letters <= 3 && r[letters..].iter().all(|b| b.is_ascii_digit()) && letters < r.len() {
                let col = r[..letters].iter().fold(0u64, |a, &b| a * 26 + (b - b'A' + 1) as u64);
                let row: u64 = std::str::from_utf8(&r[letters..]).ok().and_then(|x| x.parse().ok()).unwrap_or(0);
                max_row = max_row.max(row);
                max_col = max_col.max(col);
            }
            i = end;
        }
        let keep_from = chunk.len().saturating_sub(64).max(i);
        carry = chunk[keep_from..].to_vec();
    }
    let cells = max_row * max_col.max(1);
    if cells > MAX_SHEET_CELLS {
        let mut col = String::new();
        let mut c = max_col;
        while c > 0 {
            col.insert(0, (b'A' + ((c - 1) % 26) as u8) as char);
            c = (c - 1) / 26;
        }
        return Err(anyhow!(
            "Sheet '{sheet}' reaches cell {col}{max_row} ({cells} cells), which is too large to load safely. There is probably a stray value or formatting far below or to the right of the data: in Excel, delete the empty rows and columns after your table (or copy the table to a new sheet), save, and try again."
        ));
    }
    Ok(())
}

fn open(path: &Path) -> Result<Workbook> {
    open_workbook_auto(path).with_context(|| format!("Could not open {}", path.display()))
}

/// Placeholders treated as blank at read time. "NA" is handled later because
/// in a Region column it means North America.
const PLACEHOLDERS: &[&str] = &[
    "n/a", "#n/a", "null", "nil", "none", "-", "--", "---", "?", "nan", "#value!", "#ref!",
    "#div/0!", "#name?", "#num!", "#null!", "(blank)", "blank", "tbd", "tbc", "tba", "n.a.", "not available", "to be confirmed", "unknown", "unk", "not known", "n/k",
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
        Data::DateTimeIso(s) => match parse::parse_iso(s) {
            Some(x) => Cell::DateTime(x),
            None => clean_text(s, opts),
        },
        Data::DurationIso(s) => clean_text(s, opts),
        Data::Error(_) => Cell::Null,
    }
}

fn load_sheet(wb: &mut Workbook, file: &Path, name: &str, opts: &Options) -> Result<Sheet> {
    let merges = match wb {
        Sheets::Xlsx(x) => x.merge_cells_by_sheet_name(name).unwrap_or_default(),
        _ => Vec::new(),
    };
    guard_sheet_size(file, name)?;
    let range = wb
        .worksheet_range(name)
        .map_err(|e| anyhow!("Could not read sheet '{name}': {e}"))?;
    let (r0, c0) = range.start().map(|(r, c)| (r as usize, c as usize)).unwrap_or((0, 0));
    let width = range.width();
    let mut blanked = HashMap::new();
    let grid: Vec<Vec<Cell>> = range
        .rows()
        .enumerate()
        .map(|(r, row)| {
            let mut v: Vec<Cell> = row
                .iter()
                .enumerate()
                .map(|(c, d)| {
                    let cell = data_to_cell(d, opts);
                    if let (Cell::Null, Data::String(s)) = (&cell, d) {
                        if !s.trim().is_empty() {
                            blanked.insert((r, c), s.trim().to_string());
                        }
                    }
                    cell
                })
                .collect();
            v.resize(width, Cell::Null);
            v
        })
        .collect();
    let merges = merges
        .iter()
        .filter_map(|d| {
            let (sr, sc, er, ec) = (d.start.0 as usize, d.start.1 as usize, d.end.0 as usize, d.end.1 as usize);
            if sr < r0 || sc < c0 {
                return None;
            }
            Some((sr - r0, sc - c0, er - r0, ec - c0))
        })
        .collect();
    Ok(Sheet { file: file.to_path_buf(), name: name.to_string(), grid, merges, row0: r0, width, blanked })
}

// ---------------------------------------------------------------------------
// Header detection & sheet classification
// ---------------------------------------------------------------------------

pub(crate) struct Header {
    pub idx: usize,
    /// Label parts per column, top to bottom (multi-row headers).
    pub parts: Vec<Vec<String>>,
    pub labels: Vec<String>,
    pub upper_rows: usize,
}

pub(crate) fn find_header(s: &Sheet, opts: &Options) -> Option<Header> {
    let scan = s.grid.len().min(30);
    let counts: Vec<usize> = s.grid[..scan].iter().map(|r| r.iter().filter(|c| !c.is_null()).count()).collect();
    let max = counts.iter().copied().max().unwrap_or(0);
    if max == 0 {
        return None;
    }
    let first = counts.iter().position(|&c| c > 0)?;
    let idx = if opts.auto_header {
        (0..scan)
            .find(|&i| {
                let nn = counts[i];
                let text = s.grid[i].iter().filter(|c| matches!(c, Cell::Text(_))).count();
                nn > 0 && nn as f64 >= 0.6 * max as f64 && text as f64 >= 0.6 * nn as f64
            })
            .unwrap_or(first)
    } else {
        first
    };

    // Rows directly above the header that label groups of columns
    // ("Revenue (USD)" over 8 quarter columns, "2023" over 12 months).
    let mut upper = Vec::new();
    let mut r = idx;
    while r > 0 {
        let row = &s.grid[r - 1];
        let nn: Vec<usize> = (0..s.width).filter(|&j| !row[j].is_null()).collect();
        let partial_merge = nn.len() == 1
            && nn[0] >= 1
            && s.merges.iter().any(|m| m.0 == r - 1 && m.1 == nn[0] && (m.3 + 1 - m.1) < s.width);
        if !(nn.len() >= 2 || partial_merge) {
            break;
        }
        upper.push(r - 1);
        r -= 1;
    }
    upper.reverse();
    let use_merges = s.merges.iter().any(|m| upper.contains(&m.0));
    let mut parts: Vec<Vec<String>> = vec![Vec::new(); s.width];
    for &ur in &upper {
        let row = &s.grid[ur];
        let mut cur: Option<(String, usize)> = None;
        for j in 0..s.width {
            if !row[j].is_null() {
                let label = row[j].label();
                let end = if use_merges {
                    s.merges.iter().find(|m| m.0 <= ur && ur <= m.2 && m.1 == j).map(|m| m.3).unwrap_or(j)
                } else {
                    usize::MAX
                };
                parts[j].push(label.clone());
                cur = Some((label, end));
            } else if let Some((l, end)) = &cur {
                if j <= *end {
                    parts[j].push(l.clone());
                }
            }
        }
    }
    for j in 0..s.width {
        let h = s.grid[idx][j].label();
        if !h.is_empty() {
            parts[j].push(h);
        }
    }
    let labels = parts.iter().map(|p| p.join(" ")).collect();
    Some(Header { idx, parts, labels, upper_rows: upper.len() })
}

fn is_notes_sheet(s: &Sheet) -> bool {
    const NAMES: &[&str] = &[
        "readme", "read me", "notes", "note", "about", "instructions", "info", "information",
        "documentation", "docs", "cover", "contents", "table of contents", "toc", "changelog",
        "change log", "legend", "glossary", "help", "metadata", "definitions", "data dictionary",
    ];
    let key = aliases::norm_key(&s.name);
    if NAMES.contains(&key.as_str()) || key.starts_with("readme") {
        return true;
    }
    let mut nonnull = 0usize;
    let mut text_lens = Vec::new();
    for row in &s.grid {
        for c in row {
            match c {
                Cell::Null => {}
                Cell::Text(t) => {
                    nonnull += 1;
                    text_lens.push(t.chars().count());
                }
                _ => nonnull += 1,
            }
        }
    }
    if s.width <= 3 && nonnull > 0 && text_lens.len() * 10 >= nonnull * 8 {
        let avg = text_lens.iter().sum::<usize>() as f64 / text_lens.len().max(1) as f64;
        return avg >= 25.0;
    }
    false
}

/// A rectangular part of a sheet as its own sheet.
fn sub_sheet(s: &Sheet, rows: std::ops::Range<usize>, cols: std::ops::Range<usize>, part: usize) -> Sheet {
    let grid: Vec<Vec<Cell>> = s.grid[rows.clone()].iter().map(|r| r[cols.clone()].to_vec()).collect();
    let merges = s
        .merges
        .iter()
        .filter(|m| m.0 >= rows.start && m.2 < rows.end && m.1 >= cols.start && m.3 < cols.end)
        .map(|m| (m.0 - rows.start, m.1 - cols.start, m.2 - rows.start, m.3 - cols.start))
        .collect();
    Sheet {
        file: s.file.clone(),
        name: if part == 0 { s.name.clone() } else { format!("{}_part{}", s.name, part + 1) },
        grid,
        merges,
        row0: s.row0 + rows.start,
        width: cols.len(),
        blanked: s
            .blanked
            .iter()
            .filter(|((r, c), _)| rows.contains(r) && cols.contains(c))
            .map(|((r, c), v)| ((r - rows.start, c - cols.start), v.clone()))
            .collect(),
    }
}

fn is_number_like(c: &Cell) -> bool {
    match c {
        Cell::Int(_) | Cell::Float(_) | Cell::DateTime(_) => true,
        Cell::Text(t) => parse::parse_number(t, false).is_some(),
        _ => false,
    }
}

/// Split a sheet that holds more than one table: blocks side by side with an
/// empty column between them, or stacked with blank rows and a new header.
pub(crate) fn split_sheet(s: Sheet, opts: &Options, notes: &mut Vec<String>) -> Vec<Sheet> {
    if is_notes_sheet(&s) || s.grid.is_empty() {
        return vec![s];
    }
    // side by side
    let filled: Vec<bool> = (0..s.width).map(|j| s.grid.iter().any(|r| !r[j].is_null())).collect();
    let mut ranges = Vec::new();
    let mut start = None;
    for j in 0..=s.width {
        match (j < s.width && filled[j], start) {
            (true, None) => start = Some(j),
            (false, Some(a)) => {
                ranges.push(a..j);
                start = None;
            }
            _ => {}
        }
    }
    let parts: Vec<Sheet> = if ranges.len() >= 2 && ranges.iter().all(|r| r.len() >= 2) {
        notes.push(format!("Sheet '{}' holds {} tables side by side — split into separate tables.", s.name, ranges.len()));
        ranges.into_iter().enumerate().map(|(k, r)| sub_sheet(&s, 0..s.grid.len(), r, k)).collect()
    } else {
        vec![s]
    };
    // stacked
    let mut out = Vec::new();
    for p in parts {
        out.extend(split_stacked(p, opts, notes, 0));
    }
    out
}

fn split_stacked(s: Sheet, opts: &Options, notes: &mut Vec<String>, depth: usize) -> Vec<Sheet> {
    let Some(h) = find_header(&s, opts) else { return vec![s] };
    let header_nn = h.labels.iter().filter(|l| !l.is_empty()).count();
    let n = s.grid.len();
    let mut i = h.idx + 1;
    let mut after_blank = false;
    while i < n && depth < 10 {
        let nn = s.grid[i].iter().filter(|c| !c.is_null()).count();
        if nn == 0 {
            after_blank = true;
            i += 1;
            continue;
        }
        if after_blank {
            // look at the next few rows for a header followed by data of another type
            for r in i..(i + 3).min(n.saturating_sub(1)) {
                let row = &s.grid[r];
                let texts: Vec<usize> = (0..s.width).filter(|&j| matches!(row[j], Cell::Text(_))).collect();
                let nn_r = row.iter().filter(|c| !c.is_null()).count();
                if texts.len() < 2 || texts.len() != nn_r || (nn_r as f64) < 0.5 * header_nn as f64 {
                    continue;
                }
                let labels: Vec<String> = row.iter().map(|c| c.label()).collect();
                let same = labels.iter().zip(&h.labels).filter(|(a, b)| !a.is_empty() && a.eq_ignore_ascii_case(b)).count();
                if same * 2 >= texts.len() {
                    continue; // a repeated header, not a new table
                }
                let next = &s.grid[r + 1];
                if texts.iter().any(|&j| is_number_like(&next[j])) {
                    notes.push(format!("Sheet '{}' holds another table below row {} — split into a separate table.", s.name, s.excel_row(i - 1)));
                    let first = sub_sheet(&s, 0..i, 0..s.width, 0);
                    let mut second = sub_sheet(&s, i..n, 0..s.width, 0);
                    second.name = format!("{}_part{}", s.name.split("_part").next().unwrap_or(&s.name), depth + 2);
                    let mut v = vec![first];
                    v.extend(split_stacked(second, opts, notes, depth + 1));
                    return v;
                }
            }
        }
        after_blank = false;
        i += 1;
    }
    vec![s]
}

pub(crate) enum Kind {
    Empty,
    Notes,
    Table(Header),
    Report(Header, pivot::PivotSheet),
}

pub(crate) fn classify(s: &Sheet, opts: &Options) -> Kind {
    if s.grid.iter().all(|r| r.iter().all(|c| c.is_null())) {
        return Kind::Empty;
    }
    if is_notes_sheet(s) {
        return Kind::Notes;
    }
    let Some(h) = find_header(s, opts) else { return Kind::Empty };
    if let Some(p) = pivot::detect(s, &h) {
        return Kind::Report(h, p);
    }
    Kind::Table(h)
}

/// List the sheets in a workbook with their size and what kind of sheet they look like.
pub fn list_sheets(path: &Path) -> Result<Vec<SheetMeta>> {
    let opts = Options::default();
    let mut wb = open(path)?;
    let names = wb.sheet_names().to_vec();
    let mut out = Vec::new();
    for name in names {
        match load_sheet(&mut wb, path, &name, &opts) {
            Ok(s) => {
                let kind = match classify(&s, &opts) {
                    Kind::Empty => SheetKind::Empty,
                    Kind::Notes => SheetKind::Notes,
                    Kind::Table(_) => SheetKind::Table,
                    Kind::Report(..) => SheetKind::Report,
                };
                out.push(SheetMeta { name, rows: s.grid.len(), cols: s.width, kind, problem: None });
            }
            Err(e) => out.push(SheetMeta { name, rows: 0, cols: 0, kind: SheetKind::Empty, problem: Some(format!("{e:#}")) }),
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Data tables: header + rows
// ---------------------------------------------------------------------------

pub(crate) fn clean_name(raw: &str, clean: bool) -> String {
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

pub(crate) fn unique_name(base: &str, taken: &mut HashSet<String>) -> String {
    let mut name = base.to_string();
    let mut n = 2;
    while taken.contains(&name.to_lowercase()) {
        name = format!("{base}_{n}");
        n += 1;
    }
    taken.insert(name.to_lowercase());
    name
}

/// "Total", "Grand Total", "Subtotal", "Europe Total", "Total Asia".
pub(crate) fn is_total_label(s: &str) -> bool {
    let k = aliases::norm_key(s);
    let w: Vec<&str> = k.split(' ').filter(|x| !x.is_empty()).collect();
    match (w.first(), w.last()) {
        (Some(&f), Some(&l)) => {
            matches!(f, "total" | "subtotal" | "totals")
                || (f == "grand" && w.get(1) == Some(&"total"))
                || matches!(l, "total" | "subtotal" | "totals")
        }
        _ => false,
    }
}

pub(crate) struct RawTable {
    pub file: PathBuf,
    pub sheet: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
    pub origin: Vec<String>,
    /// per row: (column index, original placeholder text) for cells turned blank
    pub blanked: Vec<Vec<(usize, String)>>,
}

fn build_raw(s: &Sheet, h: &Header, ctx: &mut Ctx) -> Option<RawTable> {
    let label = format!("'{}'", s.name);
    let skipped = h.idx - h.upper_rows;
    if skipped > 0 {
        ctx.notes.push(format!(
            "Sheet {label}: skipped {skipped} title/blank row(s) above the header (header is Excel row {}).",
            s.excel_row(h.idx)
        ));
        ctx.applied("Title / banner rows above headers skipped", skipped);
    }
    let (mut empty, mut repeated, mut totals) = (0usize, 0usize, 0usize);
    let mut raw_blanked: Vec<Vec<(usize, String)>> = Vec::new();
    let mut rows = Vec::new();
    let mut origin = Vec::new();
    for (i, row) in s.grid.iter().enumerate().skip(h.idx + 1) {
        let nonnull: Vec<&Cell> = row.iter().filter(|c| !c.is_null()).collect();
        let src = format!("{}!R{}", s.name, s.excel_row(i));
        let values = || row.iter().zip(&h.labels).filter(|(c, _)| !c.is_null()).map(|(c, l)| format!("{l}={}", c.label())).collect::<Vec<_>>().join("; ");
        if nonnull.is_empty() {
            empty += 1;
            ctx.removed.push((s.name.clone(), src, "blank row".into(), String::new()));
            continue;
        }
        let same_as_header = row
            .iter()
            .zip(&h.labels)
            .filter(|(c, l)| !c.is_null() && !l.is_empty())
            .all(|(c, l)| matches!(c, Cell::Text(t) if t.eq_ignore_ascii_case(l)));
        if same_as_header && nonnull.len() >= 2 {
            repeated += 1;
            ctx.removed.push((s.name.clone(), src, "repeated header row".into(), values()));
            continue;
        }
        // a total row has a total label and little else written in it (a real row
        // such as product "Total Care Plan" has its other fields filled in)
        let text_cells = nonnull.iter().filter(|c| matches!(c, Cell::Text(_))).count();
        let blanks = row.len() - nonnull.len();
        if ctx.opts.drop_total_rows
            && nonnull.iter().take(3).any(|c| matches!(c, Cell::Text(t) if is_total_label(t)))
            && (text_cells <= 2 || blanks * 2 >= row.len())
        {
            totals += 1;
            ctx.removed.push((s.name.clone(), src, "total / subtotal row".into(), values()));
            continue;
        }
        rows.push(row.clone());
        origin.push(format!("{}!R{}", s.name, s.excel_row(i)));
        raw_blanked.push((0..s.width).filter_map(|j| s.blanked.get(&(i, j)).map(|v| (j, v.clone()))).collect::<Vec<_>>());
    }
    if empty > 0 {
        ctx.notes.push(format!("Sheet {label}: removed {empty} blank row(s)."));
        ctx.applied("Blank rows removed", empty);
    }
    if repeated > 0 {
        ctx.notes.push(format!("Sheet {label}: removed {repeated} repeated header row(s)."));
        ctx.applied("Repeated header rows removed", repeated);
    }
    if totals > 0 {
        ctx.notes.push(format!("Sheet {label}: removed {totals} Total/Subtotal row(s)."));
        ctx.applied("Total / subtotal rows removed (would double-count sums)", totals);
    }

    let mut keep = Vec::new();
    for j in 0..s.width {
        if rows.iter().any(|r| !r[j].is_null()) {
            keep.push(j);
        } else if !h.labels[j].trim().is_empty() {
            ctx.notes.push(format!("Sheet {label}: removed column '{}' (no data).", h.labels[j]));
            ctx.applied("Empty columns removed", 1);
        }
    }
    let mut taken = HashSet::new();
    let columns: Vec<String> = keep
        .iter()
        .map(|&j| {
            let mut n = clean_name(&h.labels[j], ctx.opts.clean_column_names);
            if n.is_empty() {
                n = format!("Column_{}", j + 1);
            }
            unique_name(&n, &mut taken)
        })
        .collect();
    for (k, &j) in keep.iter().enumerate() {
        ctx.colnames.push((s.name.clone(), h.labels[j].clone(), columns[k].clone()));
    }
    ctx.rows_in.push((s.name.clone(), s.grid.len().saturating_sub(h.idx + 1)));
    let rows: Vec<Vec<Cell>> = rows
        .into_iter()
        .map(|mut r| keep.iter().map(|&j| std::mem::replace(&mut r[j], Cell::Null)).collect())
        .collect();
    if rows.is_empty() {
        ctx.notes.push(format!("Sheet {label} has a header but no data rows — skipped."));
        return None;
    }
    let pos: HashMap<usize, usize> = keep.iter().enumerate().map(|(k, &j)| (j, k)).collect();
    let blanked = raw_blanked.into_iter().map(|v| v.into_iter().filter_map(|(j, t)| pos.get(&j).map(|&k| (k, t))).collect()).collect();
    Some(RawTable { file: s.file.clone(), sheet: s.name.clone(), columns, rows, origin, blanked })
}

/// A name for stacked sheets: Jan_2025, Feb_2025, Mar_2025 → "Jan_to_Mar_2025";
/// Attendance_Jan … Attendance_Mar → "Attendance_Jan_to_Mar".
fn stacked_name(sheets: &[String]) -> String {
    let toks: Vec<Vec<String>> = sheets.iter().map(|s| clean_name(s, true).split('_').map(|x| x.to_string()).collect()).collect();
    let (first, last) = (&toks[0], &toks[toks.len() - 1]);
    let pre = (0..first.len().min(last.len())).take_while(|&i| toks.iter().all(|t| t.get(i) == first.get(i))).count();
    let suf = (0..first.len().min(last.len()) - pre)
        .take_while(|&i| toks.iter().all(|t| t.len() > i && t[t.len() - 1 - i] == first[first.len() - 1 - i]))
        .count();
    let mid = |t: &Vec<String>| t[pre..t.len() - suf].join("_");
    let (a, b) = (mid(first), mid(last));
    let mut parts: Vec<String> = first[..pre].to_vec();
    if !a.is_empty() || !b.is_empty() {
        parts.push(if a == b { a } else { format!("{a}_to_{b}") });
    }
    parts.extend(first[first.len() - suf..].iter().cloned());
    let n = parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("_");
    if n.is_empty() { format!("{}_combined", clean_name(&sheets[0], true)) } else { n }
}

fn jaccard(a: &[String], b: &[String]) -> f64 {
    let sa: HashSet<String> = a.iter().map(|x| ncol(x)).collect();
    let sb: HashSet<String> = b.iter().map(|x| ncol(x)).collect();
    let inter = sa.intersection(&sb).count() as f64;
    let union = sa.union(&sb).count().max(1) as f64;
    inter / union
}

/// Turn raw tables into typed tables, stacking only sheets whose columns match.
fn build_tables(raws: Vec<RawTable>, ctx: &mut Ctx) -> Vec<Table> {
    // cluster
    let mut clusters: Vec<Vec<RawTable>> = Vec::new();
    for r in raws {
        let target = if ctx.opts.stack_similar {
            clusters.iter().position(|c| jaccard(&c[0].columns, &r.columns) >= 0.8)
        } else {
            None
        };
        match target {
            Some(i) => clusters[i].push(r),
            None => clusters.push(vec![r]),
        }
    }

    let mut taken = HashSet::new();
    let mut out = Vec::new();
    for cluster in clusters {
        let sheets: Vec<String> = cluster.iter().map(|r| r.sheet.clone()).collect();
        let name = unique_name(&{
            let n = if sheets.len() > 1 { stacked_name(&sheets) } else { clean_name(&cluster[0].sheet, true) };
            if n.is_empty() { "Sheet".to_string() } else { n }
        }, &mut taken);
        if cluster.len() == 1 {
            let r = cluster.into_iter().next().unwrap();
            out.push(convert::typed_table(name, sheets, r.columns, r.rows, r.origin, r.blanked, vec![], ctx));
            continue;
        }
        // stack
        ctx.notes.push(format!("Stacked {} sheets with matching columns into '{name}': {}.", sheets.len(), sheets.join(", ")));
        ctx.applied("Sheets with matching columns stacked into one table", sheets.len());
        let multi_file = cluster.iter().map(|r| &r.file).collect::<HashSet<_>>().len() > 1;
        let mut order: Vec<String> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        for r in &cluster {
            for c in &r.columns {
                let k = ncol(c);
                if !index.contains_key(&k) {
                    index.insert(k, order.len());
                    order.push(c.clone());
                }
            }
        }
        let mut rows = Vec::new();
        let mut origin = Vec::new();
        let mut src_sheet = Vec::new();
        let mut src_file = Vec::new();
        let mut blanked_all: Vec<Vec<(usize, String)>> = Vec::new();
        for r in cluster {
            let map: Vec<usize> = r.columns.iter().map(|c| index[&ncol(c)]).collect();
            let fname = r.file.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            for ((row, o), b) in r.rows.into_iter().zip(r.origin).zip(r.blanked) {
                blanked_all.push(b.into_iter().map(|(k, t)| (map[k], t)).collect());
                let mut v = vec![Cell::Null; order.len()];
                for (j, c) in row.into_iter().enumerate() {
                    v[map[j]] = c;
                }
                rows.push(v);
                origin.push(o);
                src_sheet.push(r.sheet.clone());
                src_file.push(fname.clone());
            }
        }
        let mut extra = vec![("Source_Sheet".to_string(), src_sheet)];
        if multi_file {
            extra.push(("Source_File".to_string(), src_file));
        }
        out.push(convert::typed_table(name, sheets, order, rows, origin, blanked_all, extra, ctx));
    }
    out
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Lists the files the last run wrote, so the next run into the same folder can
/// remove exactly those (a Power BI folder connection would otherwise load an old
/// _quarantine table next to the new ones). Files you put there yourself
/// (dataprep_rules.ini, custom_mappings.csv, anything else) are never touched.
const MANIFEST: &str = "dataprep_manifest.txt";
const FAILED_NOTE: &str = "DATAPREP_FAILED.txt";

fn remove_previous_outputs(out_dir: &Path) {
    let Ok(m) = std::fs::read_to_string(out_dir.join(MANIFEST)) else { return };
    for name in m.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        // only plain file names inside this folder, never paths elsewhere
        if name.contains(['/', '\\']) || name.starts_with('.') || matches!(name, "dataprep_rules.ini" | "custom_mappings.csv") {
            continue;
        }
        let p = out_dir.join(name);
        if p.is_file() {
            let _ = std::fs::remove_file(p);
        }
    }
    let _ = std::fs::remove_file(out_dir.join(MANIFEST));
}

pub fn run(sheets: &[SheetRef], opts: &Options, pctx: &PromptContext, out_dir: &Path) -> Result<RunResult> {
    if sheets.is_empty() {
        return Err(anyhow!("No sheets selected."));
    }
    std::fs::create_dir_all(out_dir)
        .with_context(|| format!("Could not create output folder {}", out_dir.display()))?;
    remove_previous_outputs(out_dir);
    let _ = std::fs::remove_file(out_dir.join(FAILED_NOTE));
    let before: HashSet<std::ffi::OsString> = std::fs::read_dir(out_dir).map(|d| d.flatten().map(|e| e.file_name()).collect()).unwrap_or_default();
    match run_inner(sheets, opts, pctx, out_dir) {
        Ok(res) => {
            let mut m = String::from("# Files written by DataPrep's last run. The next run into this folder deletes them first.\n");
            for f in &res.files {
                if let Some(n) = f.file_name() {
                    m.push_str(&n.to_string_lossy());
                    m.push('\n');
                }
            }
            std::fs::write(out_dir.join(MANIFEST), m)?;
            Ok(res)
        }
        Err(e) => {
            // never leave half a result that looks complete: remove what this run wrote
            if let Ok(d) = std::fs::read_dir(out_dir) {
                for f in d.flatten().filter(|f| !before.contains(&f.file_name()) && f.path().is_file()) {
                    let _ = std::fs::remove_file(f.path());
                }
            }
            let _ = std::fs::write(out_dir.join(FAILED_NOTE), format!("DataPrep stopped before finishing, so no output files were kept.\n\nReason: {e:#}\n"));
            Err(e)
        }
    }
}

fn run_inner(sheets: &[SheetRef], opts: &Options, pctx: &PromptContext, out_dir: &Path) -> Result<RunResult> {
    let mut ctx = Ctx::new(opts.clone());
    let custom_path = out_dir.join("custom_mappings.csv");
    ctx.custom = aliases::load_custom(&custom_path);
    let (rules, problems) = rules::Rules::load(out_dir, sheets[0].file.parent());
    if let Some(src) = &rules.source {
        ctx.notes.push(format!("Loaded rules from {src}."));
    }
    for p in problems {
        ctx.warnings.push(format!("dataprep_rules.ini: {p} — this line was ignored."));
    }
    if let Some(o) = rules.date_order {
        ctx.opts.date_order = o;
    }
    ctx.custom.extend(rules.labels.iter().cloned());
    ctx.rules = rules;
    if !ctx.custom.is_empty() {
        ctx.notes.push(format!("Loaded {} rule(s) from {}.", ctx.custom.len(), custom_path.display()));
    }

    // 1. load + classify
    let mut raws = Vec::new();
    let mut reports = Vec::new();
    let mut by_file: Vec<(PathBuf, Vec<String>)> = Vec::new();
    for s in sheets {
        match by_file.iter_mut().find(|(f, _)| f == &s.file) {
            Some((_, v)) => v.push(s.sheet.clone()),
            None => by_file.push((s.file.clone(), vec![s.sheet.clone()])),
        }
    }
    for (file, names) in &by_file {
        let mut wb = open(file)?;
        for name in names {
            let whole = load_sheet(&mut wb, file, name, opts)?;
            let mut split_notes = Vec::new();
            let parts = split_sheet(whole, opts, &mut split_notes);
            if parts.len() > 1 {
                ctx.applied("Sheets holding several tables split apart", parts.len());
            }
            ctx.notes.extend(split_notes);
            for sheet in parts {
                let name = sheet.name.clone();
                match classify(&sheet, opts) {
                    Kind::Empty => ctx.notes.push(format!("Sheet '{name}' is empty — skipped.")),
                    Kind::Notes => {
                        ctx.notes.push(format!("Sheet '{name}' looks like notes/documentation — not treated as data."));
                        ctx.applied("Notes / README sheets kept out of the data", 1);
                    }
                    Kind::Table(h) => {
                        if let Some(r) = build_raw(&sheet, &h, &mut ctx) {
                            raws.push(r);
                        }
                    }
                    Kind::Report(h, p) => reports.push(pivot::unpivot(&sheet, &h, &p, &mut ctx)),
                }
            }
        }
    }
    let mut tables = build_tables(raws, &mut ctx);
    tables.extend(reports.into_iter().flatten());
    if tables.is_empty() {
        return Err(anyhow!("None of the selected sheets contain data."));
    }
    // a single data table keeps the familiar name
    let data_tables = tables.iter().filter(|t| t.role != Role::Report).count();
    if data_tables == 1 {
        if let Some(t) = tables.iter_mut().find(|t| t.role != Role::Report && t.sheets.len() == 1) {
            for c in ctx.changes.iter_mut().filter(|c| c.table == t.name) {
                c.table = "cleaned_data".into();
            }
            t.name = "cleaned_data".into();
        }
    }

    // snapshot of every value after type conversion: diffed at the end into changes.csv
    let snapshot: HashMap<(String, String), HashMap<String, String>> = tables
        .iter()
        .filter(|t| t.role != Role::Report)
        .flat_map(|t| t.columns.iter().map(move |c| ((t.name.clone(), c.name.clone()), (0..t.rows()).map(|i| (t.origin[i].clone(), c.data.display(i))).collect())))
        .collect();

    // 2. standardize labels across tables (roles first, so master spellings win)
    quality::detect_keys_and_roles(&mut tables, &mut ctx);
    aliases::standardize(&mut tables, &mut ctx);
    // 3. keys, roles, duplicates, repairs, validation
    quality::detect_keys_and_roles(&mut tables, &mut ctx);
    quality::dedupe(&mut tables, &mut ctx);
    quality::enforce_master_keys(&mut tables, &mut ctx);
    if opts.repair_from_reference {
        quality::repair_from_dimensions(&mut tables, &mut ctx);
        quality::fill_from_related_columns(&mut tables, &mut ctx);
    }
    if opts.validate {
        quality::check_formulas(&mut tables, &mut ctx);
        quality::flag_invalid_and_outliers(&mut tables, &mut ctx);
        quality::check_date_order(&mut tables, &mut ctx);
        quality::validate_contacts(&mut tables, &mut ctx);
        quality::validate_dates(&mut tables, &mut ctx);
    }
    quality::flag_missing_required(&mut tables, &mut ctx);
    quality::final_exact_dedupe(&mut tables, &mut ctx);
    quality::split_quarantine(&mut tables, &mut ctx);
    quality::convert_currencies(&mut tables, &mut ctx);
    quality::drop_blank_columns(&mut tables, &mut ctx);
    pivot::reconcile(&tables, &mut ctx);
    quality::final_checks(&tables, &mut ctx);
    let verdict = quality::production_check(&tables, &mut ctx);
    let production_ready = verdict != Verdict::NotReady;

    // every changed cell, with its old value and the reason
    let rule_of: HashMap<(&str, &str, &str), &str> = ctx.mappings.iter().map(|m| ((m.table.as_str(), m.column.as_str(), m.from.as_str()), m.rule.as_str())).collect();
    let mut changes = Vec::new();
    for t in tables.iter().filter(|t| t.role != Role::Report) {
        let base = t.name.strip_suffix("_quarantine").filter(|_| t.role == Role::Quarantine).unwrap_or(&t.name).to_string();
        for c in &t.columns {
            let Some(old) = snapshot.get(&(base.clone(), c.name.clone())) else { continue };
            for i in 0..t.rows() {
                let Some(ov) = old.get(&t.origin[i]) else { continue };
                let nv = c.data.display(i);
                if *ov == nv {
                    continue;
                }
                let reason = t.issues[i]
                    .iter()
                    .find(|s| s.split(':').next().map(|k| k.ends_with(&format!(" {}", c.name))).unwrap_or(false))
                    .cloned()
                    .or_else(|| rule_of.get(&(t.name.as_str(), c.name.as_str(), ov.as_str())).map(|r| r.to_string()))
                    .unwrap_or_else(|| "label standardized".into());
                changes.push(Change { table: t.name.clone(), origin: t.origin[i].clone(), column: c.name.clone(), old: ov.clone(), new: nv, reason });
            }
        }
    }
    ctx.changes.extend(changes);
    let ba = report::before_after(&tables, &ctx);

    // 4. write
    let flagged_rows: usize = tables.iter().map(|t| t.issues.iter().filter(|i| i.iter().any(|s| severity(s) != Severity::Repair)).count()).sum();
    let repaired_rows: usize = tables.iter().map(|t| t.issues.iter().filter(|i| i.iter().any(|s| severity(s) == Severity::Repair)).count()).sum();
    let mut files = Vec::new();
    let mut summaries = Vec::new();
    for t in &tables {
        let out = write::with_dq_column(t);
        let pq = out_dir.join(format!("{}.parquet", out.name));
        write::parquet(&out, &pq)?;
        files.push(pq);
        if opts.write_csv {
            let csv = out_dir.join(format!("{}.csv", out.name));
            write::csv(&out, &csv)?;
            files.push(csv);
        }
        summaries.push(report::summarize(&out, &ctx));
    }
    if !ctx.mappings.is_empty() {
        let p = out_dir.join("value_mappings.csv");
        write::mappings(&ctx.mappings, &p)?;
        files.push(p);
    }
    if tables.iter().any(|t| t.issues.iter().any(|i| !i.is_empty())) {
        let p = out_dir.join("dq_log.csv");
        write::dq_log(&tables, &p)?;
        files.push(p);
    }
    if !ctx.removed.is_empty() {
        let p = out_dir.join("removed_rows.csv");
        write::removed(&ctx.removed, &p)?;
        files.push(p);
    }
    if !ctx.rejected.is_empty() {
        let p = out_dir.join("rejected_values.csv");
        write::rejected(&ctx.rejected, &p)?;
        files.push(p);
    }
    if !ctx.changes.is_empty() {
        let p = out_dir.join("changes.csv");
        write::changes(&ctx.changes, &p)?;
        files.push(p);
    }
    if !ctx.colnames.is_empty() {
        let p = out_dir.join("column_names.csv");
        write::colnames(&ctx.colnames, &p)?;
        files.push(p);
    }
    let p = out_dir.join("dataprep_rules_template.ini");
    std::fs::write(&p, ctx.rules.template())?;
    files.push(p);
    let p = out_dir.join("before_after_summary.csv");
    write::summary_csv(&["Table", "Rows_In", "Removed", "Quarantined", "Rows_Out", "Rows_Modified", "Rows_Flagged", "Notes"], &ba.tables, &p)?;
    files.push(p);
    if opts.write_excel {
        let stem = sheets[0].file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "data".into());
        let p = out_dir.join(format!("{stem}_cleaned.xlsx"));
        let outs: Vec<Table> = tables.iter().map(write::with_dq_column).collect();
        let extras = write::ExcelExtras { summary: &ba.tables, columns: &ba.columns, exceptions: write::dq_rows(&tables), removed: &ctx.removed, changes: &ctx.changes, colnames: &ctx.colnames, mappings: &ctx.mappings };
        let w = write::excel(&outs, &p, &extras)?;
        ctx.warnings.extend(w);
        files.push(p);
    }

    let prompt = report::build_prompt(&summaries, &ctx, pctx, flagged_rows, repaired_rows);
    let mut res = RunResult {
        out_dir: out_dir.to_path_buf(),
        tables: summaries,
        notes: ctx.notes.clone(),
        warnings: ctx.warnings.clone(),
        checks: ctx.checks.clone(),
        mappings: ctx.mappings.clone(),
        relationships: ctx.relationships.clone(),
        rejected: ctx.rejected.len(),
        flagged_rows,
        repaired_rows,
        modified_rows: ba.modified,
        removed_rows: ba.removed,
        quarantined_rows: ba.quarantined,
        production_ready,
        verdict,
        prompt,
        files,
    };
    let prompt_path = out_dir.join("claude_prompt.md");
    std::fs::write(&prompt_path, &res.prompt)?;
    let summary_path = out_dir.join("schema_summary.md");
    std::fs::write(&summary_path, report::build_summary_md(&res, &ctx) + &report::before_after_md(&ba))?;
    res.files.push(prompt_path);
    res.files.push(summary_path);
    if opts.write_zip {
        let stem = sheets[0].file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "data".into());
        let p = out_dir.join(format!("{stem}_PowerBI.zip"));
        write::zip_files(&res.files, out_dir, &p)?;
        res.files.push(p);
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(clean_name(" Amount ($) ", true), "Amount");
        assert_eq!(clean_name("Transaction Date", true), "Transaction_Date");
        assert_eq!(clean_name("Growth %", true), "Growth_Pct");
    }

    #[test]
    fn stacked_names() {
        let s = |v: &[&str]| stacked_name(&v.iter().map(|x| x.to_string()).collect::<Vec<_>>());
        assert_eq!(s(&["Jan_2025", "Feb_2025", "Mar_2025"]), "Jan_to_Mar_2025");
        assert_eq!(s(&["Attendance_Jan", "Attendance_Feb", "Attendance_Mar"]), "Attendance_Jan_to_Mar");
        assert_eq!(s(&["Q1_2025", "Q2_2025"]), "Q1_to_Q2_2025");
        assert_eq!(s(&["North", "South"]), "North_to_South");
    }

    #[test]
    fn totals() {
        assert!(is_total_label("Grand Total"));
        assert!(is_total_label("TOTAL:"));
        assert!(is_total_label("Asia Pacific Total"));
        assert!(is_total_label("Total Asia"));
        assert!(is_total_label("Subtotal"));
        assert!(!is_total_label("Totalizer"));
        assert!(!is_total_label("Office Supplies"));
    }
}

/// Developer aid: how the date parser reads a column of text values.
#[doc(hidden)]
pub fn debug_dates(values: &[String]) -> (usize, Vec<String>) {
    let cells: Vec<Cell> = values.iter().map(|v| if v.is_empty() { Cell::Null } else { Cell::Text(v.clone()) }).collect();
    match parse::resolve_dates(&cells, false) {
        None => (0, vec!["<not treated as dates>".into()]),
        Some(r) => (r.values.iter().flatten().count(), r.failed.iter().take(15).map(|&i| values[i].clone()).collect()),
    }
}
