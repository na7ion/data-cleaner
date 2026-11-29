//! Report / pivot sheets: detect them, unpivot to long format, and reconcile
//! them against the cleaned fact table (pivots are free ground truth).

use crate::aliases::norm_key;
use crate::{is_total_label, Cell, Column, ColumnData, Ctx, Header, Role, Sheet, Table};
use chrono::{Datelike, NaiveDate};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Period {
    pub year: Option<i32>,
    pub month: Option<u32>,
    pub quarter: Option<u32>,
}

impl Period {
    fn is_some(&self) -> bool {
        self.year.is_some() || self.month.is_some() || self.quarter.is_some()
    }
    fn merge(&mut self, o: Period) {
        self.year = self.year.or(o.year);
        self.month = self.month.or(o.month);
        self.quarter = self.quarter.or(o.quarter);
    }
    fn text(&self) -> String {
        const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        match (self.year, self.month, self.quarter) {
            (Some(y), Some(m), _) => format!("{y}-{m:02}"),
            (Some(y), None, Some(q)) => format!("{y}-Q{q}"),
            (Some(y), None, None) => format!("{y}"),
            (None, Some(m), _) => M[(m - 1) as usize].to_string(),
            (None, None, Some(q)) => format!("Q{q}"),
            _ => String::new(),
        }
    }
    fn start(&self) -> Option<NaiveDate> {
        let y = self.year?;
        match (self.month, self.quarter) {
            (Some(m), _) => NaiveDate::from_ymd_opt(y, m, 1),
            (None, Some(q)) => NaiveDate::from_ymd_opt(y, 3 * q - 2, 1),
            (None, None) => NaiveDate::from_ymd_opt(y, 1, 1),
        }
    }
    fn gran(&self) -> Gran {
        match (self.year, self.month, self.quarter) {
            (Some(_), Some(_), _) => Gran::Month,
            (Some(_), None, Some(_)) => Gran::Quarter,
            (Some(_), None, None) => Gran::Year,
            _ => Gran::None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Gran {
    Month,
    Quarter,
    Year,
    None,
}

fn month_of(t: &str) -> Option<u32> {
    const NAMES: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    const FULL: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    if t == "sept" {
        return Some(9);
    }
    NAMES.iter().position(|m| *m == t).or_else(|| FULL.iter().position(|m| *m == t)).map(|i| i as u32 + 1)
}

/// A label part that is *only* a period: "Jan-2023", "2023-Q1", "2023", "Jan", "Q3 2024".
pub(crate) fn parse_period(s: &str) -> Option<Period> {
    let lower = s.to_lowercase();
    let tokens: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).collect();
    if tokens.is_empty() || tokens.len() > 3 {
        return None;
    }
    let has_mq = tokens.iter().any(|t| month_of(t).is_some() || (t.len() == 2 && t.starts_with('q')));
    let mut p = Period::default();
    for t in tokens {
        if t.len() == 2 && has_mq && p.year.is_none() && t.chars().all(|c| c.is_ascii_digit()) {
            p.year = Some(2000 + t.parse::<i32>().ok()?); // "Jan-25"
        } else if t.len() == 4 && t.chars().all(|c| c.is_ascii_digit()) {
            let y: i32 = t.parse().ok()?;
            if !(1900..=2200).contains(&y) || p.year.is_some() {
                return None;
            }
            p.year = Some(y);
        } else if let Some(m) = month_of(t) {
            p.month = Some(m);
        } else if t.len() == 2 && t.starts_with('q') && matches!(&t[1..], "1" | "2" | "3" | "4") {
            p.quarter = t[1..].parse().ok();
        } else if t.len() == 2 && t.ends_with('q') && matches!(&t[..1], "1" | "2" | "3" | "4") {
            p.quarter = t[..1].parse().ok();
        } else if t.starts_with("fy") && t.len() == 6 {
            p.year = t[2..].parse().ok();
        } else {
            return None;
        }
    }
    p.is_some().then_some(p)
}

#[derive(Clone, Debug)]
pub(crate) struct PivotSheet {
    pub title: String,
    pub id_cols: Vec<usize>,
    pub value_cols: Vec<(usize, Option<String>, Period)>,
    pub total_cols: Vec<usize>,
}

#[derive(Clone, Debug)]
pub(crate) struct PivotMeta {
    pub title: String,
    pub granularity: Gran,
    pub id_names: Vec<String>,
    pub has_measure: bool,
}

fn cell_num(c: &Cell) -> Option<f64> {
    match c {
        Cell::Int(i) => Some(*i as f64),
        Cell::Float(f) => Some(*f),
        Cell::Text(s) => crate::parse::parse_number(s, false).map(|n| n.value),
        _ => None,
    }
}

/// A sheet is a report/pivot when at least 3 header columns are periods and
/// those columns hold numbers.
pub(crate) fn detect(s: &Sheet, h: &Header) -> Option<PivotSheet> {
    let mut value_cols = Vec::new();
    let mut total_cols = Vec::new();
    let mut other = Vec::new();
    for j in 0..s.width {
        let parts = &h.parts[j];
        if parts.is_empty() {
            other.push(j);
            continue;
        }
        if parts.iter().any(|p| is_total_label(p)) {
            total_cols.push(j);
            continue;
        }
        let mut period = Period::default();
        let mut measure: Vec<&str> = Vec::new();
        for p in parts {
            match parse_period(p) {
                Some(x) => period.merge(x),
                None => measure.push(p),
            }
        }
        if period.is_some() {
            let m = if measure.is_empty() { None } else { Some(measure.join(" ")) };
            value_cols.push((j, m, period));
        } else {
            other.push(j);
        }
    }
    // 3+ period columns, or 2 plus a Total column, make it a report
    if value_cols.len() < 3 && !(value_cols.len() == 2 && !total_cols.is_empty()) {
        return None;
    }
    // period columns must be mostly numeric
    let (mut nums, mut nonnull) = (0usize, 0usize);
    for row in s.grid.iter().skip(h.idx + 1) {
        for (j, _, _) in &value_cols {
            if !row[*j].is_null() {
                nonnull += 1;
                if cell_num(&row[*j]).is_some() {
                    nums += 1;
                }
            }
        }
    }
    if nonnull == 0 || (nums as f64) < 0.7 * nonnull as f64 {
        return None;
    }
    let first_value = value_cols[0].0;
    let id_cols: Vec<usize> = other
        .into_iter()
        .filter(|&j| j < first_value || s.grid.iter().skip(h.idx + 1).any(|r| matches!(r[j], Cell::Text(_))))
        .collect();
    let title = s.grid[..h.idx - h.upper_rows]
        .iter()
        .flat_map(|r| r.iter())
        .find_map(|c| if let Cell::Text(t) = c { Some(t.clone()) } else { None })
        .unwrap_or_else(|| s.name.clone());
    Some(PivotSheet { title, id_cols, value_cols, total_cols })
}

/// Statement lines computed from the others.
fn is_computed_label(s: &str) -> bool {
    let k = norm_key(s);
    ["net change", "net increase", "net decrease", "net cash flow", "opening balance", "closing balance", "beginning balance", "ending balance", "opening cash", "closing cash", "cash at beginning", "cash at end", "cash beginning", "cash ending"]
        .iter()
        .any(|p| k.starts_with(p))
}

pub(crate) fn unpivot(s: &Sheet, h: &Header, p: &PivotSheet, ctx: &mut Ctx) -> Option<Table> {
    let mut taken = HashSet::new();
    let id_names: Vec<String> = p
        .id_cols
        .iter()
        .map(|&j| {
            let raw = h.labels[j].clone();
            let mut n = crate::clean_name(&raw, ctx.opts.clean_column_names);
            if n.is_empty() {
                n = format!("Label_{}", j + 1);
            }
            crate::unique_name(&n, &mut taken)
        })
        .collect();
    let has_measure = p.value_cols.iter().any(|(_, m, _)| m.is_some());
    let gran = {
        let g: HashSet<String> = p.value_cols.iter().map(|(_, _, per)| format!("{:?}", per.gran())).collect();
        if g.len() == 1 { p.value_cols[0].2.gran() } else { Gran::None }
    };

    let mut ids_out: Vec<Vec<Option<String>>> = vec![Vec::new(); id_names.len()];
    let mut measure_out = Vec::new();
    let mut period_out = Vec::new();
    let mut start_out = Vec::new();
    let mut value_out = Vec::new();
    let mut origin = Vec::new();
    let mut last: Vec<Option<String>> = vec![None; id_names.len()];
    let (mut subtotal, mut notes_rows, mut filled, mut computed) = (0usize, 0usize, 0usize, 0usize);
    let mut section: Option<String> = None;
    let mut section_out: Vec<Option<String>> = Vec::new();

    for (i, row) in s.grid.iter().enumerate().skip(h.idx + 1) {
        let mut ids: Vec<Option<String>> = p.id_cols.iter().map(|&j| if row[j].is_null() { None } else { Some(row[j].label()) }).collect();
        let vals: Vec<Option<f64>> = p.value_cols.iter().map(|(j, _, _)| cell_num(&row[*j])).collect();
        let any_val = vals.iter().any(|v| v.is_some());
        if ids.iter().all(|x| x.is_none()) && !any_val {
            continue; // blank
        }
        if ids.iter().flatten().any(|x| is_total_label(x)) {
            subtotal += 1;
            continue;
        }
        if ids.iter().flatten().any(|x| is_computed_label(x)) {
            computed += 1; // "Net Change in Cash", "Closing Balance": derived from other lines
            continue;
        }
        if !any_val {
            // a label with no numbers: a section heading (if rows follow) or a footer note
            let labels: Vec<&String> = ids.iter().flatten().collect();
            if labels.len() == 1 {
                section = Some(labels[0].clone());
            }
            notes_rows += 1;
            continue;
        }
        let k = ids.len();
        for x in 0..k.saturating_sub(1) {
            if ids[x].is_none() && last[x].is_some() {
                ids[x] = last[x].clone();
                filled += 1;
            }
        }
        if k > 0 && ids[k - 1].is_none() {
            subtotal += 1; // labelled only at a higher level: a subtotal row
            continue;
        }
        last = ids.clone();
        for ((_, m, per), v) in p.value_cols.iter().zip(vals) {
            let Some(v) = v else { continue };
            for (x, id) in ids.iter().enumerate() {
                ids_out[x].push(id.clone());
            }
            measure_out.push(m.clone());
            section_out.push(section.clone());
            period_out.push(Some(per.text()));
            start_out.push(per.start());
            value_out.push(Some(v));
            origin.push(format!("{}!R{}", s.name, s.excel_row(i)));
        }
    }
    let label = format!("'{}'", s.name);
    ctx.notes.push(format!(
        "Sheet {label} is a report/pivot (\"{}\"): unpivoted {} value columns into {} rows of long format (Period, Value){}.",
        p.title,
        p.value_cols.len(),
        value_out.len(),
        if has_measure { " with a Measure column" } else { "" }
    ));
    if subtotal > 0 {
        ctx.notes.push(format!("Sheet {label}: dropped {subtotal} subtotal/total row(s)."));
        ctx.applied("Total / subtotal rows removed (would double-count sums)", subtotal);
    }
    if !p.total_cols.is_empty() {
        ctx.notes.push(format!("Sheet {label}: dropped {} total column(s).", p.total_cols.len()));
    }
    let sections: HashSet<&String> = section_out.iter().flatten().collect();
    let nsec = sections.len();
    if nsec > 0 {
        ctx.notes.push(format!("Sheet {label}: kept {nsec} section heading(s) (e.g. Operating Activities) as a Section column."));
        ctx.applied("Section headings in reports kept as a Section column", nsec);
    }
    if notes_rows > nsec {
        ctx.notes.push(format!("Sheet {label}: dropped {} footer/note row(s).", notes_rows - nsec));
    }
    if computed > 0 {
        ctx.notes.push(format!("Sheet {label}: dropped {computed} computed line(s) such as \"Net Change in Cash\" / opening or closing balances — they are derived from the other lines and would double-count."));
        ctx.applied("Computed lines in statements dropped (net change, opening/closing balance)", computed);
    }
    if filled > 0 {
        ctx.notes.push(format!("Sheet {label}: filled {filled} blank group label(s) from the row above."));
        ctx.applied("Blank group labels in reports filled down", filled);
    }
    ctx.applied("Report / pivot sheets unpivoted to long format", 1);
    if value_out.is_empty() {
        return None;
    }

    let mut columns: Vec<Column> = Vec::new();
    if nsec > 0 && !id_names.iter().any(|n| n.eq_ignore_ascii_case("section")) {
        columns.push(Column { name: "Section".into(), data: ColumnData::Text(section_out) });
    }
    columns.extend(id_names.iter().zip(ids_out).map(|(n, v)| Column { name: n.clone(), data: ColumnData::Text(v) }));
    let mut taken2: HashSet<String> = columns.iter().map(|c| c.name.to_lowercase()).collect();
    if has_measure {
        columns.push(Column { name: crate::unique_name("Measure", &mut taken2), data: ColumnData::Text(measure_out) });
    }
    columns.push(Column { name: crate::unique_name("Period", &mut taken2), data: ColumnData::Text(period_out) });
    if start_out.iter().any(|d| d.is_some()) {
        columns.push(Column { name: crate::unique_name("Period_Start", &mut taken2), data: ColumnData::Date(start_out) });
    }
    columns.push(Column { name: crate::unique_name("Value", &mut taken2), data: ColumnData::Float(value_out) });
    let n = origin.len();
    let mut tk = HashSet::new();
    Some(Table {
        name: crate::unique_name(&crate::clean_name(&s.name, true), &mut tk),
        sheets: vec![s.name.clone()],
        role: Role::Report,
        columns,
        origin,
        issues: vec![Vec::new(); n],
        key: None,
        key2: None,
        before: HashMap::new(),
        alt_key: None,
        pivot: Some(PivotMeta { title: p.title.clone(), granularity: gran, id_names, has_measure }),
    })
}

fn bucket(d: NaiveDate, g: Gran) -> Option<NaiveDate> {
    match g {
        Gran::Month => NaiveDate::from_ymd_opt(d.year(), d.month(), 1),
        Gran::Quarter => NaiveDate::from_ymd_opt(d.year(), 3 * ((d.month() - 1) / 3) + 1, 1),
        Gran::Year => NaiveDate::from_ymd_opt(d.year(), 1, 1),
        Gran::None => None,
    }
}

fn measure_column(fact: &Table, text: &str) -> Option<usize> {
    let words: HashSet<String> = norm_key(text).split(' ').map(|s| s.to_string()).collect();
    let qty = ["quantity", "qty", "units", "unitssold"];
    let money = ["revenue", "sales", "amount", "netsales", "totalsales", "salesamount"];
    let wants_units = words.contains("units") || words.contains("unit") || words.contains("quantity") || words.contains("qty");
    let wants_money = words.iter().any(|w| ["revenue", "sales", "amount", "usd"].contains(&w.as_str()));
    let cands: Vec<usize> = (0..fact.columns.len()).filter(|&j| fact.columns[j].data.is_numeric()).collect();
    if let Some(&j) = cands.iter().find(|&&j| words.contains(&crate::ncol(&fact.columns[j].name))) {
        return Some(j);
    }
    // every word of the column name appears in the title: "Freight_Cost", "Hours_Worked"
    let all_words = |j: usize| {
        let t = crate::report::name_tokens(&fact.columns[j].name);
        let t: Vec<&String> = t.iter().filter(|w| !crate::parse::UNITS.iter().any(|u| u.label == w.as_str()) && w.len() > 1).collect();
        !t.is_empty() && t.iter().all(|w| words.contains(*w) || (w.ends_with('s') && words.contains(&w[..w.len() - 1].to_string())))
    };
    if let Some(&j) = cands.iter().filter(|&&j| all_words(j)).max_by_key(|&&j| crate::report::name_tokens(&fact.columns[j].name).len()) {
        return Some(j);
    }
    // a money column for "sales"/"revenue" reports: Net_Amount, Total_Value
    if wants_money {
        let ends = ["amount", "revenue", "sales", "value", "total"];
        if let Some(&j) = cands.iter().find(|&&j| {
            let n = crate::ncol(&fact.columns[j].name);
            ends.iter().any(|e| n.ends_with(e)) && !n.contains("qty") && !n.contains("count")
        }) {
            return Some(j);
        }
    }
    if wants_units {
        return cands.iter().copied().find(|&j| qty.contains(&crate::ncol(&fact.columns[j].name).as_str()));
    }
    if wants_money {
        return cands.iter().copied().find(|&j| money.contains(&crate::ncol(&fact.columns[j].name).as_str()));
    }
    None
}

/// Re-aggregate the cleaned facts and compare with every report sheet.
pub(crate) fn reconcile(tables: &[Table], ctx: &mut Ctx) {
    for p in tables.iter().filter(|t| t.role == Role::Report) {
        let Some(meta) = &p.pivot else { continue };
        if meta.granularity == Gran::None {
            continue;
        }
        let pc = |n: &str| p.columns.iter().position(|c| c.name == n);
        let (Some(start_c), Some(val_c)) = (pc("Period_Start"), pc("Value")) else { continue };
        let measure_c = if meta.has_measure { pc("Measure") } else { None };
        let measures: Vec<Option<String>> = match measure_c {
            Some(mc) => {
                let mut v: Vec<Option<String>> = (0..p.rows()).map(|i| p.columns[mc].data.text_at(i).map(|s| s.to_string())).collect();
                v.sort();
                v.dedup();
                v
            }
            None => vec![None],
        };
        for m in measures {
            let mtext = m.clone().unwrap_or_else(|| meta.title.clone());
            // best fact table: has a date column, the measure, and most matching id columns
            let mut best: Option<(&Table, usize, usize, Vec<(usize, usize)>)> = None;
            for f in tables.iter().filter(|t| t.role != Role::Report && t.role != Role::Quarantine) {
                let Some(date_c) = f.columns.iter().position(|c| c.data.is_date()) else { continue };
                let Some(mcol) = measure_column(f, &mtext) else { continue };
                let ids: Vec<(usize, usize)> = meta
                    .id_names
                    .iter()
                    .filter_map(|n| {
                        let pi = p.columns.iter().position(|c| &c.name == n)?;
                        let fi = f.find(&crate::ncol(n))?;
                        Some((pi, fi))
                    })
                    .collect();
                if best.as_ref().map(|b| ids.len() > b.3.len()).unwrap_or(true) {
                    best = Some((f, date_c, mcol, ids));
                }
            }
            let Some((f, date_c, mcol, ids)) = best else { continue };
            let key_of = |t: &Table, cols: &[usize], i: usize| -> Option<Vec<String>> {
                cols.iter().map(|&c| t.columns[c].data.text_at(i).map(norm_key)).collect()
            };
            let pid: Vec<usize> = ids.iter().map(|x| x.0).collect();
            let fid: Vec<usize> = ids.iter().map(|x| x.1).collect();
            let mut pv: HashMap<(Vec<String>, NaiveDate), f64> = HashMap::new();
            for i in 0..p.rows() {
                if measure_c.map(|mc| p.columns[mc].data.text_at(i).map(|s| s.to_string()) != m).unwrap_or(false) {
                    continue;
                }
                let (Some(k), Some(d), Some(v)) = (key_of(p, &pid, i), p.columns[start_c].data.date_at(i), p.columns[val_c].data.f64_at(i)) else { continue };
                *pv.entry((k, d)).or_default() += v;
            }
            let mut fv: HashMap<(Vec<String>, NaiveDate), f64> = HashMap::new();
            let mut blank_ids = 0usize;
            for i in 0..f.rows() {
                let (Some(d), Some(v)) = (f.columns[date_c].data.date_at(i), f.columns[mcol].data.f64_at(i)) else { continue };
                let Some(k) = key_of(f, &fid, i) else {
                    blank_ids += 1;
                    continue;
                };
                let Some(b) = bucket(d, meta.granularity) else { continue };
                *fv.entry((k, b)).or_default() += v;
            }
            if pv.is_empty() {
                continue;
            }
            let total = pv.len();
            let matched = pv
                .iter()
                .filter(|(k, v)| {
                    let f = fv.get(*k).copied().unwrap_or(0.0);
                    (f - **v).abs() <= (0.005 * v.abs()).max(1.0)
                })
                .count();
            let psum: f64 = pv.values().sum();
            let fsum: f64 = pv.keys().map(|k| fv.get(k).copied().unwrap_or(0.0)).sum();
            let by = if ids.is_empty() { String::new() } else {
                format!(" by {}", ids.iter().map(|(pi, _)| p.columns[*pi].name.clone()).collect::<Vec<_>>().join(", "))
            };
            let pct = 100.0 * matched as f64 / total as f64;
            let diff = if psum != 0.0 { 100.0 * (fsum - psum) / psum } else { 0.0 };
            let gname = match meta.granularity { Gran::Month => "month", Gran::Quarter => "quarter", _ => "year" };
            let skipped = if blank_ids > 0 {
                format!(" ({blank_ids} fact row(s) have a blank {} and can't be matched)", ids.iter().map(|(_, fi)| f.columns[*fi].name.clone()).collect::<Vec<_>>().join("/"))
            } else {
                String::new()
            };
            let text = format!(
                "{} vs {}.{}{by} per {gname}: {matched} of {total} cells match within 0.5% ({pct:.0}%); totals differ by {diff:+.1}%{skipped}",
                p.name, f.name, f.columns[mcol].name
            );
            let near = f.issues.iter().filter(|i| i.iter().any(|s| s.starts_with("Near-duplicate"))).count();
            let text = if near > 0 && pct < 95.0 {
                format!("{text} — {near} near-duplicate row(s) were kept for review; if they are real duplicates, removing them (option \"Also remove near-duplicates\") should fix this")
            } else {
                text
            };
            ctx.reconciliation.push((pct >= 95.0, text));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn periods() {
        assert_eq!(parse_period("Jan-2023").unwrap().text(), "2023-01");
        assert_eq!(parse_period("2023-Q1").unwrap().text(), "2023-Q1");
        assert_eq!(parse_period("2023").unwrap().text(), "2023");
        assert_eq!(parse_period("Dec").unwrap().text(), "Dec");
        assert_eq!(parse_period("Jan-25").unwrap().text(), "2025-01");
        assert_eq!(parse_period("Q3 24").unwrap().text(), "2024-Q3");
        assert!(parse_period("25").is_none());
        assert!(parse_period("Revenue (USD)").is_none());
        assert!(parse_period("Region").is_none());
        let mut p = parse_period("2024").unwrap();
        p.merge(parse_period("Mar").unwrap());
        assert_eq!(p.text(), "2024-03");
    }
}
