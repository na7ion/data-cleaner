//! Typing columns: dates, booleans, numbers (with percent-scale repair), text.
//! A column is only converted when (nearly) all of it converts; the values
//! that don't are never dropped silently — they go to `rejected_values.csv`
//! and the row's DQ_Issues.

use crate::parse::{self, Order};
use crate::{Cell, Column, ColumnData, Ctx, Rejected, Role, Table};
use chrono::Timelike;

fn is_na(c: &Cell) -> bool {
    matches!(c, Cell::Text(s) if s.eq_ignore_ascii_case("na"))
}

fn fraction_hint(name: &str) -> bool {
    let n = crate::ncol(name);
    ["discount", "disc", "rate", "pct", "percent", "percentage", "margin", "share", "tax", "commission"]
        .iter()
        .any(|h| n.contains(h))
}

pub(crate) fn typed_table(
    name: String,
    sheets: Vec<String>,
    columns: Vec<String>,
    rows: Vec<Vec<Cell>>,
    origin: Vec<String>,
    extra: Vec<(String, Vec<String>)>,
    ctx: &mut Ctx,
) -> Table {
    let n = rows.len();
    let mut cols_cells: Vec<Vec<Cell>> = (0..columns.len()).map(|_| Vec::with_capacity(n)).collect();
    for r in rows {
        for (j, c) in r.into_iter().enumerate() {
            cols_cells[j].push(c);
        }
    }
    let mut issues = vec![Vec::new(); n];
    let mut out = Vec::new();
    for (cname, cells) in columns.into_iter().zip(cols_cells) {
        let data = convert_column(&name, &cname, cells, &origin, &mut issues, ctx);
        out.push(Column { name: cname, data });
    }
    let mut taken: std::collections::HashSet<String> = out.iter().map(|c| c.name.to_lowercase()).collect();
    for (ename, vals) in extra {
        let nm = crate::unique_name(&ename, &mut taken);
        out.push(Column { name: nm, data: ColumnData::Text(vals.into_iter().map(Some).collect()) });
    }
    Table { name, sheets, role: Role::Table, columns: out, origin, issues, key: None, pivot: None }
}

fn reject(ctx: &mut Ctx, table: &str, origin: &str, column: &str, raw: String, reason: &str) {
    ctx.rejected.push(Rejected {
        table: table.to_string(),
        origin: origin.to_string(),
        column: column.to_string(),
        raw,
        reason: reason.to_string(),
    });
}

pub(crate) fn convert_column(
    table: &str,
    name: &str,
    cells: Vec<Cell>,
    origin: &[String],
    issues: &mut [Vec<String>],
    ctx: &mut Ctx,
) -> ColumnData {
    let n = cells.len();
    let nonnull_real = cells.iter().filter(|c| !c.is_null() && !is_na(c)).count();
    if cells.iter().all(|c| c.is_null()) {
        return ColumnData::Text(vec![None; n]);
    }
    let threshold = if ctx.opts.coerce_mostly_numeric { 0.95 } else { 1.0 };

    // ---- dates
    if nonnull_real > 0 {
        if let Some(res) = parse::resolve_dates(&cells, ctx.opts.day_first) {
            let ok = res.values.iter().flatten().count();
            if ok as f64 >= threshold * nonnull_real as f64 {
                for &i in &res.failed {
                    if is_na(&cells[i]) {
                        continue;
                    }
                    let raw = cells[i].label();
                    issues[i].push(format!("Invalid {name}: '{raw}' is not a recognizable date"));
                    reject(ctx, table, &origin[i], name, raw, "not a recognizable date");
                }
                if !res.failed.is_empty() {
                    ctx.notes.push(format!(
                        "Column '{name}': {} value(s) could not be read as dates — listed in rejected_values.csv.",
                        res.failed.len()
                    ));
                }
                if res.text_converted > 0 {
                    ctx.notes.push(format!("Column '{name}': converted {} text dates to real dates.", res.text_converted));
                    ctx.applied("Text dates converted to real dates", res.text_converted);
                }
                if res.serials > 0 {
                    ctx.applied("Excel date serial numbers converted to dates", res.serials);
                }
                if !res.ambiguous.is_empty() {
                    let ord = match res.ambiguous_order {
                        Some(Order::Dmy) => "day-first",
                        _ => "month-first",
                    };
                    for &i in &res.ambiguous {
                        issues[i].push(format!("Ambiguous {name}: day/month order assumed {ord}"));
                    }
                    ctx.notes.push(format!(
                        "Column '{name}': {} date(s) like 03/04/2026 had no evidence of day/month order; read as {ord} and flagged in DQ_Issues.",
                        res.ambiguous.len()
                    ));
                }
                let has_time = res.values.iter().flatten().any(|d| d.time().num_seconds_from_midnight() != 0);
                return if has_time {
                    ColumnData::DateTime(res.values)
                } else {
                    ColumnData::Date(res.values.into_iter().map(|o| o.map(|d| d.date())).collect())
                };
            }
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
    let texts: Vec<&str> = cells.iter().filter_map(|c| if let Cell::Text(s) = c { Some(s.as_str()) } else { None }).collect();
    let dc = parse::column_uses_decimal_comma(&texts);
    let parsed: Vec<Option<parse::Num>> = cells
        .iter()
        .map(|c| match c {
            Cell::Int(i) => Some(parse::Num { value: *i as f64, percent: false, decimal_comma: false }),
            Cell::Float(f) => Some(parse::Num { value: *f, percent: false, decimal_comma: false }),
            Cell::Text(s) => parse::parse_number(s, dc),
            _ => None,
        })
        .collect();
    let ok = parsed.iter().flatten().count();
    let numeric = ok > 0 && ok as f64 >= threshold * nonnull_real as f64 && (ok == nonnull_real || nonnull_real >= 20);
    if numeric {
        let mut failed = 0;
        for i in 0..n {
            if !cells[i].is_null() && !is_na(&cells[i]) && parsed[i].is_none() {
                let raw = cells[i].label();
                issues[i].push(format!("Invalid {name}: '{raw}' is not a number"));
                reject(ctx, table, &origin[i], name, raw, "not a number");
                failed += 1;
            }
        }
        if failed > 0 {
            ctx.notes.push(format!(
                "Column '{name}': {failed} value(s) are not numbers — blanked and listed in rejected_values.csv."
            ));
        }
        let from_text = cells.iter().zip(&parsed).filter(|(c, p)| matches!(c, Cell::Text(_)) && p.is_some()).count();
        let dcs = parsed.iter().flatten().filter(|p| p.decimal_comma).count();
        if from_text > 0 {
            ctx.notes.push(format!("Column '{name}': converted {from_text} number(s) stored as text ($, USD, commas, %) to real numbers."));
            ctx.applied("Numbers stored as text converted ($, USD, commas, %)", from_text);
        }
        if dcs > 0 {
            ctx.notes.push(format!("Column '{name}': read {dcs} decimal-comma value(s) like \"210,22\" as 210.22."));
            ctx.applied("Decimal-comma numbers read correctly (210,22 → 210.22)", dcs);
        }
        let mut vals: Vec<Option<f64>> = parsed.iter().map(|p| p.map(|x| x.value)).collect();

        // percent written on two scales (0.10 and 10) in one column
        let pct_written = parsed.iter().flatten().filter(|p| p.percent).count();
        if pct_written > 0 || fraction_hint(name) {
            let nn: Vec<f64> = vals.iter().flatten().copied().collect();
            let small = nn.iter().filter(|v| (0.0..=1.0).contains(*v)).count();
            let over = nn.iter().any(|v| *v > 100.0);
            let big: Vec<usize> = (0..n)
                .filter(|&i| vals[i].map(|v| v > 1.0 && v <= 100.0).unwrap_or(false) && !parsed[i].map(|p| p.percent).unwrap_or(false))
                .collect();
            if !over && small * 2 >= nn.len() && !big.is_empty() {
                for &i in &big {
                    let v = vals[i].unwrap();
                    vals[i] = Some(v / 100.0);
                    issues[i].push(format!("Rescaled {name}: {} read as {}% → {}", crate::fmt_float(v), crate::fmt_float(v), crate::fmt_float(v / 100.0)));
                }
                ctx.notes.push(format!(
                    "Column '{name}': {} value(s) were whole percents (e.g. 10) mixed with fractions (0.10) — rescaled to fractions.",
                    big.len()
                ));
                ctx.applied("Percent values on the wrong scale fixed (10 → 0.10)", big.len());
            }
        }

        let all_int = vals.iter().flatten().all(|v| v.fract() == 0.0 && v.abs() < 9.0e15);
        return if all_int {
            ColumnData::Int(vals.into_iter().map(|o| o.map(|v| v as i64)).collect())
        } else {
            ColumnData::Float(vals)
        };
    }

    // ---- text (labels are standardized later, across tables)
    ColumnData::Text(cells.iter().map(|c| if c.is_null() { None } else { Some(c.label()) }).collect())
}
