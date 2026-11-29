//! Typing columns: dates, booleans, numbers (with units, currencies and
//! percent-scale repair), clock times, codes, text.
//! A column is only converted when (nearly) all of it converts; the values
//! that don't are never dropped silently — they go to `rejected_values.csv`
//! and the row's DQ_Issues.

use crate::parse::{self, Order, UnitKind, UNITS};
use crate::{Cell, Column, ColumnData, Ctx, Rejected, Role, Table};
use chrono::Timelike;
use std::collections::{BTreeSet, HashMap};

fn is_na(c: &Cell) -> bool {
    matches!(c, Cell::Text(s) if s.eq_ignore_ascii_case("na"))
}

fn fraction_hint(name: &str) -> bool {
    let n = crate::ncol(name);
    ["discount", "disc", "rate", "pct", "percent", "percentage", "margin", "share", "tax", "commission", "probability", "prob"]
        .iter()
        .any(|h| n.contains(h))
}

fn tokens(name: &str) -> Vec<String> {
    crate::report::name_tokens(name)
}

/// Column names that hold a duration, where "8:30" means 8.5 hours.
fn duration_like(name: &str) -> bool {
    let t = tokens(name);
    let has = |w: &str| t.iter().any(|x| x == w);
    let clock = has("in") || has("out") || has("start") || has("end") || has("clock") || has("at");
    !clock
        && ["hours", "hour", "hrs", "hr", "duration", "worked", "spent", "resolution", "elapsed", "tat", "ot", "overtime", "time"]
            .iter()
            .any(|w| has(w))
}

/// Unit named in the column ("Transit_Days" → days, "Weight_kg" → kg).
fn unit_from_name(name: &str, kind: UnitKind) -> Option<usize> {
    let t = tokens(name);
    UNITS.iter().position(|u| u.kind == kind && u.names.iter().any(|n| n.len() > 1 && t.iter().any(|x| x == n)))
}

pub(crate) fn typed_table(
    name: String,
    sheets: Vec<String>,
    columns: Vec<String>,
    rows: Vec<Vec<Cell>>,
    origin: Vec<String>,
    blanked: Vec<Vec<(usize, String)>>,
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
    // every placeholder turned blank is flagged and logged with its original text
    let mut nblank = 0;
    for (i, row) in blanked.iter().enumerate() {
        for (k, raw) in row {
            let col = &columns[*k];
            let n = crate::ncol(col);
            let important = n.ends_with("id") || n.ends_with("no") || ["date", "amount", "qty", "quantity", "price", "total", "revenue"].iter().any(|w| n.contains(w));
            issues[i].push(if important {
                format!("Missing {col}: was '{raw}' (a placeholder, not a value)")
            } else {
                format!("Blanked {col}: '{raw}' is a placeholder for a missing value")
            });
            ctx.changes.push(crate::Change { table: name.clone(), origin: origin[i].clone(), column: col.clone(), old: raw.clone(), new: String::new(), reason: "placeholder for a missing value".into() });
            nblank += 1;
        }
    }
    if nblank > 0 {
        ctx.applied("Placeholders (N/A, TBD, null, unknown…) turned into blanks — each one flagged", nblank);
    }
    let mut out = Vec::new();
    let mut taken: std::collections::HashSet<String> = columns.iter().map(|c| c.to_lowercase()).collect();
    let mut before: HashMap<String, (usize, usize)> = HashMap::new();
    // (index of the extracted currency column, the amount column it came from)
    let mut currency_from: Vec<(usize, String)> = Vec::new();
    for (cname, cells) in columns.into_iter().zip(cols_cells) {
        let filled = cells.iter().filter(|c| !c.is_null()).count();
        let distinct = cells.iter().filter(|c| !c.is_null()).map(|c| c.label()).collect::<std::collections::HashSet<_>>().len();
        let raw: Vec<Option<String>> = cells.iter().map(|c| if let Cell::Text(s) = c { Some(s.clone()) } else { None }).collect();
        let conv = convert_column(&name, &cname, cells, &origin, &mut issues, ctx);
        // log text that became a number / date / flag, so the audit trail covers every changed cell
        if !conv.data.is_text() {
            for (i, r) in raw.iter().enumerate() {
                let Some(r) = r else { continue };
                let now = conv.data.display(i);
                if &now != r {
                    let reason = issues[i].iter().find(|s| s.split(':').next().map(|k| k.ends_with(&format!(" {cname}"))).unwrap_or(false)).cloned().unwrap_or_else(|| format!("text converted to {}", conv.data.type_label()));
                    ctx.changes.push(crate::Change { table: name.clone(), origin: origin[i].clone(), column: cname.clone(), old: r.clone(), new: now, reason });
                }
            }
        }
        let final_name = match conv.rename {
            Some(r) if !taken.contains(&r.to_lowercase()) => {
                taken.insert(r.to_lowercase());
                for e in ctx.colnames.iter_mut().filter(|e| sheets.contains(&e.0) && e.2 == cname) {
                    e.2 = r.clone();
                }
                r
            }
            _ => cname,
        };
        before.insert(final_name.clone(), (filled, distinct));
        out.push(Column { name: final_name.clone(), data: conv.data });
        if let Some((ename, data)) = conv.extra {
            let nm = crate::unique_name(&ename, &mut taken);
            currency_from.push((out.len(), final_name.clone()));
            out.push(Column { name: nm, data });
        }
        if let Some((nname, data)) = conv.note {
            let nm = crate::unique_name(&nname, &mut taken);
            out.push(Column { name: nm, data });
        }
    }
    for (ename, vals) in extra {
        let nm = crate::unique_name(&ename, &mut taken);
        out.push(Column { name: nm, data: ColumnData::Text(vals.into_iter().map(Some).collect()) });
    }
    merge_currency_columns(&name, &mut out, &origin, &mut issues, &currency_from, ctx);
    Table { name, sheets, role: Role::Table, columns: out, origin, issues, key: None, key2: None, before, alt_key: None, pivot: None }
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

pub(crate) struct Converted {
    pub data: ColumnData,
    pub rename: Option<String>,
    pub extra: Option<(String, ColumnData)>,
    /// the original text of values that couldn't be converted ("For dispose", "15,000-20,000")
    pub note: Option<(String, ColumnData)>,
}

fn plain(data: ColumnData) -> Converted {
    Converted { data, rename: None, extra: None, note: None }
}

fn yes_no(s: &str) -> Option<bool> {
    match s.trim().to_lowercase().as_str() {
        "true" | "yes" | "y" => Some(true),
        "false" | "no" | "n" => Some(false),
        _ => None,
    }
}

pub(crate) fn convert_column(
    table: &str,
    name: &str,
    cells: Vec<Cell>,
    origin: &[String],
    issues: &mut [Vec<String>],
    ctx: &mut Ctx,
) -> Converted {
    let n = cells.len();
    let nonnull_real = cells.iter().filter(|c| !c.is_null() && !is_na(c)).count();
    if cells.iter().all(|c| c.is_null()) {
        return plain(ColumnData::Text(vec![None; n]));
    }
    let threshold: f64 = if ctx.opts.coerce_mostly_numeric { 0.95 } else { 1.0 };

    // ---- identifiers: an ID/code/SKU column holding any code that isn't a plain
    // number ("AB-12", "0101") stays text, every value kept exactly as written —
    // coercing it to numbers would blank those codes and break relationships
    if crate::quality::id_like_name(name) {
        let code_like = cells.iter().any(|c| match c {
            Cell::Text(s) => {
                let s = s.trim();
                !s.is_empty() && (parse::parse_number(s, false).is_none() || (s.len() > 1 && s.starts_with('0')) || s.contains(['.', ',', '$', '%']))
            }
            _ => false,
        });
        if code_like {
            return text_column(name, &cells, ctx);
        }
    }

    // ---- dates
    if nonnull_real > 0 {
        if let Some(mut res) = parse::resolve_dates(&cells, ctx.opts.date_order == crate::DateOrder::DayFirst) {
            let ok = res.values.iter().flatten().count();
            // a column named like a date converts when most of it parses; the rest is
            // rejected and flagged one by one instead of keeping the whole column as text
            let threshold = if crate::ncol(name).ends_with("date") || crate::ncol(name).contains("date") { f64::min(threshold, 0.8) } else { threshold };
            // impossible dates written like dates (31/31/2024) are invalid dates, not a sign of a text column
            let broken = res.failed.iter().filter(|&&i| matches!(&cells[i], Cell::Text(s) if parse::date_shaped(s))).count();
            if ok as f64 >= threshold * nonnull_real as f64 || (ok * 2 >= nonnull_real && (ok + broken) as f64 >= threshold * nonnull_real as f64) {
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
                    if ctx.opts.date_order == crate::DateOrder::Auto {
                        // no locale set and nothing in the column proves the order: don't guess
                        for &i in &res.ambiguous {
                            let raw = cells[i].label();
                            res.values[i] = None;
                            issues[i].push(format!("Ambiguous {name}: '{raw}' could be day-first or month-first — left blank (set [dates] order in dataprep_rules.ini)"));
                            ctx.changes.push(crate::Change { table: table.to_string(), origin: origin[i].clone(), column: name.to_string(), old: raw, new: String::new(), reason: "ambiguous date, no date order set".into() });
                        }
                        ctx.warnings.push(format!(
                            "{table}.{name}: {} date(s) like 03/04/2026 can't be read without knowing whether your dates are day-first or month-first — left blank and flagged. Set [dates] order = day_first or month_first in dataprep_rules.ini.",
                            res.ambiguous.len()
                        ));
                    } else {
                        for &i in &res.ambiguous {
                            issues[i].push(format!("Ambiguous {name}: read as {ord} (your date-order setting)"));
                        }
                        ctx.notes.push(format!(
                            "Column '{name}': {} date(s) like 03/04/2026 had no evidence of day/month order; read as {ord} because of your date-order setting, and flagged.",
                            res.ambiguous.len()
                        ));
                    }
                }
                // a date column becomes date-time only when times are common in it; one stray
                // "2026-04-05 13:45" keeps the column a Date (that time is flagged, not lost)
                let timed: Vec<usize> = (0..n).filter(|&i| res.values[i].map(|d| d.time().num_seconds_from_midnight() != 0).unwrap_or(false)).collect();
                let dated = res.values.iter().flatten().count();
                let has_time = !timed.is_empty() && timed.len() * 10 >= dated;
                if !has_time {
                    for &i in &timed {
                        let d = res.values[i].unwrap();
                        issues[i].push(format!("Truncated {name}: '{}' kept as the date {} (the rest of the column has no times)", cells[i].label(), d.date()));
                    }
                }
                return plain(if has_time {
                    ColumnData::DateTime(res.values)
                } else {
                    ColumnData::Date(res.values.into_iter().map(|o| o.map(|d| d.date())).collect())
                });
            }
        }
    }

    // ---- booleans (TRUE/FALSE, Yes/No, Y/N)
    let as_bool = |c: &Cell| -> Option<Option<bool>> {
        match c {
            Cell::Null => Some(None),
            Cell::Bool(b) => Some(Some(*b)),
            Cell::Text(s) => yes_no(s).map(Some),
            _ => None,
        }
    };
    if cells.iter().all(|c| as_bool(c).is_some()) {
        let vals: Vec<Option<bool>> = cells.iter().map(|c| as_bool(c).unwrap()).collect();
        let texts = cells.iter().filter(|c| matches!(c, Cell::Text(_))).count();
        if texts > 0 {
            ctx.notes.push(format!("Column '{name}': Yes/No, Y/N and TRUE/FALSE unified into a True/False column."));
            ctx.applied("Yes/No / Y/N flags turned into True/False", texts);
        }
        return plain(ColumnData::Bool(vals));
    }

    // ---- numbers with units ("12.5 kg", "4h 30m", "8:30" in an hours column)
    if let Some(c) = convert_units(table, name, &cells, origin, issues, ctx, nonnull_real, threshold) {
        return c;
    }

    // ---- numbers
    let texts: Vec<&str> = cells.iter().filter_map(|c| if let Cell::Text(s) = c { Some(s.as_str()) } else { None }).collect();
    let dc = parse::column_uses_decimal_comma(&texts);
    let parsed: Vec<Option<parse::Num>> = cells
        .iter()
        .map(|c| match c {
            Cell::Int(i) => Some(parse::Num { value: *i as f64, percent: false, decimal_comma: false, currency: None }),
            Cell::Float(f) => Some(parse::Num { value: *f, percent: false, decimal_comma: false, currency: None }),
            Cell::Text(s) => parse::parse_number(s, dc),
            _ => None,
        })
        .collect();
    let ok = parsed.iter().flatten().count();
    let numeric = ok > 0 && ok as f64 >= threshold * nonnull_real as f64 && (ok == nonnull_real || nonnull_real >= 20);
    // an amount-named column (price, cost, total…) that is mostly numbers converts even when
    // part of it is notes or ranges ("For dispose", "15,000-20,000"): those are blanked in the
    // number column, flagged, and kept word for word in a <column>_Note column
    let with_notes = !numeric && threshold < 1.0 && crate::quality::measure_like(name) && nonnull_real >= 10 && ok * 2 >= nonnull_real;
    if numeric || with_notes {
        let mut failed = 0;
        let note_name = format!("{name}_Note");
        let mut note: Vec<Option<String>> = vec![None; n];
        for i in 0..n {
            if !cells[i].is_null() && !is_na(&cells[i]) && parsed[i].is_none() {
                let raw = cells[i].label();
                if with_notes {
                    note[i] = Some(raw.clone());
                    let what = if parse::is_number_range(&raw) { "a range, not one number" } else { "not a number" };
                    issues[i].push(format!("Invalid {name}: '{raw}' is {what} — left blank, kept in {note_name}"));
                } else {
                    issues[i].push(format!("Invalid {name}: '{raw}' is not a number"));
                }
                reject(ctx, table, &origin[i], name, raw, "not a number");
                failed += 1;
            }
        }
        if failed > 0 {
            ctx.notes.push(format!(
                "Column '{name}': {failed} value(s) are not numbers — blanked and listed in rejected_values.csv."
            ));
        }
        let note = with_notes.then(|| {
            ctx.warnings.push(format!("{table}.{name}: {failed} value(s) are notes or ranges, not numbers — left blank in {name} and kept as text in {note_name}."));
            ctx.applied("Notes and ranges in number columns moved to a _Note column", failed);
            (note_name.clone(), ColumnData::Text(note))
        });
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

        // "1,234" / "1.234" with nothing in the column to say which separator is decimal
        if !parse::column_has_number_evidence(&texts) {
            let amb: Vec<usize> = (0..n)
                .filter(|&i| matches!(&cells[i], Cell::Text(s) if parse::is_ambiguous_number(s)) && vals[i].is_some())
                .collect();
            if !amb.is_empty() {
                for &i in &amb {
                    issues[i].push(format!("Ambiguous {name}: '{}' read as {}", cells[i].label(), crate::fmt_float(vals[i].unwrap())));
                }
                let ex = &cells[amb[0]];
                ctx.warnings.push(format!(
                    "{table}.{name}: {} value(s) like '{}' could mean {} or {} — nothing in the column shows which separator is the decimal one. Read as {}; check against the source (flagged as Ambiguous).",
                    amb.len(),
                    ex.label(),
                    crate::fmt_float(vals[amb[0]].unwrap()),
                    if ex.label().contains(',') { ex.label().replace(',', ".") } else { ex.label().replace('.', "") },
                    crate::fmt_float(vals[amb[0]].unwrap())
                ));
            }
        }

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

        // several currencies in one column: never let them be summed blindly
        let currencies: BTreeSet<&str> = parsed.iter().flatten().filter_map(|p| p.currency).collect();
        let mut extra = None;
        if currencies.len() >= 2 {
            let list = currencies.iter().copied().collect::<Vec<_>>().join(", ");
            let cur: Vec<Option<String>> = parsed.iter().map(|p| p.and_then(|x| x.currency).map(|c| c.to_string())).collect();
            let unknown = (0..n).filter(|&i| vals[i].is_some() && cur[i].is_none()).count();
            ctx.warnings.push(format!(
                "{table}.{name} mixes currencies ({list}). The currency of each row is now in a separate Currency column — don't add amounts up across currencies without converting them{}.",
                if unknown > 0 { format!("; {unknown} row(s) had no currency written") } else { String::new() }
            ));
            ctx.notes.push(format!("Column '{name}': amounts are in {list} — split the currency into its own column."));
            ctx.applied("Currency codes split into a separate Currency column (mixed currencies)", n - unknown);
            extra = Some(("Currency".to_string(), ColumnData::Text(cur)));
        } else if let Some(c) = currencies.iter().next() {
            ctx.notes.push(format!("Column '{name}': all written currencies are {c}."));
        }

        let all_int = vals.iter().flatten().all(|v| v.fract() == 0.0 && v.abs() < 9.0e15);
        let data = if all_int {
            ColumnData::Int(vals.into_iter().map(|o| o.map(|v| v as i64)).collect())
        } else {
            ColumnData::Float(vals)
        };
        return Converted { data, rename: None, extra, note };
    }

    // ---- clock times ("8:05 AM", "17:12") → "HH:MM"
    let clocks: Vec<Option<chrono::NaiveTime>> = cells.iter().map(|c| if let Cell::Text(s) = c { parse::parse_clock(s) } else { None }).collect();
    let nclock = clocks.iter().flatten().count();
    if nclock > 0 && nclock == nonnull_real && cells.iter().all(|c| matches!(c, Cell::Null | Cell::Text(_))) {
        let changed = cells.iter().zip(&clocks).filter(|(c, t)| matches!((c, t), (Cell::Text(s), Some(t)) if *s != t.format("%H:%M").to_string())).count();
        if changed > 0 {
            ctx.notes.push(format!("Column '{name}': {changed} clock time(s) like '5:12 PM' written as 24-hour HH:MM."));
            ctx.applied("Clock times written consistently as HH:MM", changed);
        }
        return plain(ColumnData::Text(clocks.iter().map(|t| t.map(|t| t.format("%H:%M").to_string())).collect()));
    }

    text_column(name, &cells, ctx)
}

/// A text column. Codes Excel stored as numbers lose their leading zeros (0101 →
/// 101): when the column's text codes share one zero-padded width, those numbers get
/// it back. Text the user typed is never changed.
fn text_column(name: &str, cells: &[Cell], ctx: &mut Ctx) -> Converted {
    let mut labels: Vec<Option<String>> = cells.iter().map(|c| if c.is_null() { None } else { Some(c.label()) }).collect();
    let mut widths: HashMap<usize, usize> = HashMap::new();
    for c in cells {
        if let Cell::Text(s) = c {
            if s.len() > 1 && s.starts_with('0') && s.chars().all(|ch| ch.is_ascii_digit()) {
                *widths.entry(s.len()).or_default() += 1;
            }
        }
    }
    if let Some((&w, _)) = widths.iter().max_by_key(|(_, c)| **c) {
        let mut fixed = 0;
        for (i, c) in cells.iter().enumerate() {
            let num = match c {
                Cell::Int(x) => Some(*x),
                Cell::Float(f) if f.fract() == 0.0 && *f >= 0.0 => Some(*f as i64),
                _ => None,
            };
            if let Some(x) = num {
                let s = x.to_string();
                if s.len() < w {
                    labels[i] = Some(format!("{:0>w$}", s));
                    fixed += 1;
                }
            }
        }
        if fixed > 0 {
            ctx.notes.push(format!("Column '{name}': restored leading zeros on {fixed} code(s) Excel had turned into numbers (101 → 0101)."));
            ctx.applied("Leading zeros restored on codes (101 → 0101)", fixed);
        }
    }
    plain(ColumnData::Text(labels))
}

/// Values like "12.5 kg", "4h 30m", "270 mins", "3 days" (and "8:30" in an
/// hours column) → one numeric column in a single unit.
#[allow(clippy::too_many_arguments)]
fn convert_units(
    table: &str,
    name: &str,
    cells: &[Cell],
    origin: &[String],
    issues: &mut [Vec<String>],
    ctx: &mut Ctx,
    nonnull_real: usize,
    threshold: f64,
) -> Option<Converted> {
    let hits: Vec<Option<(f64, UnitKind, usize)>> = cells.iter().map(|c| if let Cell::Text(s) = c { parse::parse_with_unit(s) } else { None }).collect();
    let hmm: Vec<Option<f64>> = cells.iter().map(|c| if let Cell::Text(s) = c { parse::parse_hmm(s) } else { None }).collect();
    let kinds: BTreeSet<UnitKind> = hits.iter().flatten().map(|h| h.1).collect();
    let dur_name = duration_like(name);
    let kind = match (kinds.len(), dur_name && hmm.iter().any(|h| h.is_some())) {
        (1, _) => *kinds.iter().next().unwrap(),
        (0, true) => UnitKind::Duration,
        _ => return None,
    };
    let use_hmm = kind == UnitKind::Duration && (dur_name || hits.iter().flatten().count() > 0);
    // every value must be a plain number, a number with a unit of this kind, or H:MM
    let mut ok = 0;
    for (i, c) in cells.iter().enumerate() {
        let good = match c {
            Cell::Int(_) | Cell::Float(_) => true,
            Cell::Text(s) => hits[i].is_some() || (use_hmm && hmm[i].is_some()) || parse::parse_number(s, false).is_some(),
            _ => false,
        };
        if good && !c.is_null() {
            ok += 1;
        }
    }
    if (ok as f64) < threshold * nonnull_real as f64 || ok == 0 {
        return None;
    }
    // target unit: named in the column, else hours for durations, else the most used unit
    let target = unit_from_name(name, kind).unwrap_or_else(|| {
        if kind == UnitKind::Duration {
            UNITS.iter().position(|u| u.label == "hours").unwrap()
        } else {
            let mut counts: HashMap<usize, usize> = HashMap::new();
            for h in hits.iter().flatten() {
                *counts.entry(h.2).or_default() += 1;
            }
            counts.into_iter().max_by_key(|(_, c)| *c).map(|(u, _)| u).unwrap_or(0)
        }
    });
    let tu = &UNITS[target];
    let mut vals: Vec<Option<f64>> = Vec::with_capacity(cells.len());
    let (mut converted, mut failed) = (0, 0);
    for (i, c) in cells.iter().enumerate() {
        let v = match c {
            Cell::Int(x) => Some(*x as f64),
            Cell::Float(f) => Some(*f),
            Cell::Text(s) => {
                if let Some((base, _, _)) = hits[i] {
                    converted += 1;
                    Some(base / tu.factor)
                } else if let (true, Some(h)) = (use_hmm, hmm[i]) {
                    converted += 1;
                    Some(h / tu.factor)
                } else {
                    parse::parse_number(s, false).map(|n| n.value)
                }
            }
            _ => None,
        };
        if v.is_none() && !c.is_null() && !is_na(c) {
            let raw = c.label();
            issues[i].push(format!("Invalid {name}: '{raw}' is not a {}", if kind == UnitKind::Mass { "weight" } else { "duration" }));
            reject(ctx, table, &origin[i], name, raw, "not a number with a unit");
            failed += 1;
        }
        vals.push(v.map(|x| (x * 10000.0).round() / 10000.0));
    }
    let t = tokens(name);
    let rename = if kind == UnitKind::Count || tu.names.iter().any(|n| t.iter().any(|x| x == n)) { None } else { Some(format!("{name}_{}", tu.label)) };
    ctx.notes.push(format!(
        "Column '{name}': {converted} value(s) with units (e.g. '12.5 kg', '4h 30m', '8:30') converted to {}{}{}.",
        tu.label,
        rename.as_ref().map(|r| format!("; renamed to {r}")).unwrap_or_default(),
        if failed > 0 { format!("; {failed} unreadable value(s) rejected") } else { String::new() }
    ));
    ctx.applied("Numbers with units converted to one unit (12.5 kg, 4h 30m, 3 days)", converted);
    let all_int = vals.iter().flatten().all(|v| v.fract() == 0.0);
    let data = if all_int {
        ColumnData::Int(vals.into_iter().map(|o| o.map(|v| v as i64)).collect())
    } else {
        ColumnData::Float(vals)
    };
    Some(Converted { data, rename, extra: None, note: None })
}

/// "php", "₱", "PHP " → "PHP"; "$", "US$" → "USD"; unknown text kept as written.
fn currency_code(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let up = t.to_uppercase();
    let code = match up.as_str() {
        "₱" | "P" | "PESO" | "PESOS" | "PHP" => "PHP",
        "$" | "US$" | "USD" | "US DOLLAR" | "DOLLAR" => "USD",
        "€" | "EUR" | "EURO" => "EUR",
        "£" | "GBP" => "GBP",
        "¥" | "JPY" | "YEN" => "JPY",
        "₹" | "INR" => "INR",
        _ => return Some(up),
    };
    Some(code.to_string())
}

/// When the sheet already has a currency column, keep ONE currency column:
/// standardize it (php / ₱ → PHP), fill its blanks from the currency written
/// with the amounts, and flag rows where the two disagree.
fn merge_currency_columns(table: &str, out: &mut Vec<Column>, origin: &[String], issues: &mut [Vec<String>], from: &[(usize, String)], ctx: &mut Ctx) {
    let is_cur = |n: &str| matches!(crate::ncol(n).as_str(), "currency" | "curr" | "currencycode" | "ccy");
    let Some(ci) = out.iter().enumerate().position(|(k, c)| is_cur(&c.name) && c.data.is_text() && !from.iter().any(|(e, _)| *e == k)) else { return };
    // standardize the existing column
    let n = out[ci].data.len();
    let cname = out[ci].name.clone();
    let mut fixed = 0;
    for i in 0..n {
        let Some(v) = out[ci].data.text_at(i).map(|s| s.to_string()) else { continue };
        let c = currency_code(&v);
        if c.as_deref() != Some(v.as_str()) {
            ctx.changes.push(crate::Change { table: table.to_string(), origin: origin[i].clone(), column: cname.clone(), old: v, new: c.clone().unwrap_or_default(), reason: "currency written as an ISO code".into() });
            out[ci].data.set_text(i, c);
            fixed += 1;
        }
    }
    if fixed > 0 {
        ctx.applied("Currency values written as ISO codes (php, ₱ → PHP)", fixed);
    }
    // merge each extracted currency column into it, and keep it as <amount>_currency_detected
    let mut rename: Vec<(usize, String)> = Vec::new();
    for (ei, amount_col) in from {
        let (mut filled, mut conflict) = (0, 0);
        for i in 0..n {
            let parsed = out[*ei].data.text_at(i).map(|s| s.to_string());
            let have = out[ci].data.text_at(i).map(|s| s.to_string());
            match (have, parsed) {
                (None, Some(p)) => {
                    out[ci].data.set_text(i, Some(p.clone()));
                    issues[i].push(format!("Filled {cname}: {p}, as written with {amount_col}"));
                    filled += 1;
                }
                (Some(h), Some(p)) if h != p => {
                    issues[i].push(format!("Mismatch {cname}: {amount_col} is written in {p} but {cname} says {h}"));
                    conflict += 1;
                }
                _ => {}
            }
        }
        ctx.notes.push(format!(
            "Column '{amount_col}': currencies written with the amounts were merged into the existing '{cname}' column ({filled} blank(s) filled, {conflict} row(s) where they disagree flagged as Mismatch)."
        ));
        if conflict > 0 {
            ctx.warnings.push(format!("{table}: {conflict} row(s) where the currency written in {amount_col} differs from the {cname} column — flagged as Mismatch {cname}; check which one is right before converting amounts."));
        }
        // the earlier "mixes currencies" warning now points to the merged column
        for w in ctx.warnings.iter_mut().filter(|w| w.starts_with(&format!("{table}.{amount_col} mixes currencies"))) {
            *w = w.replace("now in a separate Currency column", &format!("in the {cname} column (what was written with each amount is kept in {amount_col}_currency_detected)"));
        }
        rename.push((*ei, format!("{amount_col}_currency_detected")));
    }
    for (ei, nm) in rename {
        out[ei].name = nm;
    }
}
